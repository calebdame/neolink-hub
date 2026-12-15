use crate::mqtt::Discoveries;
#[cfg(feature = "gstreamer")]
use neolink_core::bc_protocol::StreamKind;
use neolink_core::bc_protocol::{DiscoveryMethods, PrintFormat};
use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::clone::Clone;
use std::collections::HashSet;
use validator::Validate;
use validator::ValidationError;

static RE_TLS_CLIENT_AUTH: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^(none|request|require)$").unwrap());
static RE_PAUSE_MODE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^(black|still|test|none)$").unwrap());
static RE_MAXENC_SRC: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^([nN]one|[Aa][Ee][Ss]|[Bb][Cc][Ee][Nn][Cc][Rr][Yy][Pp][Tt])$").unwrap()
});

#[derive(Debug, Deserialize, Serialize, Validate, Clone, PartialEq)]
pub(crate) struct Config {
    #[validate(nested)]
    pub(crate) cameras: Vec<CameraConfig>,

    #[serde(rename = "bind", default = "default_bind_addr")]
    pub(crate) bind_addr: String,

    #[validate(range(min = 0, max = 65535, message = "Invalid port", code = "bind_port"))]
    #[serde(default = "default_bind_port")]
    pub(crate) bind_port: u16,

    #[serde(default = "default_tokio_console")]
    pub(crate) tokio_console: bool,

    #[serde(default = "default_certificate")]
    pub(crate) certificate: Option<String>,

    #[serde(default = "Default::default")]
    pub(crate) mqtt: Option<MqttServerConfig>,

    #[validate(regex(
        path = *RE_TLS_CLIENT_AUTH,
        message = "Incorrect tls auth",
        code = "tls_client_auth"
    ))]
    #[serde(default = "default_tls_client_auth")]
    pub(crate) tls_client_auth: String,

    #[validate(nested)]
    #[serde(default)]
    pub(crate) users: Vec<UserConfig>,

    /// Defaults for the RTSP stream hub of every camera
    #[validate(nested)]
    #[serde(default)]
    pub(crate) stream_hub: StreamHubConfig,
}

impl Config {
    /// Parse the text of a config file. Common mistakes get a clearer
    /// message in front of the parser's own error.
    pub(crate) fn from_toml(text: &str) -> anyhow::Result<Config> {
        toml::from_str::<Config>(text).map_err(|e| {
            let hint = toml::from_str::<toml::Table>(text)
                .ok()
                .and_then(|table| config_hint(&table));
            match hint {
                Some(hint) => anyhow::Error::new(e).context(hint),
                None => anyhow::Error::new(e),
            }
        })
    }

    /// Apply settings given in the environment, which take precedence over
    /// the file: `NEO_LINK_PORT` sets `bind_port`.
    pub(crate) fn apply_env(&mut self) -> anyhow::Result<()> {
        if let Some(port) = port_override(std::env::var("NEO_LINK_PORT").ok().as_deref())? {
            self.bind_port = port;
        }
        Ok(())
    }
}

/// Explain config mistakes that produce confusing parser errors
fn config_hint(table: &toml::Table) -> Option<String> {
    match table.get("bind") {
        Some(toml::Value::Table(_)) => {
            return Some(
                "`bind` must be a top-level string, not a [bind] table: write \
                 `bind = \"0.0.0.0\"` and `bind_port = 8554` at the top of the file, \
                 before the first [[cameras]]"
                    .to_string(),
            )
        }
        Some(v) if !v.is_str() => {
            return Some("`bind` must be a string, e.g. `bind = \"0.0.0.0\"`".to_string())
        }
        _ => {}
    }
    match table.get("bind_port") {
        Some(v) if !v.is_integer() => {
            Some("`bind_port` must be a number, e.g. `bind_port = 8554`".to_string())
        }
        _ => None,
    }
}

/// The port given in `NEO_LINK_PORT`, if any
fn port_override(value: Option<&str>) -> anyhow::Result<Option<u16>> {
    match value.map(str::trim) {
        None | Some("") => Ok(None),
        Some(v) => v.parse().map(Some).map_err(|_| {
            anyhow::anyhow!("NEO_LINK_PORT must be a port number (1-65535), got {v:?}")
        }),
    }
}

