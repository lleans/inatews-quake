#!/usr/bin/env bash
# The deploy command in Cloudflare's dashboard (Workers Builds). Its build machine has Node but no Rust.
# rustup fetches the version in rust-toolchain.toml by itself; worker-build is the same as in the Dockerfile.
# Arguments go to wrangler, for example --dry-run.
set -euo pipefail

curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs |
  sh -s -- -y --profile minimal --default-toolchain none
. "$HOME/.cargo/env"
cargo install worker-build --version 0.9.0 --locked
npx wrangler deploy "$@"
