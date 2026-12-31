#!/usr/bin/env bash
set -euo pipefail

export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-12.0}"
intel=x86_64-apple-darwin
arm=aarch64-apple-darwin
out=target/macos-universal/release

cargo build --release --locked -p daw -p daw-plugins --target "$intel" --target "$arm"
mkdir -p "$out"
for binary in daw libdaw_plugins.dylib; do
  lipo -create "target/$intel/release/$binary" "target/$arm/release/$binary" -output "$out/$binary"
  lipo "$out/$binary" -verify_arch x86_64 arm64
done
