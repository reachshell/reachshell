#!/usr/bin/env bash
# Starts the app on the display that is there, and checks that it stays up for 5
# seconds and, once it gets SIGTERM, ends within 10 with exit code 0. Usage:
#
#   xvfb-run --auto-servernum packaging/check-display.sh <program>
set -euo pipefail

"$1" &
app=$!
sleep 5
if ! kill -0 "$app"; then
  code=0
  wait "$app" || code=$?
  echo "WRONG: it did not stay up, exit code $code"
  exit 1
fi
echo 'it stayed up for 5 seconds'

kill -TERM "$app"
# One that does not end is killed, which gives another exit code than 0.
(sleep 10 && kill -KILL "$app") > /dev/null 2>&1 &
timer=$!
code=0
wait "$app" || code=$?
kill "$timer" 2> /dev/null || true
echo "SIGTERM ended it with exit code $code"
[ "$code" = 0 ]
