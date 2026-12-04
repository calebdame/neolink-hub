#!/bin/sh

ulimit -n 65535

# Home Assistant add-on: build the config and the environment from the
# add-on options (see ha-addon/neolink-hub).
if [ -n "${NEO_LINK_HA_ADDON:-}" ] && [ -f /data/options.json ]; then
  /usr/local/bin/ha-addon-config /data/options.json /etc/neolink.toml || exit 1
  log_level=$(jq -r '.log_level // "info"' /data/options.json)
  export RUST_LOG="${RUST_LOG:-$log_level}"
  threads=$(jq -r '.worker_threads // 0' /data/options.json)
  if [ "$threads" -gt 0 ]; then
    export TOKIO_WORKER_THREADS="$threads"
  fi
  if [ "$(jq -r '.low_memory // false' /data/options.json)" = "true" ]; then
    export _RJEM_MALLOC_CONF="${_RJEM_MALLOC_CONF:-narenas:1}"
  fi
fi

echo "Running: ${*}"
# Run the command as a child and forward TERM/INT to it, so that
# `podman stop` / `docker stop` stops neolink promptly instead of
# waiting for the timeout and sending SIGKILL.
"$@" &
child=$!
trap 'kill -TERM "$child" 2>/dev/null' TERM INT
wait "$child"
status=$?
# wait again in case the first wait was interrupted by the trap
wait "$child" 2>/dev/null && status=$?
exit "$status"