#[derive(Debug, Deserialize, Serialize, Clone, Validate, PartialEq, Eq)]
#[validate(schema(function = "validate_mqtt_server", skip_on_field_errors = true))]
pub(crate) struct MqttServerConfig {
    #[serde(alias = "server")]
    pub(crate) broker_addr: String,

    pub(crate) port: u16,

    #[serde(default, skip_serializing)]
    pub(crate) credentials: Option<(String, String)>,

    #[serde(default, skip_serializing)]
    pub(crate) ca: Option<std::path::PathBuf>,

    #[serde(default, skip_serializing)]
    pub(crate) client_auth: Option<(std::path::PathBuf, std::path::PathBuf)>,

    /// Publish the current config (retained) to `neolink/config`
    #[serde(default = "default_true")]
    pub(crate) publish_config: bool,

    /// Apply configs received on `neolink/config`
    #[serde(default = "default_true")]
    pub(crate) accept_config: bool,
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, Eq, PartialEq)]
pub(crate) enum StreamConfig {
    #[serde(alias = "none")]
    None,
    #[serde(alias = "all")]
    All,
    #[serde(alias = "both")]
    Both,
    #[serde(
        alias = "main",
        alias = "mainStream",
        alias = "mainstream",
        alias = "MainStream"
    )]
    Main,
    #[serde(
        alias = "sub",
        alias = "subStream",
        alias = "substream",
        alias = "SubStream"
    )]
    Sub,
    #[serde(
        alias = "extern",
        alias = "externStream",
        alias = "externstream",
        alias = "ExternStream"
    )]
    Extern,
}

impl StreamConfig {
    #[cfg(feature = "gstreamer")]
    pub(crate) fn as_stream_kinds(&self) -> Vec<StreamKind> {
        match self {
            StreamConfig::All => {
                vec![StreamKind::Main, StreamKind::Extern, StreamKind::Sub]
            }
            StreamConfig::Both => {
                vec![StreamKind::Main, StreamKind::Sub]
            }
            StreamConfig::Main => {
                vec![StreamKind::Main]
            }
            StreamConfig::Sub => {
                vec![StreamKind::Sub]
            }
            StreamConfig::Extern => {
                vec![StreamKind::Extern]
            }
            StreamConfig::None => {
                vec![]
            }
        }
    }
}

#[derive(Debug, Deserialize, Serialize, Validate, Clone, PartialEq)]
#[validate(schema(function = "validate_camera_config"))]
pub(crate) struct CameraConfig {
    pub(crate) name: String,

    #[serde(rename = "address")]
    pub(crate) camera_addr: Option<String>,

    #[serde(rename = "uid")]
    pub(crate) camera_uid: Option<String>,

    pub(crate) username: String,

    #[serde(alias = "pass", skip_serializing, default)]
    pub(crate) password: Option<String>,

    #[serde(default = "default_stream")]
    pub(crate) stream: StreamConfig,

    pub(crate) permitted_users: Option<Vec<String>>,

    #[validate(range(min = 0, max = 31, message = "Invalid channel", code = "channel_id"))]
    #[serde(default = "default_channel_id", alias = "channel")]
    pub(crate) channel_id: u8,

    #[validate(nested)]
    #[serde(default = "default_mqtt")]
    pub(crate) mqtt: MqttConfig,

    #[validate(nested)]
    #[serde(default = "default_pause")]
    pub(crate) pause: PauseConfig,

    #[serde(default = "default_discovery")]
    pub(crate) discovery: DiscoveryMethods,

