//! Shares one camera stream between all RTSP clients of a camera stream and
//! keeps the current GOP (last keyframe and everything after it) so that a
//! new client can start decoding immediately instead of waiting for a fresh
//! camera stream and the next keyframe.
use std::sync::{
    atomic::{AtomicU32, Ordering},
    Mutex, Weak,
};
use std::time::{Duration, Instant};

use neolink_core::{bc_protocol::StreamKind, bcmedia::model::BcMedia};
use tokio::sync::{broadcast, Notify};

use crate::{common::NeoInstance, config::StreamHubConfig, AnyResult};

/// Frames buffered per client in the broadcast channel before it lags.
const BROADCAST_CAPACITY: usize = 512;
/// Cached frames older than this are not replayed (camera stalled/offline).
const STALE_AFTER: Duration = Duration::from_secs(3);
/// The stall timeout doubles at most this often while restarts do not help
const STALL_MAX_DOUBLINGS: u32 = 3;

/// Runtime settings of a hub (see `StreamHubConfig`)
#[derive(Clone, Debug, PartialEq)]
pub(super) struct HubSettings {
    /// Bounds for the cached GOP. If a camera sends no keyframe within them
    /// the cache is dropped instead of growing. Either one at 0 disables the
    /// cache.
    pub(super) gop_max_frames: usize,
    pub(super) gop_max_bytes: usize,
    /// Keep the camera stream running this long after the last client left,
    /// so a quick reconnect (or a new client) does not have to restart it.
    pub(super) idle_stop: Duration,
    /// Restart the camera stream when there are clients but the connected
    /// camera has sent no frame for this long. Zero disables the check.
    pub(super) stall_timeout: Duration,
}

impl Default for HubSettings {
    fn default() -> Self {
        Self::from(&StreamHubConfig::default())
    }
}

impl From<&StreamHubConfig> for HubSettings {
    fn from(config: &StreamHubConfig) -> Self {
        Self {
            gop_max_frames: config.gop_max_frames,
            gop_max_bytes: config.gop_max_bytes,
            idle_stop: Duration::try_from_secs_f64(config.idle_stop).unwrap_or(Duration::ZERO),
            stall_timeout: Duration::try_from_secs_f64(config.stall_timeout)
                .unwrap_or(Duration::ZERO),
        }
    }
}

impl HubSettings {
    /// Settings for a hub that serves a single client: no cache, and the
    /// camera stream stops as soon as the client leaves.
    pub(super) fn single_client() -> Self {
        Self {
            gop_max_frames: 0,
            gop_max_bytes: 0,
            idle_stop: Duration::ZERO,
            stall_timeout: Duration::ZERO,
        }
    }

    fn caches_gop(&self) -> bool {
        self.gop_max_frames > 0 && self.gop_max_bytes > 0
    }
}

/// What a new client gets when it subscribes
pub(super) struct Subscription {
    /// Last keyframe and the frames (video and audio) that followed it
    pub(super) gop: Vec<BcMedia>,
    /// Recent stream info and an audio frame, only used to learn the format
    pub(super) learn: Vec<BcMedia>,
    /// Live frames after `gop`
    pub(super) rx: broadcast::Receiver<BcMedia>,
}

#[derive(Default)]
struct State {
    gop: Vec<BcMedia>,
    gop_bytes: usize,
    last_frame: Option<Instant>,
    info: Option<BcMedia>,
    audio: Option<BcMedia>,
}

impl State {
    fn clear(&mut self) {
        *self = Default::default();
    }

    fn clear_gop(&mut self) {
        self.gop.clear();
        self.gop_bytes = 0;
    }

    /// Record a frame from the camera in the cache
    fn record(&mut self, media: &BcMedia, settings: &HubSettings, now: Instant) {
        match media {
            BcMedia::Iframe(_) => {
                self.clear_gop();
                let len = payload_len(media);
                if settings.caches_gop() && len <= settings.gop_max_bytes {
                    self.gop_bytes = len;
                    self.gop.push(media.clone());
                }
            }
            BcMedia::Pframe(_) | BcMedia::Aac(_) | BcMedia::Adpcm(_) => {
                if matches!(media, BcMedia::Aac(_) | BcMedia::Adpcm(_)) {
                    self.audio = Some(media.clone());
                }
                if !self.gop.is_empty() {
                    let len = payload_len(media);
                    if self.gop.len() >= settings.gop_max_frames
                        || self.gop_bytes + len > settings.gop_max_bytes
                    {
                        self.clear_gop();
                    } else {
                        self.gop_bytes += len;
                        self.gop.push(media.clone());
                    }
                }
            }
            BcMedia::InfoV1(_) | BcMedia::InfoV2(_) => {
                self.info = Some(media.clone());
            }
        }
        self.last_frame = Some(now);
    }

