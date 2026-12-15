#!/bin/sh
# Write a neolink.toml from the options of the Home Assistant add-on.
#
# Usage: ha-addon-config.sh <options.json> <neolink.toml>
#
# The Home Assistant Supervisor stores the add-on options as JSON in
# /data/options.json. jq turns every string into a JSON string literal,
# which is also a valid TOML basic string.
set -eu

options=$1
out=$2

jq -r '
  def s: tojson;
  def kv(k; v): if v == null or v == "" then empty else "\(k) = \(v | s)" end;
  "# Generated from the Home Assistant add-on options; edits are overwritten.",
  "bind = \(if (.bind // "") == "" then "0.0.0.0" else .bind end | s)",
  "bind_port = \(.port // 8554)",
  "",
  "[stream_hub]",
  "gop_max_frames = \(.gop_max_frames // 600)",
  "gop_max_bytes = \((.gop_max_mib // 16) * 1048576 | floor)",
  "",
  (.users // [] | .[] |
    "[[users]]",
    kv("name"; .name),
    kv("pass"; .password),
    ""),
  (.cameras // [] | .[] |
    "[[cameras]]",
    kv("name"; .name),
    kv("username"; .username),
    kv("password"; .password),
    kv("address"; .address),
    kv("uid"; .uid),
    kv("stream"; .stream),
    (if .audio == false then "audio = false" else empty end),
    (if .wake_delay == null then empty else "wake_delay = \(.wake_delay)" end),
    (if .enabled == false then "enabled = false" else empty end),
    "")
' "$options" > "$out"
chmod 600 "$out"

cameras=$(jq '.cameras // [] | length' "$options")
if [ "$cameras" -eq 0 ]; then
  echo "No cameras are configured: add one on the add-on's Configuration tab." >&2
fi
jq -r '.cameras // [] | .[] | select((.address // "") == "" and (.uid // "") == "")
  | "Camera \(.name): set its address or its UID."' "$options" >&2