    #[serde(default = "default_maxenc")]
    #[validate(regex(
        path = *RE_MAXENC_SRC,
        message = "Invalid maximum encryption method",
        code = "max_encryption"
    ))]
    pub(crate) max_encryption: String,

    #[serde(default = "default_strict")]
    /// If strict then the media stream will error in the event that the media packets are not as expected
    pub(crate) strict: bool,

    #[serde(default = "default_print", alias = "print")]
    pub(crate) print_format: PrintFormat,

    #[serde(default = "default_update_time", alias = "time")]
    pub(crate) update_time: bool,

    #[validate(range(
        max = 30000,
        message = "Invalid wake delay (it's in ms)",
        code = "wake_delay"
    ))]
    /// Delay in ms applied twice after login (before and after the camera time check),
    /// because some calls error while a battery camera is still waking up.
    /// Always-on cameras (wired/PoE or mains powered) can set this to 0.
    #[serde(default = "default_2000", alias = "wake_delay_ms")]
    pub(crate) wake_delay: u64,

    #[validate(range(
        min = 1,
        max = 15000,
        message = "Invalid buffer duration (it's in ms)",
        code = "buffer_duration"
    ))]
    /// Buffer duration in ms
    #[serde(
        default = "default_buffer_duration",
        alias = "duration",
        alias = "buffer"
    )]
    pub(crate) buffer_duration: u64,

    #[serde(default = "default_true", alias = "enable")]
    pub(crate) enabled: bool,

    #[serde(default = "default_false", alias = "verbose")]
    pub(crate) debug: bool,

    #[serde(default = "default_true", alias = "splash")]
    pub(crate) use_splash: bool,

    #[serde(default = "default_splash", alias = "pattern")]
    pub(crate) splash_pattern: SplashPattern,

    #[serde(
        default = "default_max_discovery_retries",
        alias = "retries",
        alias = "max_retries"
    )]
    pub(crate) max_discovery_retries: usize,

    #[serde(default = "default_true", alias = "push", alias = "push_noti")]
    pub(crate) push_notifications: bool,

    #[serde(default = "default_false", alias = "idle", alias = "idle_disc")]
    pub(crate) idle_disconnect: bool,

    /// Serve the camera's audio over RTSP. When false the RTSP streams are
    /// video only.
    #[serde(default = "default_true", alias = "enable_audio")]
    pub(crate) audio: bool,

    /// Per camera overrides of the global `[stream_hub]` settings
    #[validate(nested)]
    #[serde(default)]
    pub(crate) stream_hub: StreamHubOverride,
}

/// Settings of the RTSP stream hub, which shares one camera stream per stream
/// kind between all RTSP clients and caches the current GOP for fast start.
#[derive(Debug, Deserialize, Serialize, Validate, Clone, PartialEq)]
pub(crate) struct StreamHubConfig {
    /// Share one camera stream between all clients. When false every client
    /// starts its own camera stream (the behaviour before the hub existed).
    #[serde(default = "default_true")]
    pub(crate) enabled: bool,

    /// Maximum number of frames kept in the GOP cache (0 disables the cache)
    #[validate(range(
        max = 100000,
        message = "Invalid gop_max_frames",
        code = "gop_max_frames"
    ))]
    #[serde(default = "default_gop_max_frames")]
    pub(crate) gop_max_frames: usize,

    /// Maximum payload bytes kept in the GOP cache (0 disables the cache)
    #[validate(range(
        max = 1073741824,
        message = "Invalid gop_max_bytes",
        code = "gop_max_bytes"
    ))]
    #[serde(default = "default_gop_max_bytes")]
    pub(crate) gop_max_bytes: usize,

    /// Seconds to keep the camera stream running after the last client left
    #[validate(range(
        min = 0.0,
        max = 86400.0,
        message = "Invalid idle_stop",
        code = "idle_stop"
    ))]
    #[serde(default = "default_idle_stop")]
    pub(crate) idle_stop: f64,

    /// Restart the camera stream when a connected camera sends no frames to
    /// waiting clients for this many seconds (0 disables the check)
    #[validate(range(
        min = 0.0,
        max = 86400.0,
        message = "Invalid stall_timeout",
        code = "stall_timeout"
    ))]
    #[serde(default = "default_stall_timeout")]
    pub(crate) stall_timeout: f64,
}

impl Default for StreamHubConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            gop_max_frames: default_gop_max_frames(),
            gop_max_bytes: default_gop_max_bytes(),
            idle_stop: default_idle_stop(),
            stall_timeout: default_stall_timeout(),
        }
    }
}

