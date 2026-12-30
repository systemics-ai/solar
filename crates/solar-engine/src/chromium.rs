use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use solar_cdp::CdpClient;
use thiserror::Error;
use tracing::{info, warn};

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("No Chromium-based browser binary found. Install Google Chrome or set SOLAR_CHROME_BIN.")]
    ChromiumNotFound,
    #[error("Failed to launch Chromium host process: {0}")]
    LaunchFailed(String),
    #[error("CDP error: {0}")]
    Cdp(#[from] solar_cdp::CdpError),
    #[error("Tab not found: {0}")]
    TabNotFound(String),
    #[error("Chromium host is not connected")]
    NotConnected,
    #[error("Frame decode error: {0}")]
    FrameDecode(String),
}

#[derive(Debug, Clone)]
pub struct ChromiumConfig {
    pub binary_path: Option<PathBuf>,
    pub profile_name: String,
    pub port: u16,
    pub headless: bool,
    pub viewport_width: u32,
    pub viewport_height: u32,
    pub device_scale_factor: f64,
}

impl Default for ChromiumConfig {
    fn default() -> Self {
        Self {
            binary_path: None,
            profile_name: "default".into(),
            port: 0,
            headless: true,
            viewport_width: 1280,
            viewport_height: 820,
            device_scale_factor: if cfg!(target_os = "macos") { 2.0 } else { 1.0 },
        }
    }
}

pub fn discover_chromium_binary() -> Option<PathBuf> {
    if let Ok(env_path) = std::env::var("SOLAR_CHROME_BIN") {
        let p = PathBuf::from(env_path);
        if p.exists() {
            return Some(p);
        }
    }

    #[cfg(target_os = "windows")]
    {
        let mut candidates: Vec<PathBuf> = Vec::new();
        for env_key in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
            if let Ok(root) = std::env::var(env_key) {
                let base = PathBuf::from(root);
                candidates.push(base.join(r"Google\Chrome\Application\chrome.exe"));
                candidates.push(base.join(r"Google\Chrome SxS\Application\chrome.exe"));
                candidates.push(base.join(r"Microsoft\Edge\Application\msedge.exe"));
                candidates.push(base.join(r"BraveSoftware\Brave-Browser\Application\brave.exe"));
                candidates.push(base.join(r"Chromium\Application\chrome.exe"));
            }
        }
        return candidates.into_iter().find(|path| path.exists());
    }

    #[cfg(not(target_os = "windows"))]
    {
        let candidates = [
            // macOS
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
            "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "/Applications/Arc.app/Contents/MacOS/Arc",
            // Linux
            "/usr/bin/google-chrome",
            "/usr/bin/google-chrome-stable",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/usr/bin/brave",
            "/usr/bin/brave-browser",
            "/usr/bin/microsoft-edge",
            "/usr/bin/microsoft-edge-stable",
        ];

        candidates
            .iter()
            .map(PathBuf::from)
            .find(|path| path.exists())
    }
}

pub fn profile_directory(profile_name: &str) -> PathBuf {
    let base = dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Solar")
        .join("Profiles")
        .join(profile_name);
    let _ = std::fs::create_dir_all(&base);
    base
}

/// Remove a stale or orphaned Chromium `SingletonLock` inside Solar's own profile directory.
/// If an orphaned Solar Chromium process is still holding the lock (e.g. after a hard crash),
/// terminate only that Solar-owned process before clearing the lock files.
fn clear_stale_profile_lock(profile_dir: &Path) {
    #[cfg(unix)]
    {
        let lock_path = profile_dir.join("SingletonLock");
        let Ok(target) = std::fs::read_link(&lock_path) else {
            return;
        };
        let target_str = target.to_string_lossy();
        let pid = target_str
            .rsplit('-')
            .next()
            .and_then(|s| s.parse::<u32>().ok());

        if let Some(pid) = pid {
            let profile_marker = profile_dir.to_string_lossy().to_string();
            if let Ok(output) = Command::new("ps")
                .args(["-p", &pid.to_string(), "-o", "command="])
                .output()
            {
                let cmdline = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if !cmdline.is_empty() {
                    if cmdline.contains(&profile_marker) {
                        warn!(
                            pid,
                            profile = %profile_dir.display(),
                            "Terminating orphaned Solar Chromium host holding profile lock"
                        );
                        let _ = Command::new("kill")
                            .args(["-TERM", &pid.to_string()])
                            .status();
                        std::thread::sleep(Duration::from_millis(250));
                        let still_alive = Command::new("kill")
                            .args(["-0", &pid.to_string()])
                            .status()
                            .map(|s| s.success())
                            .unwrap_or(false);
                        if still_alive {
                            let _ = Command::new("kill")
                                .args(["-KILL", &pid.to_string()])
                                .status();
                            std::thread::sleep(Duration::from_millis(120));
                        }
                    } else {
                        // PID was recycled by another unrelated process; treat lock as stale.
                        info!(
                            pid,
                            "SingletonLock PID belongs to unrelated process; clearing stale lock"
                        );
                    }
                }
            }
        }

        for name in ["SingletonLock", "SingletonSocket", "SingletonCookie"] {
            let _ = std::fs::remove_file(profile_dir.join(name));
        }
    }

    #[cfg(windows)]
    {
        // On Windows, a live Chromium process holds an exclusive share lock on `lockfile`,
        // so `remove_file` safely returns Err(PermissionDenied) without disturbing it.
        for name in ["lockfile", "SingletonLock", "SingletonSocket", "SingletonCookie"] {
            let _ = std::fs::remove_file(profile_dir.join(name));
        }
    }

    #[cfg(not(any(unix, windows)))]
    let _ = profile_dir;
}

