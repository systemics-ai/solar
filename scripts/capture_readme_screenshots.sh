#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="$ROOT/docs/assets"

APP_BUNDLE="/Applications/Solar.app"
if [[ ! -d "$APP_BUNDLE" ]]; then
  APP_BUNDLE="$ROOT/target/solar/Solar.app"
fi
if [[ ! -d "$APP_BUNDLE" ]]; then
  echo "Error: Solar.app not found at /Applications/Solar.app or $ROOT/target/solar/Solar.app" >&2
  exit 1
fi

IS_LOCKED="$(swift -e '
import CoreGraphics
let d = CGSessionCopyCurrentDictionary() as? [String: Any] ?? [:]
let locked = (d["CGSSessionScreenIsLocked"] as? Int) ?? ((d["CGSSessionScreenIsLocked"] as? Bool).map { $0 ? 1 : 0 } ?? 0)
print(locked)
')"

if [[ "$IS_LOCKED" == "1" ]]; then
  echo "Error: macOS screen is currently locked (CGSSessionScreenIsLocked=1). Unlock your Mac and re-run this script." >&2
  exit 1
fi

mkdir -p "$OUT_DIR"

capture_shot() {
  local filename="$1"
  shift
  local dest="$OUT_DIR/$filename"

  pkill -x solar 2>/dev/null || true
  sleep 1

  open -a "$APP_BUNDLE" --args "$@"
  sleep 2.5

  local win_id
  win_id="$(swift -e '
import CoreGraphics
let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
for w in list {
    let owner = (w[kCGWindowOwnerName as String] as? String) ?? ""
    let bounds = (w[kCGWindowBounds as String] as? [String: Any]) ?? [:]
    let width = (bounds["Width"] as? Double) ?? 0
    if owner.lowercased() == "solar" && width >= 1200 {
        print(w[kCGWindowNumber as String] ?? "")
        break
    }
}
')"

  if [[ -z "$win_id" ]]; then
    pkill -x solar 2>/dev/null || true
    echo "Error: Could not find on-screen Solar window (width >= 1200) for $filename" >&2
    exit 1
  fi

  screencapture -x -o -l "$win_id" "$dest"
  echo "Captured $dest (window $win_id)"

  local pid
  pid="$(pgrep -x solar | head -n 1 || true)"
  if [[ -n "$pid" ]]; then
    kill -TERM "$pid" 2>/dev/null || true
    sleep 1
  fi
}

capture_shot "solar-dark-chat.png" --url solar://newtab --theme dark
capture_shot "solar-light-mode.png" --url solar://newtab --theme light
capture_shot "solar-agent-launcher.png" --url solar://newtab --theme dark --panel launcher
capture_shot "solar-oauth-providers.png" --url solar://newtab --theme dark --panel providers

echo "All 4 README screenshots captured in $OUT_DIR"
