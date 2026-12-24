---
name: solar-browser
description: Communicate with Solar Browser and run rapid deterministic browser automation and UI tests via the native `solar-mcp` MCP server or CLI (`solar-mcp`). Use when inspecting live tabs, clicking/typing/scrolling/selecting in web apps, batching multi-step browser flows, verifying UI regressions, or running declarative JSON UI test suites against Solar.
---

# Solar Browser Control & Rapid Automation

Solar exposes its live Chromium CDP host via `~/Library/Application Support/Solar/runtime.json` (and `SOLAR_CDP_URL` / `SOLAR_CONTROL_URL` / `SOLAR_MCP_BIN` when launched from inside Solar Agents). The native Rust `solar-mcp` binary attaches in <10ms with zero browser cold-start overhead and reuses a persistent CDP session.

## Available MCP Tools (`solar` server — 17 tools)

| Tool | Purpose |
|---|---|
| `solar_status` | Verify Solar is running, inspect CDP URL and open tabs |
| `solar_list_tabs` | List all open page tabs (`target_id`, `title`, `url`) |
| `solar_open_tab` | Open a fresh tab at `url` (recommended to isolate automation and tests) |
| `solar_activate_tab` | Focus/activate a specific tab by `target_id` |
| `solar_close_tab` | Close a tab cleanly by `target_id` |
| `solar_navigate` | Navigate active (or `target_id`) tab and wait for DOM ready |
| `solar_snapshot` | Fast structured UI map: URL, title, headings, text excerpt, and numbered interactive DOM controls with CSS selectors and `(x, y)` centers |
| `solar_click` | Click by `selector`, visible `text`, 1-based snapshot `index`, or `(x, y)` coordinates |
| `solar_type` | Focus optional `selector`, optionally `clear: true`, insert text, optionally `submit: true` |
| `solar_press_key` | Press `Backspace`, `Delete`, `Enter`, `Tab`, `Escape`, `Arrow*`, etc. with real CDP key codes and macOS editing commands |
| `solar_scroll` | Scroll window or `selector` by `(dx, dy)` or jump `to: "top" \| "bottom"` |
| `solar_select` | Select a `<select>` option by value or visible label, or toggle `<input type="checkbox\|radio">` (`"true"`, `"false"`, `"toggle"`) |
| `solar_eval` | Evaluate JavaScript in the page and return JSON |
| `solar_screenshot` | Capture PNG screenshot (returns MCP image block + optional `path` save) |
| `solar_wait_for` | Deterministic polling wait for `selector`, `text`, or `url_contains` |
| `solar_assert_ui` | Run multiple UI assertions (`url_contains`, `title_contains`, `text_visible`, `text_not_visible`, `selectors_exist`, `input_values`) in one round-trip |
| `solar_run_steps` | Execute a batch of actions (`open_tab`, `navigate`, `click`, `type`, `press_key`, `scroll`, `select`, `wait_for`, `assert`, `eval`, `snapshot`, `activate_tab`, `close_tab`) over one persistent CDP session in a single round-trip |

## Rapid Automation Workflow

1. **Isolate:** Call `solar_open_tab` (or `solar-mcp open <url>`) so user tabs stay untouched, and close temporary tabs with `solar_close_tab` when done.
2. **Inspect once:** Call `solar_snapshot` to obtain reliable CSS selectors, 1-based `index` values, and coordinates instead of guessing.
3. **Batch aggressively:** Prefer `solar_run_steps` (or `solar-mcp run '[...]' --snapshot`) to execute multi-step click/type/select/scroll/wait/assert flows in a single round-trip instead of N separate tool calls.
4. **Verify deterministically:** Use `solar_wait_for` (never fixed sleeps) and a single `solar_assert_ui` call.
5. **Visual proof when needed:** Call `solar_screenshot` to inspect layout, contrast, or spacing.

## CLI Fast Automation & Test Runner (`solar-mcp`)

Installed at `~/.local/bin/solar-mcp` and `/Applications/Solar.app/Contents/MacOS/solar-mcp`:

```bash
# Live status & multi-tab management
solar-mcp status
solar-mcp tabs
solar-mcp open https://example.com
solar-mcp focus <target_id>
solar-mcp close <target_id>
solar-mcp navigate https://example.com [--target <id>]

# Inspect, interact, scroll, select, wait & evaluate
solar-mcp snapshot [url] [--target <id>] [--max <n>]
solar-mcp click [--selector <css> | --text <label> | --index <n> | --xy <x,y>] [--target <id>]
solar-mcp type <text> [--selector <css>] [--clear] [--submit] [--target <id>]
solar-mcp key <KeyName> [--modifiers <n>] [--target <id>]
solar-mcp scroll [--selector <css>] [--dy <px>] [--dx <px>] [--to top|bottom] [--target <id>]
solar-mcp select <value_or_label> --selector <css> [--target <id>]
solar-mcp wait [--selector <css>] [--text <str>] [--url <sub>] [--timeout <ms>] [--target <id>]
solar-mcp eval <js> [--target <id>]
solar-mcp screenshot [out.png] [--target <id>]

# Execute a batch flow in one round-trip (JSON array string or file path)
solar-mcp run '[{"action":"wait_for","selector":"#q"},{"action":"type","selector":"#q","text":"solar"},{"action":"assert","input_values":{"#q":"solar"}}]' --snapshot

# Run a declarative fast UI test suite (exits 0 on pass, 1 on failure)
solar-mcp test examples/ui-smoke-test.json
```

### Declarative Suite Format

Supported step actions: `open_tab`, `navigate`, `click`, `type`, `press_key`, `scroll`, `select`, `wait_for`, `assert`, `eval`, `snapshot`, `activate_tab`, `close_tab`, `screenshot`.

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
    { "action": "scroll", "to": "bottom" },
    {
      "action": "assert",
      "name": "Verify Backspace edited input cleanly",
      "input_values": { "input[type=search]": "solar" }
    }
  ]
}
```
