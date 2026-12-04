#!/bin/sh

ulimit -n 65535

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
