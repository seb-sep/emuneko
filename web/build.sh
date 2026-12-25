#!/bin/sh
# Build the web POC into web/dist. Serve it with:
#   python3 -m http.server -d web/dist 8080
set -eu
cd "$(dirname "$0")"
cargo build -p emuneko-web --release --target wasm32-unknown-unknown
rm -rf dist
wasm-bindgen --target web --no-typescript --out-dir dist/pkg \
    ../target/wasm32-unknown-unknown/release/emuneko_web.wasm
cp index.html ../assets/logo.svg dist/
echo "built web/dist"
