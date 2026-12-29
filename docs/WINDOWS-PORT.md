# Solar for Windows — Porting Evaluation & Forward Requirements

This document evaluates porting **Solar Browser** from macOS Apple Silicon to Windows (`x86_64-pc-windows-msvc`), summarizes the architecture implemented on `feat/windows-port`, and lays out the engineering, security, signing, and distribution requirements going forward.

---

## 1. Executive Summary

Porting Solar to Windows is **highly feasible** because 5 of the 6 workspace crates (`solar-cdp`, `solar-engine`, `solar-agent`, `solar-mcp`, `solar-cef-helper`) are largely pure Rust + async Tokio + `reqwest` + `cef`, and `gpui 0.3.0` already ships a native Windows backend (`gpui_platform_windows` + `gpui_renderer_d3d11` + DirectWrite).

The primary architectural divergence is **how Chromium 158 renders inside GPUI**:

| Platform | GPUI Backend | Embedded CEF 158 Mode | Compositing Path |
| --- | --- | --- | --- |
| **macOS** (`arm64`) | `gpui_platform_macos` + Metal | Headed child `NSView` (`external_message_pump: 1`, `no_sandbox: 0` with Seatbelt) | `gpui::NativeView` + `CALayer` clipped beneath Metal chrome |
| **Windows** (`x64`) | `gpui_platform_windows` + Direct3D 11 | Windowless OSR (`windowless_rendering_enabled: 1`, `multi_threaded_message_loop: 1`) | Raw BGRA8 `on_paint` buffers -> GPUI `RenderImage` (D3D11 texture) |

Both platforms expose the **exact same `remote_debugging_port`**, `0600` bearer-token control API, `runtime.json` discovery file, 17-tool `solar-mcp` server, AI provider OAuth flows, and hierarchical swarm harnesses.

---

## 2. Crate-by-Crate Portability Matrix

| Crate | Portability | Windows Changes Applied | Follow-Up Work |
| --- | --- | --- | --- |
| `solar-cdp` | 100% pure Rust | None required | None |
| `solar-engine` | High | Edge/Chrome/Brave/Chromium Windows discovery paths, safe `lockfile` cleanup (no `ps`/`kill`), `CREATE_NO_WINDOW` on headless host, `std::env::temp_dir()` | Windows ACL hardening on `runtime.json` (DACL equivalent to `0600`) |
| `solar-agent` | High | Windows `PATH` enrichment (`.local\bin`, `.bun\bin`, `.cargo\bin`, `%APPDATA%\npm`, WinGet, VS Code, Node, Git, Docker), `.exe`/`.cmd`/`.bat` binary resolution, `pwsh`/`powershell.exe` backend for `FreehandHarness`, `taskkill /F /T /PID` process-tree teardown, `CREATE_NO_WINDOW` flags, OS-accurate Kimi OAuth device headers | Win32 Job Objects (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) for crash-safe child cleanup |
| `solar-cef-helper` | High | `#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]` so helper subprocesses never spawn `conhost.exe` | Optional static `cef_sandbox.lib` integration (requires exact MSVC toolset match) |
| `solar-mcp` | High | `std::env::temp_dir()` defaults for screenshots, gated `ps` fallback (`#[cfg(unix)]`), Windows `runtime.json` path messaging | Named-pipe / local IPC option if Defender inspects loopback sockets |
| `solar-app` | Medium | `cfg(target_os = "macos")` gating on Objective-C/AppKit/Metal/CoreFoundation/GCD; Windows `SolarRenderHandler` OSR + `multi_threaded_message_loop: 1` + thread-safe `OnceLock<Mutex<...>>` registries + `cef::post_task(ThreadId::UI, ...)`; `WindowsCredentialManager` (`WinCred` DPAPI); `Ctrl`/`Alt` shortcuts (`shortcuts.rs`, `input.rs`); `explorer.exe /select,` download reveal; `rundll32 url.dll,FileProtocolHandler` opener; `AppIcon.ico` + `solar.rc` (`VERSIONINFO` only, **no duplicate `RT_MANIFEST`**) | Zero-copy GPU shared-texture OSR (`on_accelerated_paint` DXGI handle), Windows Hello biometrics, native `webauthn.dll` passkeys, IME composition forwarding for CJK/dead keys |

---

## 3. Rendering & Compositing Evaluation

### Why `gpui::NativeView` Is Not Used on Windows Today
In `gpui 0.3.0`, `gpui::NativeView::new` (`window/native_view.rs`) is implemented exclusively for macOS (`NSView` composited beneath Metal) and returns `Err` on Windows. Embedding a child Win32 `HWND` (`SetAsChild`) on top of GPUI's Direct3D 11 swapchain causes classic Win32 airspace issues:
- Floating Liquid Glass overlays (Find Bar, Downloads popover, Passwords popover, permission prompts, rounded corner spandrels) are occluded behind the child `HWND` or flicker during resize.

