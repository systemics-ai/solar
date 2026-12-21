# Solar Browser

A native, Metal-accelerated Rust AI browser for macOS built on **GPUI 0.3**, **macOS Liquid Glass vibrancy**, **out-of-process Chromium + Chrome DevTools Protocol (CDP)**, and a **multi-harness agent runtime**.

## Highlights

- **Native macOS Liquid Glass UI** — Translucent desktop vibrancy (`WindowBackgroundAppearance::Blurred`), specular glass capsules, inset rounded viewport framing, and full **Light & Dark Mode** parity that automatically syncs with macOS System Appearance (`⌘⇧T` to toggle manually, synced live to rendered pages via `prefers-color-scheme`).
- **Out-of-process Chromium over CDP** — Auto-discovers local Google Chrome / Chromium (or `SOLAR_CHROME_BIN`), streams Retina-scaled BGRA viewport frames into GPUI's Metal renderer, supports lazy/hibernated background tabs, automatic crash recovery, and persistent session profiles.
- **Native Browser Chrome** — Pill tab strip with `⌘1–9` / `⌃Tab` / window detachment (`⌘⇧N`), centered Liquid Glass omnibox (`⌘L`), persistent bookmarks & collapsible bookmarks bar (`⌘D` / `⌘⇧B`), floating Find Bar (`⌘F`), and live CDP download manager (`⌘⇧J`).
- **Multi-Harness AI Agent Inspector (`⌘⇧A`)**:
  1. **Freehand** — Single `bash` tool inside an isolated session workspace (`~/.solar/sessions/<id>/`) or optional Docker sandbox (`ubuntu:24.04`), editable `transcript.jsonl`, live `[meter: ...]` telemetry, and active-tab `browser_context.json` + `SOLAR_CDP_URL`.
  2. **Browser Agent** — Structured CDP tool loop (`navigate`, `extract_page`, `click_point`, `type_text`, `scroll`, `list_tabs`, `open_tab`, `eval_js`).
  3. **External CLI Bridge** — Invokes installed `claude`, `codex`, or `gemini` CLIs with `SOLAR_CDP_URL`, `SOLAR_ACTIVE_URL`, and `SOLAR_CONTEXT_FILE` injected.

## Install on macOS

Download the latest release from [GitHub Releases](https://github.com/systemics-ai/solar/releases):

- **`Solar-0.1.0-arm64.dmg`** — Open and drag **Solar.app** into **Applications**.
- **`Solar-0.1.0-arm64.pkg`** — Double-click to run the guided macOS Installer (installs to `/Applications/Solar.app`).

> Requires macOS 14.0+ (Apple Silicon) and a local Chrome/Chromium installation (or `SOLAR_CHROME_BIN`).

## Workspace Architecture

| Crate | Purpose |
| --- | --- |
| `crates/solar-cdp` | Async multiplexed Chrome DevTools Protocol client over WebSocket (`Page`, `Target`, `Emulation`, `Runtime`, `Accessibility`, `Input`, `Browser` domains). |
| `crates/solar-engine` | Out-of-process Chromium host launcher, profile lock & crash recovery, lazy/hibernated tabs, Retina BGRA frame decoder, and DOM/AX context extractor. |
| `crates/solar-agent` | Multi-provider LLM clients (Built-in Local, Anthropic, OpenAI, Gemini, Ollama) and Freehand, Browser Agent, and External CLI harnesses. |
| `crates/solar-app` | Native GPUI Metal macOS browser with Liquid Glass chrome, Light/Dark themes, interactive text inputs, Find Bar, Bookmarks, Downloads, and floating Agent Inspector. |

## Build from Source

Requires Rust nightly (`rust-toolchain.toml` pins `nightly`) and Xcode's Metal toolchain (`xcodebuild -downloadComponent MetalToolchain`).

```bash
# Run workspace tests
cargo test --workspace

# Run Solar directly (supports optional --url <url> and --theme light|dark)
cargo run -p solar-app

# Build release Solar.app + .dmg + .pkg + SHA256SUMS.txt in target/solar/
bash scripts/package_macos.sh release
```

For Apple Developer ID distribution signing, pass `SIGN_IDENTITY="Developer ID Application: ..."` and `INSTALLER_IDENTITY="Developer ID Installer: ..."`.

### Optional Provider Environment Variables

- `ANTHROPIC_API_KEY` — Anthropic Claude (`claude-sonnet-4-20250514`)
- `OPENAI_API_KEY` (and optional `OPENAI_BASE_URL`) — OpenAI (`gpt-4.1`)
- `GEMINI_API_KEY` — Google Gemini (`gemini-2.5-pro`)
- `OLLAMA_BASE_URL` — Local Ollama (`http://127.0.0.1:11434/v1`)
- `SOLAR_CHROME_BIN` — Custom Chromium/Chrome binary path

## Keyboard Shortcuts (macOS)

- `⌘L` — Focus omnibox
- `⌘T` / `⌘W` — New tab / Close tab
- `⌘1`–`⌘9` / `⌃Tab` / `⌃⇧Tab` — Switch tabs
- `⌘⇧N` — Detach active tab to new window
- `⌘R` / `⌘[` / `⌘]` — Reload / Back / Forward
- `⌘F` / `⌘G` / `⌘⇧G` — Find in page / Next / Previous
- `⌘D` / `⌘⇧B` — Bookmark page / Toggle Bookmarks Bar
- `⌘⇧J` — Toggle Downloads popover
- `⌘⇧A` — Toggle Solar Agents inspector
- `⌘⇧T` — Toggle Dark / Light mode
- `⌘Q` — Quit Solar

## License

Apache License 2.0 — see [LICENSE](LICENSE).