fn find_free_port() -> Result<u16, EngineError> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| EngineError::LaunchFailed(format!("Unable to allocate ephemeral port: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| EngineError::LaunchFailed(e.to_string()))?
        .port();
    Ok(port)
}

pub struct ChromiumHost {
    child: Child,
    port: u16,
    binary_path: PathBuf,
    profile_dir: PathBuf,
    client: CdpClient,
    browser_version: String,
    last_exit_status: Option<i32>,
}

impl ChromiumHost {
    pub async fn launch(config: ChromiumConfig) -> Result<Self, EngineError> {
        let binary_path = config
            .binary_path
            .or_else(discover_chromium_binary)
            .ok_or(EngineError::ChromiumNotFound)?;

        let port = if config.port == 0 {
            find_free_port()?
        } else {
            config.port
        };

        let profile_dir = profile_directory(&config.profile_name);
        clear_stale_profile_lock(&profile_dir);

        let scale = config.device_scale_factor.clamp(1.0, 3.0);
        let mut cmd = Command::new(&binary_path);
        cmd.arg(format!("--remote-debugging-port={port}"))
            .arg(format!("--user-data-dir={}", profile_dir.display()))
            .arg("--no-first-run")
            .arg("--no-default-browser-check")
            .arg("--disable-background-timer-throttling")
            .arg("--disable-backgrounding-occluded-windows")
            .arg("--disable-renderer-backgrounding")
            .arg("--disable-features=Translate,OptimizationHints")
            .arg("--password-store=basic")
            .arg("--lang=en-US")
            .arg(format!("--force-device-scale-factor={scale}"))
            .arg(format!(
                "--window-size={},{}",
                config.viewport_width, config.viewport_height
            ))
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        if config.headless {
            cmd.arg("--headless=new");
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            }
        }

        cmd.arg("about:blank");

        info!(
            binary = %binary_path.display(),
            port = port,
            profile = %profile_dir.display(),
            "Spawning out-of-process Chromium host"
        );

        let mut child = cmd
            .spawn()
            .map_err(|e| EngineError::LaunchFailed(e.to_string()))?;

        let version_info = match CdpClient::discover_ws_url(port, Duration::from_secs(12)).await {
            Ok(info) => info,
            Err(err) => {
                if let Ok(Some(status)) = child.try_wait() {
                    return Err(EngineError::LaunchFailed(format!(
                        "Chromium exited early with status {status} before opening CDP port {port}"
                    )));
                }
                let _ = child.kill();
                let _ = child.wait();
                return Err(EngineError::Cdp(err));
            }
        };
        let client = CdpClient::connect(&version_info.web_socket_debugger_url).await?;
        let browser_version = version_info
            .browser
            .unwrap_or_else(|| "Chromium".to_owned());

        info!(
            pid = child.id(),
            version = %browser_version,
            ws_url = %client.ws_url(),
            "Connected to Chromium host via CDP"
        );

        Ok(Self {
            child,
            port,
            binary_path,
            profile_dir,
            client,
            browser_version,
            last_exit_status: None,
        })
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn is_alive(&mut self) -> bool {
        if self.last_exit_status.is_some() {
            return false;
        }
        match self.child.try_wait() {
            Ok(None) => true,
            Ok(Some(status)) => {
                self.last_exit_status = Some(status.code().unwrap_or(-1));
                false
            }
            Err(_) => false,
        }
    }

    pub fn last_exit_status(&self) -> Option<i32> {
        self.last_exit_status
    }

    pub fn shutdown(&mut self) {
        if self.is_alive() {
            info!(pid = self.child.id(), "Shutting down Chromium host");
            if let Err(err) = self.child.kill() {
                warn!("Failed to kill Chromium host child process: {err}");
            }
            if let Ok(status) = self.child.wait() {
                self.last_exit_status = Some(status.code().unwrap_or(-1));
            }
        }
        for name in ["SingletonLock", "SingletonSocket", "SingletonCookie"] {
            let _ = std::fs::remove_file(self.profile_dir.join(name));
        }
    }

    pub fn client(&self) -> &CdpClient {
        &self.client
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn ws_url(&self) -> &str {
        self.client.ws_url()
    }

    pub fn browser_version(&self) -> &str {
        &self.browser_version
    }

    pub fn binary_path(&self) -> &PathBuf {
        &self.binary_path
    }

    pub fn profile_dir(&self) -> &PathBuf {
        &self.profile_dir
    }
}

impl Drop for ChromiumHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}
