//! Optional Chromium DevTools Protocol (CDP) enhancement for manual CurseForge
//! downloads.
//!
//! Prefer launching a dedicated Chromium-family browser (Chrome, Chromium,
//! Edge, Brave) with a temporary profile so downloads can be directed into the
//! folder Pandora is watching and the exact tab/window can be closed afterwards.
//! If no Chromium browser is installed or CDP control fails, fall back to the
//! OS default browser via the `open` crate (manual download behavior).

use std::path::{Path, PathBuf};
use std::time::Duration;

use command::{PandoraArg, PandoraCommand, PandoraProcess};
use futures::AsyncReadExt;
use gpui::{
    BackgroundExecutor,
    http_client::{self, AsyncBody, HttpClient},
};
use schema::USER_AGENT;

const CDP_PORTS: &[u16] = &[9222];

pub struct ChromiumSession {
    port: u16,
    client: reqwest_client::ReqwestClient,
    target_ids: Vec<String>,
    owned_process: Option<PandoraProcess>,
    temp_profile: Option<PathBuf>,
}

pub enum BrowserLaunch {
    /// The page was opened in the OS default browser; we have no way to close it.
    Default,
    /// The page was opened in a controllable Chromium instance.
    ChromiumCdp(ChromiumSession),
}

impl BrowserLaunch {
    /// Close the tab(s) we opened, if we can.
    pub async fn close_tabs(&self) {
        let BrowserLaunch::ChromiumCdp(session) = self else {
            log::info!("No Chromium CDP session to close tabs for (used OS default browser)");
            return;
        };

        for target_id in &session.target_ids {
            let url = format!("http://127.0.0.1:{}/json/close/{}", session.port, target_id);
            match session.client.get(&url, ().into(), true).await {
                Ok(response) if response.status().is_success() => {
                    log::info!("Closed CurseForge download tab via CDP: {target_id}");
                },
                Ok(response) => {
                    log::warn!("CDP tab close returned HTTP {}", response.status());
                },
                Err(err) => {
                    log::error!("Failed to close Chromium download tab via CDP: {err}");
                },
            }
        }
    }

    /// Close the Chromium window if we launched a dedicated instance for this
    /// download. The caller is responsible for closing tabs first. Never touches
    /// a browser the user already had open.
    pub fn close_window_if_owned(&mut self) {
        let BrowserLaunch::ChromiumCdp(session) = self else {
            return;
        };

        if let Some(process) = session.owned_process.take() {
            log::info!("Closing dedicated Chromium window after manual CurseForge download");
            if let Err(err) = process.kill() {
                log::error!("Failed to kill dedicated Chromium instance: {err}");
            } else {
                log::info!("Dedicated Chromium window closed");
            }
        } else {
            log::info!("Leaving existing Chromium instance open (not launched by Pandora)");
        }

        if let Some(profile) = session.temp_profile.take() {
            if let Err(err) = std::fs::remove_dir_all(&profile) {
                log::warn!("Failed to remove temporary Chromium profile at {}: {err}", profile.display());
            }
        }
    }
}

/// Open a single `url` as the download page. Falls back to the OS default
/// browser whenever the Chromium path is unavailable or fails. If
/// `download_dir` is set and Pandora launches a dedicated Chromium instance,
/// the temporary profile is configured to download directly into that folder.
pub async fn open_download_page(
    url: &str,
    download_dir: Option<PathBuf>,
    executor: BackgroundExecutor,
    dedicated: bool,
) -> BrowserLaunch {
    open_download_pages(&[url], download_dir, executor, dedicated)
        .await
        .into_iter()
        .next()
        .unwrap_or(BrowserLaunch::Default)
}

