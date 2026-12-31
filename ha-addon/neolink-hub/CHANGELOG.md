# Changelog

The add-on version is the neolink-hub version it runs. See the
[neolink-hub changelog](https://github.com/calebdame/neolink-hub/blob/master/CHANGELOG.md)
for the changes in neolink-hub itself.

## 0.6.3-hub.3

- One corrupt or unknown camera message no longer drops the connection.
- A slow stream no longer holds up the camera's other streams.
- Requests, address lookup and login have time limits, so a camera that hangs
  is tried again.
- Per camera `wake_delay` option for the delays after login.
- The health check tells a frozen neolink from a working one.

## 0.6.3-hub.2

- Restart a camera stream that is connected but sends no frames, for example
  after the camera dropped off Wi-Fi and came back.

## 0.6.3-hub.1

- Per camera `audio` option to serve video-only streams.
- First version of the add-on: runs the multi-arch neolink-hub image
  (aarch64 and amd64) and generates `neolink.toml` from the add-on options.
