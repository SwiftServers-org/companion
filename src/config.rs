//! Settings saved between launches: the panel address, the API key and the AI choice.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub const DEFAULT_PANEL: &str = "https://panel.swiftservers.org";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Config {
    pub panel_url: String,
    pub api_key: String,
    /// `None` until the user has been asked. AI suggestions send the code around the cursor to
    /// the AI, so they stay off unless turned on.
    #[serde(default)]
    pub ai_suggestions: Option<bool>,
    /// The MCP server the Settings page turns on, so AI apps can use the files and console. Off
    /// on a new install, and off in an older config that never had this field.
    #[serde(default)]
    pub mcp_enabled: bool,
}

fn path() -> Option<PathBuf> {
    if cfg!(windows) {
        let appdata = PathBuf::from(std::env::var_os("APPDATA")?);
        return Some(appdata.join("SwiftServers Companion").join("config.json"));
    }
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let dir = if cfg!(target_os = "macos") {
        home.join("Library/Application Support/SwiftServers Companion")
    } else {
        home.join(".config/swift-companion")
    };
    Some(dir.join("config.json"))
}

pub fn load() -> Option<Config> {
    let text = std::fs::read_to_string(path()?).ok()?;
    serde_json::from_str(&text).ok()
}

/// Written with 0600 permissions, since the API key is as good as a password.
pub fn save(config: &Config) -> anyhow::Result<()> {
    let path = path().ok_or_else(|| anyhow::anyhow!("no home folder"))?;
    std::fs::create_dir_all(path.parent().unwrap())?;
    std::fs::write(&path, serde_json::to_vec_pretty(config)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Signing out forgets the key but keeps the other settings.
pub fn forget() {
    let kept = load().map(|saved| Config {
        api_key: String::new(),
        ..saved
    });
    match kept {
        Some(kept) => {
            let _ = save(&kept);
        }
        None => {
            if let Some(path) = path() {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}
