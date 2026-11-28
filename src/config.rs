use gumdrop::Options;
use serde::{Deserialize, Serialize};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub const APP_NAME: &str = "HoshiPlay";
pub const APP_ID: &str = "dev.hoshiplay.Launcher";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const APP_REPO: &str = "Nihoru/HoshiPlay";
pub const APP_REPO_URL: &str = "https://github.com/Nihoru/HoshiPlay";
pub const UPSTREAM_REPO_URL: &str = "https://github.com/TwintailTeam/TwintailLauncher";

const RES_REAPER: &[u8] = include_bytes!("../resources/reaper");
const RES_WINETRICKS: &[u8] = include_bytes!("../resources/winetricks");
const RES_SUSPEND_START: &[u8] = include_bytes!("../resources/suspend_start.exe");
const RES_HKRPG_PATCH: &[u8] = include_bytes!("../resources/hkrpg_patch.dll");
pub const ICON_128: &[u8] = include_bytes!("../resources/hoshiplay-128.png");
pub const ICON_FULL: &[u8] = include_bytes!("../resources/hoshiplay-256.png");
pub const ICON_TRAY: &[u8] = include_bytes!("../resources/tray-icon-64.png");
pub const ICON_SVG: &[u8] = include_bytes!("../resources/hoshiplay.svg");

#[derive(Debug, Options, Clone)]
pub struct CliArgs {
    #[options(help = "Print help information")]
    pub help: bool,
    #[options(help = "Launch specific installation by its ID", meta = "ID")]
    pub install: Option<String>,
    #[options(help = "Override TwintailLauncher data directory", meta = "PATH")]
    pub data_dir: Option<String>,
}

impl CliArgs {
    pub fn parse_env() -> Self {
        CliArgs::parse_args_default_or_exit()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GtkLauncherConfig {
    pub data_dir: Option<String>,
}

pub fn config_file_path() -> PathBuf {
    let base = dirs::config_dir().unwrap_or_else(|| {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("/tmp"))
            .join(".config")
    });
    base.join("hoshiplay").join("config.json")
}

pub fn load_config() -> GtkLauncherConfig {
    let path = config_file_path();
    let legacy = path
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.join("twintail-gtk").join("config.json"));
    for cand in [Some(path), legacy].into_iter().flatten() {
        if let Ok(content) = fs::read_to_string(&cand) {
            if let Ok(cfg) = serde_json::from_str::<GtkLauncherConfig>(&content) {
                return cfg;
            }
        }
    }
    GtkLauncherConfig::default()
}

pub fn save_config(cfg: &GtkLauncherConfig) -> std::io::Result<()> {
    let path = config_file_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(cfg).unwrap_or_else(|_| "{}".to_string());
    fs::write(path, json)
}

pub fn flatpak_data_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join(".var/app/app.twintaillauncher.ttl/data/twintaillauncher")
}

pub fn native_data_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| {
            dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("/tmp"))
                .join(".local/share")
        })
        .join("hoshiplay")
}

pub fn legacy_native_data_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| {
            dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("/tmp"))
                .join(".local/share")
        })
        .join("twintaillauncher")
}

pub fn cache_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(|| {
            dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("/tmp"))
                .join(".cache")
        })
        .join("hoshiplay")
}

fn dir_has_real_content(dir: &Path) -> bool {
    if !dir.exists() {
        return false;
    }
    // Check if games or runners has meaningful subdirectories (e.g. > 10MB or multiple files)
    let games = dir.join("games");
    let runners = dir.join("compatibility").join("runners");
    let has_runner = runners.exists()
        && fs::read_dir(&runners)
            .ok()
            .map(|rd| {
                rd.flatten()
                    .any(|e| e.file_name().to_string_lossy() != "steamrt" && e.path().is_dir())
            })
            .unwrap_or(false);
    let has_game_files = games.exists()
        && fs::read_dir(&games)
            .ok()
            .map(|rd| {
                rd.flatten().any(|game_dir| {
                    fs::read_dir(game_dir.path())
                        .ok()
                        .map(|insts| {
                            insts.flatten().any(|inst| {
                                fs::read_dir(inst.path())
                                    .ok()
                                    .map(|files| files.flatten().count() > 2)
                                    .unwrap_or(false)
                            })
                        })
                        .unwrap_or(false)
                })
            })
            .unwrap_or(false);
    has_runner || has_game_files
}

