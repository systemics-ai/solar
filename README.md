# Solar

**A native macOS agent-first browser built in Rust with GPUI, macOS Liquid Glass, built-in AI OAuth, live CLI agent harnesses, and a native MCP server for fast UI testing.**

[![Release v0.1.0](https://img.shields.io/github/v/release/systemics-ai/solar?color=f59e0b&label=macOS%20arm64)](https://github.com/systemics-ai/solar/releases/latest)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)

<p align="center">
  <img src="docs/assets/solar-dark-chat.png" alt="Solar Browser — Dark Liquid Glass with streaming Claude Code chat" width="100%" />
</p>

<details>
<summary><strong>Preview Light Mode (macOS Liquid Glass)</strong></summary>
<p align="center">
  <img src="docs/assets/solar-light-mode.png" alt="Solar Browser — Light Liquid Glass mode" width="100%" />
</p>
</details>

---

## Highlights

- **Native macOS Liquid Glass Chrome (GPUI)** — Hardware-accelerated translucent chrome (`WindowBackgroundAppearance::Blurred`) with full **Light & Dark Mode** parity synced automatically with macOS appearance and live webpage `prefers-color-scheme`.
- **Out-of-Process Chromium Engine (CDP)** — Drives an isolated Chromium host over native Rust WebSocket CDP with Retina-scaled screencasting, tab hibernation, automatic crash recovery, bookmarks, downloads, find-in-page (`Cmd+F`), and detachable tab windows.
- **Fluid Streaming Agent Chat** — Conversational sidebar with real-time token streaming, animated 3-dot thinking wave + elapsed timer, auto-scroll to the latest message, multi-thread sessions, and live active-tab context injection (`SOLAR_CDP_URL` + `browser_context.json`).
- **One-Click CLI Agent Launcher & Custom CLI Tools (`+`)** — Automatically detects installed agent CLIs (`Claude Code`, `Antigravity CLI`, `Codex CLI`, `Gemini CLI`) across Homebrew, `~/.local/bin`, Cargo, Bun, and NVM, plus lets you define persistent **Custom CLI Agents** with custom binaries and argument templates (`{prompt}`, `{url}`, `{cdp_url}`, `{context_file}`).
- **Built-in AI Providers, OAuth & Model Picker** — Sign in or connect directly to **Claude**, **ChatGPT**, **Gemini (Antigravity)**, **OpenRouter**, **Kimi**, **DeepSeek**, **Z.ai**, **Qwen**, **Ollama**, and **Local** with US/international endpoints, automatic shell env-var detection, secure local credential storage (`0600`), and per-provider model switching.
- **Native MCP Server, Agent Skill & Fast UI Test Runner (`solar-mcp`)** — Ships with a zero-dependency Rust MCP server (`solar-mcp`), a Claude Code plugin (`.claude-plugin/plugin.json` + `.mcp.json`), and the `solar-browser` skill so external agents can inspect DOM snapshots, click/type, assert UI state, and run declarative UI test suites against Solar in ~200ms.

---

## Screenshots

| Launch CLI Harnesses & Custom Tools (`+`) | Built-in AI Providers, OAuth & Model Selector |
| :---: | :---: |
| <img src="docs/assets/solar-agent-launcher.png" alt="Launch Agent Session sheet" width="100%" /> | <img src="docs/assets/solar-oauth-providers.png" alt="AI Providers and OAuth sheet" width="100%" /> |

---

## Built-in AI Providers & Auth

All cloud endpoints default to US / international API hosts, and credentials are stored locally at `~/Library/Application Support/Solar/provider_auth.json` (`chmod 0600`) or resolved automatically from your environment / shell profile (`~/.zshrc`, `~/.zprofile`, `~/.env`).

| Provider | Authentication | Endpoint |
| --- | --- | --- |
| **Claude** | `claude.ai` OAuth bridge or `ANTHROPIC_API_KEY` | `https://api.anthropic.com` |
| **Gemini (Antigravity)** | Antigravity (`agy`) OAuth bridge or `GEMINI_API_KEY` | `https://generativelanguage.googleapis.com/v1beta` |
| **OpenRouter** | Native PKCE OAuth or `OPENROUTER_API_KEY` + multi-model picker | `https://openrouter.ai/api/v1` |
| **Kimi** | RFC 8628 Device OAuth (`auth.kimi.com`) or `KIMI_API_KEY` | `https://api.kimi.com/coding/v1` / `https://api.moonshot.ai/v1` |
| **Qwen** | RFC 8628 Device OAuth + PKCE (`chat.qwen.ai`) or `QWEN_API_KEY` | `https://portal.qwen.ai/v1` / `https://dashscope-intl.aliyuncs.com/compatible-mode/v1` |
| **ChatGPT** | Sign-in / `OPENAI_API_KEY` / `~/.codex/auth.json` (`gpt-5.2`, `gpt-4.1`, `o3`) | `https://api.openai.com/v1` (or `OPENAI_BASE_URL`) |
| **DeepSeek** | Sign-in / `DEEPSEEK_API_KEY` | `https://api.deepseek.com/v1` |
| **Z.ai** | Sign-in / `ZAI_API_KEY` | `https://api.z.ai/api/paas/v4` |
| **Any OpenAI-Compatible** | `+ Add Endpoint` presets (LM Studio, Groq, Together, Fireworks, vLLM, LiteLLM), optional `$ENV_VAR` key, live `Fetch /models`, custom model ID | Any `/v1/chat/completions` base URL |
| **Ollama / Local** | Local daemon or zero-dependency built-in planner | `http://127.0.0.1:11434/v1` |

---

## Agent MCP Server, Skill & Fast UI Testing (`solar-mcp`)

Whenever Solar runs, it publishes its active CDP host details to `~/Library/Application Support/Solar/runtime.json`. The bundled native Rust binary `/Applications/Solar.app/Contents/MacOS/solar-mcp` attaches to the running Solar browser in `<10ms` with zero browser cold-start overhead.

### Install the MCP Server & Agent Skill

```bash
bash scripts/install_agent_plugin.sh
```

This installs:
- `~/.local/bin/solar-mcp` — Native MCP stdio server & CLI fast UI test runner
- `~/.agents/skills/solar-browser/SKILL.md` and `~/.claude/skills/solar-browser/SKILL.md` — Agent skill for Solar control & fast UI testing
- `solar` MCP server registration for **Claude Code** (`claude mcp add`) and **Antigravity** (`agy mcp add`)

### 12 MCP Tools Exposed by `solar-mcp`

- `solar_status` / `solar_list_tabs` — Inspect live Solar status, CDP URL, and open tabs
- `solar_open_tab` / `solar_navigate` — Open isolated test tabs and wait for DOM readiness
- `solar_snapshot` — Structured UI map with URL, headings, visible text excerpt, and numbered interactive DOM controls with CSS selectors and `(x, y)` centers
- `solar_click` / `solar_type` / `solar_press_key` — Drive real CDP mouse, text insertion, and keyboard events (`Backspace`, `Delete`, `Enter`, `Tab`, `Escape`, arrows)
- `solar_wait_for` — Deterministic polling wait for CSS selector, visible text, or URL substring
- `solar_assert_ui` — Batch UI assertions (`url_contains`, `title_contains`, `text_visible`, `text_not_visible`, `selectors_exist`, `input_values`) in one round-trip
- `solar_eval` / `solar_screenshot` — Run JS or capture PNG screenshots returned directly as MCP image blocks

### Fast Declarative UI Test Suites

Run multi-step UI tests directly from the terminal or CI against a running Solar instance:

```bash
solar-mcp test examples/ui-smoke-test.json
```

```text
Running Solar UI suite: Solar Live UI & Input Smoke Suite (8 steps)
  [PASS] 1. Navigate to interactive HTML test page (126ms)
  [PASS] 2. Wait for test input (1ms)
  [PASS] 3. Type text with typo into input (11ms)
  [PASS] 4. Press Backspace 1 (4ms)
  [PASS] 5. Press Backspace 2 (1ms)
  [PASS] 6. Press Backspace 3 (0ms)
  [PASS] 7. Click Submit button by text (13ms)
  [PASS] 8. Assert title, Backspace input value, and submitted DOM output (1ms)
Summary: 8 passed, 0 failed (201ms total)
```

---

## Installation (macOS Apple Silicon)

Download the latest signed macOS installer from [GitHub Releases](https://github.com/systemics-ai/solar/releases/latest):

- **`Solar-0.1.0-arm64.dmg`** — Drag **Solar.app** into **Applications**
- **`Solar-0.1.0-arm64.pkg`** — Native macOS installer package
- **`SHA256SUMS.txt`** — Release verification checksums

> **Requirement:** macOS (Apple Silicon `arm64`) with a Chromium-based browser installed (Google Chrome, Chrome Canary, Brave, Chromium, Edge, or Arc) for the out-of-process rendering host.

---

## Building from Source

Requires Rust nightly (`nightly-aarch64-apple-darwin`) and Xcode Command Line Tools on macOS:

```bash
git clone https://github.com/systemics-ai/solar.git
cd solar

# Run all workspace unit tests across all 5 crates
cargo test --workspace

# Build release Solar.app, Solar.dmg, Solar.pkg, and SHA256SUMS.txt
bash scripts/package_macos.sh release
```

---

## Workspace Architecture

| Crate | Role |
| --- | --- |
| [`crates/solar-cdp`](crates/solar-cdp) | Native async WebSocket Chrome DevTools Protocol client (Page, Target, Runtime, Accessibility, Input, Emulation, Browser domains) |
| [`crates/solar-engine`](crates/solar-engine) | Out-of-process Chromium host lifecycle, Retina screencasting, tab hibernation, crash recovery, and `runtime.json` discovery |
| [`crates/solar-agent`](crates/solar-agent) | Streaming agent harnesses (External CLI, Custom CLI, Freehand, Browser Agent), RFC 8628 / PKCE OAuth flows, and multi-provider routing |
| [`crates/solar-app`](crates/solar-app) | Native GPUI desktop browser shell, Liquid Glass Dark/Light theme, interactive text inputs, chrome controllers, and Agents chat sidebar |
| [`crates/solar-mcp`](crates/solar-mcp) | Native Rust MCP JSON-RPC 2.0 stdio server and fast declarative UI test runner (`solar-mcp`) |

---

## License

Licensed under the [Apache License 2.0](LICENSE).
