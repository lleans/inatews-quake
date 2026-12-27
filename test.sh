#!/usr/bin/env bash
# Format, lint, tests, and the wasm check of the Worker. Runs in the container; nothing is installed on the host.
# `./test.sh live` runs the built Worker against stand-ins for BMKG and the other services instead: failures, restart,
# delay (8 minutes). `./test.sh watchdog` does the same for the owner's alerts, with stand-ins for the webhooks and the
# picture host too (8 minutes).
set -euo pipefail
source "$(dirname "$0")/container.sh"

if [ "${1:-}" = live ]; then
  copy_to live
  docker exec -w /work/live -e CARGO_TARGET_DIR=/target/live \
    -e BMKG_BASE=http://127.0.0.1:9900 -e GFZ_BASE=http://127.0.0.1:9900 -e LISTS_BASE=http://127.0.0.1:9900 $box sh -c \
    'rm -rf /tmp/fake-state; node tests/live/fake-bmkg.mjs & fake=$!; node tests/live/check.mjs; code=$?; kill $fake; exit $code'
  exit
fi

if [ "${1:-}" = watchdog ]; then
  copy_to watchdog
  fake=http://127.0.0.1:9901
  docker exec -w /work/watchdog -e CARGO_TARGET_DIR=/target/watchdog -e PORT=9901 \
    -e BMKG_BASE=$fake -e GFZ_BASE=$fake -e LISTS_BASE=$fake -e HOOK_BASE=$fake -e PICTURE_HOST=$fake $box sh -c \
    'rm -rf /tmp/watchdog-state; node tests/live/fake-bmkg.mjs & fake=$!; node tests/live/watchdog.mjs; code=$?; kill $fake; exit $code'
  exit
fi

copy_to test
run() { docker exec -w /work/test $box "$@"; }
run cargo fmt --check
run cargo clippy --quiet --all-targets -- -D warnings
run cargo clippy --quiet --target wasm32-unknown-unknown -- -D warnings
run cargo test --quiet
