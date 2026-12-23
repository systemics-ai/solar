#!/usr/bin/env bash
# Idempotently fetch and unpack the CEF 158 macOS arm64 distribution into CEF_PATH.
set -euo pipefail

CEF_CRATE_VERSION="${CEF_CRATE_VERSION:-158.1.1+158.0.7}"
CEF_PATH="${CEF_PATH:-$HOME/.local/share/cef-158}"
FRAMEWORK_BIN="$CEF_PATH/Chromium Embedded Framework.framework/Chromium Embedded Framework"

if [ -f "$FRAMEWORK_BIN" ]; then
  echo "CEF already present at $CEF_PATH"
  file "$FRAMEWORK_BIN"
  exit 0
fi

if [ -d "$HOME/.rustup/toolchains/nightly-aarch64-apple-darwin/bin" ]; then
  export PATH="$HOME/.rustup/toolchains/nightly-aarch64-apple-darwin/bin:$PATH"
fi

echo "==> Exporting CEF ${CEF_CRATE_VERSION} to ${CEF_PATH}..."
mkdir -p "$CEF_PATH"

if ! command -v export-cef-dir >/dev/null 2>&1; then
  cargo install --locked export-cef-dir --version "$CEF_CRATE_VERSION"
fi

export-cef-dir --force "$CEF_PATH"

if [ ! -f "$FRAMEWORK_BIN" ]; then
  echo "ERROR: Expected CEF framework binary missing at $FRAMEWORK_BIN" >&2
  exit 1
fi

echo "==> Verified CEF framework:"
file "$FRAMEWORK_BIN"
