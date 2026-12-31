# Neolink Hub add-on

Neolink Hub turns Reolink cameras that only speak Reolink's own "Baichuan"
protocol on port 9000 (for example the E1, E1 Pro, Argus and other battery
cameras) into RTSP streams that Home Assistant, go2rtc, Frigate, VLC and
others can read. It repackages the camera's H.264/H.265 video and audio
without transcoding, so it needs little CPU: about 1 to 2 percent of one
core and 40 to 130 MB of RAM per camera with the main and sub stream in use.

## Installation

1. In Home Assistant go to **Settings > Add-ons > Add-on store**, open the
   menu (three dots, top right) and choose **Repositories**.
2. Add `https://github.com/calebdame/neolink-hub` and close the dialog.
3. Install **Neolink Hub**, configure at least one camera (below) and start
   it. The log shows `Available at /<camera>/main` once a camera is up.

The add-on runs the prebuilt image `ghcr.io/calebdame/neolink-hub` for
aarch64 (Raspberry Pi 4/5, Home Assistant Yellow and Green) and amd64.

## Configuration

```yaml
port: 8554
log_level: info
worker_threads: 2
low_memory: true
gop_max_frames: 600
gop_max_mib: 16
users:
  - name: ha
    password: a-long-random-password
cameras:
  - name: driveway
    username: admin
    password: camera-password
    address: 192.168.1.187
  - name: garden
    username: admin
    password: camera-password
    uid: 95270000ABCDEFGH
    stream: sub
```

- **port**: RTSP port. The add-on uses the host network, so the streams are
  at `rtsp://<home-assistant-ip>:<port>/<camera>/main` and `/<camera>/sub`.
  Pick another port if 8554 is already used on your Home Assistant host.
- **bind** (optional): listen address, default all interfaces. Use
  `127.0.0.1` to allow only Home Assistant itself (and other add-ons with
  host networking) to read the streams.
- **log_level**: `error`, `warn`, `info`, `debug` or `trace`.
- **worker_threads**: async worker threads; `0` uses one per CPU core.
- **low_memory**: use a single memory allocator arena. This saves about
  25 MB on a 4-core board (80 MB on 16 cores) at no measurable CPU cost.
- **gop_max_frames**, **gop_max_mib**: size of the per-stream cache of the
  current group of pictures, which lets new clients start within a fraction
  of a second. `0` disables it (clients then wait for the next keyframe).
- **users**: RTSP logins. With at least one user every stream needs a login;
  without users the streams are open to anyone who can reach the port.
- **cameras**: one entry per camera.
  - **name**: used in the RTSP path; letters, digits, `-` and `_`.
  - **username**, **password**: the camera's login.
  - **address**: IP address or `IP:port` (default port 9000), *or*
  - **uid**: the camera's UID, for cameras without a fixed address or
    reachable only through Reolink's relay.
  - **stream** (optional): `all` (default), `both` (main and sub), `main`,
    `sub` or `none`. Serving only `sub` saves memory and camera bandwidth on
    small devices.
  - **audio** (optional): `false` serves video-only streams, which saves
    the audio decoding neolink does for every client.
  - **wake_delay** (optional): milliseconds to wait, twice, after connecting
    while the camera wakes up. The default is 2000. `0` starts the video about
    4 seconds sooner, for cameras that are always on (not battery cameras).
  - **enabled** (optional): `false` keeps the entry without connecting.

The add-on writes these options to `neolink.toml` at every start. Settings
not covered by the options (MQTT, pause on motion, ...) are not available in
the add-on; use the Docker image directly for those. See the
[neolink-hub README](https://github.com/calebdame/neolink-hub#readme) for what
they do.

## Using the streams in Home Assistant

The add-on itself does not create entities. Add the streams with one of:

- **Generic Camera** integration (**Settings > Devices & services > Add
  integration > Generic Camera**): stream source
  `rtsp://127.0.0.1:8554/driveway/main`, with the RTSP user and password, RTSP
  transport TCP. Home Assistant's built-in go2rtc then serves the stream to
  the dashboards (WebRTC). Leave the still image URL empty; Home Assistant
  takes snapshots from the stream.
- **go2rtc** (the add-on or a standalone instance):

  ```yaml
  streams:
    driveway: rtsp://ha:password@127.0.0.1:8554/driveway/main
    driveway_sub: rtsp://ha:password@127.0.0.1:8554/driveway/sub
  ```

Use `127.0.0.1` from Home Assistant itself and the Home Assistant IP address
from other machines.

## Notes

- Turn on **Watchdog** on the add-on's Info tab to have Home Assistant restart
  the add-on if neolink freezes. A camera that is offline does not count as
  that.
- A Reolink camera serves a limited number of simultaneous streams. Neolink
  Hub opens one camera stream per stream kind however many RTSP clients read
  it, but another program (or a second Neolink) also streaming from the same
  camera counts against that limit, and small cameras such as the E1 refuse
  further main streams once it is reached.
- The camera stream starts with the first RTSP client and stops 30 seconds
  after the last one leaves.
- Problems and questions:
  [github.com/calebdame/neolink-hub/issues](https://github.com/calebdame/neolink-hub/issues).