/// Resolve which Twintail data directory to use.
/// Priority:
/// 1. CLI `--data-dir`
/// 2. Env `TTL_DATA_DIR`
/// 3. Saved `config.json` `data_dir`
/// 4. Auto-detect Flatpak data dir vs native `~/.local/share/twintaillauncher`
///    (preferring whichever holds real installed games/runners, or Flatpak if its DB is newer/non-empty)
pub fn resolve_data_dir(cli_override: Option<&str>) -> PathBuf {
    if let Some(p) = cli_override.filter(|s| !s.is_empty()) {
        return PathBuf::from(p);
    }
    if let Ok(env_dir) = std::env::var("TTL_DATA_DIR") {
        if !env_dir.is_empty() {
            return PathBuf::from(env_dir);
        }
    }
    let cfg = load_config();
    if let Some(saved) = cfg.data_dir.filter(|s| !s.is_empty()) {
        let p = PathBuf::from(saved);
        if p.exists() {
            return p;
        }
    }

    let flatpak = flatpak_data_dir();
    let native = native_data_dir();
    let legacy_native = legacy_native_data_dir();

    let native_db = native.join("storage.db");
    if native_db.exists() {
        return native;
    }

    let flatpak_db = flatpak.join("storage.db");
    let legacy_db = legacy_native.join("storage.db");

    if flatpak_db.exists() {
        let flatpak_real = dir_has_real_content(&flatpak);
        let legacy_real = dir_has_real_content(&legacy_native);
        if flatpak_real && !legacy_real {
            return flatpak;
        }
        if !legacy_db.exists() {
            return flatpak;
        }
        let f_mod = fs::metadata(&flatpak_db).and_then(|m| m.modified()).ok();
        let l_mod = fs::metadata(&legacy_db).and_then(|m| m.modified()).ok();
        if let (Some(fm), Some(lm)) = (f_mod, l_mod) {
            if fm > lm {
                return flatpak;
            }
        }
        return legacy_native;
    }

    if legacy_db.exists() {
        return legacy_native;
    }

    native
}

/// Extract embedded runtime helper binaries (`reaper`, `winetricks`, `suspend_start.exe`, `hkrpg_patch.dll`)
/// into `<data_dir>/.gtk-resources` so SteamRT pressure-vessel and Proton always see them on host paths.
pub fn ensure_runtime_resources(data_dir: &Path) -> PathBuf {
    let res_dir = data_dir.join(".gtk-resources");
    let _ = fs::create_dir_all(&res_dir);

    let files: [(&str, &[u8], bool); 5] = [
        ("reaper", RES_REAPER, true),
        ("winetricks", RES_WINETRICKS, true),
        ("suspend_start.exe", RES_SUSPEND_START, false),
        ("hkrpg_patch.dll", RES_HKRPG_PATCH, false),
        ("launcher-icon.png", ICON_FULL, false),
    ];

    for (name, bytes, executable) in files {
        let target = res_dir.join(name);
        let needs_write = match fs::metadata(&target) {
            Ok(meta) => meta.len() != bytes.len() as u64,
            Err(_) => true,
        };
        if needs_write {
            if let Err(e) = fs::write(&target, bytes) {
                log::warn!("Failed to write bundled resource {}: {}", target.display(), e);
                continue;
            }
        }
        if executable {
            if let Ok(meta) = fs::metadata(&target) {
                let mut perms = meta.permissions();
                let mode = perms.mode();
                if mode & 0o111 != 0o111 {
                    perms.set_mode(mode | 0o755);
                    let _ = fs::set_permissions(&target, perms);
                }
            }
        }
    }

    res_dir
}
