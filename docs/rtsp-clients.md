# RTSP client lifecycle

This page describes how neolink-hub handles each RTSP client: how much it
buffers, when it gives up on a client and what happens when the camera goes
away. The goal is that no client, however slow or broken, can make the
process grow without limit or stop other clients from working.

## Bounded, leaky queues

Every client gets its own GStreamer pipeline fed by an `appsrc` element (one
for video and, if the camera sends audio, one for audio).

- Each `appsrc` holds at most about 4 seconds of stream (16 times a quarter
  second at the camera's bitrate, and never less than 1 MiB).
- The queues are *leaky*: when a client cannot keep up, the oldest queued data
  is dropped instead of growing memory. The client sees a short glitch and
  then resumes from live data.

A client that stops reading entirely (stalled network, paused player) therefore
costs a fixed amount of memory until it is torn down.

## Teardown

A client's feeder thread stops, and releases its share of the camera stream,
as soon as any of the following happens:

- GStreamer unprepares the client's media (`TEARDOWN`, the TCP connection
  closes, or the RTSP session times out).
- The `appsrc` rejects data as *flushing* for more than 30 seconds. Short
  flushing periods are normal (between `DESCRIBE` and `PLAY`), so these are
  not logged per frame; a long one means the media is dead.
- The `appsrc` element is finalised.

The feeder wakes up at least once per second even when the camera sends
nothing, so a client that disconnects while the camera is offline is still
cleaned up promptly.

neolink-hub never toggles the `appsrc` between `PAUSED` and `PLAYING` itself;
the RTSP server owns the media's state.

## Camera offline or slow to start

The callback that builds a client's pipeline runs on the RTSP server's main
loop, so it must not block for long:

- Waiting for the camera's stream info and first frames times out after
  20 seconds; building the pipeline gives up after about 25 seconds. The
  client receives an error and can retry, and other clients keep working.
- A camera that reports a frame rate of 0 no longer causes a division by zero.

## Placeholder stream

While a camera is still connecting, its paths serve a placeholder ("Stream not
Ready") pipeline. That pipeline ends after a few seconds but used to keep the
RTSP session open, so a client such as MediaMTX that connected early stayed on
the placeholder forever. Once the real stream is mounted, clients on the
placeholder are disconnected so that they reconnect to the real stream.