    /// The cached GOP and format hints for a client joining at `now`
    fn snapshot(&self, now: Instant) -> (Vec<BcMedia>, Vec<BcMedia>) {
        let fresh = self
            .last_frame
            .map(|t| now.saturating_duration_since(t) < STALE_AFTER)
            .unwrap_or(false);
        if fresh {
            (
                self.gop.clone(),
                self.info.iter().chain(self.audio.iter()).cloned().collect(),
            )
        } else {
            (vec![], vec![])
        }
    }
}

/// Decides when the camera stream stops after the last client left
#[derive(Debug)]
struct IdleStop {
    delay: Duration,
    idle_since: Option<Instant>,
}

impl IdleStop {
    fn new(delay: Duration) -> Self {
        Self {
            delay,
            idle_since: None,
        }
    }

    /// Called periodically with the number of clients. Returns true once
    /// there has been no client for the idle stop delay.
    fn should_stop(&mut self, clients: usize, now: Instant) -> bool {
        if clients > 0 {
            self.idle_since = None;
            false
        } else {
            let since = *self.idle_since.get_or_insert(now);
            now.saturating_duration_since(since) >= self.delay
        }
    }
}

/// Detects a camera that is connected but stopped sending frames, which some
/// cameras do when a stream is started right after a reconnect
#[derive(Debug)]
struct StallWatch {
    /// `None` when the check is off
    timeout: Option<Duration>,
    /// Last sign of life: a frame, a new connection or the session start
    since: Instant,
}

impl StallWatch {
    /// `restarts` is the number of restarts in a row that brought no frame.
    /// Each doubles the timeout so that a slow camera still gets to start.
    fn new(timeout: Duration, restarts: u32, now: Instant) -> Self {
        Self {
            timeout: (!timeout.is_zero())
                .then(|| timeout.saturating_mul(1 << restarts.min(STALL_MAX_DOUBLINGS))),
            since: now,
        }
    }

    /// Start counting again
    fn reset(&mut self, now: Instant) {
        self.since = now;
    }

    /// True if clients are waiting on a stream that stopped sending frames
    fn is_stalled(&self, clients: usize, now: Instant) -> bool {
        clients > 0
            && self
                .timeout
                .is_some_and(|t| now.saturating_duration_since(self.since) >= t)
    }
}

pub(super) struct StreamHub {
    tx: broadcast::Sender<BcMedia>,
    state: Mutex<State>,
    wake: Notify,
    settings: HubSettings,
    /// Stall restarts in a row that brought no frame
    stall_restarts: AtomicU32,
}

fn payload_len(media: &BcMedia) -> usize {
    match media {
        BcMedia::Iframe(f) => f.data.len(),
        BcMedia::Pframe(f) => f.data.len(),
        BcMedia::Aac(a) => a.data.len(),
        BcMedia::Adpcm(a) => a.data.len(),
        _ => 0,
    }
}

