//! Automatic updates from this project's GitHub releases.
//!
//! A newer release is downloaded, checked against the SHA-256 digest GitHub publishes for it, and
//! swapped in beside the running exe. It takes effect at the next start: restarting is left to the
//! user, because quitting puts the fans back to Auto.
//!
//! nitro-rs often runs elevated, so anything unexpected in a release means "do not install". The
//! digest proves the download is what the release contains. It does not protect against someone
//! who can publish releases on the repository.

use eframe::egui;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::ffi::c_void;
use std::fs;
use std::io::Read;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{self, RecvTimeoutError, Sender},
    Arc, Mutex,
};
use std::thread;
use std::time::Duration;

const LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/amitsinghrawat777/nitro-rs/releases/latest";
const DOWNLOAD_PREFIX: &str = "https://github.com/amitsinghrawat777/nitro-rs/releases/download/";
const ASSET_NAME: &str = "nitro-rs.exe";

const MAX_JSON_BYTES: usize = 1024 * 1024;
const MIN_EXE_BYTES: usize = 256 * 1024;
const MAX_EXE_BYTES: usize = 64 * 1024 * 1024;

const FIRST_CHECK_DELAY: Duration = Duration::from_secs(5);
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const RETRY_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// Tells the new copy to wait for the old one instead of handing over to it.
pub const AFTER_UPDATE_FLAG: &str = "--after-update";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const FILE_SHARE_READ: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(u32, u32, u32);

