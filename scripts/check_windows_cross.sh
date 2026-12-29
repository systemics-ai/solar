#!/usr/bin/env bash
# Cross-check Solar's Windows (x86_64-pc-windows-msvc) build from macOS/Linux using cargo-xwin
# and optionally validate the NSIS installer script via makensis.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CEF_WIN_PATH="${CEF_PATH:-$HOME/.local/share/cef-158-win-x64}"

# Put rustup nightly FIRST, followed by Homebrew keg-only LLVM / LLD and ~/.cargo/bin
for dir in \
  "$HOME/.cargo/bin" \
  "/opt/homebrew/bin" \
  "/opt/homebrew/opt/lld/bin" \
  "/opt/homebrew/opt/lld@22/bin" \
  "/opt/homebrew/opt/llvm/bin" \
  "$HOME/.rustup/toolchains/nightly-x86_64-unknown-linux-gnu/bin" \
  "$HOME/.rustup/toolchains/nightly-aarch64-apple-darwin/bin"
do
  if [ -d "$dir" ]; then
    export PATH="$dir:$PATH"
  fi
done

if [ -x "$HOME/.rustup/toolchains/nightly-aarch64-apple-darwin/bin/rustc" ]; then
  export RUSTC="$HOME/.rustup/toolchains/nightly-aarch64-apple-darwin/bin/rustc"
  export CARGO="$HOME/.rustup/toolchains/nightly-aarch64-apple-darwin/bin/cargo"
fi

export CEF_PATH="$CEF_WIN_PATH"
echo "==> Running cargo xwin check --workspace --tests --target x86_64-pc-windows-msvc"
echo "    CEF_PATH=$CEF_PATH"
cargo xwin check --workspace --tests --target x86_64-pc-windows-msvc --xwin-arch x86_64

if command -v makensis >/dev/null 2>&1; then
  echo "==> makensis found ($(makensis -VERSION)); you can also validate installer/windows/solar.nsi"
else
  echo "==> Tip: install makensis (brew install makensis) to validate installer/windows/solar.nsi locally."
fi
