//! Self-updating from GitHub releases.
//!
//! On launch (and every few hours) we look at the latest release. If it's newer, the platform's
//! build is downloaded next to the installed app and checked against the SHA-256 GitHub lists
//! for it. It's swapped in when the user clicks Restart, or otherwise when the app quits, so the
//! next launch is already up to date. Nothing ever restarts on its own.
//!
//! macOS replaces the whole .app bundle with the one from the release's .zip (unpacked with
//! `ditto`, which keeps the signature intact). Windows can't overwrite a running .exe but can
//! rename it, so the old one is moved aside and deleted on the next launch.
//!
//! On Linux only the AppImage updates itself (the file is replaced, like the Windows .exe);
//! .deb, .rpm and .tar.gz installs belong to the package manager or the user.
//!
//! When the app can't write where it's installed (macOS running it from a read-only translocated
//! copy, a protected folder on Windows, a packaged Linux install), we only point the user at the
//! download.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use serde::Deserialize;
use sha2::{Digest, Sha256};

const LATEST: &str = "https://api.github.com/repos/SwiftServers-org/companion/releases/latest";
pub const RELEASES_PAGE: &str = "https://github.com/SwiftServers-org/companion/releases/latest";

#[cfg(target_os = "macos")]
const ASSET: &str = "SwiftServers-Companion.zip";
#[cfg(windows)]
const ASSET: &str = "SwiftServers-Companion.exe";
#[cfg(target_os = "linux")]
const ASSET: &str = "SwiftServers-Companion-x86_64.AppImage";
#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
const ASSET: &str = "";

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    html_url: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<GithubAsset>,
}

#[derive(Deserialize)]
struct GithubAsset {
    name: String,
    size: u64,
    browser_download_url: String,
    digest: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    pub page: String,
    download: Option<Download>,
}

#[derive(Clone, Debug)]
struct Download {
    url: String,
    size: u64,
    sha256: Option<String>,
}

/// A downloaded update, ready to be swapped in.
#[derive(Clone, Debug)]
pub struct Staged {
    pub version: String,
    /// The new .app, .exe or .AppImage, sitting next to the installed one.
    new: PathBuf,
    /// The installed copy it replaces.
    installed: PathBuf,
}

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// `1.2.3` as numbers, ignoring a leading `v` and anything after a `-`.
fn parse(version: &str) -> Option<(u64, u64, u64)> {
    let core = version.trim_start_matches('v').split('-').next()?;
    let mut parts = core.split('.').map(|part| part.parse::<u64>().ok());
    Some((
        parts.next()??,
        parts.next().flatten().unwrap_or(0),
        parts.next().flatten().unwrap_or(0),
    ))
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    matches!((parse(candidate), parse(current)), (Some(a), Some(b)) if a > b)
}

/// The latest release, if it's newer than this build.
pub fn check() -> Result<Option<Release>> {
    let agent = crate::api::http_client(Duration::from_secs(20));
    let mut response = agent
        .get(LATEST)
        .header("Accept", "application/vnd.github+json")
        .call()
        .context("couldn't reach GitHub")?;
    match response.status().as_u16() {
        200 => {}
        404 => return Ok(None),
        code => bail!("GitHub answered {code}"),
    }
    let release: GithubRelease = response.body_mut().read_json()?;
    if release.draft || release.prerelease || !is_newer(&release.tag_name, current_version()) {
        return Ok(None);
    }
    let download = release
        .assets
        .iter()
        .find(|asset| !ASSET.is_empty() && asset.name == ASSET)
        .map(|asset| Download {
            url: asset.browser_download_url.clone(),
            size: asset.size,
            sha256: asset
                .digest
                .as_deref()
                .and_then(|digest| digest.strip_prefix("sha256:"))
                .map(str::to_lowercase),
        });
    Ok(Some(Release {
        version: release.tag_name.trim_start_matches('v').to_owned(),
        page: release.html_url,
        download,
    }))
}

/// Downloads and unpacks the update next to the installed app. An error here means the user
/// has to update by hand (the UI then links to the release page).
pub fn download(release: &Release) -> Result<Staged> {
    let download = release
        .download
        .as_ref()
        .ok_or_else(|| anyhow!("no build for this platform"))?;
    let installed = installed_path()?;
    let dir = installed
        .parent()
        .ok_or_else(|| anyhow!("no parent folder"))?;

    // A hidden folder beside the app, so the final move is a rename on the same disk. Creating
    // it also tells us whether we can write there at all.
    let staging = dir.join(format!(".swift-companion-update-{}", release.version));
    if staging.exists() {
        fs::remove_dir_all(&staging)?;
    }
    fs::create_dir_all(&staging).context("can't write next to the app")?;

    let file = staging.join(ASSET);
    fetch(download, &file)?;
    let new = unpack(&file, &staging)?;
    Ok(Staged {
        version: release.version.clone(),
        new,
        installed,
    })
}

