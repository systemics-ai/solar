# Solar

**A native macOS agent-first browser built in Rust with GPUI, macOS Liquid Glass, embedded Seatbelt-sandboxed Chromium 158 (CEF), Touch ID + 1Password autofill, hierarchical multi-agent swarms, RLHF feedback optimization, and a 17-tool native MCP server for rapid browser automation.**

[![Release v0.1.2](https://img.shields.io/github/v/release/systemics-ai/solar?color=f59e0b&label=macOS%20arm64)](https://github.com/systemics-ai/solar/releases/latest)
[![License: MITNC-1.0](https://img.shields.io/badge/License-MITNC--1.0-amber.svg)](LICENSE)

<p align="center">
  <img src="docs/assets/solar-dark-chat.png" alt="Solar Browser — Dark Liquid Glass with Solar Agents" width="100%" />
</p>

<details>
<summary><strong>Preview Light Mode (macOS Liquid Glass)</strong></summary>
<p align="center">
  <img src="docs/assets/solar-light-mode.png" alt="Solar Browser — Light Liquid Glass mode" width="100%" />
</p>
</details>

---

## Highlights

- **Native macOS Liquid Glass Chrome (GPUI)** — Hardware-accelerated translucent chrome (`WindowBackgroundAppearance::Blurred`) with **Light & Dark Mode** parity synced automatically with macOS appearance.
- **Embedded Headed Chromium 158 (CEF) with Seatbelt Sandbox** — Renders directly into Metal `CALayer` views with sandboxed renderer/GPU/plugin/alert helpers, split least-privilege helper entitlements, `RequestHandler` TLS enforcement & crash detection, safe non-overwriting downloads, linked OAuth popups, persistent session restore, browsing history (`⌘⌥T` reopen closed tab), Clear Browsing Data (`⌘⇧⌫`), bookmarks, find-in-page (`⌘F`), and isolated multi-window tab detach (`⌘⇧N`).
- **Touch ID, Passkeys & 1Password Integration** — Safari-style inline autofill menu anchored under login/signup/2FA inputs, macOS Data Protection Keychain (`kSecUseDataProtectionKeychain` + `UserPresence` ACL) with legacy Git CLI token filtering, native CEF WebAuthn Touch ID passkeys, 1Password CLI/app Touch ID autofill/TOTP/save, and 19-char strong password generation.
- **Multi-Agent Swarm Profiles & RLHF Feedback** — Hierarchical coordinator/critic/worker swarm profiles (`research`, product comparison, solution landscape evaluation), streaming agent chat with human-readable Markdown rendering, borderless icon controls, and thumbs up/down feedback optimization.
- **Discovered-Model Enum Pickers & Authenticated Control API** — Live `/models` discovery and CLI model catalog enums across **Gemini (Antigravity)**, **ChatGPT**, **OpenRouter**, **Kimi**, **DeepSeek**, **Z.ai**, **Qwen**, **Ollama**, and custom OpenAI-compatible endpoints, plus a `0600` bearer-token-authenticated loopback control API with cross-origin CSRF rejection.
- **17-Tool Native MCP Server & Rapid Batch Runner (`solar-mcp`)** — Zero-dependency Rust MCP server and CLI attaching in `<10ms` over persistent CDP sessions, including `solar_run_steps` / `solar-mcp run` to execute multi-step flows in one round-trip.

---

## Screenshots

| Launch CLI Harnesses & Custom Tools (`+`) | Built-in AI Providers, OAuth & Model Selector |
| :---: | :---: |
| <img src="docs/assets/solar-agent-launcher.png" alt="Launch Agent Session sheet" width="100%" /> | <img src="docs/assets/solar-oauth-providers.png" alt="AI Providers and OAuth sheet" width="100%" /> |

---

## Built-in AI Providers & Auth

All cloud endpoints default to US / international API hosts, and credentials are stored locally at `~/Library/Application Support/Solar/provider_auth.json` (atomic `0600` write, redacted `Debug`) or resolved automatically from your environment / shell profile (`~/.zshrc`, `~/.zprofile`, `~/.env`).

| Provider | Authentication | Endpoint |
| --- | --- | --- |
| **Gemini (Antigravity)** | Antigravity (`agy`) OAuth bridge or `GEMINI_API_KEY` | `https://generativelanguage.googleapis.com/v1beta` |
| **OpenRouter** | Native PKCE OAuth or `OPENROUTER_API_KEY` + live model enum | `https://openrouter.ai/api/v1` |
| **Kimi** | RFC 8628 Device OAuth (`auth.kimi.com`) or `KIMI_API_KEY` | `https://api.kimi.com/coding/v1` / `https://api.moonshot.ai/v1` |
| **Qwen** | RFC 8628 Device OAuth + PKCE (`chat.qwen.ai`) or `QWEN_API_KEY` | `https://portal.qwen.ai/v1` / `https://dashscope-intl.aliyuncs.com/compatible-mode/v1` |
| **ChatGPT** | Sign-in / `OPENAI_API_KEY` / `~/.codex/auth.json` | `https://api.openai.com/v1` (or `OPENAI_BASE_URL`) |
| **DeepSeek** | Sign-in / `DEEPSEEK_API_KEY` | `https://api.deepseek.com/v1` |
| **Z.ai** | Sign-in / `ZAI_API_KEY` | `https://api.z.ai/api/paas/v4` |
| **Any OpenAI-Compatible** | `+ Add Endpoint` presets (LM Studio, Groq, Together, Fireworks, vLLM, LiteLLM), optional `$ENV_VAR` key, live `Fetch /models` | Any `/v1/chat/completions` base URL |
| **Ollama / Local** | Local daemon or zero-dependency built-in planner | `http://127.0.0.1:11434/v1` |

---

## Agent MCP Server, Skill & Rapid Automation (`solar-mcp`)

Whenever Solar runs, it writes its active CDP endpoint and a random per-launch `control_token` to `~/Library/Application Support/Solar/runtime.json` (`0600`). The bundled native Rust binary `/Applications/Solar.app/Contents/MacOS/solar-mcp` authenticates automatically and attaches in `<10ms`.

### Install the MCP Server & Agent Skill

```bash
bash scripts/install_agent_plugin.sh
```

This installs/updates:
- `~/.local/bin/solar-mcp` — Native MCP stdio server & rapid CLI runner (ad-hoc signed on Apple Silicon)
- `solar-browser/SKILL.md` across `~/.agents/skills`, `~/.gemini/config/skills`, `~/.gemini/antigravity/skills`, `~/.gemini/antigravity-cli/skills`, `~/.codex/skills`, `~/.cursor/skills`, and `~/.config/opencode/skills`
- `solar` MCP server registration for **Antigravity / Orca**, **Codex**, **Cursor**, and **OpenCode**

### 17 MCP Tools Exposed by `solar-mcp`

- `solar_status` / `solar_list_tabs` — Inspect live Solar status, CDP URL, and open tabs
- `solar_open_tab` / `solar_activate_tab` / `solar_close_tab` / `solar_navigate` — Manage isolated tabs and wait for DOM readiness
- `solar_snapshot` — Structured UI map with URL, headings, visible text excerpt, and numbered interactive DOM controls with CSS selectors and `(x, y)` centers
- `solar_click` / `solar_type` / `solar_press_key` / `solar_scroll` / `solar_select` — Drive real CDP mouse (by selector, text, 1-based snapshot index, or coordinates), text insertion, keyboard events, scrolling, `<select>` dropdowns, and checkbox/radio toggles
- `solar_wait_for` — Deterministic polling wait for CSS selector, visible text, or URL substring
- `solar_assert_ui` — Batch UI assertions (`url_contains`, `title_contains`, `text_visible`, `text_not_visible`, `selectors_exist`, `input_values`) in one round-trip
- `solar_run_steps` — Execute a batch of actions sequentially over one persistent CDP session in a single round-trip
- `solar_eval` / `solar_screenshot` — Run JS or capture PNG screenshots returned directly as MCP image blocks

### Fast Declarative UI Test Suites

```bash
solar-mcp test examples/ui-smoke-test.json
```

---

## Installation

### macOS (Apple Silicon)

Download the latest macOS installer from [GitHub Releases](https://github.com/systemics-ai/solar/releases/latest):

- **`Solar-0.1.2-arm64.dmg`** — Styled HiDPI drag-to-Applications disk image (`installer/macos/build_dmg.sh`)
- **`Solar-0.1.2-arm64.pkg`** — Native macOS installer package (embeds `MITNC-1.0` license)
- **`SHA256SUMS.txt`** — Release verification checksums

> **Requirement:** macOS 14.0+ on Apple Silicon (`arm64`). Chromium Embedded Framework 158 is bundled inside `Solar.app`.
> **Preview Note:** Before Developer ID notarization credentials are configured in CI, if macOS Gatekeeper flags a browser-downloaded build on first launch, run `xattr -dr com.apple.quarantine /Applications/Solar.app` once (or Right-click → Open).

### Windows (x64)

Windows builds produce a per-user NSIS installer and portable archive via the `windows-build-and-installer` GitHub Actions job (see [`docs/WINDOWS-PORT.md`](docs/WINDOWS-PORT.md) for the full porting evaluation and roadmap):

- **`Solar-0.1.2-x64-setup.exe`** — NSIS Modern UI 2 installer (no admin prompt; registers `solar://`, Start Menu, Default Apps, and clean uninstaller)
- **`Solar-0.1.2-x64-portable.zip`** — Standalone portable folder including `solar.exe`, `solar-helper.exe`, `solar-mcp.exe`, and CEF 158 DLLs
- **`SHA256SUMS-windows.txt`** — Release verification checksums

> **Requirement:** Windows 10 21H2+ or Windows 11 (`x64`) with Direct3D 11 (`FL 11_0`). On Windows, embedded CEF 158 runs in windowless OSR mode (`Ctrl+L`, `Ctrl+T`, `Ctrl+W`, `Ctrl+Shift+T`, `Ctrl+Shift+A`, `Ctrl+\` autofill via Windows Credential Manager / 1Password CLI). To register `solar-mcp.exe` and the `solar-browser` skill locally on Windows, run `pwsh install_agent_plugin.ps1` from the install folder.

### Linux (x64)

- **`Solar-0.1.2-linux-x86_64.tar.gz`** — Portable archive with embedded CEF 158 and `.desktop` launcher (built via `linux-build-and-test`)
- **`SHA256SUMS-linux.txt`** — Release verification checksums

---

## Building from Source

### macOS

Requires Rust nightly (`nightly-aarch64-apple-darwin`) and Xcode Command Line Tools on macOS:

```bash
git clone https://github.com/systemics-ai/solar.git
cd solar

# Fetch bundled CEF 158 framework once (~180MB)
bash scripts/fetch_cef.sh

# Run all workspace unit tests across all crates
CEF_PATH="$HOME/.local/share/cef-158" cargo test --workspace

# Build release portable Solar.app, verified HiDPI Solar.dmg, Solar.pkg, and SHA256SUMS*.txt
# Optional: SIGN_IDENTITY="Developer ID Application: ..." INSTALLER_IDENTITY="Developer ID Installer: ..." APPLE_NOTARY_PROFILE="..."
bash scripts/package_macos.sh release

# Or build & end-to-end verify only the official macOS DMG installer
bash installer/macos/build_dmg.sh
```

### Windows

Requires Rust nightly (`nightly-x86_64-pc-windows-msvc`), Visual Studio Build Tools with C++ & Windows SDK (`fxc.exe` for GPUI D3D11 HLSL shaders), CMake/Ninja, and [NSIS 3](https://nsis.sourceforge.io/) (`choco install nsis -y` or `winget install NSIS.NSIS`):

```powershell
git clone https://github.com/systemics-ai/solar.git
cd solar

# Fetch Windows CEF 158 runtime
pwsh scripts/fetch_cef.ps1

# Run workspace unit tests
cargo test --workspace

# Build release solar.exe, solar-helper.exe, solar-mcp.exe, portable ZIP & NSIS setup.exe
# Optional signing: $env:WINDOWS_PFX_PATH="..."; $env:WINDOWS_PFX_PASSWORD="..." (or $env:WINDOWS_SIGN_THUMBPRINT="...")
pwsh scripts/package_windows.ps1 release
```

From macOS/Linux, you can also type-check the Windows target with `bash scripts/check_windows_cross.sh` (using `cargo-xwin`). Note that release `solar.exe` builds require real `fxc.exe`-compiled `.cso` shaders (exported automatically by CI as `gpui-d3d11-shaders-x64` for `GPUI_SHADERS_DIR`).

### Linux (x86_64 / arm64)

Requires Rust nightly (`rust-toolchain.toml`, needed by `gpui 0.3.0`), Wayland/X11 + Vulkan + Fontconfig/FreeType + GTK3/NSS/GBM development libraries, and optional `libsecret` (`secret-tool`) for OS keyring autofill/save:

```bash
git clone https://github.com/systemics-ai/solar.git
cd solar

# Fetch Linux CEF 158 runtime once (~180MB) into ~/.local/share/cef-158
bash scripts/fetch_cef.sh

# Run all workspace unit tests across all crates
CEF_PATH="$HOME/.local/share/cef-158" cargo test --workspace

# Build & run locally (embedded CEF 158 OSR + GPUI Wayland/X11 Vulkan)
CEF_PATH="$HOME/.local/share/cef-158" cargo build -p solar-app -p solar-cef-helper -p solar-mcp
./target/debug/solar

# Or package a portable tarball + .desktop launcher
bash scripts/package_linux.sh release
```

> **Linux Notes:** Embedded Chromium 158 runs in windowless OSR mode (`Ctrl+L`, `Ctrl+T`, `Ctrl+W`, `Ctrl+Shift+T`, `Ctrl+Shift+A`, `Ctrl+\` autofill via Linux Secret Service `secret-tool`, 1Password CLI, Bitwarden CLI, or `pass`). `$ORIGIN` rpath is embedded so `solar` and `solar-helper` find `libcef.so` automatically beside the binaries without `LD_LIBRARY_PATH`. To register `solar-mcp` and the `solar-browser` skill locally, run `bash scripts/install_agent_plugin.sh`.

---

## Workspace Architecture

| Crate | Role |
| --- | --- |
| [`crates/solar-cdp`](crates/solar-cdp) | Native async WebSocket Chrome DevTools Protocol client |
| [`crates/solar-engine`](crates/solar-engine) | Native CEF/CDP engine state, isolated detached window handles, authenticated loopback control API, and `0600` `runtime.json` discovery |
| [`crates/solar-cef-helper`](crates/solar-cef-helper) | Seatbelt-sandboxed CEF 158 subprocess helper executable (`Renderer`, `GPU`, `Plugin`, `Alerts`, utility) |
| [`crates/solar-agent`](crates/solar-agent) | Streaming agent harnesses (External CLI, Custom CLI, Freehand, Hierarchical Swarm), CSRF-validated OAuth, RLHF feedback store, HTTP timeouts, and process-group cleanup |
| [`crates/solar-app`](crates/solar-app) | Native GPUI desktop browser shell, Liquid Glass Dark/Light theme, CEF 158 runtime & handlers, Touch ID / 1Password autofill, session/history persistence, and Markdown renderer |
| [`crates/solar-mcp`](crates/solar-mcp) | Native Rust 17-tool MCP JSON-RPC 2.0 stdio server, batch step runner, and declarative UI test runner |

---

## License

Licensed under the [MIT + NO CLAUDE License (MITNC-1.0)](LICENSE).