fn default_gop_max_frames() -> usize {
    600
}

fn default_gop_max_bytes() -> usize {
    16 * 1024 * 1024
}

fn default_idle_stop() -> f64 {
    30.0
}

fn default_stall_timeout() -> f64 {
    10.0
}

/// Per camera `[cameras.stream_hub]` table. Unset values fall back to the
/// global `[stream_hub]` table.
#[derive(Debug, Default, Deserialize, Serialize, Validate, Clone, PartialEq)]
pub(crate) struct StreamHubOverride {
    pub(crate) enabled: Option<bool>,

    #[validate(range(
        max = 100000,
        message = "Invalid gop_max_frames",
        code = "gop_max_frames"
    ))]
    pub(crate) gop_max_frames: Option<usize>,

    #[validate(range(
        max = 1073741824,
        message = "Invalid gop_max_bytes",
        code = "gop_max_bytes"
    ))]
    pub(crate) gop_max_bytes: Option<usize>,

    #[validate(range(
        min = 0.0,
        max = 86400.0,
        message = "Invalid idle_stop",
        code = "idle_stop"
    ))]
    pub(crate) idle_stop: Option<f64>,

    #[validate(range(
        min = 0.0,
        max = 86400.0,
        message = "Invalid stall_timeout",
        code = "stall_timeout"
    ))]
    pub(crate) stall_timeout: Option<f64>,
}

impl StreamHubOverride {
    /// The settings for this camera: its own values, else the global ones
    pub(crate) fn resolve(&self, global: &StreamHubConfig) -> StreamHubConfig {
        StreamHubConfig {
            enabled: self.enabled.unwrap_or(global.enabled),
            gop_max_frames: self.gop_max_frames.unwrap_or(global.gop_max_frames),
            gop_max_bytes: self.gop_max_bytes.unwrap_or(global.gop_max_bytes),
            idle_stop: self.idle_stop.unwrap_or(global.idle_stop),
            stall_timeout: self.stall_timeout.unwrap_or(global.stall_timeout),
        }
    }
}

#[derive(Debug, Deserialize, Serialize, Validate, Clone, PartialEq, Eq, Hash)]
pub(crate) struct UserConfig {
    #[validate(custom(function = "validate_username"))]
    #[serde(alias = "username")]
    pub(crate) name: String,

    #[serde(alias = "password", skip_serializing, default)]
    pub(crate) pass: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, Clone, Validate, PartialEq, Eq)]
pub(crate) struct MqttConfig {
    #[serde(default = "default_true")]
    pub(crate) enable_motion: bool,
    #[serde(default = "default_true")]
    pub(crate) enable_light: bool,
    #[serde(default = "default_true")]
    pub(crate) enable_battery: bool,
    /// Update time in ms
    #[serde(default = "default_2000")]
    #[validate(range(
        min = 500,
        message = "Update ms should be > 500",
        code = "battery_update"
    ))]
    pub(crate) battery_update: u64,
    #[serde(default = "default_true")]
    pub(crate) enable_preview: bool,
    /// Update time in ms
    #[validate(range(
        min = 500,
        message = "Update ms should be > 500",
        code = "preview_update"
    ))]
    #[serde(default = "default_2000")]
    pub(crate) preview_update: u64,

    /// Enable the flood light tasks status
    /// Will not do anything if no floodlight
    /// is detected
    #[serde(default = "default_true")]
    pub(crate) enable_floodlight: bool,
    /// Update time in ms
    #[validate(range(
        min = 500,
        message = "Update ms should be > 500",
        code = "floodlight_update"
    ))]
    #[serde(default = "default_2000")]
    pub(crate) floodlight_update: u64,

    #[serde(default)]
    pub(crate) discovery: Option<MqttDiscoveryConfig>,
}

#[derive(Debug, Deserialize, Serialize, Clone, Validate, PartialEq, Eq)]
pub(crate) struct MqttDiscoveryConfig {
    pub(crate) topic: String,

    pub(crate) features: HashSet<Discoveries>,
}

