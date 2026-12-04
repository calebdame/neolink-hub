# Running on small devices

neolink-hub repackages the camera's video and audio into RTP without
decoding or transcoding it, so it runs comfortably on a Raspberry Pi 4/5, a
Home Assistant Yellow or Green, or a small NAS. The Docker image is published
for `linux/amd64` and `linux/arm64`.

## What it uses

Measured with one Reolink E1 (main stream 2560x1440 H.264, sub stream
640x360 H.264, both with audio), each read by one RTSP client:

| Setup                                  | CPU (one core) | RSS     | Threads |
| -------------------------------------- | -------------- | ------- | ------- |
| main + sub, defaults, 16-core x86      | 1.5 %          | 130 MB  | 44      |
| sub only, defaults, 16-core x86        | 0.7 %          | 123 MB  | 32      |
| sub only, `narenas:1`, 16-core x86     | 0.7 %          | 40 MB   | 32      |
| sub only, both settings below          | 0.8 %          | 38 MB   | 18      |
| idle (no client), defaults, 4 cores    | 0 %            | 35 MB\* | 7       |
| idle (no client), `narenas:1`, 4 cores | 0 %            | 11 MB\* | 7       |

\* anonymous memory only.

Most of the memory at rest is not frames but empty memory allocator arenas:
the jemalloc allocator creates four arenas per CPU core. The CPU cost is
dominated by the number of streams being read, not by the number of RTSP
clients, because the stream hub shares one camera stream between all
clients (see [stream-hub.md](stream-hub.md)).

## Settings that help

None of these change anything unless you set them.

### Fewer allocator arenas

```bash
docker run ... -e _RJEM_MALLOC_CONF=narenas:1 ghcr.io/calebdame/neolink-hub
```

`_RJEM_MALLOC_CONF` is the configuration variable of the jemalloc build that
neolink-hub uses. One arena saved about 25 MB on a 4-core machine and 80 MB
on a 16-core machine in the measurements above, with no measurable change in
CPU use. For many cameras use a few arenas instead, for example
`narenas:2`.

### Fewer worker threads

```bash
docker run ... -e TOKIO_WORKER_THREADS=2 ghcr.io/calebdame/neolink-hub
```

The async runtime starts one worker thread per CPU core by default. Two are
plenty for a handful of cameras. GStreamer runs its own streaming threads
for each RTSP client, which this setting does not change.

### Serve only the streams you use

```toml
[[cameras]]
name = "driveway"
# all (default: main, sub and extern), both (main and sub), main, sub, none
stream = "sub"
```

Streams that no client reads cost nothing (the camera stream only runs while
a client reads it), but each served stream kind registers its own RTSP paths
and, while read, its own GOP cache. With `stream = "sub"` a client cannot
accidentally start the main stream, which is the one that costs bandwidth
and memory.

### Video only

```toml
[[cameras]]
name = "driveway"
audio = false
```

Serves the streams without audio, which saves the audio decoding and
re-encoding (AAC to L16) neolink does for every client.

### Smaller GOP cache

The stream hub caches the current group of pictures per stream so new
clients start straight away; it holds up to 600 frames or 16 MiB per stream
(a high-resolution main stream with a long keyframe interval can use most of that). To
cap it lower:

```toml
[stream_hub]
gop_max_bytes = 4194304   # 4 MiB
```

`gop_max_frames = 0` or `gop_max_bytes = 0` turns the cache off; clients then
wait for the camera's next keyframe, as with upstream Neolink.