### Implemented Path: CEF 158 Software OSR -> GPUI `RenderImage`
- `multi_threaded_message_loop: 1`, `external_message_pump: 0`, `windowless_rendering_enabled: 1`.
- `SolarRenderHandler::on_paint` delivers `PaintElementType::VIEW` BGRA8 buffers directly into `ViewportFrame` (matching GPUI's native BGRA `RenderImage` layout with zero channel swapping).
- Existing `cx.drop_image(prev, None)` logic in `browser.rs` evicts old D3D11 textures each frame.
- `ScreenInfo` reports exact per-monitor `device_scale_factor` (`PerMonitorV2` DPI awareness comes from GPUI's embedded manifest).
- Tradeoff: CPU-to-GPU upload per dirty frame (~8-16 MB at 1440p/60 FPS). Perfectly usable for browsing, docs, forms, and agent workflows, though video playback / WebGL-heavy sites will benefit from Phase 2 GPU zero-copy compositing.

### Phase 2 Upgrade: Zero-Copy DXGI Shared Texture (`accelerated_osr`)
`cef 158.1.1` already ships `cef::osr_texture_import::d3d11`. Moving to zero-copy compositing requires:
1. Setting `WindowInfo::shared_texture_enabled = 1` and enabling `cef`'s `accelerated_osr` feature on Windows.
2. Handling `RenderHandler::on_accelerated_paint` to receive a DXGI shared `HANDLE` from Chromium's GPU process.
3. Importing the shared texture into GPUI's D3D11 device (`ID3D11Device1::OpenSharedResource1`) and extending `gpui_renderer_d3d11` (or rendering via DirectComposition visual tree beneath GPUI's D3D11 swapchain).

---

## 4. Security & Process Sandboxing Assessment

| Capability | macOS Status | Windows Status | Gap & Requirement to Close |
| --- | --- | --- | --- |
| Renderer/GPU Sandbox | Enabled (`no_sandbox: 0`, Seatbelt + split helper entitlements) | Disabled (`no_sandbox: 1`) | Link `cef_sandbox.lib` statically into `solar.exe` (`cef-dll-sys` `sandbox` feature). Requires compiling with the **exact same MSVC toolset** as the official CEF build and using `solar.exe` itself as the sandbox broker (`browser_subprocess_path = ""` or matching `sandbox_info`). |
| Control API Auth | `0600` `runtime.json` + bearer token + CSRF origin check | Same bearer token + CSRF check; POSIX `0600` skipped | Set explicit NTFS DACL (current user SID only) on `%LOCALAPPDATA%\Solar\runtime.json`, `provider_auth.json`, and `Profiles\`. |
| Credential Storage | Data Protection Keychain + `UserPresence` ACL (Touch ID) | Windows Credential Manager (`CRED_TYPE_GENERIC`, DPAPI encrypted) | Add explicit `Windows.Security.Credentials.UI.UserConsentVerifier` prompt before reading secrets to match Touch ID `UserPresence` gating. |
| TLS Validation | `on_certificate_error` returns `0` (strict block) | Identical | None |
| Download Hardening | Traversal/dotfile sanitization + non-overwriting names | Identical | Also reject Windows reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1..9`, `LPT1..9`) and trailing dots/spaces. |
| Console / Subprocess Leakage | N/A | `windows_subsystem = "windows"` on `solar.exe` & `solar-helper.exe`, `CREATE_NO_WINDOW` on child commands | Keep `solar-mcp.exe` as a **console subsystem** binary so stdio MCP JSON-RPC works cleanly. |

---

## 5. Identity, Biometrics & Passkeys Assessment

- **Implemented now**:
  - Windows Credential Manager (`CredWriteW`, `CredEnumerateW`, `CredDeleteW`, `CredFree`) encrypted at rest with the user's DPAPI master key under `Solar:https://<host>/<username>`.
  - 1Password CLI (`op.exe`) integration — automatically triggers **1Password Desktop's Windows Hello** prompt when enabled in 1Password Settings -> Developer.
  - Bitwarden CLI (`bw.exe`) and `pass` integrations via WinGet / Program Files / `%USERPROFILE%\.local\bin` discovery.
- **Required for full macOS parity**:
  1. **Windows Hello in-process unlock**: Call WinRT `UserConsentVerifier::RequestVerificationAsync` via the `windows` crate (`Security_Credentials_UI`) so autofill gates access biometrically (fingerprint/face/PIN).
  2. **Native Passkeys (`webauthn.dll`)**: Wire CEF / Chromium WebAuthn to Windows Hello (`WebAuthNAuthenticatorMakeCredential` / `GetAssertion` — Chromium 158 natively supports Windows Hello WebAuthn when signed and running with a valid top-level `HWND` owner).
  3. **OSCrypt / App-Bound Encryption**: Enable `SOLAR_SYSTEM_KEYCHAIN_COOKIES`-equivalent opt-in DPAPI / App-Bound Encryption once installer Authenticode identity is finalized.

---

## 6. Agent Runtime & Subprocess Considerations on Windows

