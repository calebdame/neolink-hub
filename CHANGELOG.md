# Changelog

Versions of neolink-hub are the upstream version with a `-hub.N` suffix, for
example `0.6.3-hub.1`. The startup log shows the version and the commit:
`neolink-hub 0.6.3-hub.1 (abc1234) release`.

Changes in neolink-hub relative to upstream Neolink
([QuantumEntangledAndy/neolink](https://github.com/QuantumEntangledAndy/neolink)
`master` at `6e05e78`, version 0.6.3-rc.3). Newest entries first; each entry
links to the pull request that made the change.

## Unreleased

### Fixed

- Connecting to a camera and logging in, discovery included, is limited to 60
  seconds, after which neolink tries again. An attempt that hung used to hold
  the camera up until neolink was restarted. Camera host names are looked up
  without blocking other work, within 10 seconds, and may be given without a
  port. From victorpicaud/neolink
  [`138abbd`](https://github.com/victorpicaud/neolink/commit/138abbd45ae328dd34fac0120007b788026d78f2)
  by victorpicaud.
  ([#30](https://github.com/calebdame/neolink-hub/pull/30))
- Core: requests the camera never answers now fail after 15 seconds and are
  tried once more, instead of waiting forever. A camera has 10 seconds to
  accept a connection (it was about two minutes), and TCP keepalive notices a
  camera that lost power. The TCP discovery probe uses the configured login
  instead of the factory one, which could count as failed logins. From
  victorpicaud/neolink
  [`a0b0f42`](https://github.com/victorpicaud/neolink/commit/a0b0f42c9562a80922abbd13be4c41a346f42b47)
  by victorpicaud.
  ([#29](https://github.com/calebdame/neolink-hub/pull/29))
- Core: one corrupt or broken message no longer drops the camera connection.
  Messages are split off the stream by their header first, so a body that
  cannot be parsed costs only that message, and after corruption neolink looks
  for the next message instead of reconnecting. Video skips to the next frame
  the same way, and sizes that cannot be real are not waited for. From
  victorpicaud/neolink
  [`d6612af`](https://github.com/victorpicaud/neolink/commit/d6612af3bd4b1a178f66dd295af39f2ed5d4092c)
  by victorpicaud.
  ([#28](https://github.com/calebdame/neolink-hub/pull/28))
- Core: a reader that falls behind no longer stalls the whole camera
  connection. One full queue, such as a video stream behind a slow client,
  used to hold up every other message, ping replies included, until the camera
  was taken for gone. Only that stream now ends, and video resumes at a
  keyframe. Also: a connection the camera closes is noticed at once, a logout
  is sent before the connection closes, a motion alarm is no longer missed
  because its message number changed, and listening to the floodlight status
  again no longer drops the connection. From victorpicaud/neolink
  [`48b2af4`](https://github.com/victorpicaud/neolink/commit/48b2af4e186ad9713199297eba44f223844bed8e)
  by victorpicaud.
  ([#27](https://github.com/calebdame/neolink-hub/pull/27))
- Core: a camera message whose XML neolink cannot parse fails only the request
  waiting for it, instead of dropping the camera connection with every stream
  on it. The warning no longer dumps the message, which could hold
  credentials. A payload offset or encrypted length past the end of a message
  is a parse error or is clamped, and any answer to a
  ping counts as the camera being there. From victorpicaud/neolink
  [`78364aa`](https://github.com/victorpicaud/neolink/commit/78364aa227ccc521e295c47da77ee60b6b3464c1),
  with parts of
  [`13156dc`](https://github.com/victorpicaud/neolink/commit/13156dc3c979115c7e4491c2b6420bac59099b2a)
  and
  [`9104aee`](https://github.com/victorpicaud/neolink/commit/9104aeee5b936e92ffa46528ec75798ee447b4b6),
  by victorpicaud.
  ([#26](https://github.com/calebdame/neolink-hub/pull/26))
- RTSP: a camera stream that is connected but sends no frames is restarted
  after 10 seconds (`stall_timeout` in `[stream_hub]`). Before, a stream that
  stalled after a camera reconnect stayed dead until every client had been
  gone for `idle_stop` seconds, which took minutes when clients kept retrying.
  ([#25](https://github.com/calebdame/neolink-hub/pull/25))
- RTSP: stopping a stalled or offline camera stream now ends it at once
  instead of at its next frame, so it no longer competes with its replacement.
  ([#25](https://github.com/calebdame/neolink-hub/pull/25))

### Added

- `neolink healthcheck` tells whether a running neolink still works: it exits
  with 1 if neolink itself, the RTSP server or the part that handles a camera
  stopped answering. The Docker image runs it as its `HEALTHCHECK`, which the
  watchdog of the Home Assistant add-on uses, and the Kubernetes example as its
  liveness probe. A camera that is offline is not a failure. The command, its
  heartbeat files and its options are from upstream PR
  [#426](https://github.com/QuantumEntangledAndy/neolink/pull/426) by
  evilgeniuslab, and what it checks is from victorpicaud/neolink
  [`ac7717f`](https://github.com/victorpicaud/neolink/commit/ac7717f20a4b79ac2a03afbc8497d37a50b9b5f3)
  by victorpicaud. See [Healthcheck](README.md#healthcheck).
  ([#32](https://github.com/calebdame/neolink-hub/pull/32))
- Config: per camera `wake_delay` sets how long neolink waits, twice, after
  login while a battery camera wakes up (default 2000 ms, as before).
  `wake_delay = 0` brings cameras that are always on back about 4 seconds
  sooner after a reconnect. It is also an option of the Home Assistant add-on.
  From upstream PR
  [#441](https://github.com/QuantumEntangledAndy/neolink/pull/441) by
  CedricP-Git.
  ([#31](https://github.com/calebdame/neolink-hub/pull/31))
- Home Assistant add-on: per camera `audio` option (video-only streams).
  ([#24](https://github.com/calebdame/neolink-hub/pull/24))
- Config: per camera `audio = false` serves video-only RTSP streams (less CPU;
  for NVRs such as XProtect that reject the audio codec, upstream issue #302).
  Based on upstream PR
  [#394](https://github.com/QuantumEntangledAndy/neolink/pull/394) by Gabriel
  Garcia.
  ([#23](https://github.com/calebdame/neolink-hub/pull/23))
- Home Assistant add-on (`ha-addon/neolink-hub`, repository
  `https://github.com/calebdame/neolink-hub`) for aarch64 and amd64. It runs
  the published image; the entrypoint turns the add-on options (cameras, RTSP
  users, port, log level, worker threads, a single allocator arena, GOP cache
  limits) into `neolink.toml` when `NEO_LINK_HA_ADDON` is set, so plain Docker
  use is unchanged. The image gains `jq` (about 1 MB) for this. CI lints the
  add-on, checks that its version matches the crate version (the image tag
  it pulls) and tests the generated config.
  ([#21](https://github.com/calebdame/neolink-hub/pull/21))
- Docs: [docs/small-devices.md](docs/small-devices.md) with measured CPU and
  memory use and the settings that reduce memory on small devices:
  `_RJEM_MALLOC_CONF=narenas:1` (one allocator arena; about 25 MB less on 4
  cores, 80 MB less on 16 cores, same CPU), `TOKIO_WORKER_THREADS`, serving
  only selected streams, and a smaller GOP cache. Defaults are unchanged.
  ([#20](https://github.com/calebdame/neolink-hub/pull/20))
- Docker: the published image is multi-arch, `linux/amd64` and
  `linux/arm64`, so it runs on 64-bit Raspberry Pi and other ARM boards.
  Each architecture is built natively on its own GitHub runner and the tags
  point to a manifest list. CI also builds and tests on arm64.
  ([#18](https://github.com/calebdame/neolink-hub/pull/18))
- CLI: a global `--timeout <SECONDS>` for one-shot commands (`image`, `pir`,
  `battery`, `reboot`, `ptz`, `talk`, ...). Without it an unreachable camera
  is retried forever; with it the command exits with an error (upstream issue
  #311).
  ([#16](https://github.com/calebdame/neolink-hub/pull/16))
- MQTT: `publish_config` and `accept_config` options in `[mqtt]` to stop
  publishing the config (retained) to `neolink/config` and to ignore configs
  received there. Both default to `true` (previous behaviour); turning both
  off is recommended on shared brokers (upstream issue #238). From upstream
  PR [#431](https://github.com/QuantumEntangledAndy/neolink/pull/431) by
  mastalavista.
  ([#13](https://github.com/calebdame/neolink-hub/pull/13))
- Version `0.6.3-hub.1`: the crate version carries a `-hub.N` suffix and the
  startup log reads `neolink-hub <version> (<commit>)`, with the commit taken
  from the Docker build, GitHub Actions or git. Issue templates point
  neolink-hub problems to this repository instead of upstream.
  ([#9](https://github.com/calebdame/neolink-hub/pull/9))
- Tests: unit tests for the stream hub (GOP cache bounds, late joiners
  starting at the last keyframe without a gap to live frames, stale cache,
  idle stop timing). The idle stop decision moved into a small `IdleStop`
  helper so it can be tested without a camera.
  ([#8](https://github.com/calebdame/neolink-hub/pull/8))
- Config: `[stream_hub]` and per camera `[cameras.stream_hub]` settings to turn
  the stream hub off (one camera stream per client, as before), and to set the
  GOP cache limits (`gop_max_frames`, `gop_max_bytes`) and the idle stop delay
  (`idle_stop`). Defaults keep the existing behaviour. See
  [docs/stream-hub.md](docs/stream-hub.md#configuration).
  ([#7](https://github.com/calebdame/neolink-hub/pull/7))
- RTSP: a stream hub shares one camera stream per camera and stream kind
  between all RTSP clients, so a client leaving no longer stops the stream for
  the others. The hub caches the current GOP, so a new client gets a keyframe
  within about 0.1-0.4 s instead of 6-10 s. The camera stream stops 30 s after
  the last client leaves. See [docs/stream-hub.md](docs/stream-hub.md).
  ([#6](https://github.com/calebdame/neolink-hub/pull/6))

### Fixed

- RTSP: a client that falls so far behind that it loses frames resumes its
  video at the next keyframe instead of decoding P-frames that refer to frames
  it never received (grey or green smears). The idea comes from upstream PR
  [#427](https://github.com/QuantumEntangledAndy/neolink/pull/427).
  ([#22](https://github.com/calebdame/neolink-hub/pull/22))
- RTSP: video and audio timestamps are now 64-bit. The 32-bit microsecond
  counters wrapped every 71.6 minutes, which made clients such as Frigate
  stall or hardware decoders crash about every 72 minutes. Based on upstream
  PR [#398](https://github.com/QuantumEntangledAndy/neolink/pull/398) by
  joshkautz.
  ([#10](https://github.com/calebdame/neolink-hub/pull/10))
- RTSP: video is stamped with the camera's own frame clock instead of
  1/configured fps, so playback no longer runs slow or drifts when the camera
  lowers its frame rate (low light, battery cameras). Large or backwards jumps
  fall back to one frame at the configured rate, and the first live frame
  after the GOP replay follows it by one real frame interval. Based on
  upstream PR [#436](https://github.com/QuantumEntangledAndy/neolink/pull/436)
  by Ryan Drake (upstream issues #333, #378, #209).
  ([#10](https://github.com/calebdame/neolink-hub/pull/10))
- Talk: audio is paced by the wall clock instead of waiting for a camera
  acknowledgement per block, so talk no longer falls behind real time (a 60 s
  talk ended 24 s late on a doorbell) and plays without gaps (from upstream PR
  [#420](https://github.com/QuantumEntangledAndy/neolink/pull/420) by
  vertoforce). On a 422 reply the talk request is now resent after the reset,
  instead of echoing the camera's own reply (from vertoforce/neolink
  `c77bd5c`).
  ([#14](https://github.com/calebdame/neolink-hub/pull/14))
- Camera compatibility fixes, each from an upstream issue or PR:
  TCP discovery requests AES, which E1 firmware 2611071464 requires (upstream
  PR [#433](https://github.com/QuantumEntangledAndy/neolink/pull/433) by
  JvdBBBB); PTZ preset lists without `<command>` parse (upstream PR
  [#406](https://github.com/QuantumEntangledAndy/neolink/pull/406) by
  Tahutipai Malix, issue #326); TalkAbility with several `audioStreamMode`
  entries parses (upstream PR
  [#415](https://github.com/QuantumEntangledAndy/neolink/pull/415) by
  nythtech-nl, issue #371); empty `rfID`/`sensitivity` in the PIR config parse
  (issue #397); a 400 reply to the keep-alive ping means "pings unsupported"
  instead of a reconnect loop (issue #417); and `update_time` keeps the
  camera's timezone, with the camera's UTC offset now read with the right
  sign (issue #361).
  ([#12](https://github.com/calebdame/neolink-hub/pull/12))
- Config: `NEO_LINK_PORT` now sets the RTSP port (overriding `bind_port`); it
  was documented for the container but ignored (upstream issues #352, #305).
  The image no longer sets a default for it. A `[bind]` table or a quoted
  `bind_port` now gets an error that says what to write instead of
  "invalid type: map, expected a string" (upstream issue #410).
  ([#15](https://github.com/calebdame/neolink-hub/pull/15))
- CPU busy loops: the MQTT last-will task no longer spins forever after a
  camera reconnect (CPU grew by about a core per reconnect; upstream issues
  #320, #390; from upstream PR
  [#432](https://github.com/QuantumEntangledAndy/neolink/pull/432) by Deniz
  Varılsüha), the camera connection poller no longer spins after its channel
  closes (from vertoforce/neolink `e4cb31d`), and the push notifier (only in
  `pushnoti` builds) pauses before restarting (upstream issue #272).
  ([#11](https://github.com/calebdame/neolink-hub/pull/11))
- Build: arm64 Docker builds configure jemalloc for 64K pages, so the binary
  no longer aborts with "Unsupported system page size" on 16K-page kernels
  (Raspberry Pi 5, Apple Silicon; upstream issue #261). FreeBSD builds do
  not link jemalloc (from upstream PR
  [#337](https://github.com/QuantumEntangledAndy/neolink/pull/337) by
  Matthias Petermann). The Wireshark dissector works on current Wireshark,
  which has no `bit32` library (from upstream PR
  [#389](https://github.com/QuantumEntangledAndy/neolink/pull/389) by
  Maaggs, issue #388).
  ([#17](https://github.com/calebdame/neolink-hub/pull/17))
- RTSP: hardened per-client pipelines against stalls, teardown and camera
  loss: bounded, leaky `appsrc` queues (about 4 s), feeder threads that stop
  on media teardown, long flushing or a finalised source even while the
  camera is silent, timeouts instead of indefinite waits on the RTSP main
  loop, early clients moved off the placeholder stream once the real stream
  is up, and no division by zero on a reported frame rate of 0. See
  [docs/rtsp-clients.md](docs/rtsp-clients.md).
  ([#5](https://github.com/calebdame/neolink-hub/pull/5))
- Docker: the entrypoint now runs neolink as a child process and forwards
  `SIGTERM`/`SIGINT` to it, so `docker stop`/`podman stop` stops the container
  promptly instead of waiting for the stop timeout and sending `SIGKILL`.
  ([#4](https://github.com/calebdame/neolink-hub/pull/4))
- RTSP: stop leaking a `GstBufferPool` (and its socket pair) for every distinct
  frame size. Long-running RTSP clients made the process leak hundreds of file
  descriptors and tens of MB of memory per minute until it was killed. Frames
  are now wrapped in a GStreamer buffer directly, without a pool or a copy.
  ([#3](https://github.com/calebdame/neolink-hub/pull/3))

### Changed

- Docker: the image is about half the size (amd64: 722 MB to about 355 MB).
  Debian's GStreamer plugin packages depend on GTK, Mesa/LLVM, speech
  synthesis and much more that neolink never loads; the image now copies
  only the plugins neolink uses and their libraries onto
  `debian:bookworm-slim` (`docker/collect-runtime.sh`), and the build fails if
  any element neolink can create is missing. RTSP (H.264 and H.265, TCP and
  UDP), audio, the splash screen, `image` and `talk` work as before. The
  `dnsutils` package (`dig`, `nslookup`) is no longer included; `getent hosts`
  and `ping` still are, and the README shows how to extend the image.
  ([#19](https://github.com/calebdame/neolink-hub/pull/19))

- Docs: rewrote the README for neolink-hub (installation from the GHCR image
  or from source, credits to the Neolink authors), pointed the guides in
  `docs/` and the Kubernetes example at this repository and its image, and
  removed the inherited funding configuration.
  ([#2](https://github.com/calebdame/neolink-hub/pull/2))
- CI: replaced the upstream Docker Hub workflows with fork CI (fmt, clippy,
  build, test) and image publishing to `ghcr.io/calebdame/neolink-hub`.
  ([#1](https://github.com/calebdame/neolink-hub/pull/1))