impl StreamHub {
    pub(super) fn new(settings: HubSettings) -> Self {
        let (tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        Self {
            tx,
            state: Default::default(),
            wake: Notify::new(),
            settings,
            stall_restarts: AtomicU32::new(0),
        }
    }

    /// Subscribe to the stream. The returned GOP and receiver are taken
    /// atomically so no frame is missed or duplicated between them.
    pub(super) fn subscribe(&self) -> Subscription {
        let state = self.state.lock().unwrap();
        let rx = self.tx.subscribe();
        let (gop, learn) = state.snapshot(Instant::now());
        drop(state);
        self.wake.notify_one();
        Subscription { gop, learn, rx }
    }

    fn push(&self, media: BcMedia) {
        let mut state = self.state.lock().unwrap();
        state.record(&media, &self.settings, Instant::now());
        // Sent while holding the lock so that subscribe() is atomic
        let _ = self.tx.send(media);
    }

    /// Runs the shared camera stream while there are subscribers (plus the
    /// idle stop delay). Never returns unless cancelled.
    pub(super) async fn run(
        &self,
        camera: NeoInstance,
        stream: StreamKind,
        name: String,
    ) -> AnyResult<()> {
        loop {
            while self.tx.receiver_count() == 0 {
                self.wake.notified().await;
            }
            if self.run_session(&camera, stream, &name).await {
                tokio::time::sleep(Duration::from_secs(1)).await;
            } else {
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    }

    /// Runs the camera stream once: until no client is left for the idle
    /// stop delay, the camera stream ends or it stalls. Returns false if the
    /// camera stream could not be started.
    pub(super) async fn run_session(
        &self,
        camera: &NeoInstance,
        stream: StreamKind,
        name: &str,
    ) -> bool {
        log::info!("{name}::{stream}: Starting camera stream");
        let mut media_rx = match camera.stream_while_live(stream).await {
            Ok(rx) => rx,
            Err(e) => {
                log::warn!("{name}::{stream}: Could not start camera stream: {e:?}");
                return false;
            }
        };
        let mut idle = IdleStop::new(self.settings.idle_stop);
        // A stream that pauses without motion may be silent for hours
        let may_pause = match camera.config().await {
            Ok(config) => config.borrow().pause.on_motion,
            Err(_) => false,
        };
        let mut stall = StallWatch::new(
            if may_pause {
                Duration::ZERO
            } else {
                self.settings.stall_timeout
            },
            self.stall_restarts.load(Ordering::Relaxed),
            Instant::now(),
        );
        let connection = camera.camera();
        let mut last_connection = connection.borrow().clone();
        loop {
            match tokio::time::timeout(Duration::from_secs(1), media_rx.recv()).await {
                Ok(Some(media)) => {
                    self.push(media);
                    self.stall_restarts.store(0, Ordering::Relaxed);
                    stall.reset(Instant::now());
                }
                Ok(None) => {
                    log::info!("{name}::{stream}: Camera stream ended");
                    break;
                }
                Err(_) => {}
            }
            if idle.should_stop(self.tx.receiver_count(), Instant::now()) {
                log::info!("{name}::{stream}: No clients, stopping camera stream");
                break;
            }
            // Only a connected camera can stall: an offline one is left to the
            // reconnect, and gets the full timeout once it is back
            let current = connection.borrow().clone();
            if current.strong_count() == 0 || !Weak::ptr_eq(&current, &last_connection) {
                stall.reset(Instant::now());
                last_connection = current;
            } else if stall.is_stalled(self.tx.receiver_count(), Instant::now()) {
                log::warn!(
                    "{name}::{stream}: Camera is connected but sends no frames, restarting the camera stream"
                );
                self.stall_restarts.fetch_add(1, Ordering::Relaxed);
                break;
            }
        }
        drop(media_rx);
        self.state.lock().unwrap().clear();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use neolink_core::bcmedia::model::{
        BcMediaAac, BcMediaIframe, BcMediaInfoV2, BcMediaPframe, VideoType,
    };

    fn iframe(id: u8, len: usize) -> BcMedia {
        BcMedia::Iframe(BcMediaIframe {
            video_type: VideoType::H264,
            microseconds: id as u32,
            time: None,
            data: vec![id; len],
        })
    }

    fn pframe(id: u8, len: usize) -> BcMedia {
        BcMedia::Pframe(BcMediaPframe {
            video_type: VideoType::H264,
            microseconds: id as u32,
            data: vec![id; len],
        })
    }

    fn aac(id: u8) -> BcMedia {
        BcMedia::Aac(BcMediaAac { data: vec![id; 32] })
    }

    fn info() -> BcMedia {
        BcMedia::InfoV2(BcMediaInfoV2 {
            video_width: 1920,
            video_height: 1080,
            fps: 15,
            start_year: 0,
            start_month: 0,
            start_day: 0,
            start_hour: 0,
            start_min: 0,
            start_seconds: 0,
            end_year: 0,
            end_month: 0,
            end_day: 0,
            end_hour: 0,
            end_min: 0,
            end_seconds: 0,
        })
    }

    /// Short description of a frame: kind and id, e.g. "I3", "P4", "A5"
    fn tag(media: &BcMedia) -> String {
        match media {
            BcMedia::Iframe(f) => format!("I{}", f.data[0]),
            BcMedia::Pframe(f) => format!("P{}", f.data[0]),
            BcMedia::Aac(a) => format!("A{}", a.data[0]),
            BcMedia::Adpcm(a) => format!("D{}", a.data[0]),
            BcMedia::InfoV1(_) | BcMedia::InfoV2(_) => "info".to_string(),
        }
    }

    fn tags(media: &[BcMedia]) -> Vec<String> {
        media.iter().map(tag).collect()
    }

    fn settings(frames: usize, bytes: usize) -> HubSettings {
        HubSettings {
            gop_max_frames: frames,
            gop_max_bytes: bytes,
            idle_stop: Duration::from_secs(30),
            stall_timeout: Duration::from_secs(10),
        }
    }

    fn record_all(state: &mut State, settings: &HubSettings, media: &[BcMedia], now: Instant) {
        for m in media {
            state.record(m, settings, now);
        }
    }

    #[test]
    fn late_joiner_starts_at_last_keyframe() {
        let hub = StreamHub::new(HubSettings::default());
        // A client keeps the stream alive like in production
        let _first = hub.subscribe();
        for m in [
            pframe(1, 100),
            iframe(2, 1000),
            pframe(3, 100),
            aac(4),
            iframe(5, 1000),
            pframe(6, 100),
            aac(7),
            pframe(8, 100),
        ] {
            hub.push(m);
        }
        let late = hub.subscribe();
        assert_eq!(tags(&late.gop), ["I5", "P6", "A7", "P8"]);
        assert_eq!(tags(&late.learn), ["A7"]);
    }

    #[test]
    fn late_joiner_gets_live_frames_after_gop_without_gap() {
        let hub = StreamHub::new(HubSettings::default());
        hub.push(iframe(1, 1000));
        hub.push(pframe(2, 100));
        let mut late = hub.subscribe();
        hub.push(pframe(3, 100));
        assert_eq!(tags(&late.gop), ["I1", "P2"]);
        assert_eq!(tag(&late.rx.try_recv().unwrap()), "P3");
        assert!(late.rx.try_recv().is_err());
    }

    #[test]
    fn frames_before_first_keyframe_are_not_cached() {
        let settings = HubSettings::default();
        let mut state = State::default();
        let now = Instant::now();
        record_all(
            &mut state,
            &settings,
            &[info(), pframe(1, 100), aac(2), pframe(3, 100)],
            now,
        );
        let (gop, learn) = state.snapshot(now);
        assert!(gop.is_empty());
        assert_eq!(tags(&learn), ["info", "A2"]);
    }

    #[test]
    fn gop_cache_is_dropped_when_frame_limit_is_reached() {
        let settings = settings(3, usize::MAX);
        let mut state = State::default();
        let now = Instant::now();
        record_all(
            &mut state,
            &settings,
            &[iframe(1, 1000), pframe(2, 100), pframe(3, 100)],
            now,
        );
        assert_eq!(tags(&state.snapshot(now).0), ["I1", "P2", "P3"]);

        // A fourth frame would exceed the limit: the cache is dropped and
        // stays empty until the next keyframe
        record_all(
            &mut state,
            &settings,
            &[pframe(4, 100), pframe(5, 100)],
            now,
        );
        assert!(state.snapshot(now).0.is_empty());
        assert_eq!(state.gop_bytes, 0);

        record_all(
            &mut state,
            &settings,
            &[iframe(6, 1000), pframe(7, 100)],
            now,
        );
        assert_eq!(tags(&state.snapshot(now).0), ["I6", "P7"]);
    }

    #[test]
    fn gop_cache_is_dropped_when_byte_limit_is_reached() {
        let settings = settings(usize::MAX, 1200);
        let mut state = State::default();
        let now = Instant::now();
        record_all(
            &mut state,
            &settings,
            &[iframe(1, 1000), pframe(2, 100), pframe(3, 100)],
            now,
        );
        assert_eq!(state.gop_bytes, 1200);
        assert_eq!(state.snapshot(now).0.len(), 3);

        state.record(&pframe(4, 100), &settings, now);
        assert!(state.snapshot(now).0.is_empty());
        assert_eq!(state.gop_bytes, 0);
    }

    #[test]
    fn keyframe_larger_than_byte_limit_is_not_cached() {
        let settings = settings(600, 500);
        let mut state = State::default();
        let now = Instant::now();
        record_all(
            &mut state,
            &settings,
            &[iframe(1, 1000), pframe(2, 100)],
            now,
        );
        assert!(state.snapshot(now).0.is_empty());
    }

    #[test]
    fn zero_limits_disable_the_cache() {
        let now = Instant::now();
        for settings in [
            settings(0, 1 << 20),
            settings(600, 0),
            HubSettings::single_client(),
        ] {
            let mut state = State::default();
            record_all(
                &mut state,
                &settings,
                &[iframe(1, 1000), pframe(2, 100)],
                now,
            );
            assert!(state.snapshot(now).0.is_empty());
            assert_eq!(state.gop_bytes, 0);
        }
    }

    #[test]
    fn cache_bytes_follow_the_cached_frames() {
        let settings = HubSettings::default();
        let mut state = State::default();
        let now = Instant::now();
        record_all(
            &mut state,
            &settings,
            &[
                iframe(1, 1000),
                pframe(2, 100),
                aac(3),
                iframe(4, 2000),
                pframe(5, 50),
            ],
            now,
        );
        assert_eq!(tags(&state.snapshot(now).0), ["I4", "P5"]);
        assert_eq!(state.gop_bytes, 2050);
    }

    #[test]
    fn stale_cache_is_not_replayed() {
        let settings = HubSettings::default();
        let mut state = State::default();
        let then = Instant::now();
        record_all(
            &mut state,
            &settings,
            &[info(), iframe(1, 1000), aac(2)],
            then,
        );
        assert_eq!(state.snapshot(then + Duration::from_secs(2)).0.len(), 2);
        let (gop, learn) = state.snapshot(then + STALE_AFTER);
        assert!(gop.is_empty());
        assert!(learn.is_empty());
    }

    #[test]
    fn idle_stop_waits_for_the_delay_after_the_last_client() {
        let start = Instant::now();
        let at = |secs: u64| start + Duration::from_secs(secs);
        let mut idle = IdleStop::new(Duration::from_secs(30));

        assert!(!idle.should_stop(2, at(0)));
        // Last client leaves at t=10
        assert!(!idle.should_stop(0, at(10)));
        assert!(!idle.should_stop(0, at(39)));
        assert!(idle.should_stop(0, at(40)));
    }

    #[test]
    fn idle_stop_restarts_when_a_client_returns() {
        let start = Instant::now();
        let at = |secs: u64| start + Duration::from_secs(secs);
        let mut idle = IdleStop::new(Duration::from_secs(30));

        assert!(!idle.should_stop(0, at(0)));
        assert!(!idle.should_stop(0, at(29)));
        // A client comes back before the delay ran out, then leaves again
        assert!(!idle.should_stop(1, at(29)));
        assert!(!idle.should_stop(0, at(35)));
        assert!(!idle.should_stop(0, at(64)));
        assert!(idle.should_stop(0, at(65)));
    }

    #[test]
    fn zero_idle_stop_stops_at_once() {
        let now = Instant::now();
        let mut idle = IdleStop::new(Duration::ZERO);
        assert!(!idle.should_stop(1, now));
        assert!(idle.should_stop(0, now));
    }

    #[test]
    fn stall_needs_clients_and_the_full_timeout() {
        let start = Instant::now();
        let at = |secs: u64| start + Duration::from_secs(secs);
        let mut stall = StallWatch::new(Duration::from_secs(10), 0, at(0));

        assert!(!stall.is_stalled(1, at(9)));
        assert!(stall.is_stalled(1, at(10)));
        assert!(!stall.is_stalled(0, at(60)), "nobody is waiting");
        // A frame or a new connection starts the count again
        stall.reset(at(60));
        assert!(!stall.is_stalled(1, at(69)));
        assert!(stall.is_stalled(1, at(70)));
    }

    #[test]
    fn stall_timeout_backs_off_while_restarts_do_not_help() {
        let now = Instant::now();
        for (restarts, secs) in [(0, 10), (1, 20), (2, 40), (3, 80), (50, 80)] {
            let stall = StallWatch::new(Duration::from_secs(10), restarts, now);
            assert!(!stall.is_stalled(1, now + Duration::from_secs(secs - 1)));
            assert!(stall.is_stalled(1, now + Duration::from_secs(secs)));
        }
    }

    #[test]
    fn zero_stall_timeout_turns_the_check_off() {
        let now = Instant::now();
        let stall = StallWatch::new(Duration::ZERO, 0, now);
        assert!(!stall.is_stalled(1, now + Duration::from_secs(86400)));
    }

    #[test]
    fn settings_from_config() {
        let config = StreamHubConfig {
            enabled: true,
            gop_max_frames: 10,
            gop_max_bytes: 2048,
            idle_stop: 1.5,
            stall_timeout: 2.5,
        };
        let settings = HubSettings::from(&config);
        assert_eq!(settings.gop_max_frames, 10);
        assert_eq!(settings.gop_max_bytes, 2048);
        assert_eq!(settings.idle_stop, Duration::from_millis(1500));
        assert_eq!(settings.stall_timeout, Duration::from_millis(2500));
        assert_eq!(
            HubSettings::default().idle_stop,
            Duration::from_secs(30),
            "defaults match the previous constants"
        );
    }
}
