use crate::app::{AppCore, UiEvent};
use crate::backend::utils::{
    empty_dir, extract_authkey_from_content, extract_pullurl_from_content, get_engine_log_from_game,
    get_mi_path_from_game, get_steam_appid, get_steam_tool_appid,
};
use std::fs;
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};
use steam_shortcuts_util::{Shortcut, app_id_generator::calculate_app_id, parse_shortcuts, shortcuts_to_bytes};

pub fn open_uri(uri: &str) {
    let _ = Command::new("xdg-open")
        .arg(uri)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

pub fn reveal_item_in_dir(path: &Path) -> bool {
    let abs = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let file_uri = format!("file://{}", abs.to_string_lossy());
    // Try org.freedesktop.FileManager1.ShowItems via gdbus first (works natively on GNOME/KDE)
    let gdbus_ok = Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--dest",
            "org.freedesktop.FileManager1",
            "--object-path",
            "/org/freedesktop/FileManager1",
            "--method",
            "org.freedesktop.FileManager1.ShowItems",
            &format!("['{file_uri}']"),
            "",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);

    if gdbus_ok {
        return true;
    }

    let dir = if abs.is_dir() {
        abs
    } else {
        abs.parent().unwrap_or(Path::new("/")).to_path_buf()
    };
    Command::new("xdg-open")
        .arg(&dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

pub fn resolve_normal_steam_userdata(home_dir: &Path) -> PathBuf {
    let steam_symlink = home_dir.join(".steam/steam");
    let steam_base = if steam_symlink.exists() {
        fs::canonicalize(&steam_symlink).unwrap_or_else(|_| home_dir.join(".local/share/Steam"))
    } else {
        home_dir.join(".local/share/Steam")
    };
    steam_base.join("userdata")
}

fn check_steam_user_data_dir(steam_userdata_dir: &Path) -> Vec<String> {
    let ignore_folders = ["0", "ac", "anonymous"];
    if !steam_userdata_dir.exists() {
        return vec![];
    }
    let mut folders = Vec::new();
    if let Ok(entries) = fs::read_dir(steam_userdata_dir) {
        for entry in entries.flatten() {
            if entry.metadata().map(|m| m.is_dir()).unwrap_or(false) {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !ignore_folders.contains(&name.as_str()) {
                    folders.push(name);
                }
            }
        }
    }
    folders
}

pub fn add_steam_shortcut(file: &Path, appname: &str, shortcut: Shortcut) -> bool {
    let dir = check_steam_user_data_dir(file);
    let mut result = false;
    for u in dir {
        let config_dir = file.join(u).join("config");
        let shortcut_file = config_dir.join("shortcuts.vdf");
        if !config_dir.exists() && fs::create_dir_all(&config_dir).is_err() {
            continue;
        }
        if shortcut_file.exists() {
            if let Ok(data) = fs::read(&shortcut_file) {
                if let Ok(mut shortcuts) = parse_shortcuts(data.as_slice()) {
                    if shortcuts.iter().any(|s| s.app_name == appname) {
                        continue;
                    }
                    shortcuts.push(shortcut.clone());
                    let parsed = shortcuts_to_bytes(&shortcuts);
                    if fs::write(&shortcut_file, &parsed).is_ok() {
                        result = true;
                    }
                }
            }
        } else {
            let data = vec![shortcut.clone()];
            let d = shortcuts_to_bytes(&data);
            if fs::write(&shortcut_file, &d).is_ok() {
                result = true;
            }
        }
    }
    result
}

pub fn remove_steam_shortcut(file: &Path, appname: &str) -> bool {
    let dir = check_steam_user_data_dir(file);
    let mut result = false;
    for u in dir {
        let config_dir = file.join(u).join("config");
        let shortcut_file = config_dir.join("shortcuts.vdf");
        if !config_dir.exists() || !shortcut_file.exists() {
            continue;
        }
        if let Ok(data) = fs::read(&shortcut_file) {
            if let Ok(mut shortcuts) = parse_shortcuts(data.as_slice()) {
                if let Some(index) = shortcuts.iter().position(|s| s.app_name == appname) {
                    let removed_app_id = shortcuts[index].app_id;
                    shortcuts.remove(index);
                    let parsed = shortcuts_to_bytes(&shortcuts);
                    if fs::write(&shortcut_file, &parsed).is_ok() {
                        remove_steam_grid_artwork_for_user(&config_dir.join("grid"), removed_app_id);
                        result = true;
                    }
                }
            }
        }
    }
    result
}

pub fn add_desktop_shortcut(file: &Path, content: &str) -> bool {
    if file.exists() {
        return false;
    }
    if let Some(parent) = file.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(mut ff) = fs::File::create(file) {
        return ff.write_all(content.as_bytes()).is_ok();
    }
    false
}

pub fn desktop_shortcut_exists(inst: &crate::models::LauncherInstall) -> bool {
    let Some(home) = dirs::home_dir() else {
        return false;
    };
    home.join(".local/share/applications")
        .join(format!("{}.desktop", inst.name))
        .exists()
}

pub fn remove_desktop_shortcut(file: &Path) -> bool {
    file.exists() && fs::remove_file(file).is_ok()
}

pub fn sync_desktop_shortcut(app: &AppCore, install_id: &str, new_name: &str) {
    let Some(install) = app.get_install(install_id) else {
        return;
    };
    if install.shortcut_path.is_empty() {
        return;
    }
    let Some(home) = dirs::home_dir() else {
        return;
    };
    let base = home.join(".local/share/applications");
    let old_path = PathBuf::from(&install.shortcut_path);
    if update_desktop_shortcut(&old_path, new_name, &base) {
        let new_path = base.join(format!("{new_name}.desktop"));
        app.block_on(app.db.update_install_string(
            install_id,
            "shortcut_path",
            &new_path.to_string_lossy(),
        ));
    }
}

fn update_desktop_shortcut(old_desktop_path: &Path, new_name: &str, base_dir: &Path) -> bool {
    if !old_desktop_path.exists() {
        return false;
    }
    let Ok(content) = fs::read_to_string(old_desktop_path) else {
        return false;
    };
    let updated_content = content
        .lines()
        .map(|line| {
            if line.starts_with("Name=") {
                format!("Name={new_name}")
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let new_desktop_path = base_dir.join(format!("{new_name}.desktop"));
    if old_desktop_path == new_desktop_path {
        return fs::write(old_desktop_path, updated_content).is_ok();
    }
    if fs::write(&new_desktop_path, updated_content.as_bytes()).is_ok() {
        let _ = fs::remove_file(old_desktop_path);
        return true;
    }
    false
}

fn shortcut_icon_fallback(app: &AppCore) -> String {
    let icon_path = app.res_dir.join("launcher-icon.png");
    if icon_path.exists() {
        icon_path.to_string_lossy().to_string()
    } else {
        "hoshiplay".to_string()
    }
}

fn icon_ext_from_bytes(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        "png"
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "jpg"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "gif"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "webp"
    } else if bytes.starts_with(b"BM") {
        "bmp"
    } else if bytes.starts_with(&[0x00, 0x00, 0x01, 0x00]) {
        "ico"
    } else {
        let head = std::str::from_utf8(&bytes[..bytes.len().min(512)])
            .unwrap_or("")
            .trim_start_matches('\u{feff}')
            .trim_start();
        if head.starts_with("<svg") || (head.starts_with("<?xml") && head.contains("<svg")) {
            "svg"
        } else {
            "png"
        }
    }
}

fn load_shortcut_icon_bytes(app: &AppCore, icon_source: &str) -> Option<Vec<u8>> {
    let icon_source = icon_source.trim();
    if icon_source.is_empty() {
        return None;
    }
    if icon_source.starts_with("http://") || icon_source.starts_with("https://") {
        let resp = app
            .rt
            .block_on(reqwest::get(icon_source))
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let bytes = app.rt.block_on(resp.bytes()).ok()?;
        if bytes.is_empty() { None } else { Some(bytes.to_vec()) }
    } else {
        let p = PathBuf::from(icon_source);
        let data = fs::read(p).ok()?;
        if data.is_empty() { None } else { Some(data) }
    }
}

fn resolve_shortcut_icon(app: &AppCore, install: &crate::models::LauncherInstall) -> String {
    let fallback = shortcut_icon_fallback(app);
    let Some(bytes) = load_shortcut_icon_bytes(app, &install.game_icon) else {
        return fallback;
    };
    let ext = icon_ext_from_bytes(&bytes);
    let dir = app.data_dir.join("shortcut-icons");
    if fs::create_dir_all(&dir).is_err() {
        return fallback;
    }
    let path = dir.join(format!("{}.{}", install.id, ext));
    // Remove stale icon files with different extensions for the same install.
    if let Ok(rd) = fs::read_dir(&dir) {
        for e in rd.flatten() {
            let p = e.path();
            let same_stem = p.file_stem().and_then(|s| s.to_str()) == Some(install.id.as_str());
            if same_stem && p != path {
                let _ = fs::remove_file(p);
            }
        }
    }
    if fs::write(&path, &bytes).is_err() {
        return fallback;
    }
    path.to_string_lossy().to_string()
}

fn remove_shortcut_icon(app: &AppCore, install_id: &str) {
    let dir = app.data_dir.join("shortcut-icons");
    if let Ok(rd) = fs::read_dir(&dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.file_stem().and_then(|s| s.to_str()) == Some(install_id) {
                let _ = fs::remove_file(p);
            }
        }
    }
}

fn steam_user_dirs(steam_userdata_dir: &Path) -> Vec<PathBuf> {
    let ignore_folders = ["0", "ac", "anonymous"];
    let mut dirs_out = Vec::new();
    if let Ok(entries) = fs::read_dir(steam_userdata_dir) {
        for entry in entries.flatten() {
            if entry.metadata().map(|m| m.is_dir()).unwrap_or(false) {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !ignore_folders.contains(&name.as_str()) {
                    dirs_out.push(entry.path());
                }
            }
        }
    }
    dirs_out
}

fn steam_grid_filenames(app_id: u32, ext: &str) -> [String; 5] {
    [
        format!("{app_id}_icon.{ext}"),
        format!("{app_id}p.{ext}"),
        format!("{app_id}.{ext}"),
        format!("{app_id}_hero.{ext}"),
        format!("{app_id}_logo.{ext}"),
    ]
}

fn remove_steam_grid_artwork_for_user(grid_dir: &Path, app_id: u32) {
    let prefix_exact = app_id.to_string();
    let prefixes = [
        format!("{prefix_exact}."),
        format!("{prefix_exact}p."),
        format!("{prefix_exact}_icon."),
        format!("{prefix_exact}_hero."),
        format!("{prefix_exact}_logo."),
    ];
    if let Ok(rd) = fs::read_dir(grid_dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if prefixes.iter().any(|p| name.starts_with(p)) {
                let _ = fs::remove_file(e.path());
            }
        }
    }
}

fn write_steam_grid_artwork_for_user(
    user_dir: &Path,
    app_id: u32,
    icon_bytes: Option<&[u8]>,
    cover_bytes: Option<&[u8]>,
) {
    let grid_dir = user_dir.join("config/grid");
    if fs::create_dir_all(&grid_dir).is_err() {
        return;
    }

    // Steam grid requires raster formats (PNG/JPG); skip SVG payloads.
    if let Some(icon) = icon_bytes {
        let icon_ext = icon_ext_from_bytes(icon);
        if icon_ext != "svg" {
            let names = steam_grid_filenames(app_id, icon_ext);
            let _ = fs::write(grid_dir.join(&names[0]), icon);
            let _ = fs::write(grid_dir.join(&names[4]), icon);
        }
    }
    if let Some(cover) = cover_bytes {
        let ext = icon_ext_from_bytes(cover);
        if ext != "svg" {
            let names = steam_grid_filenames(app_id, ext);
            let _ = fs::write(grid_dir.join(&names[1]), cover);
            let _ = fs::write(grid_dir.join(&names[2]), cover);
            let _ = fs::write(grid_dir.join(&names[3]), cover);
        }
    }
}

fn install_steam_grid_artwork(
    app: &AppCore,
    steam_userdata_dir: &Path,
    install: &crate::models::LauncherInstall,
    app_id: u32,
) {
    let icon_bytes = load_shortcut_icon_bytes(app, &install.game_icon);
    let cover_bytes = load_shortcut_icon_bytes(app, &install.game_background);
    if icon_bytes.is_none() && cover_bytes.is_none() {
        return;
    }
    for user_dir in steam_user_dirs(steam_userdata_dir) {
        write_steam_grid_artwork_for_user(
            &user_dir,
            app_id,
            icon_bytes.as_deref(),
            cover_bytes.as_deref(),
        );
    }
}

pub fn add_shortcut(app: &AppCore, install_id: &str, shortcut_type: &str) {
    let Some(install) = app.get_install(install_id) else {
        return;
    };
    let Some(home) = dirs::home_dir() else {
        return;
    };
    let exe_str = std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| "hoshiplay".to_string());

    match shortcut_type {
        "desktop" => {
            let icon_str = resolve_shortcut_icon(app, &install);
            let base = home.join(".local/share/applications");
            let file = base.join(format!("{}.desktop", install.name));
            let content = format!(
                "[Desktop Entry]\nCategories=Game;\nComment=Launch this game using HoshiPlay\nExec=\"{}\" --install={}\nIcon={}\nName={}\nTerminal=false\nType=Application\n",
                exe_str, install.id, icon_str, install.name
            );
            if add_desktop_shortcut(&file, &content) {
                app.block_on(app.db.update_install_string(
                    &install.id,
                    "shortcut_path",
                    &file.to_string_lossy(),
                ));
                app.emit(UiEvent::InstallsChanged);
                app.show_dialog(
                    "info",
                    crate::config::APP_NAME,
                    "dialogs.shortcut_desktop_created",
                    None,
                    Some(&[("install_name", &install.name)]),
                );
            } else {
                app.show_dialog(
                    "error",
                    crate::config::APP_NAME,
                    "dialogs.shortcut_desktop_create_failed",
                    None,
                    Some(&[("install_name", &install.name)]),
                );
            }
        }
        "steam" => {
            let flatpak_steam = home.join(".var/app/com.valvesoftware.Steam/data/Steam/userdata");
            let normal_steam = resolve_normal_steam_userdata(&home);
            let launchargs = format!("--install={}", install.id);
            let icon_str = resolve_shortcut_icon(app, &install);
            let app_id = calculate_app_id(&exe_str, &install.name);
            let shortcut = Shortcut {
                order: "",
                app_id,
                app_name: &install.name,
                exe: &exe_str,
                start_dir: &install.directory,
                icon: &icon_str,
                shortcut_path: "",
                launch_options: &launchargs,
                is_hidden: false,
                allow_desktop_config: true,
                allow_overlay: true,
                open_vr: 0,
                dev_kit: 0,
                dev_kit_game_id: "",
                dev_kit_overrite_app_id: 0,
                last_play_time: SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs() as u32,
                tags: vec!["twintaillauncher", "ttl"],
            };

            if flatpak_steam.exists() {
                if add_steam_shortcut(&flatpak_steam, &install.name, shortcut.clone()) {
                    install_steam_grid_artwork(app, &flatpak_steam, &install, app_id);
                    app.block_on(app.db.update_install_bool(
                        &install.id,
                        "shortcut_is_steam",
                        true,
                    ));
                    app.emit(UiEvent::InstallsChanged);
                    app.show_dialog(
                        "info",
                        crate::config::APP_NAME,
                        "dialogs.shortcut_steam_flatpak_added",
                        None,
                        Some(&[("install_name", &install.name)]),
                    );
                } else {
                    app.show_dialog(
                        "error",
                        crate::config::APP_NAME,
                        "dialogs.shortcut_steam_flatpak_failed",
                        None,
                        Some(&[("install_name", &install.name)]),
                    );
                }
            }

            if normal_steam.exists() {
                if add_steam_shortcut(&normal_steam, &install.name, shortcut) {
                    install_steam_grid_artwork(app, &normal_steam, &install, app_id);
                    app.block_on(app.db.update_install_bool(
                        &install.id,
                        "shortcut_is_steam",
                        true,
                    ));
                    app.emit(UiEvent::InstallsChanged);
                    app.show_dialog(
                        "info",
                        crate::config::APP_NAME,
                        "dialogs.shortcut_steam_added",
                        None,
                        Some(&[("install_name", &install.name)]),
                    );
                } else {
                    app.show_dialog(
                        "error",
                        crate::config::APP_NAME,
                        "dialogs.shortcut_steam_failed",
                        None,
                        Some(&[("install_name", &install.name)]),
                    );
                }
            }
        }
        _ => {}
    }
}

pub fn remove_shortcut(app: &AppCore, install_id: &str, shortcut_type: &str) {
    let Some(install) = app.get_install(install_id) else {
        return;
    };
    let Some(home) = dirs::home_dir() else {
        return;
    };
    match shortcut_type {
        "desktop" => {
            let base = home.join(".local/share/applications");
            let file = base.join(format!("{}.desktop", install.name));
            if remove_desktop_shortcut(&file) {
                if !install.shortcut_is_steam {
                    remove_shortcut_icon(app, &install.id);
                }
                app.block_on(
                    app.db
                        .update_install_string(&install.id, "shortcut_path", ""),
                );
                app.emit(UiEvent::InstallsChanged);
                app.show_dialog(
                    "info",
                    crate::config::APP_NAME,
                    "dialogs.shortcut_desktop_deleted",
                    None,
                    Some(&[("install_name", &install.name)]),
                );
            } else {
                app.block_on(
                    app.db
                        .update_install_string(&install.id, "shortcut_path", ""),
                );
                app.emit(UiEvent::InstallsChanged);
                app.show_dialog(
                    "error",
                    crate::config::APP_NAME,
                    "dialogs.shortcut_desktop_not_exists",
                    None,
                    Some(&[("install_name", &install.name)]),
                );
            }
        }
        "steam" => {
            let flatpak_steam = home.join(".var/app/com.valvesoftware.Steam/data/Steam/userdata");
            let normal_steam = resolve_normal_steam_userdata(&home);
            if flatpak_steam.exists() {
                if remove_steam_shortcut(&flatpak_steam, &install.name) {
                    app.block_on(app.db.update_install_bool(
                        &install.id,
                        "shortcut_is_steam",
                        false,
                    ));
                    app.emit(UiEvent::InstallsChanged);
                    app.show_dialog(
                        "info",
                        crate::config::APP_NAME,
                        "dialogs.shortcut_steam_flatpak_removed",
                        None,
                        Some(&[("install_name", &install.name)]),
                    );
                } else {
                    app.block_on(app.db.update_install_bool(
                        &install.id,
                        "shortcut_is_steam",
                        false,
                    ));
                    app.emit(UiEvent::InstallsChanged);
                    app.show_dialog(
                        "error",
                        crate::config::APP_NAME,
                        "dialogs.shortcut_steam_flatpak_remove_failed",
                        None,
                        Some(&[("install_name", &install.name)]),
                    );
                }
            }
            if normal_steam.exists() {
                if remove_steam_shortcut(&normal_steam, &install.name) {
                    app.block_on(app.db.update_install_bool(
                        &install.id,
                        "shortcut_is_steam",
                        false,
                    ));
                    app.emit(UiEvent::InstallsChanged);
                    app.show_dialog(
                        "info",
                        crate::config::APP_NAME,
                        "dialogs.shortcut_steam_removed",
                        None,
                        Some(&[("install_name", &install.name)]),
                    );
                } else {
                    app.block_on(app.db.update_install_bool(
                        &install.id,
                        "shortcut_is_steam",
                        false,
                    ));
                    app.emit(UiEvent::InstallsChanged);
                    app.show_dialog(
                        "error",
                        crate::config::APP_NAME,
                        "dialogs.shortcut_steam_remove_failed",
                        None,
                        Some(&[("install_name", &install.name)]),
                    );
                }
            }
            if install.shortcut_path.is_empty() {
                remove_shortcut_icon(app, &install.id);
            }
        }
        _ => {}
    }
}

pub fn extract_auth_value(app: &AppCore, id: &str, mode: &str) -> Option<String> {
    let install = app.get_install(id)?;
    let gm = app.get_game_manifest_by_id(&install.manifest_id)?;
    let prefix = Path::new(&install.runner_prefix);
    let prefix_exists = prefix.join("pfx/").exists();
    let engine_log = if gm.biz == "wuwa_global" {
        Path::new(&install.directory).join(get_engine_log_from_game(
            &install.directory,
            &gm.biz,
            &install.region_code,
        ))
    } else if prefix_exists {
        let base = prefix.join("pfx/drive_c/users/steamuser/AppData/LocalLow/");
        base.join(get_engine_log_from_game(
            &base.to_string_lossy(),
            &gm.biz,
            &install.region_code,
        ))
    } else {
        return None;
    };

    if !engine_log.exists() {
        return None;
    }

    let content = if gm.biz == "wuwa_global" {
        fs::read(&engine_log)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .ok()?
    } else {
        fs::read_to_string(&engine_log).ok()?
    };

    match mode {
        "authkey" => extract_authkey_from_content(&content),
        "full_url" => extract_pullurl_from_content(&content, &gm.biz),
        _ => None,
    }
}

pub fn open_folder(
    app: &AppCore,
    manifest_id: &str,
    install_id: &str,
    runner_version: &str,
    path_type: &str,
) {
    match path_type {
        "mods" => {
            if let (Some(s), Some(gm)) = (
                app.get_settings(),
                app.get_game_manifest_by_id(manifest_id),
            ) {
                if let Some(fm) = get_mi_path_from_game(&gm.paths.exe_filename) {
                    let fp = Path::new(&s.xxmi_path).join(fm).join("d3dx.ini");
                    if fp.exists() {
                        if !reveal_item_in_dir(&fp) {
                            app.show_dialog(
                                "error",
                                crate::config::APP_NAME,
                                "dialogs.directory_open_failed",
                                None,
                                None,
                            );
                        }
                    } else {
                        app.show_dialog(
                            "error",
                            crate::config::APP_NAME,
                            "dialogs.xxmi_folder_not_found",
                            None,
                            None,
                        );
                    }
                }
            }
        }
        "install" => {
            if let Some(i) = app.get_install(install_id) {
                let gm = app.get_game_manifest_by_id(&i.manifest_id);
                let target = crate::backend::launch::resolve_install_exe_path(&i, gm.as_ref())
                    .filter(|p| p.exists())
                    .unwrap_or_else(|| PathBuf::from(&i.directory));
                if target.exists() {
                    if !reveal_item_in_dir(&target) {
                        app.show_dialog(
                            "error",
                            crate::config::APP_NAME,
                            "dialogs.directory_open_failed",
                            None,
                            None,
                        );
                    }
                } else {
                    app.show_dialog(
                        "error",
                        crate::config::APP_NAME,
                        "dialogs.game_dir_open_failed",
                        None,
                        None,
                    );
                }
            }
        }
        "runner" => {
            if let Some(i) = app.get_install(install_id) {
                let fp = Path::new(&i.runner_path).join("proton");
                let target = if fp.exists() {
                    fp
                } else {
                    PathBuf::from(&i.runner_path)
                };
                if target.exists() {
                    if !reveal_item_in_dir(&target) {
                        app.show_dialog(
                            "error",
                            crate::config::APP_NAME,
                            "dialogs.directory_open_failed",
                            None,
                            None,
                        );
                    }
                } else {
                    app.show_dialog(
                        "error",
                        crate::config::APP_NAME,
                        "dialogs.runner_dir_open_failed",
                        None,
                        None,
                    );
                }
            }
        }
        "runner_global" => {
            if let Some(r) = app.block_on(app.db.get_installed_runner_info_by_version(runner_version))
            {
                let fp = Path::new(&r.runner_path).join("proton");
                let target = if fp.exists() {
                    fp
                } else {
                    PathBuf::from(&r.runner_path)
                };
                if target.exists() {
                    if !reveal_item_in_dir(&target) {
                        app.show_dialog(
                            "error",
                            crate::config::APP_NAME,
                            "dialogs.directory_open_failed",
                            None,
                            None,
                        );
                    }
                } else {
                    app.show_dialog(
                        "error",
                        crate::config::APP_NAME,
                        "dialogs.runner_dir_open_failed",
                        None,
                        None,
                    );
                }
            }
        }
        "runner_prefix" => {
            if let Some(i) = app.get_install(install_id) {
                let fp = Path::new(&i.runner_prefix).join("version");
                let target = if fp.exists() {
                    fp
                } else {
                    PathBuf::from(&i.runner_prefix)
                };
                if target.exists() {
                    if !reveal_item_in_dir(&target) {
                        app.show_dialog(
                            "error",
                            crate::config::APP_NAME,
                            "dialogs.directory_open_failed",
                            None,
                            None,
                        );
                    }
                } else {
                    app.show_dialog(
                        "error",
                        crate::config::APP_NAME,
                        "dialogs.prefix_dir_open_failed",
                        None,
                        None,
                    );
                }
            }
        }
        "engine_log" => {
            if let Some(i) = app.get_install(install_id) {
                let Some(gm) = app.get_game_manifest_by_id(&i.manifest_id) else {
                    let prefix_app_data = PathBuf::from(&i.runner_prefix).join("pfx/drive_c/users/steamuser/AppData/LocalLow");
                    let target = if prefix_app_data.exists() {
                        prefix_app_data
                    } else {
                        PathBuf::from(&i.directory)
                    };
                    if target.exists() {
                        let _ = reveal_item_in_dir(&target);
                    } else {
                        app.show_dialog(
                            "error",
                            crate::config::APP_NAME,
                            "dialogs.engine_log_dir_open_failed",
                            None,
                            None,
                        );
                    }
                    return;
                };
                {
                    let game_dir = PathBuf::from(&i.directory);
                    let prefix = PathBuf::from(&i.runner_prefix);
                    if prefix.join("pfx/").exists() || gm.biz == "wuwa_global" {
                        let base = if gm.biz != "wuwa_global" {
                            prefix.join("pfx/drive_c/users/steamuser/AppData/LocalLow/")
                        } else {
                            game_dir
                        };
                        let engine_log = base.join(get_engine_log_from_game(
                            &base.to_string_lossy(),
                            &gm.biz,
                            &i.region_code,
                        ));
                        if engine_log.exists() {
                            if !reveal_item_in_dir(&engine_log) {
                                app.show_dialog(
                                    "error",
                                    crate::config::APP_NAME,
                                    "dialogs.directory_open_failed",
                                    None,
                                    None,
                                );
                            }
                        } else {
                            app.show_dialog(
                                "error",
                                crate::config::APP_NAME,
                                "dialogs.engine_log_dir_open_failed",
                                None,
                                None,
                            );
                        }
                    } else {
                        app.show_dialog(
                            "error",
                            crate::config::APP_NAME,
                            "dialogs.prefix_dir_open_failed",
                            None,
                            None,
                        );
                    }
                }
            }
        }
        "screenshots" => {
            if let Some(i) = app.get_install(install_id) {
                let target = if let Some(gm) = app.get_game_manifest_by_id(&i.manifest_id) {
                    if !gm.paths.screenshot_dir.is_empty() {
                        Path::new(&i.directory).join(&gm.paths.screenshot_dir)
                    } else {
                        PathBuf::from(&i.directory)
                    }
                } else {
                    PathBuf::from(&i.directory)
                };
                if target.exists() {
                    if !reveal_item_in_dir(&target) {
                        app.show_dialog(
                            "error",
                            crate::config::APP_NAME,
                            "dialogs.directory_open_failed",
                            None,
                            None,
                        );
                    }
                } else {
                    app.show_dialog(
                        "error",
                        crate::config::APP_NAME,
                        "dialogs.game_dir_open_failed",
                        None,
                        None,
                    );
                }
            }
        }
        _ => {}
    }
}

pub fn empty_folder(app: &AppCore, install_id: &str, path_type: &str) {
    match path_type {
        "runner_prefix" => {
            if let Some(i) = app.get_install(install_id) {
                let fp = Path::new(&i.runner_prefix);
                if fp.exists() {
                    if empty_dir(fp).is_ok() {
                        app.show_dialog(
                            "info",
                            crate::config::APP_NAME,
                            "dialogs.prefix_repair_queued",
                            None,
                            None,
                        );
                    } else {
                        app.show_dialog(
                            "error",
                            crate::config::APP_NAME,
                            "dialogs.prefix_repair_failed",
                            None,
                            None,
                        );
                    }
                } else {
                    app.show_dialog(
                        "error",
                        crate::config::APP_NAME,
                        "dialogs.prefix_not_initialized",
                        None,
                        None,
                    );
                }
            }
        }
        "steamrt" => {
            if let Some(gs) = app.get_settings() {
                let steamrt3 = Path::new(&gs.default_runner_path).join("steamrt/steamrt3/");
                if steamrt3.exists() {
                    if empty_dir(&steamrt3).is_err() {
                        app.show_dialog(
                            "error",
                            crate::config::APP_NAME,
                            "dialogs.steamrt3_repair_failed",
                            None,
                            None,
                        );
                    }
                } else {
                    app.show_dialog(
                        "error",
                        crate::config::APP_NAME,
                        "dialogs.steamrt3_not_downloaded",
                        None,
                        None,
                    );
                }

                let steamrt4 = Path::new(&gs.default_runner_path).join("steamrt/steamrt4/");
                if steamrt4.exists() {
                    if empty_dir(&steamrt4).is_err() {
                        app.show_dialog(
                            "error",
                            crate::config::APP_NAME,
                            "dialogs.steamrt4_repair_failed",
                            None,
                            None,
                        );
                    }
                } else {
                    app.show_dialog(
                        "error",
                        crate::config::APP_NAME,
                        "dialogs.steamrt4_not_downloaded",
                        None,
                        None,
                    );
                }

                // Trigger immediate re-download of SteamRT3/4!
                crate::backend::downloader::download_or_update_steamrt3(app);
                crate::backend::downloader::download_or_update_steamrt4(app);
                app.emit(UiEvent::SteamrtChanged);
                app.show_dialog(
                    "info",
                    crate::config::APP_NAME,
                    "dialogs.steamrt_repair_restart",
                    Some("dialog_steamrt_repair"),
                    None,
                );
            }
        }
        _ => {}
    }
}

pub fn open_in_prefix(app: &AppCore, install_id: &str, path_type: &str) {
    match path_type {
        "regedit.exe" | "control.exe" | "cmd.exe" | "winecfg.exe" => {
            let Some(i) = app.get_install(install_id) else {
                return;
            };
            let fp = Path::new(&i.runner_path);
            let rp = Path::new(&i.runner_prefix).join("pfx/");
            let prefix_not_init_key = match path_type {
                "regedit.exe" => "dialogs.regedit_prefix_not_initialized",
                "control.exe" => "dialogs.control_prefix_not_initialized",
                "cmd.exe" => "dialogs.cmd_prefix_not_initialized",
                _ => "dialogs.winecfg_prefix_not_initialized",
            };
            let runner_not_found_key = match path_type {
                "regedit.exe" => "dialogs.regedit_runner_not_found",
                "control.exe" => "dialogs.control_runner_not_found",
                "cmd.exe" => "dialogs.cmd_runner_not_found",
                _ => "dialogs.winecfg_runner_not_found",
            };
            if !fp.exists() {
                app.show_dialog("error", crate::config::APP_NAME, runner_not_found_key, None, None);
                return;
            }
            if !rp.exists() {
                app.show_dialog("error", crate::config::APP_NAME, prefix_not_init_key, None, None);
                return;
            }
            let runnerparent = fp.parent().unwrap_or(fp).to_path_buf();
            let toolid = get_steam_tool_appid(fp);
            let steamrtp = runnerparent
                .join("steamrt/")
                .join(toolid)
                .join("_v2-entry-point");
            let steamrt = steamrtp.to_string_lossy().to_string();
            let reaper = app.res_dir.join("reaper").to_string_lossy().to_string();
            let appid = get_steam_appid();
            let runner = fp.to_string_lossy().to_string();
            let command = format!(
                "'{steamrt}' --verb=run -- '{reaper}' SteamLaunch AppId={appid} -- '{runner}/proton' run '{path_type}'"
            );
            let mut cmd = Command::new("bash");
            cmd.arg("-c").arg(&command);
            cmd.env("WINEARCH", "win64");
            cmd.env("WINEPREFIX", format!("{}/pfx", i.runner_prefix));
            cmd.env("STEAM_COMPAT_APP_ID", "0");
            cmd.env("STEAM_COMPAT_DATA_PATH", &i.runner_prefix);
            cmd.env("STEAM_COMPAT_INSTALL_PATH", &i.directory);
            cmd.env("STEAM_COMPAT_CLIENT_INSTALL_PATH", "");
            cmd.env("STEAM_COMPAT_TOOL_PATHS", &runner);
            cmd.env("STEAM_COMPAT_SHADER_PATH", format!("{}/shadercache", i.runner_prefix));
            cmd.env("WINEDLLOVERRIDES", "lsteamclient=d;KRSDKExternal.exe=d");
            cmd.env("PROTONFIXES_DISABLE", "1");
            cmd.env("PROTON_USE_XALIA", "0");
            cmd.stdout(Stdio::null());
            cmd.stderr(Stdio::null());
            cmd.current_dir(&i.directory);
            cmd.process_group(0);

            if let Ok(mut child) = cmd.spawn() {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
            }
        }
        "steamrt3" | "steamrt4" => {
            let Some(gs) = app.get_settings() else {
                return;
            };
            let fp = Path::new(&gs.default_runner_path)
                .join("steamrt")
                .join(path_type);
            if !fp.exists() {
                let key = if path_type == "steamrt3" {
                    "dialogs.steamrt3_not_downloaded_diag"
                } else {
                    "dialogs.steamrt4_not_downloaded_diag"
                };
                app.show_dialog("error", crate::config::APP_NAME, key, None, None);
                return;
            }
            let steamrtp = fp.join("run");
            let log_path = app.data_dir.join("logs/custom");
            let _ = fs::create_dir_all(&log_path);
            let log_file_path = log_path.join(format!("{path_type}_diagnostics.log"));
            let _ = fs::remove_file(&log_file_path);
            if let Ok(log_file) = fs::File::create(&log_file_path) {
                if let Ok(log_stderr) = log_file.try_clone() {
                    let command = format!("'{}' steam-runtime-system-info --verbose", steamrtp.display());
                    let mut cmd = Command::new("bash");
                    cmd.arg("-c").arg(&command);
                    cmd.stdout(Stdio::from(log_file));
                    cmd.stderr(Stdio::from(log_stderr));
                    cmd.current_dir(&fp);
                    cmd.process_group(0);
                    if let Ok(mut child) = cmd.spawn() {
                        let _ = child.wait();
                    }
                }
            }
            reveal_item_in_dir(&log_file_path);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_icon_ext_detection_including_svg() {
        assert_eq!(
            icon_ext_from_bytes(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00]),
            "png"
        );
        assert_eq!(icon_ext_from_bytes(&[0xFF, 0xD8, 0xFF, 0xE0]), "jpg");
        assert_eq!(icon_ext_from_bytes(b"RIFF\x00\x00\x00\x00WEBP"), "webp");
        assert_eq!(
            icon_ext_from_bytes(b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>"),
            "svg"
        );
        assert_eq!(
            icon_ext_from_bytes(b"\xEF\xBB\xBF<?xml version=\"1.0\"?><svg></svg>"),
            "svg"
        );
    }

    #[test]
    fn test_steam_grid_uses_32bit_id_skips_svg_and_cleans_up() {
        let dir = std::env::temp_dir().join(format!(
            "hoshiplay_grid_test_{}",
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let user_dir = dir.join("123456");
        let grid_dir = user_dir.join("config/grid");
        let app_id = calculate_app_id("/usr/bin/hoshiplay", "Test Game");
        let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3];
        let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>";

        // Cover is PNG, icon is SVG: cover grid files are written with 32-bit app_id, SVG is skipped.
        write_steam_grid_artwork_for_user(&user_dir, app_id, Some(svg), Some(&png));
        assert!(grid_dir.join(format!("{app_id}p.png")).is_file());
        assert!(grid_dir.join(format!("{app_id}.png")).is_file());
        assert!(grid_dir.join(format!("{app_id}_hero.png")).is_file());
        assert!(!grid_dir.join(format!("{app_id}_icon.svg")).exists());
        assert!(!grid_dir.join(format!("{app_id}_icon.png")).exists());

        remove_steam_grid_artwork_for_user(&grid_dir, app_id);
        assert!(!grid_dir.join(format!("{app_id}p.png")).exists());
        assert!(!grid_dir.join(format!("{app_id}.png")).exists());
        assert!(!grid_dir.join(format!("{app_id}_hero.png")).exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