/// Open one or more pages. When a Chromium-family browser is available all urls
/// are opened as tabs in a single controllable Chromium instance; otherwise all
/// urls are opened via the OS default browser. If `download_dir` is set and
/// Pandora launches a dedicated Chromium instance, the temporary profile is
/// configured to download directly into that folder.
pub async fn open_download_pages(
    urls: &[&str],
    download_dir: Option<PathBuf>,
    executor: BackgroundExecutor,
    dedicated: bool,
) -> Vec<BrowserLaunch> {
    if !urls.is_empty() {
        if let Some(binary) = detect_chromium_browser() {
            log::info!(
                "Browser-assisted CurseForge fallback starting via Chromium CDP for {} page(s)",
                urls.len()
            );
            match try_open_via_cdp(binary, urls, download_dir, executor, dedicated).await {
                Ok(session) => {
                    log::info!(
                        "Opened {} manual download page(s) via Chromium CDP (port {})",
                        urls.len(),
                        session.port
                    );
                    return vec![BrowserLaunch::ChromiumCdp(session)];
                },
                Err(err) => {
                    log::warn!("Failed to open download page via Chromium CDP, falling back to default browser: {err}");
                },
            }
        } else {
            log::warn!(
                "No installed Chromium-family browser was detected; using the OS default browser for manual download"
            );
        }
    }

    for url in urls {
        log::warn!("Using OS default browser for manual CurseForge download: {url}");
        if let Err(err) = open::that_detached(*url) {
            log::error!("Failed to open manual CurseForge download URL {url}: {err}");
        }
    }

    vec![BrowserLaunch::Default]
}

/// Open the pages through the Chrome DevTools Protocol. Prefers attaching to an
/// already-running Chromium that was launched with `--remote-debugging-port`;
/// otherwise launches a dedicated, temporary-profile Chromium window.
async fn try_open_via_cdp(
    binary: PandoraArg,
    urls: &[&str],
    download_dir: Option<PathBuf>,
    executor: BackgroundExecutor,
    dedicated: bool,
) -> anyhow::Result<ChromiumSession> {
    let client = reqwest_client::ReqwestClient::user_agent(&USER_AGENT)?;

    // Attach to an existing Chromium instance if one is reachable, unless
    // the caller needs a dedicated instance it can close afterwards.
    if !dedicated {
        for &port in CDP_PORTS {
            if probe_cdp(&client, port).await {
                let target_ids = create_targets(&client, port, urls).await?;
                return Ok(ChromiumSession {
                    port,
                    client,
                    target_ids,
                    owned_process: None,
                    temp_profile: None,
                });
            }
        }
    }

    // Otherwise launch a dedicated instance with a temporary profile.
    let profile = std::env::temp_dir().join(format!("pandora-cdp-{}-{}", std::process::id(), rand::random::<u64>()));
    std::fs::create_dir_all(&profile)?;
    if let Some(download_dir) = download_dir {
        let default_dir = profile.join("Default");
        std::fs::create_dir_all(&default_dir)?;
        let download_dir = download_dir.to_string_lossy().to_string();
        log::info!("Configuring dedicated Chromium downloads directory: {download_dir}");
        let preferences = serde_json::json!({
            "download": {
                "default_directory": download_dir,
                "prompt_for_download": false,
                "directory_upgrade": true
            },
            "savefile": {
                "default_directory": download_dir,
                "directory_upgrade": true
            }
        });
        std::fs::write(default_dir.join("Preferences"), serde_json::to_vec(&preferences)?)?;
    }

    let port = (CDP_PORTS[0]..CDP_PORTS[0] + 8)
        .find(|port| std::net::TcpListener::bind(("127.0.0.1", *port)).is_ok())
        .ok_or_else(|| anyhow::anyhow!("no free Chromium debugging port"))?;
    let mut command = PandoraCommand::new(binary);
    command.arg(format!("--remote-debugging-port={port}"));
    command.arg(format!("--user-data-dir={}", profile.display()));
    command.arg("--no-first-run");
    command.arg("--no-default-browser-check");
    command.arg("--disable-default-apps");
    command.arg("about:blank");

    let child = command.spawn().await?;

    // Wait for the debugging endpoint to come up.
    let mut launched = false;
    for _ in 0..50 {
        executor.timer(Duration::from_millis(100)).await;
        if probe_cdp(&client, port).await {
            launched = true;
            break;
        }
    }

    if !launched {
        // Give up on the dedicated instance; kill it and fall back.
        let _ = child.process.kill();
        let _ = std::fs::remove_dir_all(&profile);
        anyhow::bail!("dedicated Chromium instance did not expose a debugging endpoint");
    }

    match create_targets(&client, port, urls).await {
        Ok(target_ids) => Ok(ChromiumSession {
            port,
            client,
            target_ids,
            owned_process: Some(child.process),
            temp_profile: Some(profile),
        }),
        Err(err) => {
            let _ = child.process.kill();
            let _ = std::fs::remove_dir_all(&profile);
            Err(err)
        },
    }
}

async fn probe_cdp(client: &reqwest_client::ReqwestClient, port: u16) -> bool {
    let url = format!("http://127.0.0.1:{port}/json/version");
    match client.get(&url, ().into(), true).await {
        Ok(response) => response.status().is_success(),
        Err(_) => false,
    }
}

