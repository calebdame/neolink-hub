# Stream hub: one camera stream, many clients

Reolink cameras identify a video stream only by its kind (main, sub or
extern). Upstream Neolink started a separate camera stream for every RTSP
client, which caused two problems:

- When one client disconnected, the "stop video" request it sent stopped that
  stream kind on the camera for every other client too. A permanent reader
  such as MediaMTX froze whenever a short-lived viewer left.
- Every new client waited for a fresh camera stream and then for the next
  keyframe before it could show anything (about 6 s on the main stream and
  10 s on the sub stream of a Reolink E1).

neolink-hub puts a *stream hub* between the camera and the RTSP clients.

## Shared stream

There is one hub per camera and stream kind. The first RTSP client of that
stream makes the hub start the camera stream; every further client subscribes
to the same stream through a broadcast channel. Each client still has its own
GStreamer pipeline with its own bounded queues (see
[rtsp-clients.md](rtsp-clients.md)), so a slow client only loses frames
itself; if it falls more than 512 frames behind the broadcast channel it skips
ahead to live.

## GOP cache and fast start

The hub keeps the current group of pictures (GOP): the last keyframe and every
frame (video and audio) received after it. The cache is bounded to 600 frames
or 16 MiB; if a camera sends no keyframe within those limits the cache is
dropped until the next keyframe arrives. It also keeps the latest stream info
and audio frame.

When a client joins a running stream:

1. Its pipeline type (H.264 or H.265, AAC or ADPCM, frame rate) is learned
   from the cached frames instead of waiting for new ones.
2. The cached GOP video is replayed straight away, starting with the keyframe.
   These frames are already in the past, so they are stamped 1 ms apart and
   decoded as a quick catch-up instead of at the frame rate, which would leave
   the client a whole GOP behind live. Their audio is skipped to keep audio
   and video in step.
3. Live frames follow without a gap or a duplicate: the GOP snapshot and the
   live subscription are taken under the same lock.

A new client therefore receives its first keyframe about 0.1 to 0.4 seconds
after connecting while the stream is running. The cache is not replayed if
the last frame is more than 3 seconds old (camera stalled or offline).

The camera's stream info (bitrate and frame rate tables) is also cached, for
10 minutes, instead of being requested from the camera for every client.

To keep the replayed frames, the RTSP media factory uses suspend mode `none`;
the previous `reset` mode set the prepared pipeline to `NULL` between
`DESCRIBE` and `PLAY`, which flushed them.

## Idle stop

When the last client leaves, the hub keeps the camera stream running for
30 seconds, so a client that reconnects (or the next one) starts instantly.
After that it stops the camera stream and clears the cache. The next client
starts it again, which takes as long as a cold start.

## Stalled streams

Some cameras accept the stream start but send no frames when the stream is
started right after a reconnect (seen on a Reolink E1). If clients are waiting
and the connected camera has sent no frame for 10 seconds, the hub stops the
camera stream and starts it again. The timeout doubles, up to 80 seconds,
while restarts bring no frames. The check does not run while the camera is
offline, or for cameras that pause without motion (`pause.on_motion`).

## Configuration

The hub is on by default. Its settings go in a global `[stream_hub]` table and
can be overridden per camera in a `[cameras.stream_hub]` table; values not set
for a camera fall back to the global table, then to the defaults below.

| Setting          | Default    | Meaning                                                                                      |
| ---------------- | ---------- | -------------------------------------------------------------------------------------------- |
| `enabled`        | `true`     | Share one camera stream between clients. `false` starts a camera stream per client.          |
| `gop_max_frames` | `600`      | GOP cache limit in frames. `0` disables the cache (clients wait for the next keyframe).      |
| `gop_max_bytes`  | `16777216` | GOP cache limit in bytes of frame payload. `0` disables the cache.                          |
| `idle_stop`      | `30`       | Seconds to keep the camera stream running after the last client left (fractions allowed). |
| `stall_timeout`  | `10`       | Seconds without a frame before a stalled camera stream is restarted. `0` never restarts it.  |

```toml
# Defaults for every camera (must come before the [[cameras]] entries)
[stream_hub]
idle_stop = 60

[[cameras]]
name = "driveway"
username = "admin"
password = "12345678"
address = "192.168.1.187:9000"

# Overrides for this camera only (after its other settings)
[cameras.stream_hub]
gop_max_frames = 300
```

With `enabled = false` neolink-hub behaves as before the hub existed: each
client starts its own camera stream, waits for the next keyframe, and the
camera stream stops as soon as that client leaves. Because the camera only
knows streams by kind, a client leaving can then also stop the stream of
other clients of the same stream kind. Use it only to rule the hub out while
troubleshooting.

Per camera changes take effect when the camera's configuration is updated
(for example over MQTT), which restarts its RTSP streams. Changes to the
global table take effect when neolink-hub restarts.

## Tip: MediaMTX in front of neolink-hub

For many viewers, or viewers on other protocols (WebRTC, HLS), let
[MediaMTX](https://github.com/bluenviron/mediamtx) pull each stream from
neolink-hub and serve it from there:

```yaml
paths:
  driveway_main:
    source: rtsp://127.0.0.1:8554/driveway/main
    rtspTransport: tcp
    # Keep the stream pulled all the time: viewers start instantly and the
    # camera is not restarted for every viewer. With sourceOnDemand: yes
    # the first viewer still starts quickly while neolink-hub's hub is warm.
    sourceOnDemand: no
  driveway_sub:
    source: rtsp://127.0.0.1:8554/driveway/sub
    rtspTransport: tcp
    sourceOnDemand: no
```

With a permanent pull, MediaMTX is one more hub client; other RTSP clients can
still connect to neolink-hub directly and share the same camera stream.
