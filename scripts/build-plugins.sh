#!/bin/sh
# Builds the example plugins. The results are kept in the repository: plugins/*.wasm.
# Needs: rustup target add wasm32-unknown-unknown
set -e
cd "$(dirname "$0")/../plugins"
# No paths of this computer in the programs.
RUSTFLAGS="--remap-path-prefix=$PWD=. --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=cargo -C link-arg=-zstack-size=131072" \
  cargo build --release --locked --target wasm32-unknown-unknown
cp target/wasm32-unknown-unknown/release/wad.wasm target/wasm32-unknown-unknown/release/dbf.wasm .