fn fetch(download: &Download, path: &Path) -> Result<()> {
    let agent = crate::api::http_client(Duration::from_secs(15 * 60));
    let mut response = agent.get(&download.url).call().context("download failed")?;
    if !response.status().is_success() {
        bail!("download answered {}", response.status());
    }
    let mut reader = response.body_mut().as_reader();
    let mut out = fs::File::create(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    let mut total = 0u64;
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        out.write_all(&buffer[..read])?;
        total += read as u64;
    }
    out.sync_all()?;
    if total != download.size {
        bail!("download was {total} bytes, expected {}", download.size);
    }
    if let Some(expected) = &download.sha256 {
        let actual: String = hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if &actual != expected {
            bail!("download checksum doesn't match");
        }
    }
    Ok(())
}

/// The installed .app bundle (macOS), .exe (Windows) or AppImage (Linux).
fn installed_path() -> Result<PathBuf> {
    let exe = std::env::current_exe()?.canonicalize()?;
    if cfg!(target_os = "macos") {
        // .../SwiftServers Companion.app/Contents/MacOS/swift-companion
        let app = exe
            .ancestors()
            .nth(3)
            .ok_or_else(|| anyhow!("not inside an .app"))?;
        if app.extension().and_then(|ext| ext.to_str()) != Some("app") {
            bail!("not running from an .app bundle");
        }
        // Opened straight from Downloads, macOS runs a read-only copy we can't replace.
        if app.to_string_lossy().contains("/AppTranslocation/") {
            bail!("running from a temporary copy; move the app to Applications");
        }
        Ok(app.to_path_buf())
    } else if cfg!(windows) {
        Ok(exe)
    } else if cfg!(target_os = "linux") {
        // The AppImage runtime tells us where the .AppImage file is; without it this is a
        // package or a plain binary, which we leave alone.
        let appimage =
            std::env::var_os("APPIMAGE").ok_or_else(|| anyhow!("installed by a package"))?;
        Ok(PathBuf::from(appimage))
    } else {
        bail!("updates aren't supported on this platform")
    }
}

#[cfg(target_os = "macos")]
fn unpack(zip: &Path, staging: &Path) -> Result<PathBuf> {
    let status = std::process::Command::new("/usr/bin/ditto")
        .args(["-x", "-k"])
        .arg(zip)
        .arg(staging)
        .status()?;
    if !status.success() {
        bail!("couldn't unpack the update");
    }
    let _ = fs::remove_file(zip);
    let app = fs::read_dir(staging)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .find(|path| path.extension().and_then(|ext| ext.to_str()) == Some("app"))
        .ok_or_else(|| anyhow!("the update has no app in it"))?;
    Ok(app)
}

#[cfg(not(target_os = "macos"))]
fn unpack(file: &Path, _: &Path) -> Result<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(file, fs::Permissions::from_mode(0o755))?;
    }
    Ok(file.to_path_buf())
}

/// Where the replaced copy is parked until it can be deleted.
fn old_name() -> &'static str {
    if cfg!(target_os = "macos") {
        ".swift-companion-old.app"
    } else if cfg!(windows) {
        ".swift-companion-old.exe"
    } else {
        ".swift-companion-old.AppImage"
    }
}

/// Swaps the staged update in place of the installed app. The running process keeps working,
/// since its files stay open even after being moved.
pub fn install(staged: &Staged) -> Result<()> {
    let dir = staged
        .installed
        .parent()
        .ok_or_else(|| anyhow!("no parent folder"))?;
    let old = dir.join(old_name());
    remove(&old);
    fs::rename(&staged.installed, &old).context("couldn't move the old version aside")?;
    if let Err(error) = fs::rename(&staged.new, &staged.installed) {
        let _ = fs::rename(&old, &staged.installed);
        return Err(error).context("couldn't put the new version in place");
    }
    // Windows can't delete a running .exe; `clean_up` gets it on the next launch.
    if !cfg!(windows) {
        remove(&old);
    }
    if let Some(staging) = staged.new.parent()
        && staging.file_name().is_some_and(|name| {
            name.to_string_lossy()
                .starts_with(".swift-companion-update-")
        })
    {
        let _ = fs::remove_dir_all(staging);
    }
    Ok(())
}

/// Starts the freshly installed version once this one has exited.
pub fn relaunch(staged: &Staged) {
    let path = staged.installed.clone();
    if cfg!(target_os = "macos") {
        // `open` would hand focus back to this process while it's still quitting, so wait a beat.
        let _ = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("sleep 1; /usr/bin/open \"$0\"")
            .arg(&path)
            .spawn();
    } else {
        let _ = std::process::Command::new(path).spawn();
    }
}

/// Removes what earlier updates left behind: the replaced copy, and any half-finished downloads.
pub fn clean_up() {
    let Ok(installed) = installed_path() else {
        return;
    };
    let Some(dir) = installed.parent() else {
        return;
    };
    remove(&dir.join(old_name()));
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with(".swift-companion-update-")
            {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }
}

fn remove(path: &Path) {
    if path.is_dir() {
        let _ = fs::remove_dir_all(path);
    } else if path.exists() {
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(is_newer("v0.2.0", "0.1.0"));
        assert!(is_newer("0.1.10", "0.1.9"));
        assert!(is_newer("1.0.0", "0.9.9"));
        assert!(!is_newer("v0.1.0", "0.1.0"));
        assert!(!is_newer("0.0.9", "0.1.0"));
        assert!(!is_newer("nightly", "0.1.0"));
    }
}