async fn create_targets(
    client: &reqwest_client::ReqwestClient,
    port: u16,
    urls: &[&str],
) -> anyhow::Result<Vec<String>> {
    let mut target_ids = Vec::with_capacity(urls.len());
    for url in urls {
        target_ids.push(create_target(client, port, url).await?);
    }
    Ok(target_ids)
}

async fn create_target(client: &reqwest_client::ReqwestClient, port: u16, url: &str) -> anyhow::Result<String> {
    let encoded = urlencoding::encode(url);
    let endpoint = format!("http://127.0.0.1:{port}/json/new?{encoded}");

    // Recent Chrome requires PUT for /json/new; older versions accepted GET.
    let request = http_client::http::Request::builder()
        .method(http_client::http::Method::PUT)
        .uri(&endpoint)
        .body(AsyncBody::empty())?;

    let mut response = client.send(request).await?;
    if !response.status().is_success() {
        anyhow::bail!("CDP /json/new returned HTTP {}", response.status());
    }

    let mut body = Vec::new();
    response.body_mut().read_to_end(&mut body).await?;
    let json: serde_json::Value = serde_json::from_slice(&body)?;
    let target_id = json
        .get("id")
        .and_then(|id| id.as_str())
        .ok_or_else(|| anyhow::anyhow!("CDP /json/new response did not contain a target id"))?;

    Ok(target_id.to_string())
}

/// Find a Chromium-family browser to drive. Prefer the OS default browser,
/// but fall back to any installed Chromium-family browser because the manual
/// download fallback only works with an externally controllable browser.
pub fn detect_chromium_browser() -> Option<PandoraArg> {
    detect_chromium_default().or_else(detect_chromium_installed)
}

#[cfg(target_os = "linux")]
fn detect_chromium_installed() -> Option<PandoraArg> {
    const CANDIDATES: &[&str] = &[
        "google-chrome",
        "google-chrome-stable",
        "chrome",
        "chromium",
        "chromium-browser",
        "microsoft-edge",
        "microsoft-edge-stable",
        "brave",
        "brave-browser",
    ];

    for candidate in CANDIDATES {
        if let Some(path) = find_in_path(candidate) {
            return Some(PandoraArg::from(path));
        }
    }

    None
}

#[cfg(target_os = "windows")]
fn detect_chromium_installed() -> Option<PandoraArg> {
    const RELATIVE_PATHS: &[&str] = &[
        r"Google\Chrome\Application\chrome.exe",
        r"Microsoft\Edge\Application\msedge.exe",
        r"BraveSoftware\Brave-Browser\Application\brave.exe",
    ];

    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(dir) = std::env::var_os("ProgramFiles") {
        roots.push(PathBuf::from(dir));
    }
    if let Some(dir) = std::env::var_os("ProgramFiles(x86)") {
        roots.push(PathBuf::from(dir));
    }
    if let Some(dir) = std::env::var_os("LOCALAPPDATA") {
        roots.push(PathBuf::from(dir));
    }

    for root in roots {
        for relative in RELATIVE_PATHS {
            let candidate = root.join(relative);
            if candidate.is_file() {
                return Some(PandoraArg::from(candidate));
            }
        }
    }

    None
}