fn validate_mqtt_server(config: &MqttServerConfig) -> Result<(), ValidationError> {
    if config.ca.is_some() && config.client_auth.is_some() {
        Err(ValidationError::new(
            "Cannot have both ca and client_auth set",
        ))
    } else {
        Ok(())
    }
}

const fn default_true() -> bool {
    true
}

const fn default_false() -> bool {
    false
}

fn default_mqtt() -> MqttConfig {
    MqttConfig {
        enable_motion: true,
        enable_light: true,
        enable_battery: true,
        battery_update: 2000,
        enable_preview: true,
        preview_update: 2000,
        enable_floodlight: true,
        floodlight_update: 2000,
        discovery: Default::default(),
    }
}

fn default_print() -> PrintFormat {
    PrintFormat::None
}

fn default_discovery() -> DiscoveryMethods {
    DiscoveryMethods::Relay
}

fn default_maxenc() -> String {
    "Aes".to_string()
}

#[derive(Debug, Deserialize, Serialize, Validate, Clone, PartialEq)]
pub(crate) struct PauseConfig {
    #[serde(default = "default_on_motion")]
    pub(crate) on_motion: bool,

    #[serde(default = "default_on_disconnect", alias = "on_client")]
    pub(crate) on_disconnect: bool,

    #[serde(default = "default_motion_timeout", alias = "timeout")]
    pub(crate) motion_timeout: f64,

    #[serde(default = "default_pause_mode")]
    #[validate(regex(
        path = *RE_PAUSE_MODE,
        message = "Incorrect pause mode",
        code = "mode"
    ))]
    pub(crate) mode: String,
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, Eq, PartialEq)]
pub(crate) enum SplashPattern {
    #[serde(alias = "smpte")]
    Smpte,
    #[serde(alias = "snow")]
    Snow,
    #[serde(alias = "black")]
    Black,
    #[serde(alias = "white")]
    White,
    #[serde(alias = "red")]
    Red,
    #[serde(alias = "green")]
    Green,
    #[serde(alias = "blue")]
    Blue,
    #[serde(alias = "checkers-1")]
    Checkers1,
    #[serde(alias = "checkers-2")]
    Checkers2,
    #[serde(alias = "checkers-4")]
    Checkers4,
    #[serde(alias = "checkers-8")]
    Checkers8,
    #[serde(alias = "circular")]
    Circular,
    #[serde(alias = "blink")]
    Blink,
    #[serde(alias = "smpte75")]
    Smpte75,
    #[serde(alias = "zone-plate")]
    ZonePlate,
    #[serde(alias = "gamut")]
    Gamut,
    #[serde(alias = "chroma-zone-plate")]
    ChromaZonePlate,
    #[serde(alias = "solid-color")]
    SolidColor,
    #[serde(alias = "ball")]
    Ball,
    #[serde(alias = "smpte100")]
    Smpte100,
    #[serde(alias = "bar")]
    Bar,
    #[serde(alias = "pinwheel")]
    Pinwheel,
    #[serde(alias = "spokes")]
    Spokes,
    #[serde(alias = "gradient")]
    Gradient,
    #[serde(alias = "colors")]
    Colors,
    #[serde(alias = "smpte-rp-219")]
    SmpteRp219,
}

impl std::fmt::Display for SplashPattern {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let s = match self {
            SplashPattern::Smpte => "smpte",
            SplashPattern::Snow => "snow",
            SplashPattern::Black => "black",
            SplashPattern::White => "white",
            SplashPattern::Red => "red",
            SplashPattern::Green => "green",
            SplashPattern::Blue => "blue",
            SplashPattern::Checkers1 => "checkers-1",
            SplashPattern::Checkers2 => "checkers-2",
            SplashPattern::Checkers4 => "checkers-4",
            SplashPattern::Checkers8 => "checkers-8",
            SplashPattern::Circular => "circular",
            SplashPattern::Blink => "blink",
            SplashPattern::Smpte75 => "smpte75",
            SplashPattern::ZonePlate => "zone-plate",
            SplashPattern::Gamut => "gamut",
            SplashPattern::ChromaZonePlate => "chroma-zone-plate",
            SplashPattern::SolidColor => "solid-color",
            SplashPattern::Ball => "ball",
            SplashPattern::Smpte100 => "smpte100",
            SplashPattern::Bar => "bar",
            SplashPattern::Pinwheel => "pinwheel",
            SplashPattern::Spokes => "spokes",
            SplashPattern::Gradient => "gradient",
            SplashPattern::Colors => "colors",
            SplashPattern::SmpteRp219 => "smpte-rp-219",
        }
        .to_string();
        write!(f, "{}", s)
    }
}

