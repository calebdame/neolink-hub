# neolink-hub

[![CI](https://github.com/calebdame/neolink-hub/actions/workflows/ci.yml/badge.svg)](https://github.com/calebdame/neolink-hub/actions/workflows/ci.yml)
[![Docker](https://github.com/calebdame/neolink-hub/actions/workflows/docker.yml/badge.svg)](https://github.com/calebdame/neolink-hub/pkgs/container/neolink-hub)
[![Image](https://img.shields.io/badge/image-ghcr.io%2Fcalebdame%2Fneolink--hub-blue)](https://github.com/calebdame/neolink-hub/pkgs/container/neolink-hub)

neolink-hub is a proxy between Reolink IP cameras and standard RTSP clients.
It is a fork of [Neolink](#credits) focused on serving each camera to several
RTSP clients at the same time (an NVR, a MediaMTX or go2rtc relay and the
occasional phone viewer) and on running for months without leaking memory or
file descriptors.

Many Reolink cameras (battery cameras, the E1 series, the B800 and anything
else that talks on "port 9000") do not offer RTSP or ONVIF, only the
proprietary "Baichuan" protocol used by the Reolink apps and NVRs. neolink-hub
speaks that protocol to the camera and serves the video as RTSP, so NVR software
such as Frigate, Blue Iris, Shinobi or MediaMTX can record and display it. No
Reolink NVR is needed and the cameras are not modified.

This project is not affiliated with Reolink; the protocol support was reverse
engineered.

## What is different from upstream Neolink

- RTSP clients of the same camera stream share one camera stream instead of
  each starting (and stopping) their own, and a new client starts from a
  cached keyframe within a fraction of a second (see
  [docs/stream-hub.md](docs/stream-hub.md)).
- Fixed resource leaks and stalls that made long-running RTSP servers grow
  until they were killed, and bounded every per-client queue (see
  [docs/rtsp-clients.md](docs/rtsp-clients.md)).
- The Docker image stops promptly on `SIGTERM`.
- Images for amd64 and arm64 are published to
  `ghcr.io/calebdame/neolink-hub`.

See [CHANGELOG.md](CHANGELOG.md) for the full list. Everything else (MQTT,
motion, pause, battery cameras, relay connections, PTZ, ...) behaves as in
upstream Neolink and is documented below.

## Installation

### Docker / Podman (recommended)

Every push to `master` publishes a multi-arch image for `linux/amd64` and
`linux/arm64` (Raspberry Pi 4/5 and other 64-bit ARM boards running a 64-bit
OS) to the GitHub Container Registry, tagged `latest`, `sha-<short commit>`
and the crate version. Docker and Podman pick the right architecture
automatically.

```bash
docker pull ghcr.io/calebdame/neolink-hub:latest

# Add `-e RUST_LOG=debug` for debug logs.
#
# --network host is only needed to find cameras with local broadcasts
# (UID discovery). If you connect by address, or through the Reolink relay,
# bridge networking with `-p 8554:8554` works as well.
docker run --network host \
  --volume=$PWD/neolink.toml:/etc/neolink.toml:ro \
  ghcr.io/calebdame/neolink-hub:latest
```

#### Environment variables

The container reads these environment variables:

- `NEO_LINK_MODE`: the command to run, `rtsp` (default), `mqtt` or
  `mqtt-rtsp`.
- `NEO_LINK_PORT`: the RTSP port. When set it overrides `bind_port` from the
  config file (also outside the container); when unset, `bind_port` is used
  (default 8554).
- `NEOLINK_HEALTH_DIR`: where the [health check](#healthcheck) keeps its
  files, by default in the container's memory.

A Kubernetes example is in [kubernetes/manifest.yaml](kubernetes/manifest.yaml).

For Raspberry Pi and other small devices, see
[docs/small-devices.md](docs/small-devices.md) for measured resource use and
the settings that reduce it (allocator arenas, worker threads, served
streams, GOP cache size).

#### Image contents

The image is based on `debian:bookworm-slim` and contains only the GStreamer
plugins neolink-hub uses (RTSP serving, H.264/H.265, AAC/ADPCM audio, the
splash screen, `image` snapshots and `talk` audio files and microphones), with
their libraries; see [docker/collect-runtime.sh](docker/collect-runtime.sh).
The Docker build checks that every element neolink can create is present.
`gst-inspect-1.0`, `gst-launch-1.0` and `ping` are included. If you need more
GStreamer plugins or tools, extend the image; the package database is intact,
so `apt-get` works as usual:

```dockerfile
FROM ghcr.io/calebdame/neolink-hub:latest
RUN apt-get update && apt-get install -y --no-install-recommends \
      gstreamer1.0-plugins-bad dnsutils && rm -rf /var/lib/apt/lists/*
```

### Home Assistant add-on

The repository is also a Home Assistant add-on repository. In Home Assistant
open **Settings > Add-ons > Add-on store**, choose **Repositories** in the
menu, add `https://github.com/calebdame/neolink-hub` and install **Neolink
Hub**. The add-on runs the same image (aarch64 and amd64), and its options
(cameras, RTSP users, port, log level) are turned into `neolink.toml` at
start. See [ha-addon/neolink-hub/DOCS.md](ha-addon/neolink-hub/DOCS.md).

### Building from source

neolink-hub is a Rust program that links against GStreamer. On Debian or
Ubuntu:

```bash
sudo apt install build-essential pkg-config protobuf-compiler libssl-dev \
  libglib2.0-dev libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
  libgstrtspserver-1.0-dev \
  gstreamer1.0-plugins-base gstreamer1.0-plugins-good \
  gstreamer1.0-plugins-bad gstreamer1.0-libav

# Install Rust from https://rustup.rs if you do not have it, then:
git clone https://github.com/calebdame/neolink-hub.git
cd neolink-hub
cargo build --release
./target/release/neolink --version
```

The runtime only needs the GStreamer libraries and the good and bad plugin
sets; the `-dev` packages are for building. To build the Docker image locally
instead, run `docker build -t neolink-hub .` in the repository root.

Other platforms (Windows, macOS) build the same way once GStreamer
(including its development files) and OpenSSL are installed, but they are not
tested by this fork's CI.

See [docs/unix_setup.md](docs/unix_setup.md) for a step-by-step Linux guide and
[docs/unix_service.md](docs/unix_service.md) for running it as a systemd
service.

## Configuration and usage

### RTSP

neolink-hub reads a TOML config file. A complete, commented example is in
[sample_config.toml](sample_config.toml); a minimal one looks like this:

```toml
bind = "0.0.0.0"

[[cameras]]
name = "Camera01"
username = "admin"
password = "password"
uid = "ABCDEF0123456789"

[[cameras]]
name = "Camera02"
username = "admin"
password = "password"
uid = "BCDEF0123456789A"
address = "192.168.1.10"
```

Start the RTSP server with:

```bash
./neolink rtsp --config=neolink.toml
```

Set `audio = false` in a `[[cameras]]` entry to serve video-only streams for
that camera, e.g. for NVRs that reject its audio codec.

The stream hub that shares camera streams between clients can be tuned or
turned off with a `[stream_hub]` table (globally or per camera); see
[docs/stream-hub.md](docs/stream-hub.md#configuration) and the sample config.

Each camera is then served at `rtsp://<host>:8554/<name>/main` and
`rtsp://<host>:8554/<name>/sub` (plus the older `mainStream`/`subStream`
paths).

### Discovery

To connect to a camera using a UID we need to find the IP address of the camera
with that UID

The IP is discovered with four methods

1. Local discovery: Here we send a broadcast on all visible networks asking
   the local network if there is a camera with this UID. This only works if
   the network supports broadcasts

   If you know the ip address you can put it into the `address` field of the
   config and attempt a direct connection without broadcasts. This requires a
   route from neolink to the camera.

2. Remote discovery: Here we ask the reolink servers what the IP address is.
   This requires that we contact reolink and provide some basic information
   like the UID. Once we have this information we connect directly to the
   local IP address. This requires a route from neolink to the camera and
   for the camera to be able to contact reolink.

3. Map discovery: In this case we register our IP address with reolink and ask
   the camera to connect to us. Once the camera either polls/recieves a connect
   request from the reolink servers the camera will initiate a connection
   to neolink. This requires that our IP and reolink are reachable from
   the camera.

4. Relay: In this case we request that reolink relay our connection. Neolink
   nor the camera need to be able to direcly contact each other. But both
   neolink and the camera need to be able to contact reolink.

This can be controlled with the config

```toml
discovery = "local"
```

In the `[[cameras]]` section of the toml.

Possible values are `local`, `remote`, `map`, `relay` later values implictly
enable prior methods.

#### Cellular

Cellular cameras should select `"cellular"` which only enables `map` and
`relay` since `local` and `remote` will always fail

```toml
discovery = "cellular"
```

See the sample config file for more details.

### MQTT

To use mqtt you will need to adjust your config file as such:

```toml
bind = "0.0.0.0"

[mqtt]
broker_addr = "127.0.0.1" # Address of the mqtt server
port = 1883 # mqtt servers port
credentials = ["username", "password"] # mqtt server login details

[[cameras]]
name = "Camera01"
username = "admin"
password = "password"
uid = "ABCDEF0123456789"
```

Then to start the mqtt+rtsp connection run the following:

```bash
./neolink mqtt-rtsp --config=neolink.toml
```

OR for only mqtt

```bash
./neolink mqtt --config=neolink.toml
```

Neolink will publish these messages:

Messages that are prefixed with `neolink/`

- `/status` Tracks the connection of neolink, `connected` for ready `offline`
  for not ready this is a LastWill message
- `/config` The configuration file used to start neolink, you can publish to
  this to **temporarily** alter the live configuration
- `/config/status` If you publish to `/config` then any errors from your
  publish config will show here, or `Ok(())` if no errors and finished loading

Publishing the config to `/config` and applying configs received on it can be
turned off in the `[mqtt]` section. Both default to `true`; disabling both is
recommended when the broker is shared with other clients.

```toml
[mqtt]
publish_config = false # do not publish the config to `neolink/config`
accept_config = false  # ignore configs published to `neolink/config`
```

Messages that are prefixed with `neolink/{CAMERANAME}`

Control messages:

- `/control/led [on|off]` Turns status LED on/off
- `/control/ir [on|off|auto]` Turn IR lights on/off or automatically via light
  detection
- `/control/reboot` Reboot the camera
- `/control/ptz [up|down|left|right|in|out] (amount)` Control the PTZ
  movements, amount defaults to 32.0
- `/control/ptz/preset [id]` Move the camera to a PTZ preset
- `/control/ptz/assign [id] [name]` Set the current PTZ position to a preset ID
  and name
- `/control/zoom (amount)` Zoom the camera to the specified amount. Example: 1.0
  for normal and 3.5 for 3.5x zoom factor. This only works on cameras that support
  zoom
- `/control/pir [on|off]`
- `/control/floodlight [on|off]` Turns floodlight (if equipped) on/off
- `/control/floodlight_tasks [on|off]` Turns floodlight (if equipped) tasks on/off
  This is the automatic tasks such as on motion and night triggers
- `/control/wakeup (mins)` For cameras that are using `idle_disconnect` this will
  force a wakeup for at least the given minutes
- `/control/siren on` Signal the siren, the message is always "on" as there is no
  "off" signal for the siren

Status Messages:

- `/status disconnected` Sent when the camera goes offline
- `/status/battery` Sent in reply to a `/query/battery` an XML encoded version
  of the battery status
- `/status/battery_level` A simple % value of current battery level, only
  published when `enable_battery` is true in the config
- `/status/pir` Sent in reply to a `/query/pir` an XML encoded version of the
  pir status
- `/status/motion` Contains the motion detection alarm status. `on` for motion
  and `off` for still, only published when `enable_moton` is true in the config
- `/status/ptz/preset` Sent in reply to a `/query/ptz/preset` an XML encoded
  version of the PTZ presets
- `/status/preview` a base64 encoded camera image updated every 2s. Not
  every camera supports the snapshot command needed for this. In such cases
  there will be no `/status/preview` message. Only published when
  `enable_preview` is true in the config
- `/status/floodlight_tasks` The current status of the floodlight tasks
  used updated every 2s by default

Query Messages:

- `/query/battery` Request that the camera reports its battery level
- `/query/pir` Request that the camera reports its pir status
- `/query/ptz/preset` Request that the camera reports its PTZ presets
- `/query/preview` Request that the camera post a base64 encoded jpeg
  of the stream to `/status/preview` now, ignoring the timer

### Controlling RTSP from MQTT

If neolink is started with `mqtt-rtsp` then the `/neolink/config` can be used
to control the RTSP

Changes made to the config by publishing to `/neolink/config` should be
reflected in the rtsp

These include changing the:

- Available users

```toml
[[users]]
  name = "me"
  pass = "mepass"
```

- Permitted users on a camera

```toml
[[cameras]]
  permitted_users = [ "me" ]
```

- Available streams

```toml
[[cameras]]
  stream = "Main"
```

Setting a value of `None` will disable the stream

- Disable the entire camera (mqtt updates and all)

```toml
[[cameras]]
  enabled = false
```

### MQTT Disable Features

Certain features like preview and motion detection may not be desired
you can disable them with the following config options.
Disabling these may help to conserve battery

```toml
bind = "0.0.0.0"

[mqtt]
broker_addr = "127.0.0.1" # Address of the mqtt server
port = 1883 # mqtt servers port
credentials = ["username", "password"] # mqtt server login details

[[cameras]]
name = "Camera01"
username = "admin"
password = "password"
uid = "ABCDEF0123456789"
[cameras.mqtt]
enable_motion = false        # motion detection
                             # (limited battery drain since it
                             # is a passive listening connection)
                             #
enable_light = false         # flood lights only available on some camera
                             # (limited battery drain since it
                             # is a passive listening connection)
                             #
enable_battery = false       # battery updates in `/status/battery_level`
                             #
enable_preview = false       # preview image in `/status/preview`
                             #
enable_floodlight = false    # preview image in `/status/floodlight_tasks`
                             #
battery_update = 2000        # Number of ms between `/status/battery_level` updates
                             #
preview_update = 2000        # Number of ms between `/status/preview` updates
                             #
floodlight_update = 2000     # Number of ms between `/status/floodlight_tasks` updates
```

#### MQTT Discovery

[MQTT Discovery](https://www.home-assistant.io/integrations/mqtt/#mqtt-discovery)
is partially supported. Currently, discovery is opt-in and camera features
must be manually specified.

```toml
[cameras.mqtt]
  # <see above>
  [cameras.mqtt.discovery]
  topic = "homeassistant"
  features = ["floodlight"]
```

Available features are:

- `floodlight`: This adds a light control to home assistant
- `camera`: This adds a camera preview to home assistant. It is only updated
  every 0.5s and cannot be much more than that since it is updated over mqtt
  not over RTSP. Not every camera supports the snapshot command needed for
  this. In such cases there will be no `/status/preview` message.
- `led`: This adds a switch to chage the LED status light on/off to home
  assistant
- `ir`: This adds a selection switch to chage the IR light on/off/auto to home
  assistant
- `motion`: This adds a motion detection binary sensor to home assistant
- `reboot`: This adds a reboot button to home assistant
- `pt`: This adds a selection of buttons to control the pan and tilt of the
  camera
- `battery`: This adds a battery level sensor to home assistant
- `siren`: Adds a siren button to home assistant

### Extra Camera Settings

Listed below are extra camera settings:

```toml
[[cameras]]
name = "Camera01"
username = "admin"
password = "password"
uid = "ABCDEF0123456789"
debug = false # Displays Debug XML messages from camera
enabled = true # Enable or Disable the camera
update_time = false # When camera connects, force the setting of the camera date/time to now. The default is false
wake_delay = 2000 # Delay in ms after connecting, while the camera wakes up. 0 is fine for always-on cameras. The default is 2000
print_format = "None"  # Type of format that logs are displayed in (None, Human, Xml). The default is None
```

- **Debug:** Will dump the various XMLs from the camera as they are recieved
and decrypted. Leave this off unless asked for it to fix an issue.

- **Enabled:** Useful if you want to remove a camera from rtsp without deleting
it from the config

- **update_time:** Used to FORCE an update on the camera time. Usually it checks
if it is needed but this
will force it regardless. (Mostly this was introduced to address a specific
ssue a user had)

- **wake_delay:** After login, neolink waits this many milliseconds twice (before
and after checking the camera time) because some calls fail while a battery
camera is still waking up. This adds about 4s before streaming or talk can
start. Cameras that are always awake (wired/PoE or mains powered) can use
`wake_delay = 0` to start about 4s sooner. The default is 2000.

- **print_format:** Used for adjusting printing of some values mostly, battery
messages

### Pause

To use the pause feature you will need to adjust your config file as such:

```toml
bind = "0.0.0.0"

[[cameras]]
name = "Camera01"
username = "admin"
password = "password"
uid = "ABCDEF0123456789"
  [cameras.pause]
  on_motion = true # Should pause when no motion
  on_client = true # Should pause when no rtsp client
  timeout = 2.1 # How long to wait after motion stops before pausing
```

Then start the rtsp server as usual:

```bash
./neolink rtsp --config=neolink.toml
```

### Idle Disconnects

To really save battery we need to disconnect the camera when it is idle.

To acheieve this you can add `idle_disconnect = true` to the `[[cameras]]`
section

```toml
bind = "0.0.0.0"

[[cameras]]
name = "Camera01"
username = "admin"
password = "password"
uid = "ABCDEF0123456789"
idle_disconnect = true
[cameras.pause]
  on_client = true # Should pause when no rtsp client
  timeout = 2.1 # How long to wait after motion stops before pausing
```

When `idle_disconnect = true` neolink will disconnect from the camera 30s
after it stops being used.

Neolink considers it as being used if there is an active stream running, or
if there is motion being detected or an mqtt command being run

[Because google remove the api for the push notifications we cannot
reliably use push notifications to wake up, so motion won't wake
up neolink anymore]

You can make neolink stop active streams when there are no rtsp clients using

```toml
[cameras.pause]
  on_client = true # Should pause when no rtsp client
```

Once in the disconnected state. Neolink will stay disconnected until there is a
new requested activation such as a client connecting or an mqtt command

~Neolink will also wake up on push notifications from the camera. These are usually
sent by the camera on motion or PIR alarms. To disable this you can set
`push_notifications = false` in the `[[cameras]]` config~

[Google removed the apis we were using for push notifications]

### Healthcheck

`neolink healthcheck` tells whether a running neolink still works. It exits
with 0 if it does, and with 1 if part of it froze, with the name of that part.

```bash
neolink healthcheck                       # everything
neolink healthcheck --timeout=30 Camera01 # one camera, besides neolink itself
```

While neolink serves, three things refresh a small file every second as long
as they answer: neolink itself, the RTSP server, and the part that handles each
camera. The command only reads these files, so it opens no stream and needs no
config file. The files are in `neolink-health` in the system's temporary
directory, or in `NEOLINK_HEALTH_DIR`, which must then be the same for both.
Set it to a different directory for each neolink if several run on one machine
outside containers.

A camera that is offline, asleep or paused is healthy, because a restart of
neolink would not bring it back. A stream that stops sending frames is
restarted by neolink itself (see [docs/stream-hub.md](docs/stream-hub.md)).

The Docker image runs this as its `HEALTHCHECK`. Docker only marks the
container unhealthy; something else has to restart it, such as Kubernetes (see
the example manifest) or the watchdog of the Home Assistant add-on.

### Docker

See [Docker / Podman](#docker--podman-recommended) above.

### Image

You can write an image from the stream to disk using:

```bash
neolink image --config=config.toml --file-path=filepath CameraName
```

Where filepath is the path to save the image to and CameraName is the name of
the camera from the config to save the image from.

File is always jpeg and the extension given in filepath will be added or changed
to reflect this.

Some cameras do not support the SNAP command that is used to generate the image
on the camera. If this is the case with your camera you can try the
`--use-stream` option which will instead create a jpeg by transcoding the video
stream.

### Battery Levels

You can get the battery level and status using

```bash
neolink battery --config=config.toml CameraName
```

This will produce an xml formatted battery status on stdout for processing

### PIR

You can control pir using

```bash
neolink pir --config=config.toml CameraName [on|off]
```

This will turn the PIR on or off

### Reboot

You can reboot a camera using

```bash
neolink reboot --config=config.toml CameraName
```

### Status LED

You can control the status LED using

```bash
neolink status-light --config=config.toml CameraName [on|off]
```

### Talk

You can talk over the camera using

```bash
neolink talk --config=config.toml --adpcm-file=data.adpc\
               --sample-rate=16000 --block-size=512 CameraName
```

Where the sounds is ADPCM encoded

or

```bash
neolink talk --config=config.toml --microphone  CameraName
```

Which uses the default microphone which depends on
[gstreamer](https://gstreamer.freedesktop.org/documentation/autodetect/autoaudiosrc.html?gi-language=c#autoaudiosrc-page)

### PTZ

You can control the PTZ using

```bash
neolink ptz --config=config.toml CameraName control 32 [left|right|up|down|in|out]
```

Where 32 is the speed. Not all cameras support speed

Some cameras also support preset positions

```bash
# Print the list of preset positions
neolink ptz --config=config.toml CameraName preset
# Move the camera to preset ID 0
neolink ptz --config=config.toml CameraName preset 0
# Save the current position as preset ID 0 with name PresetName
neolink ptz --config=config.toml CameraName assign 0 PresetName
```

To change the zoom level use the following:

```bash
# Zoom the camera to 2.5x
neolink ptz --config=config.toml CameraName zoom 2.5
```

With 1.0 being normal and 2.5 being 2.5x zoom

## License and credits

neolink-hub is free software, released under the GNU Affero General Public
License v3 or later (see [LICENSE](LICENSE)). If you make it available to users
over a network, you must offer them the source code of the version you run.

### Credits

neolink-hub is a fork of Neolink and exists because of its authors' work:

- [George Hilliard (thirtythreeforty)](https://github.com/thirtythreeforty/neolink)
  created Neolink and the original reverse engineering of the Baichuan
  protocol.
- [Andrew King (QuantumEntangledAndy)](https://github.com/QuantumEntangledAndy/neolink)
  continued it, adding MQTT, motion detection, paused streams, battery camera
  and relay support, PTZ and much more. This fork is based on that project.
- Everyone who contributed to either project.

Report problems with neolink-hub in this repository's issue tracker, not
upstream.
