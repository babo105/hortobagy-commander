#!/bin/sh
# Builds the plugins. The results are kept in the repository: plugins/*.wasm.
# Needs: rustup target add wasm32-unknown-unknown
set -e
cd "$(dirname "$0")/../plugins"
# No paths of this computer in the programs.
RUSTFLAGS="--remap-path-prefix=$PWD=. --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=cargo -C link-arg=-zstack-size=1048576" \
  cargo build --release --locked --target wasm32-unknown-unknown
for p in wad dbf word excel pdf; do
  cp "target/wasm32-unknown-unknown/release/$p.wasm" .
  chmod 644 "$p.wasm"
done