impl Version {
    /// Accepts exactly `1.2.3` or `v1.2.3`, so tags like `v1.2.3-beta` are never installed.
    fn parse(text: &str) -> Option<Self> {
        let text = text.strip_prefix('v').unwrap_or(text);
        let mut parts = text.split('.').map(|p| {
            let digits = !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
            digits.then(|| p.parse::<u32>().ok()).flatten()
        });
        let version = Self(parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(version)
    }

    fn current() -> Self {
        Self::parse(env!("CARGO_PKG_VERSION")).expect("Cargo.toml version is MAJOR.MINOR.PATCH")
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateStatus {
    Idle,
    Checking,
    Downloading(Version),
    UpToDate,
    /// In place on disk, and used from the next start.
    Installed {
        version: Version,
        sha256: [u8; 32],
    },
    Failed(String),
}

#[derive(Deserialize)]
struct ReleaseJson {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    assets: Vec<AssetJson>,
}

#[derive(Deserialize)]
struct AssetJson {
    name: String,
    browser_download_url: String,
    digest: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
struct Release {
    version: Version,
    url: String,
    sha256: [u8; 32],
}

/// Runs checks on its own thread for as long as the app is open.
pub struct Updater {
    status: Arc<Mutex<UpdateStatus>>,
    automatic: Arc<AtomicBool>,
    check_now: Sender<()>,
    exe: Option<PathBuf>,
}

impl Updater {
    pub fn start(automatic: bool, ctx: egui::Context) -> Self {
        // Read before any swap, while the path certainly refers to the running exe.
        let exe = std::env::current_exe().ok();
        let status = Arc::new(Mutex::new(UpdateStatus::Idle));
        let automatic = Arc::new(AtomicBool::new(automatic));
        let (check_now, requests) = mpsc::channel();

        if let Some(exe) = exe.clone() {
            let status = Arc::clone(&status);
            let automatic = Arc::clone(&automatic);
            thread::spawn(move || {
                let set = |new: UpdateStatus| {
                    if let Ok(mut s) = status.lock() {
                        *s = new;
                    }
                    ctx.request_repaint();
                };
                let mut wait = FIRST_CHECK_DELAY;
                loop {
                    let manual = match requests.recv_timeout(wait) {
                        Ok(()) => true,
                        Err(RecvTimeoutError::Timeout) => false,
                        Err(RecvTimeoutError::Disconnected) => return,
                    };
                    remove_previous_exe(&exe);
                    wait = CHECK_INTERVAL;
                    if !manual && !automatic.load(Ordering::Relaxed) {
                        continue;
                    }
                    let before = status
                        .lock()
                        .map(|s| s.clone())
                        .unwrap_or(UpdateStatus::Idle);
                    if matches!(before, UpdateStatus::Installed { .. }) {
                        // The running exe still occupies the `.old` name, so restart comes first.
                        continue;
                    }
                    if cfg!(debug_assertions) {
                        // Never replace a developer's own build.
                        if manual {
                            set(UpdateStatus::Failed(
                                "Updates are turned off in development builds.".into(),
                            ));
                        }
                        continue;
                    }

                    set(UpdateStatus::Checking);
                    let release = match latest_release() {
                        Ok(release) => release,
                        Err(e) => {
                            // Being offline is normal, so only a manual check reports it.
                            set(if manual {
                                UpdateStatus::Failed(e)
                            } else {
                                before
                            });
                            wait = RETRY_INTERVAL;
                            continue;
                        }
                    };
                    if release.version <= Version::current() {
                        set(UpdateStatus::UpToDate);
                        continue;
                    }

                    set(UpdateStatus::Downloading(release.version));
                    match install(&release, &exe) {
                        Ok(true) => set(UpdateStatus::Installed {
                            version: release.version,
                            sha256: release.sha256,
                        }),
                        Ok(false) => set(UpdateStatus::UpToDate),
                        // Tried again tomorrow, not hourly: each try is a full download.
                        Err(e) => set(UpdateStatus::Failed(format!(
                            "Version {} could not be installed: {e}",
                            release.version
                        ))),
                    }
                }
            });
        }

        Self {
            status,
            automatic,
            check_now,
            exe,
        }
    }

    pub fn status(&self) -> UpdateStatus {
        self.status
            .lock()
            .map(|s| s.clone())
            .unwrap_or(UpdateStatus::Idle)
    }

    pub fn set_automatic(&self, on: bool) {
        self.automatic.store(on, Ordering::Relaxed);
        if on && !cfg!(debug_assertions) {
            self.check_now();
        }
    }

    pub fn check_now(&self) {
        let _ = self.check_now.send(());
    }

    /// Starts the installed version, which waits for this copy to quit.
    pub fn launch_new_version(&self) -> Result<(), String> {
        let exe = self.exe.as_ref().ok_or("The app's own path is unknown")?;
        let UpdateStatus::Installed { sha256, .. } = self.status() else {
            return Err("No update is installed".into());
        };
        // Held until the process exists, so the file cannot be exchanged in between.
        let _locked = open_verified(exe, &sha256)?;
        Command::new(exe)
            .arg(AFTER_UPDATE_FLAG)
            // main() detached from the console, so there are no valid handles to inherit.
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Could not start the new version: {e}"))
    }
}

fn latest_release() -> Result<Release, String> {
    parse_release(&https_get(LATEST_RELEASE_URL, MAX_JSON_BYTES)?)
}

fn parse_release(json: &[u8]) -> Result<Release, String> {
    let release: ReleaseJson =
        serde_json::from_slice(json).map_err(|e| format!("Unexpected answer from GitHub: {e}"))?;
    if release.draft || release.prerelease {
        return Err("The latest release is not a stable one".into());
    }
    let version = Version::parse(&release.tag_name)
        .ok_or_else(|| format!("Unknown version format: {}", release.tag_name))?;
    let asset = release
        .assets
        .into_iter()
        .find(|a| a.name == ASSET_NAME)
        .ok_or_else(|| format!("Release {version} has no {ASSET_NAME}"))?;
    if !asset.browser_download_url.starts_with(DOWNLOAD_PREFIX) {
        return Err(format!("Release {version} points to an unexpected address"));
    }
    let sha256 = asset
        .digest
        .as_deref()
        .and_then(parse_sha256)
        .ok_or_else(|| format!("Release {version} has no SHA-256 checksum"))?;
    Ok(Release {
        version,
        url: asset.browser_download_url,
        sha256,
    })
}

fn parse_sha256(digest: &str) -> Option<[u8; 32]> {
    let hex = digest.strip_prefix("sha256:")?.as_bytes();
    if hex.len() != 64 {
        return None;
    }
    let nibble = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let mut out = [0u8; 32];
    for (byte, pair) in out.iter_mut().zip(hex.chunks(2)) {
        *byte = nibble(pair[0])? << 4 | nibble(pair[1])?;
    }
    Some(out)
}

/// Returns `Ok(false)` when the running exe already is this release.
fn install(release: &Release, exe: &Path) -> Result<bool, String> {
    // Otherwise a release built with a stale version number would reinstall forever.
    if fs::read(exe).is_ok_and(|b| Sha256::digest(b)[..] == release.sha256) {
        return Ok(false);
    }
    let bytes = https_get(&release.url, MAX_EXE_BYTES)?;
    verify(&bytes, &release.sha256)?;
    // The verified bytes in memory are what gets written, never a file re-read from disk.
    swap_exe(exe, &bytes)?;
    Ok(true)
}

fn verify(bytes: &[u8], sha256: &[u8; 32]) -> Result<(), String> {
    if Sha256::digest(bytes)[..] != sha256[..] {
        return Err("the download does not match its checksum".into());
    }
    if bytes.len() < MIN_EXE_BYTES || !bytes.starts_with(b"MZ") {
        return Err("the download is not a Windows program".into());
    }
    Ok(())
}

/// This copy may be elevated and the new one inherits that, while the app folder is often writable
/// by any program. So the exe is checked again, and stays locked while the handle is open.
fn open_verified(exe: &Path, sha256: &[u8; 32]) -> Result<fs::File, String> {
    let mut file = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(exe)
        .map_err(|e| format!("Could not open the new version: {e}"))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|e| format!("Could not read the new version: {e}"))?;
    if Sha256::digest(&bytes)[..] != sha256[..] {
        return Err(
            "The new version was changed after it was installed, so it was not started".into(),
        );
    }
    Ok(file)
}

fn sibling(exe: &Path, suffix: &str) -> PathBuf {
    let mut name = exe.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Windows cannot overwrite a running exe but can rename it, so the running file is moved aside.
fn swap_exe(exe: &Path, bytes: &[u8]) -> Result<(), String> {
    let new = sibling(exe, ".new");
    let old = sibling(exe, ".old");
    if old.exists() {
        fs::remove_file(&old).map_err(|e| format!("the previous version is still in use ({e})"))?;
    }
    if let Err(e) = fs::write(&new, bytes) {
        let _ = fs::remove_file(&new);
        return Err(format!("the app folder is not writable ({e})"));
    }
    if let Err(e) = rename_retrying(exe, &old) {
        let _ = fs::remove_file(&new);
        return Err(format!("the running app could not be moved aside ({e})"));
    }
    if let Err(e) = rename_retrying(&new, exe) {
        let restored = rename_retrying(&old, exe);
        let _ = fs::remove_file(&new);
        return Err(match restored {
            Ok(()) => format!("the new version could not be put in place ({e})"),
            Err(r) => format!(
                "the new version could not be put in place ({e}), and the current one is now {} ({r})",
                old.display()
            ),
        });
    }
    Ok(())
}

/// Antivirus software often holds a freshly written file open for a moment.
fn rename_retrying(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut result = fs::rename(from, to);
    for _ in 0..5 {
        if result.is_ok() || !from.exists() {
            break;
        }
        thread::sleep(Duration::from_millis(200));
        result = fs::rename(from, to);
    }
    result
}

/// Removes the exe left over from an earlier update. While it still runs this fails harmlessly.
fn remove_previous_exe(exe: &Path) {
    let _ = fs::remove_file(sibling(exe, ".old"));
}

// ============================================================================
// HTTPS through WinHTTP: system certificates and proxy, no extra TLS dependency
// ============================================================================

const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
const WINHTTP_QUERY_STATUS_CODE_NUMBER: u32 = 19 | 0x2000_0000;
const HTTPS_PORT: u16 = 443;

#[link(name = "winhttp")]
extern "system" {
    fn WinHttpOpen(
        agent: *const u16,
        access_type: u32,
        proxy: *const u16,
        bypass: *const u16,
        flags: u32,
    ) -> *mut c_void;
    fn WinHttpSetTimeouts(
        session: *mut c_void,
        resolve: i32,
        connect: i32,
        send: i32,
        receive: i32,
    ) -> i32;
    fn WinHttpConnect(
        session: *mut c_void,
        server: *const u16,
        port: u16,
        reserved: u32,
    ) -> *mut c_void;
    fn WinHttpOpenRequest(
        connection: *mut c_void,
        verb: *const u16,
        path: *const u16,
        version: *const u16,
        referrer: *const u16,
        accept_types: *const *const u16,
        flags: u32,
    ) -> *mut c_void;
    fn WinHttpSendRequest(
        request: *mut c_void,
        headers: *const u16,
        headers_length: u32,
        optional: *const c_void,
        optional_length: u32,
        total_length: u32,
        context: usize,
    ) -> i32;
    fn WinHttpReceiveResponse(request: *mut c_void, reserved: *mut c_void) -> i32;
    fn WinHttpQueryHeaders(
        request: *mut c_void,
        info_level: u32,
        name: *const u16,
        buffer: *mut c_void,
        buffer_length: *mut u32,
        index: *mut u32,
    ) -> i32;
    fn WinHttpReadData(
        request: *mut c_void,
        buffer: *mut c_void,
        to_read: u32,
        read: *mut u32,
    ) -> i32;
    fn WinHttpCloseHandle(handle: *mut c_void) -> i32;
}

struct HttpHandle(*mut c_void);

impl HttpHandle {
    fn new(raw: *mut c_void) -> Result<Self, String> {
        if raw.is_null() {
            Err(network_error())
        } else {
            Ok(Self(raw))
        }
    }
}

impl Drop for HttpHandle {
    fn drop(&mut self) {
        unsafe {
            WinHttpCloseHandle(self.0);
        }
    }
}

fn network_error() -> String {
    let code = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
    format!("Could not reach GitHub (network error {code})")
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Downloads an `https://` address. WinHTTP follows redirects but never from HTTPS to HTTP.
fn https_get(url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let (host, path) = url
        .strip_prefix("https://")
        .and_then(|rest| rest.split_once('/'))
        .ok_or("Only https addresses are supported")?;
    let check = |ok: i32| {
        if ok == 0 {
            Err(network_error())
        } else {
            Ok(())
        }
    };

    unsafe {
        let session = HttpHandle::new(WinHttpOpen(
            wide("nitro-rs-updater").as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        ))?;
        check(WinHttpSetTimeouts(
            session.0, 10_000, 10_000, 15_000, 30_000,
        ))?;
        let connection = HttpHandle::new(WinHttpConnect(
            session.0,
            wide(host).as_ptr(),
            HTTPS_PORT,
            0,
        ))?;
        let request = HttpHandle::new(WinHttpOpenRequest(
            connection.0,
            wide("GET").as_ptr(),
            wide(&format!("/{path}")).as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        check(WinHttpSendRequest(
            request.0,
            ptr::null(),
            0,
            ptr::null(),
            0,
            0,
            0,
        ))?;
        check(WinHttpReceiveResponse(request.0, ptr::null_mut()))?;

        let mut status = 0u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        check(WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE_NUMBER,
            ptr::null(),
            (&mut status as *mut u32).cast(),
            &mut size,
            ptr::null_mut(),
        ))?;
        if status != 200 {
            return Err(format!("GitHub answered with status {status}"));
        }

        let mut body = Vec::new();
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            let mut read = 0u32;
            check(WinHttpReadData(
                request.0,
                chunk.as_mut_ptr().cast(),
                chunk.len() as u32,
                &mut read,
            ))?;
            if read == 0 {
                return Ok(body);
            }
            if body.len() + read as usize > max_bytes {
                return Err("The download is larger than expected".into());
            }
            body.extend_from_slice(&chunk[..read as usize]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "99d3ac13595b4151fec11dfb6f61cd6b2d0a3f1360e4cb3f09fe4990b813d6fd";

    fn json(tag: &str, name: &str, url: &str, digest: &str, prerelease: bool) -> Vec<u8> {
        format!(
            r#"{{"tag_name":"{tag}","draft":false,"prerelease":{prerelease},"extra":1,
               "assets":[{{"name":"notes.txt","browser_download_url":"x","digest":null}},
                         {{"name":"{name}","browser_download_url":"{url}","digest":{digest}}}]}}"#
        )
        .into_bytes()
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nitro-rs-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn versions_compare_as_numbers() {
        let v = |s| Version::parse(s).unwrap();
        assert!(v("v0.10.0") > v("0.9.9"));
        assert!(v("1.0.0") > v("0.99.99"));
        assert_eq!(v("v0.5.1"), v("0.5.1"));
        assert_eq!(v("v0.5.1").to_string(), "0.5.1");
        for bad in [
            "",
            "v1",
            "1.2",
            "1.2.3.4",
            "1.2.3-beta",
            "1..3",
            "+1.2.3",
            "vv1.2.3",
        ] {
            assert_eq!(Version::parse(bad), None, "{bad}");
        }
        Version::current();
    }

    #[test]
    fn a_normal_release_is_accepted() {
        let url = format!("{DOWNLOAD_PREFIX}v0.6.0/nitro-rs.exe");
        let digest = format!("\"sha256:{HASH}\"");
        let r = parse_release(&json("v0.6.0", ASSET_NAME, &url, &digest, false)).unwrap();
        assert_eq!(r.version, Version(0, 6, 0));
        assert_eq!(r.url, url);
        assert_eq!((r.sha256[0], r.sha256[31]), (0x99, 0xfd));
    }

    #[test]
    fn unusual_releases_are_refused() {
        let url = format!("{DOWNLOAD_PREFIX}v0.6.0/nitro-rs.exe");
        let digest = format!("\"sha256:{HASH}\"");
        let ok = |tag, name, url: &str, digest: &str, pre| {
            parse_release(&json(tag, name, url, digest, pre)).is_ok()
        };
        assert!(ok("v0.6.0", ASSET_NAME, &url, &digest, false));
        assert!(!ok("v0.6.0", ASSET_NAME, &url, &digest, true));
        assert!(!ok("nightly", ASSET_NAME, &url, &digest, false));
        assert!(!ok("v0.6.0", "other.exe", &url, &digest, false));
        assert!(!ok("v0.6.0", ASSET_NAME, &url, "null", false));
        assert!(!ok("v0.6.0", ASSET_NAME, &url, "\"sha256:1234\"", false));
        assert!(!ok("v0.6.0", ASSET_NAME, &url, "\"md5:1234\"", false));
        for other in [
            "https://example.com/nitro-rs.exe",
            "http://github.com/amitsinghrawat777/nitro-rs/releases/download/v0.6.0/nitro-rs.exe",
            "https://github.com/someone-else/nitro-rs/releases/download/v0.6.0/nitro-rs.exe",
        ] {
            assert!(!ok("v0.6.0", ASSET_NAME, other, &digest, false), "{other}");
        }
        assert!(parse_release(b"<html>rate limited</html>").is_err());
    }

    #[test]
    fn only_the_exact_download_passes() {
        let mut exe = b"MZ".to_vec();
        exe.resize(MIN_EXE_BYTES, 7);
        let hash: [u8; 32] = Sha256::digest(&exe).into();
        assert!(verify(&exe, &hash).is_ok());

        let mut tampered = exe.clone();
        tampered[1000] ^= 1;
        assert!(verify(&tampered, &hash).is_err());
        assert!(verify(&exe[..exe.len() - 1], &hash).is_err());

        let page = vec![b'<'; MIN_EXE_BYTES];
        let page_hash: [u8; 32] = Sha256::digest(&page).into();
        assert!(verify(&page, &page_hash).is_err());
    }

    #[test]
    fn swap_keeps_the_old_exe_until_the_next_start() {
        let dir = temp_dir("swap");
        let exe = dir.join("nitro-rs.exe");
        fs::write(&exe, "old").unwrap();
        fs::write(sibling(&exe, ".old"), "older").unwrap();

        swap_exe(&exe, b"new").unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"new");
        assert_eq!(fs::read(sibling(&exe, ".old")).unwrap(), b"old");
        assert!(!sibling(&exe, ".new").exists());

        remove_previous_exe(&exe);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failed_swap_leaves_the_current_exe_in_place() {
        let dir = temp_dir("rollback");
        let exe = dir.join("nitro-rs.exe");
        fs::write(&exe, "current").unwrap();

        // Opened without delete sharing, so Windows refuses to rename it.
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&exe)
            .unwrap();
        assert!(swap_exe(&exe, b"new").is_err());
        drop(lock);

        assert_eq!(fs::read(&exe).unwrap(), b"current");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_installed_exe_is_checked_and_locked_before_launch() {
        let dir = temp_dir("launch");
        let exe = dir.join("nitro-rs.exe");
        fs::write(&exe, "new version").unwrap();
        let hash: [u8; 32] = Sha256::digest("new version").into();

        let locked = open_verified(&exe, &hash).unwrap();
        assert!(fs::write(&exe, "exchanged").is_err());
        assert!(fs::rename(&exe, dir.join("moved.exe")).is_err());
        drop(locked);

        fs::write(&exe, "exchanged").unwrap();
        assert!(open_verified(&exe, &hash).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn plain_http_is_refused() {
        assert!(https_get("http://github.com/x", 10).is_err());
    }
}
