---
name: solar-browser
description: Communicate with Solar Browser and run fast deterministic UI tests via the native `solar-mcp` MCP server or CLI (`solar-mcp`). Use when inspecting live tabs, clicking/typing in web apps, verifying UI regressions, or running declarative JSON UI test suites against Solar.
---

# Solar Browser Control & Fast UI Testing

Solar exposes its live Chromium CDP host via `~/Library/Application Support/Solar/runtime.json` (and `SOLAR_CDP_URL` when launched from inside Solar Agents). The native Rust `solar-mcp` binary attaches in <10ms with zero browser cold-start overhead.

## Available MCP Tools (`solar` server)

| Tool | Purpose |
|---|---|
| `solar_status` | Verify Solar is running, inspect CDP URL and open tabs |
| `solar_list_tabs` | List all open page tabs (`target_id`, `title`, `url`) |
| `solar_open_tab` | Open a fresh tab at `url` (recommended to isolate UI test runs) |
| `solar_navigate` | Navigate active (or `target_id`) tab and wait for DOM ready |
| `solar_snapshot` | Fast structured UI map: URL, title, headings, text excerpt, and numbered interactive DOM controls with CSS selectors and `(x, y)` centers |
| `solar_click` | Click by `selector`, visible `text`, or `(x, y)` coordinates |
| `solar_type` | Focus optional `selector`, optionally `clear: true`, insert text, optionally `submit: true` |
| `solar_press_key` | Press `Backspace`, `Delete`, `Enter`, `Tab`, `Escape`, `Arrow*`, etc. with real CDP key codes and macOS editing commands |
| `solar_eval` | Evaluate JavaScript in the page and return JSON |
| `solar_screenshot` | Capture PNG screenshot (returns MCP image block + optional `path` save) |
| `solar_wait_for` | Deterministic polling wait for `selector`, `text`, or `url_contains` |
| `solar_assert_ui` | Run multiple UI assertions (`url_contains`, `title_contains`, `text_visible`, `text_not_visible`, `selectors_exist`, `input_values`) in one round-trip |

## Fast UI Testing Workflow

1. **Check or isolate:** Call `solar_status` (or `solar_open_tab` with the app URL so user tabs stay untouched).
2. **Inspect before acting:** Call `solar_snapshot` once to get reliable CSS selectors and coordinates instead of guessing.
3. **Act & wait deterministically:** Use `solar_click`, `solar_type`, `solar_press_key`, and `solar_wait_for` (never fixed sleeps).
4. **Batch assertions:** Use a single `solar_assert_ui` call to verify URL, title, visible/hidden text, required selectors, and input values in <20ms.
5. **Visual proof when needed:** Call `solar_screenshot` to visually inspect layout, contrast, or spacing.

## CLI Fast Test Runner (`solar-mcp`)

When MCP tools are not loaded in the current session, invoke `solar-mcp` directly (installed at `~/.local/bin/solar-mcp` and `/Applications/Solar.app/Contents/MacOS/solar-mcp`):

```bash
# Live status & tab management
solar-mcp status
solar-mcp tabs
solar-mcp open https://example.com
solar-mcp navigate https://example.com [--target <id>]

# Inspect, interact, wait & evaluate
solar-mcp snapshot [url] [--target <id>] [--max <n>]
solar-mcp click [--selector <css> | --text <label> | --xy <x,y>] [--target <id>]
solar-mcp type <text> [--selector <css>] [--clear] [--submit] [--target <id>]
solar-mcp key <KeyName> [--modifiers <n>] [--target <id>]
solar-mcp wait [--selector <css>] [--text <str>] [--url <sub>] [--timeout <ms>] [--target <id>]
solar-mcp eval <js> [--target <id>]
solar-mcp screenshot [out.png] [--target <id>]

# Run a declarative fast UI test suite (exits 0 on pass, 1 on failure)
solar-mcp test examples/ui-smoke-test.json
```

### Declarative Suite Format

```json
{
  "name": "My App UI Smoke Test",
  "open_new_tab": true,
  "steps": [
    { "action": "navigate", "url": "http://localhost:3000" },
    { "action": "wait_for", "selector": "input[type=search]", "timeout_ms": 4000 },
    { "action": "type", "selector": "input[type=search]", "text": "solarxxx", "clear": true },
    { "action": "press_key", "key": "Backspace" },
    { "action": "press_key", "key": "Backspace" },
    { "action": "press_key", "key": "Backspace" },
    {
      "action": "assert",
      "name": "Verify Backspace edited input cleanly",
      "input_values": { "input[type=search]": "solar" }
    }
  ]
}
```