- **Shell Execution (`FreehandHarness`)**: On Windows, the `bash` tool routes `LocalWorkspace` commands through `pwsh.exe` (PowerShell 7+) when installed, falling back to built-in `powershell.exe` (`-NoProfile -NonInteractive -Command`), with a Windows-specific prompt note explaining PowerShell syntax and `$env:SOLAR_MCP_BIN`. Docker mode works transparently with Docker Desktop for Windows.
- **Process-Tree Termination**: Unix `kill(-pgid, 9)` is replaced by `taskkill /F /T /PID <id>` (with `CREATE_NO_WINDOW`). Forward upgrade: attach each spawned agent CLI / shell subprocess to a **Win32 Job Object** configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` so no orphaned child processes survive even if `solar.exe` crashes.
- **External CLI Discovery**: `enriched_shell_path()` includes WinGet links, `%APPDATA%\npm`, `~/.bun/bin`, `~/.cargo/bin`, `~/.local/bin`, VS Code CLI, Node.js, Git, and Docker, and probes `.exe`, `.cmd`, `.bat` extensions automatically.
- **Antivirus / Windows Defender**: Unsigned Electron/CEF-based browsers and rapid `powershell.exe`/`solar-mcp.exe` spawns can trigger Defender real-time scanning slowdowns or false-positive SmartScreen warnings until binaries are Authenticode-signed (see §7).

---

## 7. Installer, Code Signing, SmartScreen & Distribution Requirements

### Build & Packaging Constraints
1. **Direct3D 11 HLSL Shaders (`fxc.exe`)**:
   - `gpui_renderer_d3d11 0.3.0`'s `build.rs` compiles 16 HLSL shaders (`*.cso`) using Windows SDK `fxc.exe`.
   - Cross-compiling from macOS/Linux via `cargo-xwin` succeeds for **`check` and `debug` builds** (writing empty placeholder `.cso` files), **but release builds panic unless `GPUI_SHADERS_DIR` points to real `fxc.exe`-compiled `.cso` files**.
   - Therefore, `.github/workflows/ci.yml` includes a native `windows-latest` job that runs `cargo test --workspace`, compiles the real `.cso` shaders, builds `Solar-<ver>-x64-setup.exe` + `Solar-<ver>-x64-portable.zip` + `SHA256SUMS-windows.txt`, smoke-tests `solar-mcp.exe serve` (17 tools) + silent NSIS `/S` install/uninstall, and uploads the `.cso` shader bundle as a reusable artifact for cross-builds.
2. **NSIS Installer (`installer/windows/solar.nsi`)**:
   - Per-user default install (`$LOCALAPPDATA\Programs\Solar`, `RequestExecutionLevel user` — no UAC prompt).
   - Supports `/S` silent installs and `/D=<path>` overrides.
   - Registers `solar://` URI protocol, Windows Default Apps (`StartMenuInternet\Solar` + `RegisteredApplications`), Start Menu/Desktop shortcuts, and Add/Remove Programs `Uninstall.exe` (preserving user profiles on uninstall).
   - Bundles `solar.exe`, `solar-helper.exe`, `solar-mcp.exe`, full CEF 158 DLL/resource/locale payload, `install_agent_plugin.ps1`, `skills\solar-browser\SKILL.md`, and `LICENSE` (`MITNC-1.0`).
3. **Avoid Duplicate Win32 Manifest**:
   - `gpui 0.3.0` embeds `1 RT_MANIFEST` (`PerMonitorV2`, `SegmentHeap`, `Common-Controls` v6). `crates/solar-app/Resources/solar.rc` embeds **only** `1 ICON` and `1 VERSIONINFO` to prevent `CVT1100`.

### Going-Forward Distribution Checklist
| Requirement | Recommended Path | Notes |
| --- | --- | --- |
| **Code Signing & SmartScreen** | **Azure Trusted Signing** (~$10/mo) or OV/EV Authenticode cert with hardware HSM + DigiCert RFC 3161 SHA-256 timestamping | `scripts/package_windows.ps1` already invokes `signtool.exe` automatically when `WINDOWS_PFX_PATH` or `WINDOWS_SIGN_THUMBPRINT` is configured. |
| **Auto-Updates** | **Velopack** or signed NSIS delta updater checking GitHub Releases | NSIS alone handles clean upgrades (`$INSTDIR` overwrite), but does not ship a background updater daemon. |
| **Package Managers** | `winget` (`SystemicsAI.Solar`) + Scoop bucket manifest | Automate manifest PRs in release workflow once SmartScreen reputation is established. |
| **Windows ARM64** | `aarch64-pc-windows-msvc` job on `windows-11-arm` runners | `cef 158.1.1` already ships `aarch64_pc_windows_msvc` bindings; verify `export-cef-dir` ARM64 Windows archive availability. |
| **Enterprise MSI (Optional)** | WiX Toolset v4/v5 `.msi` | Only needed for GPO/Intune enterprise rollouts if NSIS `/S` is insufficient. |
| **Minimum System Requirements** | Windows 10 21H2+ or Windows 11 22H2+ (`x64`), Direct3D 11 Feature Level `11_0`, 4 GB RAM (8 GB+ recommended), ~500 MB disk | Static MSVC CRT via CEF DLLs means no separate VC++ Redistributable prompt in typical installs (verify on clean Windows Sandbox image before GA). |
