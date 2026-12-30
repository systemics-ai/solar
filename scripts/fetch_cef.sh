#!/usr/bin/env bash
# Idempotently fetch and unpack the CEF 158 distribution (macOS or Linux) into CEF_PATH.
set -euo pipefail

CEF_CRATE_VERSION="${CEF_CRATE_VERSION:-158.1.1+158.0.7}"
CEF_PATH="${CEF_PATH:-$HOME/.local/share/cef-158}"

OS="$(uname -s)"
ARCH="$(uname -m)"

case "$OS" in
  Darwin)
    case "$ARCH" in
      arm64|aarch64) TARGET="aarch64-apple-darwin" ;;
      x86_64) TARGET="x86_64-apple-darwin" ;;
      *) echo "ERROR: Unsupported macOS arch: $ARCH" >&2; exit 1 ;;
    esac
    FRAMEWORK_BIN="$CEF_PATH/Chromium Embedded Framework.framework/Chromium Embedded Framework"
    if [ -f "$FRAMEWORK_BIN" ]; then
      echo "CEF already present at $CEF_PATH"
      file "$FRAMEWORK_BIN"
      exit 0
    fi
    if [ -d "$HOME/.rustup/toolchains/nightly-${TARGET}/bin" ]; then
      export PATH="$HOME/.rustup/toolchains/nightly-${TARGET}/bin:$PATH"
    fi
    ;;
  Linux)
    case "$ARCH" in
      x86_64) TARGET="x86_64-unknown-linux-gnu" ;;
      aarch64|arm64) TARGET="aarch64-unknown-linux-gnu" ;;
      *) echo "ERROR: Unsupported Linux arch: $ARCH" >&2; exit 1 ;;
    esac
    FRAMEWORK_BIN="$CEF_PATH/libcef.so"
    if [ -f "$FRAMEWORK_BIN" ] && [ -f "$CEF_PATH/include/cef_api_versions.h" ] && [ -f "$CEF_PATH/locales/en-US.pak" ]; then
      echo "CEF already present at $CEF_PATH"
      file "$FRAMEWORK_BIN"
      exit 0
    fi
    if [ -d "$HOME/.rustup/toolchains/nightly-${TARGET}/bin" ]; then
      export PATH="$HOME/.rustup/toolchains/nightly-${TARGET}/bin:$PATH"
    fi
    ;;
  *)
    echo "ERROR: Unsupported OS for fetch_cef.sh: $OS (use scripts/fetch_cef.ps1 on Windows)" >&2
    exit 1
    ;;
esac

echo "==> Exporting CEF ${CEF_CRATE_VERSION} (${TARGET}) to ${CEF_PATH}..."
mkdir -p "$CEF_PATH"

if ! command -v export-cef-dir >/dev/null 2>&1; then
  cargo install --locked export-cef-dir --version "$CEF_CRATE_VERSION"
fi

if [ "$OS" = "Linux" ]; then
  export-cef-dir -t "$TARGET" --force "$CEF_PATH"
else
  export-cef-dir --force "$CEF_PATH"
fi

if [ ! -f "$FRAMEWORK_BIN" ]; then
  echo "ERROR: Expected CEF binary missing at $FRAMEWORK_BIN" >&2
  exit 1
fi

echo "==> Verified CEF binary:"
file "$FRAMEWORK_BIN"