fn default_bind_addr() -> String {
    "0.0.0.0".to_string()
}

fn default_bind_port() -> u16 {
    8554
}

fn default_stream() -> StreamConfig {
    StreamConfig::All
}

fn default_certificate() -> Option<String> {
    None
}

fn default_tls_client_auth() -> String {
    "none".to_string()
}

fn default_tokio_console() -> bool {
    false
}

fn default_channel_id() -> u8 {
    0
}

fn default_update_time() -> bool {
    false
}

fn default_motion_timeout() -> f64 {
    1.
}

fn default_on_disconnect() -> bool {
    false
}

fn default_on_motion() -> bool {
    false
}

fn default_pause_mode() -> String {
    "none".to_string()
}

fn default_strict() -> bool {
    false
}

fn default_pause() -> PauseConfig {
    PauseConfig {
        on_motion: default_on_motion(),
        on_disconnect: default_on_disconnect(),
        motion_timeout: default_motion_timeout(),
        mode: default_pause_mode(),
    }
}

fn default_buffer_duration() -> u64 {
    3000
}

fn default_max_discovery_retries() -> usize {
    10
}

fn default_2000() -> u64 {
    2000
}

fn default_splash() -> SplashPattern {
    SplashPattern::Snow
}

pub(crate) static RESERVED_NAMES: &[&str] = &["anyone", "anonymous"];
fn validate_username(name: &str) -> Result<(), ValidationError> {
    if name.trim().is_empty() {
        return Err(ValidationError::new("username cannot be empty"));
    }
    if RESERVED_NAMES.contains(&name) {
        return Err(ValidationError::new("This is a reserved username"));
    }
    Ok(())
}

