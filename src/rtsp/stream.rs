use anyhow::anyhow;
use gstreamer::prelude::*;
use gstreamer_rtsp_server::{prelude::*, RTSPFilterResult};
use std::collections::HashSet;

use crate::{common::NeoInstance, config::StreamHubConfig, AnyResult};
use neolink_core::bc_protocol::StreamKind;

use super::{factory::*, gst::NeoRtspServer};

/// This handles the stream itself by creating the factory and pushing messages into it
pub(crate) async fn stream_main(
    camera: NeoInstance,
    stream: StreamKind,
    rtsp: &NeoRtspServer,
    users: &HashSet<String>,
    paths: &[String],
    hub_config: StreamHubConfig,
) -> AnyResult<()> {
    let name = camera.config().await?.borrow().name.clone();
    // Create the factory and connect the stream
    let mounts = rtsp
        .mount_points()
        .ok_or(anyhow!("RTSP server lacks mount point"))?;
    // Create the factory
    let (factory, thread) = make_factory(camera, stream, hub_config).await?;

    factory.add_permitted_roles(users);

    for path in paths.iter() {
        log::debug!("Path: {}", path);
        mounts.add_factory(path, factory.clone());
    }
    log::info!("{}: Available at {}", name, paths.join(", "));

    // Clients that connected while the stream was still starting got the
    // placeholder (splash) media, which ends after a few seconds but keeps the
    // RTSP session open, so they would never see the real stream. Disconnect
    // them so that they reconnect and get the real stream.
    let closed = close_splash_clients(rtsp, paths);
    if closed > 0 {
        log::info!(
            "{name}: Disconnected {closed} client(s) on the placeholder stream so they reconnect"
        );
    }

    thread.await??;
    Ok(())
}

/// Close every RTSP client that has a session on one of `paths` whose media
/// is the placeholder pipeline (it contains the `testvidsrc` element).
fn close_splash_clients(rtsp: &NeoRtspServer, paths: &[String]) -> usize {
    let mut closed = 0;
    rtsp.client_filter(Some(&mut |_, client| {
        let mut on_splash = false;
        client.session_filter(Some(&mut |_, session| {
            session.filter(Some(&mut |_, session_media| {
                let on_path = paths
                    .iter()
                    .any(|path| session_media.matches(path).is_some());
                let is_splash = session_media
                    .media()
                    .map(|media| media.element())
                    .and_then(|element| element.downcast::<gstreamer::Bin>().ok())
                    .and_then(|bin| bin.by_name("testvidsrc"))
                    .is_some();
                if on_path && is_splash {
                    on_splash = true;
                }
                RTSPFilterResult::Keep
            }));
            RTSPFilterResult::Keep
        }));
        if on_splash {
            closed += 1;
            RTSPFilterResult::Remove
        } else {
            RTSPFilterResult::Keep
        }
    }));
    closed
}
