#!/usr/bin/env bash
# Format, lint, tests, and the wasm check of the Worker. Runs in the container; nothing is installed on the host.
# `./test.sh live` runs the built Worker against a stand-in for BMKG instead: failures, restart, delay (10 minutes).
set -euo pipefail
source "$(dirname "$0")/container.sh"

if [ "${1:-}" = live ]; then
  copy_to live
  docker exec -w /work/live -e CARGO_TARGET_DIR=/target/live \
    -e BMKG_BASE=http://127.0.0.1:9900 -e GFZ_BASE=http://127.0.0.1:9900 $box sh -c \
    'rm -rf /tmp/fake-state; node tests/live/fake-bmkg.mjs & fake=$!; node tests/live/check.mjs; code=$?; kill $fake; exit $code'
  exit
fi

copy_to test
run() { docker exec -w /work/test $box "$@"; }
run cargo fmt --check
run cargo clippy --quiet --all-targets -- -D warnings
run cargo clippy --quiet --target wasm32-unknown-unknown -- -D warnings
run cargo test --quiet
