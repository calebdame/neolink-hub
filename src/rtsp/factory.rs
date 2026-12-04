use gstreamer::ClockTime;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use anyhow::{anyhow, Context, Result};
use futures::FutureExt;
use gstreamer::{prelude::*, Bin, Caps, Element, ElementFactory, FlowError, GhostPad};
use gstreamer_app::{AppLeakyType, AppSrc, AppSrcCallbacks, AppStreamType};
use gstreamer_rtsp_server::prelude::{RTSPMediaExt, RTSPMediaFactoryExt};
use neolink_core::{
    bc_protocol::StreamKind,
    bcmedia::model::{
        BcMedia, BcMediaIframe, BcMediaInfoV1, BcMediaInfoV2, BcMediaPframe, VideoType,
    },
};
use tokio::{
    sync::mpsc::channel as mpsc,
    task::{JoinHandle, JoinSet},
};

use crate::{common::NeoInstance, config::StreamHubConfig, rtsp::gst::NeoMediaFactory, AnyResult};
use tokio::sync::broadcast;

use super::hub::{HubSettings, StreamHub, Subscription};

/// Key of the per-client teardown flag that is attached to the media bin
/// so that the `unprepared` signal of the RTSPMedia can stop the feeder.
const TEARDOWN_KEY: &str = "neolink-teardown";
/// How long the camera may take to deliver the first frames for a new client
/// before we give up on that client (it will get an error and can retry).
const CLIENT_START_TIMEOUT: Duration = Duration::from_secs(20);
/// If the appsrc keeps rejecting buffers as flushing for this long the media
/// is considered dead (e.g. torn down but never finalised) and the feeder
/// stops, releasing the camera stream.
const FLUSHING_TIMEOUT: Duration = Duration::from_secs(30);
/// Re-read the camera's stream info (bitrate/fps tables) after this long
const STREAM_INFO_MAX_AGE: Duration = Duration::from_secs(600);

#[derive(Clone, Debug)]
pub enum AudioType {
    Aac,
    Adpcm(u32),
}

#[derive(Clone, Debug)]
struct StreamConfig {
    #[allow(dead_code)]
    resolution: [u32; 2],
    bitrate: u32,
    fps: u32,
    bitrate_table: Vec<u32>,
    fps_table: Vec<u32>,
    vid_type: Option<VideoType>,
    aud_type: Option<AudioType>,
}
impl StreamConfig {
    async fn new(instance: &NeoInstance, name: StreamKind) -> AnyResult<Self> {
        let (resolution, bitrate, fps, fps_table, bitrate_table) = instance
            .run_passive_task(|cam| {
                Box::pin(async move {
                    let infos = cam
                        .get_stream_info()
                        .await?
                        .stream_infos
                        .iter()
                        .flat_map(|info| info.encode_tables.clone())
                        .collect::<Vec<_>>();
                    if let Some(encode) =
                        infos.iter().find(|encode| encode.name == name.to_string())
                    {
                        let bitrate_table = encode
                            .bitrate_table
                            .split(',')
                            .filter_map(|c| {
                                let i: Result<u32, _> = c.parse();
                                i.ok()
                            })
                            .collect::<Vec<u32>>();
                        let framerate_table = encode
                            .framerate_table
                            .split(',')
                            .filter_map(|c| {
                                let i: Result<u32, _> = c.parse();
                                i.ok()
                            })
                            .collect::<Vec<u32>>();

                        Ok((
                            [encode.resolution.width, encode.resolution.height],
                            bitrate_table
                                .get(encode.default_bitrate as usize)
                                .copied()
                                .unwrap_or(encode.default_bitrate)
                                * 1024,
                            framerate_table
                                .get(encode.default_framerate as usize)
                                .copied()
                                .unwrap_or(encode.default_framerate),
                            framerate_table.clone(),
                            bitrate_table.clone(),
                        ))
                    } else {
                        Ok(([0, 0], 0, 0, vec![], vec![]))
                    }
                })
            })
            .await?;

        Ok(StreamConfig {
            resolution,
            bitrate,
            fps,
            fps_table,
            bitrate_table,
            vid_type: None,
            aud_type: None,
        })
    }

    fn update_fps(&mut self, fps: u32) {
        let new_fps = self.fps_table.get(fps as usize).copied().unwrap_or(fps);
        self.fps = new_fps;
    }
    #[allow(dead_code)]
    fn update_bitrate(&mut self, bitrate: u32) {
        let new_bitrate = self
            .bitrate_table
            .get(bitrate as usize)
            .copied()
            .unwrap_or(bitrate);
        self.bitrate = new_bitrate;
    }

    fn update_from_media(&mut self, media: &BcMedia) {
        match media {
            BcMedia::InfoV1(BcMediaInfoV1 { fps, .. })
            | BcMedia::InfoV2(BcMediaInfoV2 { fps, .. }) => self.update_fps(*fps as u32),
            BcMedia::Aac(_) => {
                self.aud_type = Some(AudioType::Aac);
            }
            BcMedia::Adpcm(adpcm) => {
                self.aud_type = Some(AudioType::Adpcm(adpcm.block_size()));
            }
            BcMedia::Iframe(BcMediaIframe { video_type, .. })
            | BcMedia::Pframe(BcMediaPframe { video_type, .. }) => {
                self.vid_type = Some(*video_type);
            }
        }
    }
}

pub(super) async fn make_dummy_factory(
    use_splash: bool,
    pattern: String,
) -> AnyResult<NeoMediaFactory> {
    NeoMediaFactory::new_with_callback(move |element| {
        clear_bin(&element)?;
        if !use_splash {
            Ok(None)
        } else {
            build_unknown(&element, &pattern)?;
            Ok(Some(element))
        }
    })
    .await
}

enum ClientMsg {
    NewClient {
        element: Element,
        reply: tokio::sync::oneshot::Sender<Element>,
    },
}