fn validate_camera_config(camera_config: &CameraConfig) -> Result<(), ValidationError> {
    match (&camera_config.camera_addr, &camera_config.camera_uid) {
        (None, None) => Err(ValidationError::new(
            "Either camera address or uid must be given",
        )),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAMERA: &str = r#"
[[cameras]]
name = "cam"
username = "admin"
address = "192.168.1.10"
"#;

    #[test]
    fn stream_hub_defaults() {
        let config: Config = toml::from_str(CAMERA).unwrap();
        assert_eq!(config.stream_hub, StreamHubConfig::default());
        let resolved = config.cameras[0].stream_hub.resolve(&config.stream_hub);
        assert!(resolved.enabled);
        assert_eq!(resolved.gop_max_frames, 600);
        assert_eq!(resolved.gop_max_bytes, 16 * 1024 * 1024);
        assert_eq!(resolved.idle_stop, 30.0);
        assert_eq!(resolved.stall_timeout, 10.0);
    }

    #[test]
    fn stream_hub_camera_overrides_global() {
        let toml = format!(
            r#"
[stream_hub]
gop_max_frames = 300
idle_stop = 10
{CAMERA}
[cameras.stream_hub]
enabled = false
idle_stop = 0.5
stall_timeout = 0
"#
        );
        let config: Config = toml::from_str(&toml).unwrap();
        config.validate().unwrap();
        let resolved = config.cameras[0].stream_hub.resolve(&config.stream_hub);
        assert!(!resolved.enabled);
        assert_eq!(resolved.gop_max_frames, 300);
        assert_eq!(resolved.gop_max_bytes, 16 * 1024 * 1024);
        assert_eq!(resolved.idle_stop, 0.5);
        assert_eq!(resolved.stall_timeout, 0.0);
    }

    #[test]
    fn bind_table_gets_a_clear_error() {
        // Upstream issue #410
        let toml = format!("[bind]\naddress = \"0.0.0.0\"\nport = 8554\n{CAMERA}");
        let err = format!("{:#}", Config::from_toml(&toml).unwrap_err());
        assert!(err.contains("`bind` must be a top-level string"), "{err}");
        assert!(err.contains("bind_port"), "{err}");
    }

    #[test]
    fn bind_port_as_string_gets_a_clear_error() {
        let toml = format!("bind_port = \"8554\"\n{CAMERA}");
        let err = format!("{:#}", Config::from_toml(&toml).unwrap_err());
        assert!(err.contains("`bind_port` must be a number"), "{err}");
    }

    #[test]
    fn other_errors_are_unchanged() {
        let err = format!(
            "{:#}",
            Config::from_toml("bind = \"0.0.0.0\"\n").unwrap_err()
        );
        assert!(err.contains("cameras"), "{err}");
        assert!(!err.contains("must be"), "{err}");
        let config = Config::from_toml(&format!("bind = \"0.0.0.0\"\nbind_port = 8600\n{CAMERA}"));
        assert_eq!(config.unwrap().bind_port, 8600);
    }

    #[test]
    fn neo_link_port_overrides_bind_port() {
        assert_eq!(port_override(None).unwrap(), None);
        assert_eq!(port_override(Some("")).unwrap(), None);
        assert_eq!(port_override(Some("8600")).unwrap(), Some(8600));
        assert_eq!(port_override(Some(" 8600 ")).unwrap(), Some(8600));
        assert!(port_override(Some("http")).is_err());
        assert!(port_override(Some("70000")).is_err());
    }

    #[test]
    fn audio_is_on_by_default_and_can_be_turned_off() {
        let config: Config = toml::from_str(CAMERA).unwrap();
        assert!(config.cameras[0].audio);
        let config: Config = toml::from_str(&format!("{CAMERA}audio = false\n")).unwrap();
        assert!(!config.cameras[0].audio);
        let config: Config = toml::from_str(&format!("{CAMERA}enable_audio = false\n")).unwrap();
        assert!(!config.cameras[0].audio);
    }

    #[test]
    fn wake_delay_defaults_to_two_seconds_and_is_limited() {
        let parse =
            |options: &str| -> Config { toml::from_str(&format!("{CAMERA}{options}")).unwrap() };
        assert_eq!(parse("").cameras[0].wake_delay, 2000);
        let config = parse("wake_delay = 0\n");
        config.validate().unwrap();
        assert_eq!(config.cameras[0].wake_delay, 0);
        assert!(parse("wake_delay = 30001\n").validate().is_err());
    }

    #[test]
    fn stream_hub_rejects_negative_idle_stop() {
        let toml = format!("[stream_hub]\nidle_stop = -1.0\n{CAMERA}");
        let config: Config = toml::from_str(&toml).unwrap();
        assert!(config.validate().is_err());
    }

    fn parse_mqtt(options: &str) -> MqttServerConfig {
        let toml = format!(
            r#"
[mqtt]
broker_addr = "127.0.0.1"
port = 1883
{options}

[[cameras]]
name = "cam"
username = "admin"
address = "127.0.0.1:9000"
"#
        );
        let config: Config = toml::from_str(&toml).unwrap();
        config.mqtt.unwrap()
    }

    #[test]
    fn mqtt_config_topic_enabled_by_default() {
        let mqtt = parse_mqtt("");
        assert!(mqtt.publish_config);
        assert!(mqtt.accept_config);
    }

    #[test]
    fn mqtt_config_topic_can_be_disabled() {
        let mqtt = parse_mqtt("publish_config = false\naccept_config = false");
        assert!(!mqtt.publish_config);
        assert!(!mqtt.accept_config);

        let mqtt = parse_mqtt("publish_config = false");
        assert!(!mqtt.publish_config);
        assert!(mqtt.accept_config);

        let mqtt = parse_mqtt("accept_config = false");
        assert!(mqtt.publish_config);
        assert!(!mqtt.accept_config);
    }
}