#[cfg(target_os = "macos")]
fn detect_chromium_installed() -> Option<PandoraArg> {
    detect_chromium_default_macos().map(PandoraArg::from)
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
fn detect_chromium_installed() -> Option<PandoraArg> {
    None
}

/// Detect whether the OS default browser is Chromium-family. Returns the path
/// (or name) of the Chromium-family browser binary, or `None` if the default
/// browser is unknown or not Chromium-based.
pub fn detect_chromium_default() -> Option<PandoraArg> {
    #[cfg(target_os = "linux")]
    {
        detect_chromium_default_linux().map(PandoraArg::from)
    }
    #[cfg(target_os = "windows")]
    {
        detect_chromium_default_windows().map(PandoraArg::from)
    }
    #[cfg(target_os = "macos")]
    {
        detect_chromium_default_macos().map(PandoraArg::from)
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        None
    }
}

#[cfg(target_os = "linux")]
fn detect_chromium_default_linux() -> Option<PathBuf> {
    let output = std::process::Command::new("xdg-settings")
        .arg("get")
        .arg("default-web-browser")
        .output()
        .ok()?;
    let desktop_id = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if desktop_id.is_empty() {
        return None;
    }

    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(data_home) = std::env::var_os("XDG_DATA_HOME") {
        dirs.push(PathBuf::from(data_home).join("applications"));
    } else if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".local/share/applications"));
    }
    let data_dirs = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".to_string());
    for dir in data_dirs.split(':') {
        if !dir.is_empty() {
            dirs.push(PathBuf::from(dir).join("applications"));
        }
    }

    let mut exec = None;
    for dir in dirs {
        let Ok(contents) = std::fs::read_to_string(dir.join(&desktop_id)) else {
            continue;
        };
        for line in contents.lines() {
            if let Some(rest) = line.strip_prefix("Exec=") {
                let Some(first) = rest.split_whitespace().next() else {
                    continue;
                };
                exec = Some(first.trim_matches('"').to_string());
                break;
            }
        }
        if exec.is_some() {
            break;
        }
    }

    let exec = exec?;
    let path = Path::new(&exec);
    let base = path.file_name()?.to_str()?.to_string();

    const CHROMIUM_BINARIES: &[&str] = &[
        "google-chrome",
        "google-chrome-stable",
        "chrome",
        "chromium",
        "chromium-browser",
        "microsoft-edge",
        "microsoft-edge-stable",
        "brave",
        "brave-browser",
    ];

    if !CHROMIUM_BINARIES.contains(&base.as_str()) {
        return None;
    }

    if path.is_absolute() {
        return path.is_file().then(|| path.to_path_buf());
    }

    find_in_path(&base)
}

#[cfg(target_os = "linux")]
fn find_in_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn detect_chromium_default_windows() -> Option<PathBuf> {
    let prog_id = query_user_choice_prog_id()?;

    let (binary_name, relative_paths): (&str, &[&str]) = match prog_id.as_str() {
        "ChromeHTML" => ("chrome.exe", &[r"Google\Chrome\Application\chrome.exe"]),
        "MSEdgeHTM" => ("msedge.exe", &[r"Microsoft\Edge\Application\msedge.exe"]),
        "BraveHTML" => ("brave.exe", &[r"BraveSoftware\Brave-Browser\Application\brave.exe"]),
        _ => return None,
    };

    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(dir) = std::env::var_os("ProgramFiles") {
        roots.push(PathBuf::from(dir));
    }
    if let Some(dir) = std::env::var_os("ProgramFiles(x86)") {
        roots.push(PathBuf::from(dir));
    }
    if let Some(dir) = std::env::var_os("LOCALAPPDATA") {
        roots.push(PathBuf::from(dir));
    }

    for root in roots {
        for relative in relative_paths {
            let candidate = root.join(relative);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    // Fall back to searching PATH for the binary name.
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(binary_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    None
}

#[cfg(target_os = "windows")]
fn query_user_choice_prog_id() -> Option<String> {
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };
    use windows::core::HSTRING;

    unsafe {
        let subkey = HSTRING::from(r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\http\UserChoice");
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, &subkey, Some(0), KEY_READ, &mut key) != ERROR_SUCCESS {
            return None;
        }

        let value_name = HSTRING::from("ProgId");
        let mut size: u32 = 0;
        if RegQueryValueExW(key, &value_name, None, None, None, Some(&mut size)) != ERROR_SUCCESS || size == 0 {
            let _ = RegCloseKey(key);
            return None;
        }

        let mut buffer = vec![0u8; size as usize];
        if RegQueryValueExW(key, &value_name, None, None, Some(buffer.as_mut_ptr()), Some(&mut size)) != ERROR_SUCCESS {
            let _ = RegCloseKey(key);
            return None;
        }
        let _ = RegCloseKey(key);

        let units: Vec<u16> = buffer.chunks_exact(2).map(|chunk| u16::from_ne_bytes([chunk[0], chunk[1]])).collect();
        Some(String::from_utf16_lossy(&units).trim_end_matches('\0').to_string())
    }
}

#[cfg(target_os = "macos")]
fn detect_chromium_default_macos() -> Option<PathBuf> {
    // Best-effort: without a reliable LaunchServices query from Rust, prefer
    // Google Chrome, then Microsoft Edge, then Brave Browser.
    const CANDIDATES: &[&str] = &[
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
    ];

    for candidate in CANDIDATES {
        let path = Path::new(candidate);
        if path.is_file() {
            return Some(path.to_path_buf());
        }
    }

    None
}
