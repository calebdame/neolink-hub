#![warn(unused_crate_dependencies)]
#![warn(missing_docs)]
#![warn(clippy::todo)]
//!
//! # Neolink
//!
//! Neolink is a small program that acts a general contol interface for Reolink IP cameras.
//!
//! It contains sub commands for running an rtsp proxy which can be used on Reolink cameras
//! that do not nativly support RTSP.
//!
//! This program is free software: you can redistribute it and/or modify it under the terms of the
//! GNU General Public License as published by the Free Software Foundation, either version 3 of
//! the License, or (at your option) any later version.
//!
//! This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY;
//! without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See
//! the GNU General Public License for more details.
//!
//! You should have received a copy of the GNU General Public License along with this program. If
//! not, see <https://www.gnu.org/licenses/>.
//!
//! Neolink source code is available online at <https://github.com/QuantumEntangledAndy/neolink>
//!
#[cfg(not(any(target_env = "msvc", target_os = "freebsd")))]
use tikv_jemallocator::Jemalloc;

#[cfg(not(any(target_env = "msvc", target_os = "freebsd")))]
#[global_allocator]
static GLOBAL: Jemalloc = Jemalloc;

use anyhow::{Context, Result};
use clap::Parser;
use env_logger::Env;
use log::*;
use std::fs;
use validator::Validate;

mod battery;
mod cmdline;
mod common;
mod config;
mod healthcheck;
#[cfg(feature = "gstreamer")]
mod image;
mod mqtt;
mod pir;
mod ptz;
mod reboot;
#[cfg(feature = "gstreamer")]
mod rtsp;
mod services;
mod statusled;
#[cfg(feature = "gstreamer")]
mod talk;
mod users;
mod utils;

use cmdline::{Command, Opt};
use common::NeoReactor;
use config::Config;

pub(crate) type AnyResult<T> = Result<T, anyhow::Error>;

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::Builder::from_env(Env::default().default_filter_or("info")).init();

    let opt = Opt::parse();
    // Without a config, as it only reads heartbeats, and quietly, as it runs
    // every few seconds
    if let Some(Command::Healthcheck(opts)) = &opt.cmd {
        return healthcheck::main(opts);
    }

    info!(
        "neolink-hub {} {}",
        env!("NEOLINK_VERSION"),
        env!("NEOLINK_PROFILE")
    );

    let conf_path = opt.config.context("Must supply --config file")?;
    let mut config = Config::from_toml(
        &fs::read_to_string(&conf_path)
            .with_context(|| format!("Failed to read {:?}", conf_path))?,
    )
    .with_context(|| format!("Failed to parse the {:?} config file", conf_path))?;
    config.apply_env()?;

    config
        .validate()
        .with_context(|| format!("Failed to validate the {:?} config file", conf_path))?;

    let neo_reactor = NeoReactor::new(config.clone()).await;

    let timeout = opt.timeout;
    let long_running = match &opt.cmd {
        None | Some(Command::Mqtt(_)) => true,
        #[cfg(feature = "gstreamer")]
        Some(Command::Rtsp(_)) | Some(Command::MqttRtsp(_)) => true,
        _ => false,
    };
    if timeout.is_some() && long_running {
        warn!("--timeout only applies to one-shot commands; ignoring it");
    }
    if long_running {
        healthcheck::start();
        beat_while_alive(neo_reactor.clone());
    }

    match opt.cmd {
        #[cfg(feature = "gstreamer")]
        None => {
            warn!(
                "Deprecated command line option. Please use: `neolink rtsp --config={:?}`",
                conf_path
            );
            rtsp::main(rtsp::Opt {}, neo_reactor.clone()).await?;
        }
        #[cfg(not(feature = "gstreamer"))]
        None => {
            // When gstreamer is disabled the default command is MQTT
            warn!(
                "Deprecated command line option. Please use: `neolink mqtt --config={:?}`",
                conf_path
            );
            mqtt::main(mqtt::Opt {}, neo_reactor.clone()).await?;
        }
        #[cfg(feature = "gstreamer")]
        Some(Command::Rtsp(opts)) => {
            rtsp::main(opts, neo_reactor.clone()).await?;
        }
        Some(Command::StatusLight(opts)) => {
            one_shot(timeout, statusled::main(opts, neo_reactor.clone())).await?;
        }
        Some(Command::Reboot(opts)) => {
            one_shot(timeout, reboot::main(opts, neo_reactor.clone())).await?;
        }
        Some(Command::Pir(opts)) => {
            one_shot(timeout, pir::main(opts, neo_reactor.clone())).await?;
        }
        Some(Command::Ptz(opts)) => {
            one_shot(timeout, ptz::main(opts, neo_reactor.clone())).await?;
        }
        #[cfg(feature = "gstreamer")]
        Some(Command::Talk(opts)) => {
            one_shot(timeout, talk::main(opts, neo_reactor.clone())).await?;
        }
        Some(Command::Mqtt(opts)) => {
            mqtt::main(opts, neo_reactor.clone()).await?;
        }
        #[cfg(feature = "gstreamer")]
        Some(Command::MqttRtsp(opts)) => {
            tokio::select! {
                v = mqtt::main(opts, neo_reactor.clone()) => v,
                v = rtsp::main(rtsp::Opt {}, neo_reactor.clone()) => v,
            }?;
        }
        #[cfg(feature = "gstreamer")]
        Some(Command::Image(opts)) => {
            one_shot(timeout, image::main(opts, neo_reactor.clone())).await?;
        }
        Some(Command::Battery(opts)) => {
            one_shot(timeout, battery::main(opts, neo_reactor.clone())).await?;
        }
        Some(Command::Services(opts)) => {
            one_shot(timeout, services::main(opts, neo_reactor.clone())).await?;
        }
        Some(Command::Users(opts)) => {
            one_shot(timeout, users::main(opts, neo_reactor.clone())).await?;
        }
        // Handled above, before the config is read
        Some(Command::Healthcheck(opts)) => healthcheck::main(&opts)?,
    }

    Ok(())
}

/// Beats for the healthcheck while the reactor answers: neither it nor the
/// async runtime froze
fn beat_while_alive(reactor: NeoReactor) {
    tokio::spawn(async move {
        let heartbeat = healthcheck::Heartbeat::new("neolink", "neolink");
        let mut ticks = tokio::time::interval(std::time::Duration::from_secs(1));
        loop {
            ticks.tick().await;
            let answer =
                tokio::time::timeout(std::time::Duration::from_secs(5), reactor.config()).await;
            if let Ok(Ok(_)) = answer {
                heartbeat.beat();
            }
        }
    });
}

/// Run a one-shot command, giving up after `timeout` seconds if set.
/// Without a timeout an unreachable camera is retried forever.
async fn one_shot(
    timeout: Option<u64>,
    command: impl std::future::Future<Output = Result<()>>,
) -> Result<()> {
    match timeout {
        None => command.await,
        Some(secs) => tokio::time::timeout(std::time::Duration::from_secs(secs), command)
            .await
            .map_err(|_| {
                anyhow::anyhow!("Timed out after {secs} s (camera unreachable or not responding)")
            })?,
    }
}
