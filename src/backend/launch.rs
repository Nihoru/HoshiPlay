use crate::app::{AppCore, UiEvent};
use crate::backend::discord_rpc;
use crate::backend::utils::{
    apply_patch, apply_wwmi_tweaks, apply_xxmi_tweaks, get_mi_path_from_game, get_steam_appid,
    get_steam_tool_appid, get_steam_tool_name, is_runner_lower, is_using_overriden_runner,
    parse_env_vars, prevent_system_idle, sanitize_cmd, update_steam_compat_config,
};
use crate::models::{GameManifest, GlobalSettings, GameRunStatus, LauncherInstall};
use crate::repo::runner_from_runner_version;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;

#[cfg(target_os = "linux")]
pub(crate) fn find_running_process_match(needles: &[&str]) -> Option<usize> {
    let normalized: Vec<(usize, &str)> = needles
        .iter()
        .enumerate()
        .filter_map(|(idx, &raw)| {
            let pn = raw.split('.').next().unwrap_or(raw);
            (!pn.is_empty()).then_some((idx, pn))
        })
        .collect();
    if normalized.is_empty() {
        return None;
    }

    let entries = fs::read_dir("/proc").ok()?;
    let mut best_match: Option<usize> = None;
    let mut buf = [0u8; 64];

    for entry in entries.flatten() {
        let fname = entry.file_name();
        let bytes = fname.as_encoded_bytes();
        if bytes.is_empty() || !bytes.iter().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let comm_path = entry.path().join("comm");
        let Ok(mut f) = fs::File::open(&comm_path) else {
            continue;
        };
        let Ok(n) = f.read(&mut buf) else {
            continue;
        };
        if n == 0 {
            continue;
        }
        let comm = String::from_utf8_lossy(&buf[..n]);
        let comm = comm.trim_end_matches(['\n', '\r', '\0']);
        let apnn = comm.split('.').next().unwrap_or(comm);
        for &(idx, pn) in &normalized {
            if apnn.contains(pn) {
                if idx == 0 {
                    return Some(0);
                }
                if best_match.is_none_or(|cur| idx < cur) {
                    best_match = Some(idx);
                }
            }
        }
    }
    best_match
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn find_running_process_match(needles: &[&str]) -> Option<usize> {
    for (idx, &raw) in needles.iter().enumerate() {
        if !raw.is_empty() && fischl::utils::is_process_running(raw) {
            return Some(idx);
        }
    }
    None
}

fn is_process_running(process_name: &str) -> bool {
    find_running_process_match(&[process_name]).is_some()
}

pub fn is_native_runner(install: &LauncherInstall) -> bool {
    matches!(install.runner_version.trim(), "" | "none" | "native")
}

pub fn resolve_install_exe_path(
    install: &LauncherInstall,
    gm: Option<&GameManifest>,
) -> Option<std::path::PathBuf> {
    if let Some(g) = gm {
        if g.paths.exe_filename.trim().is_empty() {
            None
        } else {
            Some(Path::new(&install.directory).join(&g.paths.exe_filename))
        }
    } else {
        let raw = install.custom_exe.trim();
        if raw.is_empty() {
            return None;
        }
        let p = Path::new(raw);
        if p.is_absolute() {
            Some(p.to_path_buf())
        } else if !install.directory.trim().is_empty() {
            Some(Path::new(&install.directory).join(p))
        } else {
            Some(p.to_path_buf())
        }
    }
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

pub fn check_game_running(app: &AppCore, id: &str) -> GameRunStatus {
    let Some(install) = app.get_install(id) else {
        return GameRunStatus::Idle;
    };
    let gm = app.get_game_manifest_by_id(&install.manifest_id);
    let Some(exe_path) = resolve_install_exe_path(&install, gm.as_ref()) else {
        return GameRunStatus::Idle;
    };
    let exe_name = exe_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let exe_stem = exe_name.split('.').next().unwrap_or(exe_name);
    let exe_prefix: String = exe_stem.chars().take(15).collect();
    let exe_check = if exe_stem.chars().count() > 15 {
        exe_prefix.as_str()
    } else {
        exe_name
    };
    match find_running_process_match(&["winetricks", "winetr", exe_check]) {
        Some(0 | 1) => GameRunStatus::Preparing,
        Some(2) => GameRunStatus::Running,
        _ => GameRunStatus::Idle,
    }
}

pub fn game_launch(app: &Arc<AppCore>, id: &str) -> bool {
    let Some(install) = app.get_install(id) else {
        log::warn!("Failed to find game installation with id {id}");
        app.show_dialog("error", crate::config::APP_NAME, "dialogs.install_not_found", None, None);
        return false;
    };
    let Some(global_settings) = app.get_settings() else {
        return false;
    };
    let gm = app.get_game_manifest_by_id(&install.manifest_id);
    if gm.is_none() && resolve_install_exe_path(&install, None).is_none() {
        log::warn!("Custom installation {} has no executable configured", install.id);
        app.show_dialog("error", crate::config::APP_NAME, "dialogs.install_not_found", None, None);
        return false;
    }

    log::info!("Launching game \"{}\" ({})", install.name, install.id);
    let app_clone = Arc::clone(app);
    std::thread::spawn(move || {
        let _ = launch(&app_clone, install, gm, global_settings);
    });
    true
}

pub fn kill_game(app: &AppCore, id: &str) -> bool {
    let Some(install) = app.get_install(id) else {
        return false;
    };
    let gm = app.get_game_manifest_by_id(&install.manifest_id);
    if let Some(exe_path) = resolve_install_exe_path(&install, gm.as_ref()) {
        let exe_name = exe_path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let exe_stem = exe_name.split('.').next().unwrap_or(exe_name);
        if !exe_stem.is_empty() {
            let _ = Command::new("pkill").args(["-f", exe_stem]).status();
        }
    }
    if install.use_xxmi && is_process_running("3dmloader.exe") {
        let _ = Command::new("pkill").args(["-f", "3dmloader.exe"]).status();
    }
    if install.use_fps_unlock && is_process_running("keqing_unlock.exe") {
        let _ = Command::new("pkill").args(["-f", "keqing_unlock.exe"]).status();
    }
    if !is_native_runner(&install) {
        let rm_file = runner_from_runner_version(&app.loaders, &install.runner_version).unwrap_or_default();
        if let Some(rm) = app.get_compatibility(&rm_file) {
            if !rm.paths.wine_server.is_empty() {
                let ws = Path::new(&install.runner_path).join(&rm.paths.wine_server);
                if ws.exists() {
                    let pfx = if Path::new(&install.runner_prefix).join("pfx").exists() {
                        Path::new(&install.runner_prefix).join("pfx")
                    } else {
                        Path::new(&install.runner_prefix).to_path_buf()
                    };
                    let _ = Command::new(ws)
                        .arg("-k")
                        .env("WINEPREFIX", pfx)
                        .status();
                }
            }
        }
    }
    app.emit(UiEvent::GameClosed(id.to_string()));
    true
}

pub fn launch(
    app: &Arc<AppCore>,
    install: LauncherInstall,
    gm_opt: Option<GameManifest>,
    gs: GlobalSettings,
) -> bool {
    let biz = gm_opt
        .as_ref()
        .map(|g| g.biz.clone())
        .unwrap_or_else(|| "custom".to_string());
    let Some(exe_path) = resolve_install_exe_path(&install, gm_opt.as_ref()) else {
        app.show_dialog("error", crate::config::APP_NAME, "dialogs.launch_cmd_failed", None, Some(&[("install_name", &install.name)]));
        return false;
    };
    let exe_full_str = exe_path.to_string_lossy().to_string();
    let exe = exe_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    let work_dir = if !install.directory.trim().is_empty() && Path::new(&install.directory).exists() {
        install.directory.clone()
    } else {
        exe_path
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| install.directory.clone())
    };
    let dir = work_dir.clone();

    let is_native = gm_opt.is_none() && is_native_runner(&install);
    let prefixp = Path::new(&install.runner_prefix).to_path_buf();
    let prefix = install.runner_prefix.clone();
    let runnerp = Path::new(&gs.default_runner_path);
    let runnerpi = Path::new(&install.runner_path);
    let runner = install.runner_path.clone();
    let appid = get_steam_appid();

    let cpo_opt = gm_opt.as_ref().map(|g| g.extra.compat_overrides.clone());
    let stub_wintrust = cpo_opt.as_ref().is_some_and(|c| c.stub_wintrust);
    let block_first_req = cpo_opt.as_ref().is_some_and(|c| c.block_first_req);
    let disable_protonfixes = cpo_opt.as_ref().is_some_and(|c| c.disable_protonfixes);
    let protonfixes_store = cpo_opt
        .as_ref()
        .map(|c| c.protonfixes_store.clone())
        .unwrap_or_default();
    let protonfixes_id = cpo_opt
        .as_ref()
        .map(|c| c.protonfixes_id.clone())
        .unwrap_or_default();
    let proton_compat_config = cpo_opt
        .as_ref()
        .map(|c| c.proton_compat_config.clone())
        .unwrap_or_default();
    let winetricks_verbs = cpo_opt
        .as_ref()
        .map(|c| c.winetricks_verbs.clone())
        .unwrap_or_default();

    let mut compat_config = update_steam_compat_config(vec![]);
    let (is_proton, wine64, steamrt_path, steamrt, reaper, suspend_start, games_launcher) = if is_native {
        (
            false,
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
        )
    } else {
        let rm_file = runner_from_runner_version(&app.loaders, &install.runner_version).unwrap_or_default();
        let Some(rm) = app.get_compatibility(&rm_file) else {
            return false;
        };
        let is_proton = rm.display_name.to_ascii_lowercase().contains("proton")
            && (!rm.display_name.to_ascii_lowercase().contains("wine")
                || rm.display_name.to_ascii_lowercase().contains("wineland"));

        let game = gm_opt
            .as_ref()
            .map(|g| g.paths.exe_filename.clone())
            .unwrap_or_default();
        let _ = &game;

        let toolid = get_steam_tool_appid(runnerpi);
        let steamrtpp = runnerp.join("steamrt").join(&toolid);
        let steamrt_path = steamrtpp.to_string_lossy().to_string();
        let steamrtp = steamrtpp.join("_v2-entry-point");
        let steamrt = steamrtp.to_string_lossy().to_string();

        let reaper = app.res_dir.join("reaper").to_string_lossy().to_string();
        let suspend_start = app
            .res_dir
            .join("suspend_start.exe")
            .to_string_lossy()
            .to_string();
        let games_launcher = app.data_dir.join("Games.exe").to_string_lossy().to_string();

        // WuWa webview fix
        if biz == "wuwa_global" {
            let flag = Path::new(&install.directory).join(
                "Client/Binaries/Win64/ThirdParty/KrPcSdk_Global/KRSDKRes/KRSDKWebViewOSR/usebitmap.flag",
            );
            if !flag.exists() {
                let _ = fs::write(&flag, "");
            }
        }

        // Endfield shim fetch
        if biz == "endfield_global" && !install.steam_imported && !Path::new(&games_launcher).exists()
        {
            let shim_dir = Path::new(&games_launcher).parent().unwrap().join(".hgshim");
            let _ = fs::create_dir_all(&shim_dir);
            let dl = app.block_on(fischl::download::Extras::download_extra_package(
                "hgshim".to_string(),
                "hgshim".to_string(),
                false,
                false,
                false,
                shim_dir.to_string_lossy().to_string(),
                |_current, _total| {},
            )) && fs::rename(shim_dir.join("Games.exe"), &games_launcher).is_ok();
            if dl {
                let _ = fs::remove_dir_all(&shim_dir);
            } else {
                app.show_dialog(
                    "error",
                    crate::config::APP_NAME,
                    "dialogs.package_update_error",
                    None,
                    Some(&[("package_id", "Games.exe")]),
                );
                return false;
            }
        }

        if is_proton && !steamrtp.exists() {
            app.show_dialog(
                "error",
                crate::config::APP_NAME,
                "dialogs.launch_steamrt_broken",
                None,
                Some(&[("install_name", &install.name)]),
            );
            return false;
        }

        if install.use_xxmi
            && (runnerpi
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_lowercase()
                .contains("dw")
                || get_steam_tool_name(runnerpi).to_lowercase().contains("dw"))
        {
            app.show_dialog(
                "error",
                crate::config::APP_NAME,
                "dialogs.launch_cmd_failed",
                None,
                Some(&[("install_name", &install.name)]),
            );
            return false;
        }

        if let Some(ref cpo) = cpo_opt {
            if !cpo.min_runner_versions.is_empty()
                && is_runner_lower(&cpo.min_runner_versions, &install.runner_version)
            {
                let min_vers = cpo.min_runner_versions.join(", ");
                app.show_dialog(
                    "warning",
                    crate::config::APP_NAME,
                    "dialogs.launch_runner_unsupported",
                    None,
                    Some(&[
                        ("install_name", &install.name),
                        ("runner_version", &install.runner_version),
                        ("min_runner_versions", &min_vers),
                    ]),
                );
                return false;
            }

            if cpo.override_runner.linux.enabled
                && !cpo.override_runner.linux.runner_version.is_empty()
                && !is_using_overriden_runner(&install.runner_version, &cpo.override_runner.linux.runner_version)
            {
                app.show_dialog(
                    "warning",
                    crate::config::APP_NAME,
                    "dialogs.launch_runner_version_required",
                    None,
                    Some(&[
                        ("install_name", &install.name),
                        ("runner_version", &install.runner_version),
                        ("required_runner", &cpo.override_runner.linux.runner_version),
                    ]),
                );
                return false;
            }
        }

        if !prefixp.exists() {
            if let Err(e) = fs::create_dir_all(&prefixp) {
                let err_str = e.to_string();
                app.show_dialog(
                    "warning",
                    crate::config::APP_NAME,
                    "dialogs.prefix_reinit_failed",
                    None,
                    Some(&[("error", &err_str)]),
                );
                return false;
            }
        }

        let wine64 = if rm.paths.wine64.is_empty() {
            rm.paths.wine32.clone()
        } else {
            rm.paths.wine64.clone()
        };

        if !prefixp.join("pfx").join("drive_c").exists() && !winetricks_verbs.is_empty() {
            let handle = run_winetricks(
                Arc::clone(app),
                install.clone(),
                steamrt.clone(),
                reaper.clone(),
                appid,
                runner.clone(),
                wine64.clone(),
                prefix.clone(),
                dir.clone(),
                winetricks_verbs.clone(),
            );
            if !handle.join().unwrap_or(false) {
                return false;
            }
        }

        (is_proton, wine64, steamrt_path, steamrt, reaper, suspend_start, games_launcher)
    };

    if !install.pre_launch_command.is_empty() {
        let command = install
            .pre_launch_command
            .replace("%appid%", &appid.to_string())
            .replace("%reaper%", &reaper)
            .replace("%steamrt_path%", &steamrt_path)
            .replace("%steamrt%", &steamrt)
            .replace("%prefix%", &prefix)
            .replace("%runner_dir%", &runner)
            .replace("%runner%", &format!("{runner}/{wine64}"))
            .replace("%install_dir%", &dir)
            .replace("%game_exe%", &format!("{dir}/{exe}"));

        let mut cmd = Command::new("bash");
        cmd.arg("-c").arg(&command);
        cmd.env("WINEARCH", "win64");
        cmd.env("WINEPREFIX", format!("{prefix}/pfx"));
        cmd.env("STEAM_COMPAT_APP_ID", "0");
        cmd.env("STEAM_COMPAT_DATA_PATH", &prefix);
        cmd.env("STEAM_COMPAT_INSTALL_PATH", &dir);
        cmd.env("STEAM_COMPAT_CLIENT_INSTALL_PATH", "");
        cmd.env("STEAM_COMPAT_TOOL_PATHS", &runner);
        cmd.env("STEAM_COMPAT_SHADER_PATH", format!("{prefix}/shadercache"));
        cmd.env("WINEDLLOVERRIDES", "lsteamclient=d;KRSDKExternal.exe=d");
        if disable_protonfixes {
            cmd.env("PROTONFIXES_DISABLE", "1");
        }
        if !protonfixes_store.is_empty() {
            cmd.env("STORE", &protonfixes_store);
        }
        if !protonfixes_id.is_empty() {
            cmd.env("UMU_ID", &protonfixes_id);
        }
        cmd.stdout(Stdio::inherit());
        cmd.stderr(Stdio::inherit());
        cmd.current_dir(&dir);
        cmd.process_group(0);

        match cmd.spawn() {
            Ok(mut child) => match child.try_wait() {
                Ok(Some(status)) => {
                    if !status.success() {
                        app.show_dialog(
                            "error",
                            crate::config::APP_NAME,
                            "dialogs.prelaunch_cmd_failed",
                            None,
                            None,
                        );
                    }
                }
                Ok(None) => {
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                }
                Err(_) => {
                    app.show_dialog(
                        "error",
                        crate::config::APP_NAME,
                        "dialogs.prelaunch_cmd_incorrect",
                        None,
                        None,
                    );
                }
            },
            Err(_) => {
                app.show_dialog(
                    "error",
                    crate::config::APP_NAME,
                    "dialogs.prelaunch_cmd_critical",
                    None,
                    None,
                );
            }
        }
    }

    let verb = if install.use_xxmi || install.use_fps_unlock {
        "run"
    } else {
        "waitforexitandrun"
    };
    let drive = if proton_compat_config.contains(&"gamedrive".to_string()) {
        let rel = gm_opt
            .as_ref()
            .map(|g| g.paths.exe_filename.as_str())
            .unwrap_or(&exe);
        format!("s:\\{rel}")
    } else {
        format!("z:\\{exe_full_str}")
    };

    let mut args = install.launch_args.clone();
    let xxmi_forced = install.use_xxmi
        && (biz == "wuwa_global" || biz == "endfield_global" || biz == "nap_global");
    if let Some(ref gm) = gm_opt {
        if install.use_xxmi && (biz == "wuwa_global" || biz == "endfield_global" || biz == "nap_global") {
            args = args
                .split_whitespace()
                .filter(|a| {
                    gm.extra
                        .graphics_api_options
                        .options
                        .iter()
                        .all(|o| o.value.as_str() != *a)
                })
                .collect::<Vec<_>>()
                .join(" ");
            if !args.is_empty() {
                args.push(' ');
            }
            match biz.as_str() {
                "wuwa_global" => args.push_str("-dx11 -krqlv=hd"),
                "endfield_global" => args.push_str("-force-d3d11"),
                "nap_global" => args.push_str("-use-d3d11"),
                _ => {}
            }
        }
        if gm.extra.switches.graphics_api
            && !xxmi_forced
            && !args.split_whitespace().any(|a| {
                gm.extra
                    .graphics_api_options
                    .options
                    .iter()
                    .any(|o| o.value.as_str() == a)
            })
            && !install.graphics_api.is_empty()
        {
            if !args.is_empty() {
                args.push(' ');
            }
            args.push_str(&install.graphics_api);
        }
    }

    let gamescope_ok = if install.use_gamescope && !install.gamescope_args.is_empty() {
        let found = std::env::var("PATH")
            .unwrap_or_default()
            .split(':')
            .any(|d| Path::new(d).join("gamescope").exists());
        if !found {
            app.show_dialog(
                "warning",
                crate::config::APP_NAME,
                "dialogs.gamescope_not_found",
                None,
                None,
            );
        }
        found
    } else {
        install.use_gamescope
    };

    let gamemode_ok = if install.use_gamemode {
        let found = std::env::var("PATH")
            .unwrap_or_default()
            .split(':')
            .any(|d| Path::new(d).join("gamemoderun").exists());
        if !found {
            app.show_dialog(
                "warning",
                crate::config::APP_NAME,
                "dialogs.gamemode_not_found",
                None,
                None,
            );
        }
        found
    } else {
        install.use_gamemode
    };

    let default_command = if is_native {
        let exe_q = shell_quote(&exe_full_str);
        if gamemode_ok {
            format!("gamemoderun {exe_q} {args}")
        } else {
            format!("{exe_q} {args}")
        }
    } else if is_proton {
        let steamrt_run = if biz == "endfield_global" && !install.steam_imported {
            format!(
                "'{steamrt}' --verb={verb} -- '{reaper}' SteamLaunch AppId={appid} -- '{runner}/{wine64}' {verb} 'z:\\{suspend_start}' --launcher 'z:\\{games_launcher}' '{drive}' {args}"
            )
        } else {
            format!(
                "'{steamrt}' --verb={verb} -- '{reaper}' SteamLaunch AppId={appid} -- '{runner}/{wine64}' {verb} '{drive}' {args}"
            )
        };
        if gamemode_ok {
            format!("gamemoderun {steamrt_run}")
        } else {
            steamrt_run
        }
    } else if biz == "endfield_global" && !install.steam_imported {
        if gamemode_ok {
            format!(
                "gamemoderun '{runner}/{wine64}' 'z:\\{suspend_start}' --launcher 'z:\\{games_launcher}' 'z:\\{exe_full_str}' {args}"
            )
        } else {
            format!(
                "'{runner}/{wine64}' 'z:\\{suspend_start}' --launcher 'z:\\{games_launcher}' 'z:\\{exe_full_str}' {args}"
            )
        }
    } else {
        let exe_q = shell_quote(&exe_full_str);
        if gamemode_ok {
            format!("gamemoderun '{runner}/{wine64}' {exe_q} {args}")
        } else {
            format!("'{runner}/{wine64}' {exe_q} {args}")
        }
    };

    let final_cmd = if install.launch_command.is_empty() {
        if gamescope_ok {
            format!("gamescope {} -- {default_command}", install.gamescope_args)
        } else {
            default_command.clone()
        }
    } else {
        let c = sanitize_cmd(&install.launch_command);
        let mut command = c
            .replace("%command%", &default_command)
            .replace("%appid%", &appid.to_string())
            .replace("%reaper%", &reaper)
            .replace("%steamrt_path%", &steamrt_path)
            .replace("%steamrt%", &steamrt)
            .replace("%prefix%", &prefix)
            .replace("%runner_dir%", &runner)
            .replace("%runner%", &format!("{runner}/{wine64}"))
            .replace("%install_dir%", &dir)
            .replace("%game_exe%", &format!("{dir}/{exe}"));
        if !args.is_empty() {
            command = format!("{c} {args}")
                .replace("%command%", &default_command)
                .replace("%appid%", &appid.to_string())
                .replace("%reaper%", &reaper)
                .replace("%steamrt_path%", &steamrt_path)
                .replace("%steamrt%", &steamrt)
                .replace("%prefix%", &prefix)
                .replace("%runner_dir%", &runner)
                .replace("%runner%", &format!("{runner}/{wine64}"))
                .replace("%install_dir%", &dir)
                .replace("%game_exe%", &format!("{dir}/{exe}"));
        }
        command
    };

    let mut cmd = Command::new("bash");
    cmd.arg("-c").arg(&final_cmd);

    if !is_native {
        cmd.env(
            "SteamGameId",
            if biz == "wuwa_global" {
                "3513350".to_string()
            } else {
                appid.to_string()
            },
        );
        cmd.env("SteamOS", "1");
        cmd.env("WINEARCH", "win64");
        cmd.env("WINEPREFIX", format!("{prefix}/pfx"));
        cmd.env("STEAM_COMPAT_APP_ID", "0");
        cmd.env("STEAM_COMPAT_DATA_PATH", &prefix);
        cmd.env("STEAM_COMPAT_INSTALL_PATH", &dir);
        cmd.env("STEAM_COMPAT_CLIENT_INSTALL_PATH", "");
        cmd.env("STEAM_COMPAT_TOOL_PATHS", &runner);
        cmd.env("STEAM_COMPAT_LIBRARY_PATHS", format!("{dir}:{prefix}/pfx"));
        cmd.env("STEAM_COMPAT_SHADER_PATH", format!("{prefix}/shadercache"));
        cmd.env("WINEDLLOVERRIDES", "lsteamclient=d;KRSDKExternal.exe=d");

        if stub_wintrust {
            cmd.env("STUB_WINTRUST", "1");
        }
        if block_first_req {
            cmd.env("BLOCK_FIRST_REQ", "1");
        }
        if disable_protonfixes {
            cmd.env("PROTONFIXES_DISABLE", "1");
        }
        if !protonfixes_store.is_empty() {
            cmd.env("STORE", &protonfixes_store);
        }
        if !protonfixes_id.is_empty() {
            cmd.env("UMU_ID", &protonfixes_id);
        }
        if !proton_compat_config.is_empty() {
            compat_config =
                update_steam_compat_config(proton_compat_config.iter().map(String::as_str).collect());
        }
        if stub_wintrust || block_first_req {
            cmd.env(
                "WINEDLLOVERRIDES",
                "lsteamclient=d;KRSDKExternal.exe=d;jsproxy=n,b",
            );
            apply_patch(&app.res_dir, &dir, "sparkle", "add");
        } else {
            apply_patch(&app.res_dir, &dir, "sparkle", "remove");
        }
        cmd.env("STEAM_COMPAT_CONFIG", compat_config);
    }

    if install.use_mangohud {
        cmd.env("MANGOHUD", "1");
        if !install.mangohud_config_path.is_empty() {
            cmd.env("MANGOHUD_CONFIGFILE", &install.mangohud_config_path);
        }
    }

    for (k, v) in parse_env_vars(&install.env_vars) {
        cmd.env(k, v);
    }

    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    cmd.current_dir(&dir);
    cmd.process_group(0);

    app.clear_launch_log(&install.id);
    app.append_launch_log(
        &install.id,
        format!("=== {} ({}) ===", install.name, install.version),
    );
    app.append_launch_log(
        &install.id,
        format!(
            "[runner] {}",
            if is_native { "native" } else { &install.runner_version }
        ),
    );
    if !is_native {
        app.append_launch_log(&install.id, format!("[prefix] {prefix}"));
    }
    app.append_launch_log(&install.id, format!("[cmd] {final_cmd}"));

    if install.launch_command.is_empty() && !is_native {
        load_xxmi(
            Arc::clone(app),
            install.clone(),
            prefix.clone(),
            gs.xxmi_path.clone(),
            runner.clone(),
            wine64.clone(),
            exe.clone(),
            is_proton,
        );
        load_fps_unlock(
            Arc::clone(app),
            install.clone(),
            biz.clone(),
            prefix.clone(),
            gs.fps_unlock_path.clone(),
            dir.clone(),
            runner.clone(),
            wine64.clone(),
            is_proton,
        );
    }

    match cmd.spawn() {
        Ok(mut child) => match child.try_wait() {
            Ok(Some(status)) => {
                app.append_launch_log(
                    &install.id,
                    format!("[exit] process finished immediately: {status}"),
                );
                if !status.success() {
                    app.show_dialog(
                        "error",
                        crate::config::APP_NAME,
                        "dialogs.launch_cmd_failed",
                        None,
                        None,
                    );
                }
            }
            Ok(None) => {
                let time = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs()
                    .to_string();
                app.block_on(
                    app.db
                        .update_install_string(&install.id, "last_played_time", &time),
                );
                app.emit(UiEvent::InstallsChanged);
                start_playtime_tracker(Arc::clone(app), install.clone(), biz.clone(), exe.clone());
                match gs.launcher_action.as_str() {
                    "minimize" => app.emit(UiEvent::WindowMinimize),
                    "exit" => app.emit(UiEvent::WindowExit),
                    _ => {}
                }
                log::info!("Executing launch command: \"{}\"", final_cmd);
                if let Some(out) = child.stdout.take() {
                    spawn_pipe_log_reader(Arc::clone(app), install.id.clone(), out, "stdout");
                }
                if let Some(err) = child.stderr.take() {
                    spawn_pipe_log_reader(Arc::clone(app), install.id.clone(), err, "stderr");
                }
                let app_wait = Arc::clone(app);
                let iid_wait = install.id.clone();
                std::thread::spawn(move || match child.wait() {
                    Ok(status) => app_wait.append_launch_log(
                        &iid_wait,
                        format!("[exit] process exited with status: {status}"),
                    ),
                    Err(e) => app_wait.append_launch_log(
                        &iid_wait,
                        format!("[exit] failed to wait on process: {e}"),
                    ),
                });
            }
            Err(_) => {
                app.show_dialog(
                    "error",
                    crate::config::APP_NAME,
                    "dialogs.launch_cmd_incorrect",
                    None,
                    None,
                );
            }
        },
        Err(e) => {
            app.append_launch_log(&install.id, format!("[error] failed to spawn: {e}"));
            app.show_dialog(
                "error",
                crate::config::APP_NAME,
                "dialogs.launch_cmd_critical",
                None,
                None,
            );
        }
    }

    true
}

fn spawn_pipe_log_reader<R: Read + Send + 'static>(
    app: Arc<AppCore>,
    install_id: String,
    reader: R,
    stream_tag: &'static str,
) {
    // A single un-terminated line (e.g. a progress bar using only `\r`, or a
    // runaway log line) must never grow this buffer without bound. Split on
    // both `\n` and `\r` and cap each emitted line.
    const MAX_LINE: usize = 16 * 1024;
    std::thread::spawn(move || {
        let mut br = BufReader::new(reader);
        let mut buf: Vec<u8> = Vec::with_capacity(256);
        loop {
            buf.clear();
            let mut overflow = false;
            loop {
                let chunk = match br.fill_buf() {
                    Ok(c) => c,
                    Err(_) => return,
                };
                if chunk.is_empty() {
                    break;
                }
                let term = chunk.iter().position(|&b| b == b'\n' || b == b'\r');
                let take = term.map_or(chunk.len(), |i| i + 1);
                if !overflow {
                    let room = MAX_LINE.saturating_sub(buf.len());
                    if take <= room {
                        buf.extend_from_slice(&chunk[..take]);
                    } else {
                        buf.extend_from_slice(&chunk[..room]);
                        overflow = true;
                    }
                }
                br.consume(take);
                if term.is_some() {
                    break;
                }
            }
            if buf.is_empty() && !overflow {
                break;
            }
            let line = String::from_utf8_lossy(&buf);
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if !trimmed.is_empty() {
                let suffix = if overflow { " [truncated]" } else { "" };
                app.append_launch_log(
                    &install_id,
                    format!("[{stream_tag}]{suffix} {trimmed}"),
                );
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn load_xxmi(
    app: Arc<AppCore>,
    install: LauncherInstall,
    prefix: String,
    xxmi_path: String,
    runner: String,
    wine64: String,
    game: String,
    is_proton: bool,
) {
    if !install.use_xxmi {
        return;
    }
    std::thread::spawn(move || {
        let Some(mipath) = get_mi_path_from_game(&game) else {
            return;
        };
        let mi_pathbuf = Path::new(&xxmi_path).join(mipath);
        let game_dir = Path::new(&install.directory);
        let command = if is_proton {
            format!("'{runner}/{wine64}' run 'z:\\{xxmi_path}/3dmloader.exe' {mipath}")
        } else {
            format!("'{runner}/{wine64}' 'z:\\{xxmi_path}/3dmloader.exe' {mipath}")
        };

        let data = apply_xxmi_tweaks(&mi_pathbuf, install.xxmi_config.clone());
        app.block_on(app.db.update_install_xxmi_config(&install.id, data));
        if mipath.eq_ignore_ascii_case("wwmi") {
            apply_wwmi_tweaks(game_dir, &xxmi_path);
        }

        let mut cmd = Command::new("bash");
        cmd.arg("-c").arg(&command);
        let loader_mode = if mipath == "efmi" || mipath == "wwmi" {
            "inject"
        } else {
            "hook"
        };
        cmd.env("LOADER_MODE", loader_mode);
        cmd.env("WINEARCH", "win64");
        cmd.env("WINEPREFIX", format!("{prefix}/pfx"));
        cmd.env("STEAM_COMPAT_APP_ID", "0");
        cmd.env("STEAM_COMPAT_DATA_PATH", &prefix);
        cmd.env("STEAM_COMPAT_CLIENT_INSTALL_PATH", "");
        cmd.env("STEAM_COMPAT_TOOL_PATHS", &runner);
        cmd.env("PROTONFIXES_DISABLE", "1");
        cmd.env("PROTON_USE_XALIA", "0");
        cmd.env("WINEDLLOVERRIDES", "lsteamclient=d;KRSDKExternal.exe=d");
        for (k, v) in parse_env_vars(&install.env_vars) {
            cmd.env(k, v);
        }
        cmd.stdout(Stdio::null());
        cmd.stderr(Stdio::null());
        cmd.current_dir(&xxmi_path);
        cmd.process_group(0);

        match cmd.spawn() {
            Ok(mut child) => match child.try_wait() {
                Ok(Some(status)) if !status.success() => {
                    app.show_dialog("error", crate::config::APP_NAME, "dialogs.xxmi_run_failed", None, None);
                }
                Ok(None) => {
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                }
                Err(_) => {
                    app.show_dialog("error", crate::config::APP_NAME, "dialogs.xxmi_run_retry", None, None);
                }
                _ => {}
            },
            Err(_) => {
                app.show_dialog("error", crate::config::APP_NAME, "dialogs.xxmi_run_critical", None, None);
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn load_fps_unlock(
    app: Arc<AppCore>,
    install: LauncherInstall,
    biz: String,
    prefix: String,
    fpsunlock_path: String,
    game_path: String,
    runner: String,
    wine64: String,
    is_proton: bool,
) {
    if !install.use_fps_unlock {
        return;
    }
    std::thread::spawn(move || {
        let fpsv = install.fps_value.clone();
        let command = if is_proton {
            format!(
                "'{runner}/{wine64}' run 'z:\\{fpsunlock_path}/keqing_unlock.exe' run {biz} {fpsv} 2000 600 '{game_path}'"
            )
        } else {
            format!(
                "'{runner}/{wine64}' 'z:\\{fpsunlock_path}/keqing_unlock.exe' run {biz} {fpsv} 2000 600 '{game_path}'"
            )
        };
        let mut cmd = Command::new("bash");
        cmd.arg("-c").arg(&command);
        cmd.env("WINEARCH", "win64");
        cmd.env("WINEPREFIX", format!("{prefix}/pfx"));
        cmd.env("STEAM_COMPAT_APP_ID", "0");
        cmd.env("STEAM_COMPAT_DATA_PATH", &prefix);
        cmd.env("STEAM_COMPAT_CLIENT_INSTALL_PATH", "");
        cmd.env("STEAM_COMPAT_TOOL_PATHS", &runner);
        cmd.env("PROTONFIXES_DISABLE", "1");
        cmd.env("PROTON_USE_XALIA", "0");
        cmd.env("WINEDLLOVERRIDES", "lsteamclient=d;KRSDKExternal.exe=d");
        for (k, v) in parse_env_vars(&install.env_vars) {
            cmd.env(k, v);
        }
        cmd.stdout(Stdio::null());
        cmd.stderr(Stdio::null());
        cmd.current_dir(&fpsunlock_path);
        cmd.process_group(0);

        match cmd.spawn() {
            Ok(mut child) => match child.try_wait() {
                Ok(Some(status)) if !status.success() => {
                    app.show_dialog(
                        "error",
                        crate::config::APP_NAME,
                        "dialogs.fps_unlock_run_failed",
                        None,
                        None,
                    );
                }
                Ok(None) => {
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                }
                Err(_) => {
                    app.show_dialog(
                        "error",
                        crate::config::APP_NAME,
                        "dialogs.fps_unlock_run_retry",
                        None,
                        None,
                    );
                }
                _ => {}
            },
            Err(_) => {
                app.show_dialog(
                    "error",
                    crate::config::APP_NAME,
                    "dialogs.fps_unlock_run_critical",
                    None,
                    None,
                );
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn run_winetricks(
    app: Arc<AppCore>,
    install: LauncherInstall,
    steamrt: String,
    reaper: String,
    appid: u32,
    runner: String,
    wine64: String,
    prefix: String,
    install_dir: String,
    verbs: Vec<String>,
) -> std::thread::JoinHandle<bool> {
    std::thread::spawn(move || {
        if verbs.is_empty() {
            return true;
        }
        let winetricks_cache = app.cache_dir.join("winetricks");
        let _ = fs::create_dir_all(&winetricks_cache);
        let winetricks_bin = app.res_dir.join("winetricks").to_string_lossy().to_string();
        let verbs_str = verbs.join(" ");
        let command = format!(
            "'{steamrt}' --verb=waitforexitandrun -- '{reaper}' SteamLaunch AppId={appid} -- '{runner}/{wine64}' waitforexitandrun '{winetricks_bin}' -q -f {verbs_str}"
        );
        let mut cmd = Command::new("bash");
        cmd.arg("-c").arg(&command);
        cmd.env("WINE", format!("{runner}/files/bin/wine64"));
        cmd.env("WINESERVER", format!("{runner}/files/bin/wineserver"));
        cmd.env("WINE_BIN", format!("{runner}/files/bin/wine64"));
        cmd.env("WINESERVER_BIN", format!("{runner}/files/bin/wineserver"));
        cmd.env("WINEBOOT", format!("{runner}/files/bin/wineboot"));
        cmd.env("WINEBOOT_BIN", format!("{runner}/files/bin/wineboot"));
        cmd.env("W_OPT_UNATTENDED", "1");
        cmd.env("W_CACHE", winetricks_cache.to_string_lossy().to_string());
        cmd.env("WINEARCH", "win64");
        cmd.env("WINEPREFIX", format!("{prefix}/pfx"));
        cmd.env("STEAM_COMPAT_DATA_PATH", &prefix);
        cmd.env("STEAM_COMPAT_TOOL_PATHS", &runner);
        cmd.env("STEAM_COMPAT_CLIENT_INSTALL_PATH", "");
        cmd.env("PROTONFIXES_DISABLE", "1");
        cmd.env("PROTON_USE_XALIA", "0");
        cmd.env("WINEDLLOVERRIDES", "lsteamclient=d;KRSDKExternal.exe=d");
        cmd.env("WINETRICKS_SUPER_QUIET", "1");
        for (k, v) in parse_env_vars(&install.env_vars) {
            cmd.env(k, v);
        }
        cmd.stdout(Stdio::null());
        cmd.stderr(Stdio::null());
        cmd.current_dir(&install_dir);
        cmd.process_group(0);

        match cmd.spawn() {
            Ok(mut child) => match child.wait() {
                Ok(s) => {
                    if !s.success() {
                        app.show_dialog(
                            "warning",
                            crate::config::APP_NAME,
                            "dialogs.winetricks_setup_failed",
                            None,
                            None,
                        );
                    }
                    s.success()
                }
                Err(_) => {
                    app.show_dialog(
                        "warning",
                        crate::config::APP_NAME,
                        "dialogs.winetricks_setup_retry",
                        None,
                        None,
                    );
                    false
                }
            },
            Err(_) => {
                app.show_dialog(
                    "warning",
                    crate::config::APP_NAME,
                    "dialogs.winetricks_exec_critical",
                    None,
                    None,
                );
                false
            }
        }
    })
}

fn start_playtime_tracker(
    app: Arc<AppCore>,
    install: LauncherInstall,
    biz: String,
    exe_name: String,
) {
    let install_id = install.id.clone();
    let base_playtime = install.total_playtime.max(0) as u64;
    let stem = exe_name.split('.').next().unwrap_or(&exe_name);
    let exe_name = stem[..stem.len().min(15)].to_string();

    std::thread::spawn(move || {
        let mut last_db_write_elapsed: u64 = 0;
        const POLL_MS: u64 = 500;
        const MAX_WAIT_POLLS: u64 = 240;
        let mut appeared = false;
        for _ in 0..MAX_WAIT_POLLS {
            if is_process_running(&exe_name) {
                appeared = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(POLL_MS));
        }
        if !appeared {
            if biz != "wuwa_global" {
                if install.use_xxmi && is_process_running("3dmloader.exe") {
                    let _ = Command::new("bash")
                        .args(["-c", "for pid in $(pgrep -f 3dmloader.exe); do kill -9 -$pid; done"])
                        .spawn();
                }
                if install.use_fps_unlock && is_process_running("keqing_unlock.exe") {
                    let _ = Command::new("bash")
                        .args(["-c", "for pid in $(pgrep -f keqing_unlock.exe); do kill -9 -$pid; done"])
                        .spawn();
                }
            }
            app.emit(UiEvent::GameClosed(install_id));
            return;
        }

        let mut rpc_client = if install.show_discord_rpc {
            discord_rpc::init(&install, &biz)
        } else {
            None
        };
        let keepawake = prevent_system_idle(install.disable_system_idle);
        let started = std::time::Instant::now();

        loop {
            std::thread::sleep(std::time::Duration::from_millis(POLL_MS));
            let running = is_process_running(&exe_name);
            let elapsed = started.elapsed().as_secs();
            if !running || elapsed.saturating_sub(last_db_write_elapsed) >= 10 {
                let new_total = (base_playtime + elapsed) as i64;
                app.block_on(app.db.update_install_total_playtime(&install_id, new_total));
                last_db_write_elapsed = elapsed;
                // Only the playtime label changes here. Emitting `InstallsChanged`
                // rebuilt the sidebar/catalog every 10s and re-decoded every cover.
                app.emit(UiEvent::PlaytimeUpdated {
                    install_id: install_id.clone(),
                    total_playtime: new_total,
                });
            }
            if !running {
                if let Some(ref mut client) = rpc_client {
                    discord_rpc::terminate(client);
                }
                drop(keepawake);
                crate::backend::utils::trim_allocator();
                app.emit(UiEvent::GameClosed(install_id));
                return;
            }
        }
    });
}
