//! Shares one camera stream between all RTSP clients of a camera stream and
//! keeps the current GOP (last keyframe and everything after it) so that a
//! new client can start decoding immediately instead of waiting for a fresh
//! camera stream and the next keyframe.
use std::sync::Mutex;
use std::time::{Duration, Instant};

use neolink_core::{bc_protocol::StreamKind, bcmedia::model::BcMedia};
use tokio::sync::{broadcast, Notify};

use crate::{common::NeoInstance, config::StreamHubConfig, AnyResult};

/// Frames buffered per client in the broadcast channel before it lags.
const BROADCAST_CAPACITY: usize = 512;
/// Cached frames older than this are not replayed (camera stalled/offline).
const STALE_AFTER: Duration = Duration::from_secs(3);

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

pub(super) struct StreamHub {
    tx: broadcast::Sender<BcMedia>,
    state: Mutex<State>,
    wake: Notify,
    settings: HubSettings,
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
    /// stop delay or the camera stream ends. Returns false if the camera
    /// stream could not be started.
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
        let mut idle_since: Option<Instant> = None;
        loop {
            match tokio::time::timeout(Duration::from_secs(1), media_rx.recv()).await {
                Ok(Some(media)) => self.push(media),
                Ok(None) => {
                    log::info!("{name}::{stream}: Camera stream ended");
                    break;
                }
                Err(_) => {}
            }
            if self.tx.receiver_count() == 0 {
                let since = *idle_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= self.settings.idle_stop {
                    log::info!("{name}::{stream}: No clients, stopping camera stream");
                    break;
                }
            } else {
                idle_since = None;
            }
        }
        drop(media_rx);
        self.state.lock().unwrap().clear();
        true
    }
}