pub(super) async fn make_factory(
    camera: NeoInstance,
    stream: StreamKind,
    hub_config: StreamHubConfig,
) -> AnyResult<(NeoMediaFactory, JoinHandle<AnyResult<()>>)> {
    let (client_tx, mut client_rx) = mpsc(100);
    // Create the task that creates the pipelines
    let thread = tokio::task::spawn(async move {
        let name = camera.config().await?.borrow().name.clone();
        // One camera stream shared by all clients of this stream, with the
        // current GOP cached for fast client start up. When the hub is
        // disabled every client gets its own camera stream instead.
        let shared_hub = if hub_config.enabled {
            let settings = HubSettings::from(&hub_config);
            log::debug!("{name}::{stream}: Shared stream hub enabled: {settings:?}");
            Some(Arc::new(StreamHub::new(settings)))
        } else {
            log::info!("{name}::{stream}: Stream hub disabled, one camera stream per client");
            None
        };
        // Camera streams of the individual clients when the hub is disabled.
        // Dropping the set (when this task ends) stops them.
        let mut client_streams = JoinSet::new();
        // Stream info (bitrate/fps tables) cached between clients
        let mut base_config: Option<(StreamConfig, Instant)> = None;

        let clients = async {
            while let Some(msg) = client_rx.recv().await {
                match msg {
                    ClientMsg::NewClient { element, reply } => {
                        log::debug!("New client for {name}::{stream}");
                        if base_config
                            .as_ref()
                            .map(|(_, t)| t.elapsed() > STREAM_INFO_MAX_AGE)
                            .unwrap_or(true)
                        {
                            match tokio::time::timeout(
                                Duration::from_secs(5),
                                StreamConfig::new(&camera, stream),
                            )
                            .await
                            {
                                Ok(Ok(c)) => base_config = Some((c, Instant::now())),
                                Ok(Err(e)) => {
                                    log::debug!(
                                        "{name}::{stream}: Could not get stream info: {e:?}"
                                    )
                                }
                                Err(_) => {
                                    log::debug!("{name}::{stream}: Timeout getting stream info")
                                }
                            }
                        }
                        let Some((stream_config, _)) = base_config.clone() else {
                            // Dropping reply makes this client fail; it can retry
                            continue;
                        };
                        let subscription = match shared_hub.as_ref() {
                            Some(hub) => hub.subscribe(),
                            None => {
                                // Reap the camera streams of clients that left
                                while client_streams.try_join_next().is_some() {}
                                let hub = Arc::new(StreamHub::new(HubSettings::single_client()));
                                let subscription = hub.subscribe();
                                let camera = camera.clone();
                                let name = name.clone();
                                client_streams.spawn(async move {
                                    hub.run_session(&camera, stream, &name).await;
                                });
                                subscription
                            }
                        };
                        let camera = camera.clone();
                        let name = name.clone();
                        tokio::task::spawn(
                            client_main(
                                camera,
                                stream,
                                name,
                                subscription,
                                stream_config,
                                element,
                                reply,
                            )
                            .map(move |r| {
                                if let Err(e) = r {
                                    log::debug!("Client setup failed: {e:?}");
                                }
                            }),
                        );
                    }
                }
            }
            AnyResult::Ok(())
        };
        let shared = async {
            match shared_hub.as_ref() {
                Some(hub) => hub.run(camera.clone(), stream, name.clone()).await,
                None => futures::future::pending().await,
            }
        };
        tokio::select! {
            v = clients => v,
            v = shared => v,
        }
    });

    // Now setup the factory
    let factory = NeoMediaFactory::new_with_callback(move |element| {
        let (reply, mut new_element) = tokio::sync::oneshot::channel();
        client_tx.blocking_send(ClientMsg::NewClient { element, reply })?;

        // This runs on the RTSP server's main loop thread, so never wait forever
        // here (e.g. when the camera is offline) or every client would hang.
        let deadline = Instant::now() + CLIENT_START_TIMEOUT + Duration::from_secs(5);
        loop {
            match new_element.try_recv() {
                Ok(element) => return Ok(Some(element)),
                Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                    return Err(anyhow!("Pipeline setup failed"))
                }
                Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
                    if Instant::now() > deadline {
                        return Err(anyhow!("Timeout waiting for pipeline setup"));
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
    })
    .await?;

    // When gstreamer unprepares (tears down) a media, flag its feeder thread so
    // that it stops and releases the camera stream.
    factory.connect_media_configure(|_, media| {
        let element = media.element();
        // SAFETY: TEARDOWN_KEY is only ever set to an Arc<AtomicBool>
        let flag = unsafe {
            element
                .data::<Arc<AtomicBool>>(TEARDOWN_KEY)
                .map(|p| p.as_ref().clone())
        };
        if let Some(flag) = flag {
            media.connect_unprepared(move |_| {
                flag.store(true, Ordering::Release);
            });
        }
    });
    Ok((factory, thread))
}

/// Sets up the pipeline of one RTSP client and feeds it from its hub
/// subscription
async fn client_main(
    camera: NeoInstance,
    stream: StreamKind,
    name: String,
    subscription: Subscription,
    mut stream_config: StreamConfig,
    element: Element,
    reply: tokio::sync::oneshot::Sender<Element>,
) -> AnyResult<()> {
    clear_bin(&element)?;
    let config = camera.config().await?.borrow().clone();

    let Subscription { gop, learn, mut rx } = subscription;
    for media in learn.iter().chain(gop.iter()) {
        stream_config.update_from_media(media);
    }
    // Frames of the cached GOP are replayed straight away (video only, see below)
    let replay = gop;
    let mut frame_count = replay.len();
    // Live frames received while still learning the stream type
    let mut buffer = vec![];

    // With audio off there is no need to wait for an audio frame
    let audio_known = |c: &StreamConfig| !config.audio || c.aud_type.is_some();
    if frame_count <= 10 && !(stream_config.vid_type.is_some() && audio_known(&stream_config)) {
        log::trace!("{name}::{stream}: Learning camera stream type");
        let learn = async {
            loop {
                match rx.recv().await {
                    Ok(media) => {
                        stream_config.update_from_media(&media);
                        buffer.push(media);
                        if frame_count > 10
                            || (stream_config.vid_type.is_some() && audio_known(&stream_config))
                        {
                            break;
                        }
                        frame_count += 1;
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        };
        if tokio::time::timeout(CLIENT_START_TIMEOUT, learn)
            .await
            .is_err()
        {
            log::warn!("{name}::{stream}: Camera sent no frames for a new client in time");
            return Err(anyhow!("Timeout waiting for camera frames"));
        }
    }

    log::trace!("{name}::{stream}: Building the pipeline");
    // Build the right video pipeline
    let vid_src = match stream_config.vid_type.as_ref() {
        Some(VideoType::H264) => Some(build_h264(&element, &stream_config)?),
        Some(VideoType::H265) => Some(build_h265(&element, &stream_config)?),
        None => {
            build_unknown(&element, &config.splash_pattern.to_string())?;
            None
        }
    };

    // Build the right audio pipeline (none if audio is off for this camera)
    let aud_type = stream_config.aud_type.as_ref().filter(|_| config.audio);
    let aud_src = match aud_type {
        Some(AudioType::Aac) => Some(build_aac(&element, &stream_config)?),
        Some(AudioType::Adpcm(block_size)) => {
            Some(build_adpcm(&element, *block_size, &stream_config)?)
        }
        None => None,
    };

    for app in vid_src.iter().chain(aud_src.iter()) {
        app.set_callbacks(
            AppSrcCallbacks::builder()
                .seek_data(move |_, _seek_pos| true)
                .build(),
        );
    }

    // Flag set by the RTSPMedia `unprepared` signal (see make_factory) once
    // gstreamer tears this media down.
    let torn_down = Arc::new(AtomicBool::new(false));
    // SAFETY: the value is only ever read back as Arc<AtomicBool>
    unsafe {
        element.set_data(TEARDOWN_KEY, torn_down.clone());
    }

    log::trace!("{name}::{stream}: Sending pipeline to gstreamer");
    // Send the pipeline back to the factory so it can start
    if reply.send(element).is_err() {
        return Err(anyhow!("{name}::{stream}: Client went away during setup"));
    }

    // Run blocking code on a seperate thread
    // This is not an async thread
    let rt = tokio::runtime::Handle::current();
    std::thread::spawn(move || {
        let result = (|| -> AnyResult<&'static str> {
            let mut aud_ts = 0u64;
            let mut vid = VideoClock::default();
            let mut flushing_since: Option<Instant> = None;

            // Replay the cached GOP so the client gets a keyframe at once.
            // These frames are already in the past, so they are stamped 1ms
            // apart (decoded as a quick catch up) rather than at the frame
            // rate, which would leave the client a whole GOP behind live.
            // Their audio is skipped to keep audio and video in step.
            log::trace!("{name}::{stream}: Replaying {} cached frames", replay.len());
            for media in replay {
                if let (
                    Some(vid_src),
                    BcMedia::Iframe(BcMediaIframe {
                        data, microseconds, ..
                    }),
                )
                | (
                    Some(vid_src),
                    BcMedia::Pframe(BcMediaPframe {
                        data, microseconds, ..
                    }),
                ) = (vid_src.as_ref(), media)
                {
                    let ts = vid.replay(microseconds);
                    send_to_appsrc(vid_src, data, Duration::from_micros(ts))?;
                }
            }

            log::trace!("{name}::{stream}: Sending buffered frames");
            for buffered in buffer.drain(..) {
                send_to_sources(
                    buffered,
                    &vid_src,
                    &aud_src,
                    &mut vid,
                    &mut aud_ts,
                    &stream_config,
                )?;
            }

            log::trace!("{name}::{stream}: Sending new frames");
            let mut gate = KeyframeGate::default();
            loop {
                if torn_down.load(Ordering::Acquire) {
                    return Ok("media torn down");
                }
                // Wake up at least once a second so that a torn down media is
                // noticed even while the camera sends nothing (e.g. camera
                // offline), instead of keeping this thread alive forever.
                let data = match rt.block_on(async {
                    tokio::time::timeout(Duration::from_secs(1), rx.recv()).await
                }) {
                    Ok(Ok(data)) => data,
                    Ok(Err(broadcast::error::RecvError::Lagged(n))) => {
                        log::debug!(
                            "{name}::{stream}: Client lagged, skipped {n} frames, \
                             resuming video at the next keyframe"
                        );
                        gate.lagged();
                        continue;
                    }
                    Ok(Err(broadcast::error::RecvError::Closed)) => {
                        return Ok("camera stream ended")
                    }
                    Err(_) => {
                        for app in vid_src.iter().chain(aud_src.iter()) {
                            check_live(app)?;
                        }
                        continue;
                    }
                };
                if !gate.admit(&data) {
                    // Keep the video clock running across the dropped frames
                    if let BcMedia::Pframe(BcMediaPframe { microseconds, .. }) = &data {
                        vid.live(*microseconds, stream_config.fps);
                    }
                    continue;
                }
                let all_pushed = send_to_sources(
                    data,
                    &vid_src,
                    &aud_src,
                    &mut vid,
                    &mut aud_ts,
                    &stream_config,
                )?;
                if all_pushed {
                    if flushing_since.take().is_some() {
                        log::debug!("{name}::{stream}: Source accepting frames again");
                    }
                } else {
                    // Flushing happens briefly while the media is suspended
                    // between DESCRIBE and PLAY. If it lasts, the media is dead
                    // and we must stop.
                    let since = *flushing_since.get_or_insert_with(|| {
                        log::debug!("{name}::{stream}: Source is flushing, dropping frames");
                        Instant::now()
                    });
                    if since.elapsed() > FLUSHING_TIMEOUT {
                        return Err(anyhow!("App source flushing for over {FLUSHING_TIMEOUT:?}"));
                    }
                }
            }
        })();
        match result {
            Ok(reason) => log::debug!("{name}::{stream}: Client pipeline stopped: {reason}"),
            Err(e) => log::debug!("{name}::{stream}: Client pipeline stopped: {e:?}"),
        }
        // rx is dropped here; the hub stops the camera stream once no
        // client is left
    });
    Ok(())
}

fn send_to_sources(
    data: BcMedia,
    vid_src: &Option<AppSrc>,
    aud_src: &Option<AppSrc>,
    vid: &mut VideoClock,
    aud_ts: &mut u64,
    stream_config: &StreamConfig,
) -> AnyResult<bool> {
    let mut all_pushed = true;
    // Update TS
    match data {
        BcMedia::Aac(aac) => {
            let duration = aac.duration().expect("Could not calculate AAC duration");
            if let Some(aud_src) = aud_src.as_ref() {
                log::debug!("Sending AAC: {:?}", Duration::from_micros(*aud_ts));
                all_pushed &= send_to_appsrc(aud_src, aac.data, Duration::from_micros(*aud_ts))?;
            }
            *aud_ts += duration as u64;
        }
        BcMedia::Adpcm(adpcm) => {
            let duration = adpcm
                .duration()
                .expect("Could not calculate ADPCM duration");
            if let Some(aud_src) = aud_src.as_ref() {
                log::trace!("Sending ADPCM: {:?}", Duration::from_micros(*aud_ts));
                all_pushed &= send_to_appsrc(aud_src, adpcm.data, Duration::from_micros(*aud_ts))?;
            }
            *aud_ts += duration as u64;
        }
        BcMedia::Iframe(BcMediaIframe {
            data, microseconds, ..
        })
        | BcMedia::Pframe(BcMediaPframe {
            data, microseconds, ..
        }) => {
            let ts = vid.live(microseconds, stream_config.fps);
            if let Some(vid_src) = vid_src.as_ref() {
                log::trace!("Sending VID: {:?}", Duration::from_micros(ts));
                all_pushed &= send_to_appsrc(vid_src, data, Duration::from_micros(ts))?;
            }
        }
        _ => {}
    }
    Ok(all_pushed)
}

/// After a client lagged behind the broadcast channel and lost frames, its
/// decoder would get P-frames that refer to frames it never saw, which
/// shows as grey or green smears until the next keyframe. The gate drops
/// video from the lag until the next keyframe. Audio passes through.
#[derive(Default, Debug)]
struct KeyframeGate {
    waiting: bool,
}

impl KeyframeGate {
    /// Frames were lost: wait for the next keyframe
    fn lagged(&mut self) {
        self.waiting = true;
    }

    /// Whether this frame should be sent to the client
    fn admit(&mut self, media: &BcMedia) -> bool {
        match media {
            BcMedia::Iframe(_) => {
                self.waiting = false;
                true
            }
            BcMedia::Pframe(_) => !self.waiting,
            _ => true,
        }
    }
}

/// Camera timestamp steps between video frames larger than this, or
/// backwards, are treated as a discontinuity
const MAX_FRAME_GAP_US: u64 = 1_000_000;
/// Spacing of the replayed GOP frames (see client_main)
const REPLAY_STEP_US: u64 = 1_000;

/// The time from the previous video frame to this one, in microseconds.
///
/// Follows the camera's own frame clock, which tracks the actual frame rate
/// when the camera lowers it (e.g. in low light). A discontinuity advances
/// by one frame at the configured fps. The first frame is at zero.
fn video_step(last_cam_us: Option<u32>, cam_us: u32, fps: u32) -> u64 {
    let Some(last_cam_us) = last_cam_us else {
        return 0;
    };
    let cam_delta = cam_us.wrapping_sub(last_cam_us) as u64;
    if cam_delta <= MAX_FRAME_GAP_US {
        cam_delta
    } else {
        const MICROSECONDS: u64 = 1_000_000;
        MICROSECONDS / fps.max(1) as u64
    }
}

/// Presentation timestamps of the video sent to one client, in microseconds.
///
/// Kept in a u64: a u32 of microseconds wraps after 71.6 minutes, which made
/// clients such as Frigate stall or decoders crash every ~72 minutes.
#[derive(Default, Debug)]
struct VideoClock {
    /// Timestamp of the last frame sent
    ts: u64,
    /// Camera clock of the last frame sent
    last_cam_us: Option<u32>,
}

impl VideoClock {
    /// Timestamp for a replayed (cached) frame: replayed frames are already
    /// in the past, so they are spaced 1 ms apart to catch up quickly. The
    /// camera clock is still tracked so the first live frame after the
    /// replay is one real frame interval later.
    fn replay(&mut self, cam_us: u32) -> u64 {
        if self.last_cam_us.is_some() {
            self.ts += REPLAY_STEP_US;
        }
        self.last_cam_us = Some(cam_us);
        self.ts
    }

    /// Timestamp for a live frame, following the camera's frame clock
    fn live(&mut self, cam_us: u32, fps: u32) -> u64 {
        self.ts += video_step(self.last_cam_us, cam_us, fps);
        self.last_cam_us = Some(cam_us);
        self.ts
    }
}

fn send_to_appsrc(appsrc: &AppSrc, data: Vec<u8>, mut ts: Duration) -> AnyResult<bool> {
    check_live(appsrc)?; // Stop if appsrc is dropped

    // In live mode we follow the advice in
    // https://gstreamer.freedesktop.org/documentation/additional/design/element-source.html?gi-language=c#live-sources
    // Only push buffers when in play state and have a clock
    // we also timestamp at the current time
    if appsrc.is_live() {
        if let Some(time) = appsrc
            .current_clock_time()
            .and_then(|t| appsrc.base_time().map(|bt| t - bt))
        {
            if matches!(appsrc.current_state(), gstreamer::State::Playing) {
                ts = Duration::from_micros(time.useconds());
            } else {
                // Not playing
                return Ok(true);
            }
        } else {
            // Clock not up yet
            return Ok(true);
        }
    }
    // Wrap the frame data in a new buffer. A per-size GstBufferPool was used
    // here before, but frame sizes vary on almost every frame so a new pool
    // was created (and never released) for each distinct size. Every
    // GstBufferPool owns a GstPoll (a unix socketpair) plus preallocated
    // buffers, which leaked ~2 fds and some memory per new frame size.
    let buf = {
        let mut gst_buf = gstreamer::Buffer::from_mut_slice(data);
        let gst_buf_mut = gst_buf
            .get_mut()
            .expect("Newly created buffer should be writable");
        let time = ClockTime::from_useconds(ts.as_micros() as u64);
        gst_buf_mut.set_dts(time);
        gst_buf_mut.set_pts(time);
        gst_buf
    };

    // Push buffer into the appsrc. The appsrc is leaky (drops its oldest
    // buffers when full), so a slow or stalled client cannot make it grow.
    match appsrc.push_buffer(buf) {
        Ok(_) => Ok(true),
        // Media is suspended or being torn down; the caller decides when that
        // has lasted too long.
        Err(FlowError::Flushing) => Ok(false),
        Err(e) => Err(anyhow!("Error in streaming: {e:?}")),
    }
}
fn check_live(app: &AppSrc) -> Result<()> {
    app.bus().ok_or(anyhow!("App source is closed"))?;
    app.pads()
        .iter()
        .all(|pad| pad.is_linked())
        .then_some(())
        .ok_or(anyhow!("App source is not linked"))
}

fn clear_bin(bin: &Element) -> Result<()> {
    let bin = bin
        .clone()
        .dynamic_cast::<Bin>()
        .map_err(|_| anyhow!("Media source's element should be a bin"))?;
    // Clear the autogenerated ones
    for element in bin.iterate_elements().into_iter().flatten() {
        bin.remove(&element)?;
    }

    Ok(())
}

fn build_unknown(bin: &Element, pattern: &str) -> Result<()> {
    let bin = bin
        .clone()
        .dynamic_cast::<Bin>()
        .map_err(|_| anyhow!("Media source's element should be a bin"))?;
    log::debug!("Building Unknown Pipeline");
    let source = make_element("videotestsrc", "testvidsrc")?;
    source.set_property_from_str("pattern", pattern);
    source.set_property("num-buffers", 500i32); // Send buffers then EOS
    let queue = make_queue("queue0", 1024 * 1024 * 4)?;

    let overlay = make_element("textoverlay", "overlay")?;
    overlay.set_property("text", "Stream not Ready");
    overlay.set_property_from_str("valignment", "top");
    overlay.set_property_from_str("halignment", "left");
    overlay.set_property("font-desc", "Sans, 16");
    let encoder = make_element("jpegenc", "encoder")?;
    let payload = make_element("rtpjpegpay", "pay0")?;

    bin.add_many([&source, &queue, &overlay, &encoder, &payload])?;
    source.link_filtered(
        &queue,
        &Caps::builder("video/x-raw")
            .field("format", "YUY2")
            .field("width", 896i32)
            .field("height", 512i32)
            .field("framerate", gstreamer::Fraction::new(25, 1))
            .build(),
    )?;
    Element::link_many([&queue, &overlay, &encoder, &payload])?;

    Ok(())
}

struct Linked {
    appsrc: AppSrc,
    output: Element,
}

fn pipe_h264(bin: &Element, stream_config: &StreamConfig) -> Result<Linked> {
    let buffer_size = buffer_size(stream_config.bitrate);
    log::debug!(
        "buffer_size: {buffer_size}, bitrate: {}",
        stream_config.bitrate
    );
    let bin = bin
        .clone()
        .dynamic_cast::<Bin>()
        .map_err(|_| anyhow!("Media source's element should be a bin"))?;
    log::debug!("Building H264 Pipeline");
    let source = make_element("appsrc", "vidsrc")?
        .dynamic_cast::<AppSrc>()
        .map_err(|_| anyhow!("Cannot cast to appsrc."))?;

    source.set_is_live(false);
    source.set_block(false);
    source.set_min_latency(1000 / (stream_config.fps.max(1) as i64));
    source.set_property("emit-signals", false);
    source.set_max_bytes(appsrc_max_bytes(buffer_size));
    source.set_leaky_type(AppLeakyType::Downstream);
    source.set_do_timestamp(false);
    source.set_stream_type(AppStreamType::Stream);

    let source = source
        .dynamic_cast::<Element>()
        .map_err(|_| anyhow!("Cannot cast back"))?;
    let queue = make_queue("source_queue", buffer_size)?;
    let parser = make_element("h264parse", "parser")?;
    // let stamper = make_element("h264timestamper", "stamper")?;

    bin.add_many([&source, &queue, &parser])?;
    Element::link_many([&source, &queue, &parser])?;

    let source = source
        .dynamic_cast::<AppSrc>()
        .map_err(|_| anyhow!("Cannot convert appsrc"))?;
    Ok(Linked {
        appsrc: source,
        output: parser,
    })
}

fn build_h264(bin: &Element, stream_config: &StreamConfig) -> Result<AppSrc> {
    let linked = pipe_h264(bin, stream_config)?;

    let bin = bin
        .clone()
        .dynamic_cast::<Bin>()
        .map_err(|_| anyhow!("Media source's element should be a bin"))?;

    let payload = make_element("rtph264pay", "pay0")?;
    bin.add_many([&payload])?;
    Element::link_many([&linked.output, &payload])?;
    Ok(linked.appsrc)
}

fn pipe_h265(bin: &Element, stream_config: &StreamConfig) -> Result<Linked> {
    let buffer_size = buffer_size(stream_config.bitrate);
    let bin = bin
        .clone()
        .dynamic_cast::<Bin>()
        .map_err(|_| anyhow!("Media source's element should be a bin"))?;
    log::debug!("Building H265 Pipeline");
    let source = make_element("appsrc", "vidsrc")?
        .dynamic_cast::<AppSrc>()
        .map_err(|_| anyhow!("Cannot cast to appsrc."))?;
    source.set_is_live(false);
    source.set_block(false);
    source.set_min_latency(1000 / (stream_config.fps.max(1) as i64));
    source.set_property("emit-signals", false);
    source.set_max_bytes(appsrc_max_bytes(buffer_size));
    source.set_leaky_type(AppLeakyType::Downstream);
    source.set_do_timestamp(false);
    source.set_stream_type(AppStreamType::Stream);

    let source = source
        .dynamic_cast::<Element>()
        .map_err(|_| anyhow!("Cannot cast back"))?;
    let queue = make_queue("source_queue", buffer_size)?;
    let parser = make_element("h265parse", "parser")?;
    // let stamper = make_element("h265timestamper", "stamper")?;

    bin.add_many([&source, &queue, &parser])?;
    Element::link_many([&source, &queue, &parser])?;

    let source = source
        .dynamic_cast::<AppSrc>()
        .map_err(|_| anyhow!("Cannot convert appsrc"))?;
    Ok(Linked {
        appsrc: source,
        output: parser,
    })
}

fn build_h265(bin: &Element, stream_config: &StreamConfig) -> Result<AppSrc> {
    let linked = pipe_h265(bin, stream_config)?;

    let bin = bin
        .clone()
        .dynamic_cast::<Bin>()
        .map_err(|_| anyhow!("Media source's element should be a bin"))?;

    let payload = make_element("rtph265pay", "pay0")?;
    bin.add_many([&payload])?;
    Element::link_many([&linked.output, &payload])?;
    Ok(linked.appsrc)
}

fn pipe_aac(bin: &Element, stream_config: &StreamConfig) -> Result<Linked> {
    // Audio seems to run at about 800kbs
    let buffer_size = 512 * 1416;
    let bin = bin
        .clone()
        .dynamic_cast::<Bin>()
        .map_err(|_| anyhow!("Media source's element should be a bin"))?;
    log::debug!("Building Aac pipeline");
    let source = make_element("appsrc", "audsrc")?
        .dynamic_cast::<AppSrc>()
        .map_err(|_| anyhow!("Cannot cast to appsrc."))?;

    source.set_is_live(false);
    source.set_block(false);
    source.set_min_latency(1000 / (stream_config.fps.max(1) as i64));
    source.set_property("emit-signals", false);
    source.set_max_bytes(appsrc_max_bytes(buffer_size));
    source.set_leaky_type(AppLeakyType::Downstream);
    source.set_do_timestamp(false);
    source.set_stream_type(AppStreamType::Stream);

    let source = source
        .dynamic_cast::<Element>()
        .map_err(|_| anyhow!("Cannot cast back"))?;

    let queue = make_queue("audqueue", buffer_size)?;
    let parser = make_element("aacparse", "audparser")?;
    let decoder = match make_element("faad", "auddecoder_faad") {
        Ok(ele) => Ok(ele),
        Err(_) => make_element("avdec_aac", "auddecoder_avdec_aac"),
    }?;

    // The fallback
    let silence = make_element("audiotestsrc", "audsilence")?;
    silence.set_property_from_str("wave", "silence");
    let fallback_switch = make_element("fallbackswitch", "audfallbackswitch");
    if let Ok(fallback_switch) = fallback_switch.as_ref() {
        fallback_switch.set_property("timeout", 3u64 * 1_000_000_000u64);
        fallback_switch.set_property("immediate-fallback", true);
    }

    let encoder = make_element("audioconvert", "audencoder")?;

    bin.add_many([&source, &queue, &parser, &decoder, &encoder])?;
    if let Ok(fallback_switch) = fallback_switch.as_ref() {
        bin.add_many([&silence, fallback_switch])?;
        Element::link_many([
            &source,
            &queue,
            &parser,
            &decoder,
            fallback_switch,
            &encoder,
        ])?;
        Element::link_many([&silence, fallback_switch])?;
    } else {
        Element::link_many([&source, &queue, &parser, &decoder, &encoder])?;
    }

    let source = source
        .dynamic_cast::<AppSrc>()
        .map_err(|_| anyhow!("Cannot convert appsrc"))?;
    Ok(Linked {
        appsrc: source,
        output: encoder,
    })
}

fn build_aac(bin: &Element, stream_config: &StreamConfig) -> Result<AppSrc> {
    let linked = pipe_aac(bin, stream_config)?;

    let bin = bin
        .clone()
        .dynamic_cast::<Bin>()
        .map_err(|_| anyhow!("Media source's element should be a bin"))?;

    let payload = make_element("rtpL16pay", "pay1")?;
    bin.add_many([&payload])?;
    Element::link_many([&linked.output, &payload])?;
    Ok(linked.appsrc)
}

fn pipe_adpcm(bin: &Element, block_size: u32, stream_config: &StreamConfig) -> Result<Linked> {
    let buffer_size = 512 * 1416;
    let bin = bin
        .clone()
        .dynamic_cast::<Bin>()
        .map_err(|_| anyhow!("Media source's element should be a bin"))?;
    log::debug!("Building Adpcm pipeline");
    // Original command line
    // caps=audio/x-adpcm,layout=dvi,block_align={},channels=1,rate=8000
    // ! queue silent=true max-size-bytes=10485760 min-threshold-bytes=1024
    // ! adpcmdec
    // ! audioconvert
    // ! rtpL16pay name=pay1

    let source = make_element("appsrc", "audsrc")?
        .dynamic_cast::<AppSrc>()
        .map_err(|_| anyhow!("Cannot cast to appsrc."))?;
    source.set_is_live(false);
    source.set_block(false);
    source.set_min_latency(1000 / (stream_config.fps.max(1) as i64));
    source.set_property("emit-signals", false);
    source.set_max_bytes(appsrc_max_bytes(buffer_size));
    source.set_leaky_type(AppLeakyType::Downstream);
    source.set_do_timestamp(false);
    source.set_stream_type(AppStreamType::Stream);

    source.set_caps(Some(
        &Caps::builder("audio/x-adpcm")
            .field("layout", "div")
            .field("block_align", block_size as i32)
            .field("channels", 1i32)
            .field("rate", 8000i32)
            .build(),
    ));

    let source = source
        .dynamic_cast::<Element>()
        .map_err(|_| anyhow!("Cannot cast back"))?;

    let queue = make_queue("audqueue", buffer_size)?;
    let decoder = make_element("decodebin", "auddecoder")?;
    let encoder = make_element("audioconvert", "audencoder")?;
    let encoder_out = encoder.clone();

    bin.add_many([&source, &queue, &decoder, &encoder])?;
    Element::link_many([&source, &queue, &decoder])?;
    decoder.connect_pad_added(move |_element, pad| {
        let sink_pad = encoder
            .static_pad("sink")
            .expect("Encoder is missing its pad");
        pad.link(&sink_pad)
            .expect("Failed to link ADPCM decoder to encoder");
    });

    let source = source
        .dynamic_cast::<AppSrc>()
        .map_err(|_| anyhow!("Cannot convert appsrc"))?;
    Ok(Linked {
        appsrc: source,
        output: encoder_out,
    })
}

fn build_adpcm(bin: &Element, block_size: u32, stream_config: &StreamConfig) -> Result<AppSrc> {
    let linked = pipe_adpcm(bin, block_size, stream_config)?;

    let bin = bin
        .clone()
        .dynamic_cast::<Bin>()
        .map_err(|_| anyhow!("Media source's element should be a bin"))?;

    let payload = make_element("rtpL16pay", "pay1")?;
    bin.add_many([&payload])?;
    Element::link_many([&linked.output, &payload])?;
    Ok(linked.appsrc)
}

#[allow(dead_code)]
fn pipe_silence(bin: &Element, stream_config: &StreamConfig) -> Result<Linked> {
    // Audio seems to run at about 800kbs
    let buffer_size = 512 * 1416;
    let bin = bin
        .clone()
        .dynamic_cast::<Bin>()
        .map_err(|_| anyhow!("Media source's element should be a bin"))?;
    log::debug!("Building Silence pipeline");
    let source = make_element("appsrc", "audsrc")?
        .dynamic_cast::<AppSrc>()
        .map_err(|_| anyhow!("Cannot cast to appsrc."))?;

    source.set_is_live(false);
    source.set_block(false);
    source.set_min_latency(1000 / (stream_config.fps.max(1) as i64));
    source.set_property("emit-signals", false);
    source.set_max_bytes(appsrc_max_bytes(buffer_size));
    source.set_leaky_type(AppLeakyType::Downstream);
    source.set_do_timestamp(false);
    source.set_stream_type(AppStreamType::Stream);

    let source = source
        .dynamic_cast::<Element>()
        .map_err(|_| anyhow!("Cannot cast back"))?;

    let sink_queue = make_queue("audsinkqueue", buffer_size)?;
    let sink = make_element("fakesink", "silence_sink")?;

    let silence = make_element("audiotestsrc", "audsilence")?;
    silence.set_property_from_str("wave", "silence");
    let src_queue = make_queue("audsinkqueue", buffer_size)?;
    let encoder = make_element("audioconvert", "audencoder")?;

    bin.add_many([&source, &sink_queue, &sink, &silence, &src_queue, &encoder])?;

    Element::link_many([&source, &sink_queue, &sink])?;

    Element::link_many([&silence, &src_queue, &encoder])?;

    let source = source
        .dynamic_cast::<AppSrc>()
        .map_err(|_| anyhow!("Cannot convert appsrc"))?;
    Ok(Linked {
        appsrc: source,
        output: encoder,
    })
}

#[allow(dead_code)]
struct AppSrcPair {
    vid: AppSrc,
    aud: Option<AppSrc>,
}

// #[allow(dead_code)]
// /// Experimental build a stream of MPEGTS
// fn build_mpegts(bin: &Element, stream_config: &StreamConfig) -> Result<AppSrcPair> {
//     let buffer_size = buffer_size(stream_config.bitrate);
//     log::debug!(
//         "buffer_size: {buffer_size}, bitrate: {}",
//         stream_config.bitrate
//     );

//     // VID
//     let vid_link = match stream_config.vid_format {
//         VidFormat::H264 => pipe_h264(bin, stream_config)?,
//         VidFormat::H265 => pipe_h265(bin, stream_config)?,
//         VidFormat::None => unreachable!(),
//     };

//     // AUD
//     let aud_link = match stream_config.aud_format {
//         AudFormat::Aac => pipe_aac(bin, stream_config)?,
//         AudFormat::Adpcm(block) => pipe_adpcm(bin, block, stream_config)?,
//         AudFormat::None => pipe_silence(bin, stream_config)?,
//     };

//     let bin = bin
//         .clone()
//         .dynamic_cast::<Bin>()
//         .map_err(|_| anyhow!("Media source's element should be a bin"))?;

//     // MUX
//     let muxer = make_element("mpegtsmux", "mpeg_muxer")?;
//     let rtp = make_element("rtpmp2tpay", "pay0")?;

//     bin.add_many([&muxer, &rtp])?;
//     Element::link_many([&vid_link.output, &muxer, &rtp])?;
//     Element::link_many([&aud_link.output, &muxer])?;

//     Ok(AppSrcPair {
//         vid: vid_link.appsrc,
//         aud: Some(aud_link.appsrc),
//     })
// }

// Convenice funcion to make an element or provide a message
// about what plugin is missing
fn make_element(kind: &str, name: &str) -> AnyResult<Element> {
    ElementFactory::make_with_name(kind, Some(name)).with_context(|| {
        let plugin = match kind {
            "appsrc" => "app (gst-plugins-base)",
            "audioconvert" => "audioconvert (gst-plugins-base)",
            "adpcmdec" => "Required for audio",
            "h264parse" => "videoparsersbad (gst-plugins-bad)",
            "h265parse" => "videoparsersbad (gst-plugins-bad)",
            "rtph264pay" => "rtp (gst-plugins-good)",
            "rtph265pay" => "rtp (gst-plugins-good)",
            "rtpjitterbuffer" => "rtp (gst-plugins-good)",
            "aacparse" => "audioparsers (gst-plugins-good)",
            "rtpL16pay" => "rtp (gst-plugins-good)",
            "x264enc" => "x264 (gst-plugins-ugly)",
            "x265enc" => "x265 (gst-plugins-bad)",
            "avdec_h264" => "libav (gst-libav)",
            "avdec_h265" => "libav (gst-libav)",
            "videotestsrc" => "videotestsrc (gst-plugins-base)",
            "imagefreeze" => "imagefreeze (gst-plugins-good)",
            "audiotestsrc" => "audiotestsrc (gst-plugins-base)",
            "decodebin" => "playback (gst-plugins-good)",
            _ => "Unknown",
        };
        format!(
            "Missing required gstreamer plugin `{}` for `{}` element",
            plugin, kind
        )
    })
}

#[allow(dead_code)]
fn make_dbl_queue(name: &str, buffer_size: u32) -> AnyResult<Element> {
    let queue = make_element("queue", &format!("queue1_{}", name))?;
    queue.set_property("max-size-bytes", buffer_size);
    queue.set_property("max-size-buffers", 0u32);
    queue.set_property("max-size-time", 0u64);
    // queue.set_property(
    //     "max-size-time",
    //     std::convert::TryInto::<u64>::try_into(tokio::time::Duration::from_secs(5).as_nanos())
    //         .unwrap_or(0),
    // );

    let queue2 = make_element("queue2", &format!("queue2_{}", name))?;
    queue2.set_property("max-size-bytes", buffer_size * 2u32 / 3u32);
    queue.set_property("max-size-buffers", 0u32);
    queue.set_property("max-size-time", 0u64);
    queue2.set_property(
        "max-size-time",
        std::convert::TryInto::<u64>::try_into(tokio::time::Duration::from_secs(5).as_nanos())
            .unwrap_or(0),
    );
    queue2.set_property("use-buffering", false);

    let bin = gstreamer::Bin::builder().name(name).build();
    bin.add_many([&queue, &queue2])?;
    Element::link_many([&queue, &queue2])?;

    let pad = queue
        .static_pad("sink")
        .expect("Failed to get a static pad from queue.");
    let ghost_pad = GhostPad::builder_with_target(&pad).unwrap().build();
    ghost_pad.set_active(true)?;
    bin.add_pad(&ghost_pad)?;

    let pad = queue2
        .static_pad("src")
        .expect("Failed to get a static pad from queue2.");
    let ghost_pad = GhostPad::builder_with_target(&pad).unwrap().build();
    ghost_pad.set_active(true)?;
    bin.add_pad(&ghost_pad)?;

    let bin = bin
        .dynamic_cast::<Element>()
        .map_err(|_| anyhow!("Cannot convert bin"))?;
    Ok(bin)
}

fn make_queue(name: &str, buffer_size: u32) -> AnyResult<Element> {
    let queue = make_element("queue", &format!("queue1_{}", name))?;
    queue.set_property("max-size-bytes", buffer_size);
    queue.set_property("max-size-buffers", 0u32);
    queue.set_property("max-size-time", 0u64);
    queue.set_property(
        "max-size-time",
        std::convert::TryInto::<u64>::try_into(tokio::time::Duration::from_secs(5).as_nanos())
            .unwrap_or(0),
    );
    Ok(queue)
}

/// Upper bound for the queued data inside an appsrc (about 4 seconds of
/// stream, at least 1 MiB). Older data is dropped beyond this.
fn appsrc_max_bytes(buffer_size: u32) -> u64 {
    std::cmp::max(buffer_size as u64 * 16, 1024 * 1024)
}

fn buffer_size(bitrate: u32) -> u32 {
    // 0.1 seconds (according to bitrate) or 4kb what ever is larger
    std::cmp::max(bitrate * 2 / 8u32, 4u32 * 1024u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iframe() -> BcMedia {
        BcMedia::Iframe(BcMediaIframe {
            video_type: VideoType::H264,
            microseconds: 0,
            time: None,
            data: vec![0; 32],
        })
    }

    fn pframe() -> BcMedia {
        BcMedia::Pframe(BcMediaPframe {
            video_type: VideoType::H264,
            microseconds: 0,
            data: vec![0; 32],
        })
    }

    fn aac() -> BcMedia {
        BcMedia::Aac(neolink_core::bcmedia::model::BcMediaAac { data: vec![0; 32] })
    }

    #[test]
    fn gate_passes_everything_without_lag() {
        let mut gate = KeyframeGate::default();
        assert!(gate.admit(&pframe()));
        assert!(gate.admit(&iframe()));
        assert!(gate.admit(&pframe()));
        assert!(gate.admit(&aac()));
    }

    #[test]
    fn gate_drops_p_frames_after_lag_until_keyframe() {
        let mut gate = KeyframeGate::default();
        assert!(gate.admit(&iframe()));
        assert!(gate.admit(&pframe()));
        gate.lagged();
        assert!(!gate.admit(&pframe()));
        assert!(gate.admit(&aac()), "audio keeps flowing");
        assert!(!gate.admit(&pframe()));
        assert!(gate.admit(&iframe()));
        assert!(gate.admit(&pframe()));
    }

    #[test]
    fn first_video_frame_is_at_zero() {
        assert_eq!(video_step(None, 123_456, 15), 0);
    }

    #[test]
    fn video_follows_camera_frame_interval() {
        assert_eq!(video_step(Some(1_000_000), 1_140_000, 15), 140_000);
    }

    #[test]
    fn video_continues_across_camera_clock_wrap() {
        assert_eq!(video_step(Some(u32::MAX - 49_999), 50_000, 15), 100_000);
    }

    #[test]
    fn video_backwards_camera_jump_advances_one_frame() {
        assert_eq!(video_step(Some(5_000_000), 1_000_000, 10), 100_000);
    }

    #[test]
    fn video_large_camera_gap_advances_one_frame() {
        assert_eq!(video_step(Some(0), 5_000_000, 10), 100_000);
    }

    #[test]
    fn video_step_guards_against_zero_fps() {
        assert_eq!(video_step(Some(0), 5_000_000, 0), 1_000_000);
    }

    #[test]
    fn video_clock_stays_monotonic_past_u32_microseconds() {
        // 15 fps for 80 minutes: past the 71.6 minute u32 wrap of the old
        // counters, and across a wrap of the camera's own u32 clock
        let mut clock = VideoClock::default();
        let mut cam_us = u32::MAX - 10_000_000;
        let mut last = clock.live(cam_us, 15);
        for _ in 0..(80 * 60 * 15) {
            cam_us = cam_us.wrapping_add(66_667);
            let ts = clock.live(cam_us, 15);
            assert!(ts > last, "timestamp went from {last} to {ts}");
            last = ts;
        }
        assert!(last > u32::MAX as u64);
        assert_eq!(last, 80 * 60 * 15 * 66_667);
    }

    #[test]
    fn replayed_gop_is_spaced_1ms_then_live_continues_at_frame_interval() {
        let mut clock = VideoClock::default();
        let replayed: Vec<u64> = [1_000_000u32, 1_066_667, 1_133_334]
            .iter()
            .map(|&cam_us| clock.replay(cam_us))
            .collect();
        assert_eq!(replayed, [0, 1_000, 2_000]);
        // The first live frame is one camera frame interval after the last
        // replayed frame, not a jump by the whole GOP duration
        assert_eq!(clock.live(1_200_001, 15), 2_000 + 66_667);
    }

    #[test]
    fn live_without_replay_starts_at_zero() {
        let mut clock = VideoClock::default();
        assert_eq!(clock.live(42, 15), 0);
        assert_eq!(clock.live(42 + 100_000, 15), 100_000);
    }
}
