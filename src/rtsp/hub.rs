//! Shares one camera stream between all RTSP clients of a camera stream and
//! keeps the current GOP (last keyframe and everything after it) so that a
//! new client can start decoding immediately instead of waiting for a fresh
//! camera stream and the next keyframe.
use std::sync::Mutex;
use std::time::{Duration, Instant};

use neolink_core::{bc_protocol::StreamKind, bcmedia::model::BcMedia};
use tokio::sync::{broadcast, Notify};

use crate::{common::NeoInstance, AnyResult};

/// Frames buffered per client in the broadcast channel before it lags.
const BROADCAST_CAPACITY: usize = 512;
/// Keep the camera stream running this long after the last client left, so
/// a quick reconnect (or a new client) does not have to restart it.
const LINGER: Duration = Duration::from_secs(30);
/// Bounds for the cached GOP. If a camera sends no keyframe for this long
/// the cache is dropped instead of growing.
const MAX_GOP_FRAMES: usize = 600;
const MAX_GOP_BYTES: usize = 16 * 1024 * 1024;
/// Cached frames older than this are not replayed (camera stalled/offline).
const STALE_AFTER: Duration = Duration::from_secs(3);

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
}

pub(super) struct StreamHub {
    tx: broadcast::Sender<BcMedia>,
    state: Mutex<State>,
    wake: Notify,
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
    pub(super) fn new() -> Self {
        let (tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        Self {
            tx,
            state: Default::default(),
            wake: Notify::new(),
        }
    }

    /// Subscribe to the stream. The returned GOP and receiver are taken
    /// atomically so no frame is missed or duplicated between them.
    pub(super) fn subscribe(&self) -> Subscription {
        let state = self.state.lock().unwrap();
        let rx = self.tx.subscribe();
        let fresh = state
            .last_frame
            .map(|t| t.elapsed() < STALE_AFTER)
            .unwrap_or(false);
        let (gop, learn) = if fresh {
            (
                state.gop.clone(),
                state
                    .info
                    .iter()
                    .chain(state.audio.iter())
                    .cloned()
                    .collect(),
            )
        } else {
            (vec![], vec![])
        };
        drop(state);
        self.wake.notify_one();
        Subscription { gop, learn, rx }
    }

    fn push(&self, media: BcMedia) {
        let mut state = self.state.lock().unwrap();
        match &media {
            BcMedia::Iframe(_) => {
                state.gop.clear();
                state.gop_bytes = 0;
                state.gop_bytes += payload_len(&media);
                state.gop.push(media.clone());
            }
            BcMedia::Pframe(_) | BcMedia::Aac(_) | BcMedia::Adpcm(_) => {
                if matches!(media, BcMedia::Aac(_) | BcMedia::Adpcm(_)) {
                    state.audio = Some(media.clone());
                }
                if !state.gop.is_empty() {
                    let len = payload_len(&media);
                    if state.gop.len() >= MAX_GOP_FRAMES || state.gop_bytes + len > MAX_GOP_BYTES {
                        state.gop.clear();
                        state.gop_bytes = 0;
                    } else {
                        state.gop_bytes += len;
                        state.gop.push(media.clone());
                    }
                }
            }
            BcMedia::InfoV1(_) | BcMedia::InfoV2(_) => {
                state.info = Some(media.clone());
            }
        }
        state.last_frame = Some(Instant::now());
        // Sent while holding the lock so that subscribe() is atomic
        let _ = self.tx.send(media);
    }

    /// Runs the shared camera stream while there are subscribers (plus a
    /// short linger time). Never returns unless cancelled.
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
            log::info!("{name}::{stream}: Starting camera stream");
            let mut media_rx = match camera.stream_while_live(stream).await {
                Ok(rx) => rx,
                Err(e) => {
                    log::warn!("{name}::{stream}: Could not start camera stream: {e:?}");
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    continue;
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
                    if since.elapsed() > LINGER {
                        log::info!("{name}::{stream}: No clients, stopping camera stream");
                        break;
                    }
                } else {
                    idle_since = None;
                }
            }
            drop(media_rx);
            self.state.lock().unwrap().clear();
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
}
