use crate::app::{AppCore, DownloadProgressInfo, UiEvent};
use crate::backend::download_queue::{
    DownloadGamePayload, ExtrasDownloadPayload, QueueJob, QueueJobKind, QueueJobOutcome,
    QueueJobPayload, RunnerDownloadPayload, SteamrtDownloadPayload,
};
use crate::backend::utils::{compare_version, find_package_version};
use crate::models::{
    AddInstallRsp, DownloadSizesRsp, GameManifest, GameVersion, GlobalSettings, LauncherInstall,
    ResumeStatesRsp, XXMISettings,
};
use fischl::compat::{download_runner, download_steamrt, get_steamrt_version};
use fischl::download::game::{Game, Kuro, Sophon, Yostar, Zipped};
use fischl::download::Extras;
use fischl::utils::{available, get_disk_space, prettify_bytes, prune_unlisted, steamrt_up_to_date};
use sqlx::types::Json;
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DownloadModeKind {
    Zipped,
    Sophon,
    Yostar,
    Kuro,
}

fn classify_download_mode(biz: &str, mode: &str) -> Option<DownloadModeKind> {
    match mode {
        "DOWNLOAD_MODE_FILE" => Some(DownloadModeKind::Zipped),
        "DOWNLOAD_MODE_CHUNK" => Some(DownloadModeKind::Sophon),
        "DOWNLOAD_MODE_RAW" => {
            if biz == "arknights_global" || biz == "stellasora_global" {
                Some(DownloadModeKind::Yostar)
            } else {
                Some(DownloadModeKind::Kuro)
            }
        }
        _ => None,
    }
}

#[derive(Clone)]
struct ProgressThrottle {
    app: Arc<AppCore>,
    job_id: String,
    name: String,
    is_update: bool,
    is_repair: bool,
    is_preload: bool,
    last_emit: Arc<Mutex<(Instant, u8)>>,
}

impl ProgressThrottle {
    fn new(
        app: Arc<AppCore>,
        job_id: String,
        name: String,
        is_update: bool,
        is_repair: bool,
        is_preload: bool,
    ) -> Self {
        Self {
            app,
            job_id,
            name,
            is_update,
            is_repair,
            is_preload,
            last_emit: Arc::new(Mutex::new((
                Instant::now() - std::time::Duration::from_millis(200),
                255,
            ))),
        }
    }

    fn emit_7(
        &self,
        progress: u64,
        total: u64,
        speed: u64,
        disk: u64,
        install_progress: u64,
        install_total: u64,
        phase: u8,
    ) {
        let now = Instant::now();
        let should_emit = if let Ok(mut g) = self.last_emit.lock() {
            let phase_changed = g.1 != phase;
            let finished = total > 0 && progress >= total;
            if phase_changed
                || finished
                || now.duration_since(g.0) >= std::time::Duration::from_millis(80)
            {
                *g = (now, phase);
                true
            } else {
                false
            }
        } else {
            true
        };
        if !should_emit {
            return;
        }
        self.app.emit(UiEvent::DownloadProgress(DownloadProgressInfo {
            job_id: self.job_id.clone(),
            name: self.name.clone(),
            progress,
            total,
            speed,
            disk,
            install_progress,
            install_total,
            phase,
            is_update: self.is_update,
            is_repair: self.is_repair,
            is_preload: self.is_preload,
        }));
    }

    fn emit_4(&self, current: u64, total: u64, net: u64, disk: u64) {
        let phase = if total > 0 && current >= total { 3 } else { 2 };
        self.emit_7(current, total, net, disk, 0, 0, phase);
    }

    fn emit_extract(&self, current: u64, total: u64) {
        self.emit_7(0, 0, 0, 0, current, total, 3);
    }
}

fn acquire_token(app: &AppCore, key: &str) -> Arc<AtomicBool> {
    let token = Arc::new(AtomicBool::new(false));
    if let Ok(mut map) = app.downloads.tokens.lock() {
        map.insert(key.to_string(), Arc::clone(&token));
    }
    token
}

fn acquire_verified(app: &AppCore, key: &str) -> Arc<Mutex<HashSet<String>>> {
    let mut map = app.downloads.verified_files.lock().unwrap();
    map.entry(key.to_string())
        .or_insert_with(|| Arc::new(Mutex::new(HashSet::new())))
        .clone()
}

fn finish_tracking(app: &AppCore, key: &str, was_cancelled: bool, outcome_ok: bool) -> QueueJobOutcome {
    if let Ok(mut map) = app.downloads.tokens.lock() {
        map.remove(key);
    }
    let is_pausing = app
        .downloads
        .queue
        .lock()
        .ok()
        .and_then(|q| q.as_ref().and_then(|h| h.get_state()))
        .map(|s| s.pausing_installs.iter().any(|id| id == key))
        .unwrap_or(false);

    if (!was_cancelled && outcome_ok) || (was_cancelled && !is_pausing) {
        if let Ok(mut map) = app.downloads.verified_files.lock() {
            map.remove(key);
        }
    }

    if was_cancelled {
        QueueJobOutcome::Cancelled
    } else if outcome_ok {
        QueueJobOutcome::Completed
    } else {
        QueueJobOutcome::Failed
    }
}

fn pick_full_game_files<'a>(
    gm: &GameManifest,
    ver: &'a GameVersion,
    region: &str,
) -> Vec<&'a crate::models::FullGameFile> {
    if gm.biz == "bh3_global" {
        ver.game
            .full
            .iter()
            .filter(|f| f.region_code.is_empty() || f.region_code == region)
            .collect()
    } else if gm.biz == "arknights_global" || gm.biz == "stellasora_global" {
        ver.game.full.iter().take(1).collect()
    } else {
        ver.game.full.iter().collect()
    }
}

fn pick_full_audio_files<'a>(
    ver: &'a GameVersion,
    lang: &str,
) -> Vec<&'a crate::models::FullAudioFile> {
    if lang.is_empty() || lang == "none" {
        return Vec::new();
    }
    ver.audio
        .full
        .iter()
        .filter(|a| a.language == lang)
        .collect()
}

pub fn run_queued_job(app: Arc<AppCore>, job: QueueJob) -> QueueJobOutcome {
    match (job.kind, job.payload) {
        (QueueJobKind::GameDownload, QueueJobPayload::Game(p)) => run_game_download(app, p),
        (QueueJobKind::GameUpdate, QueueJobPayload::Game(p)) => run_game_update(app, p),
        (QueueJobKind::GamePreload, QueueJobPayload::Game(p)) => run_game_preload(app, p),
        (QueueJobKind::GameRepair, QueueJobPayload::Game(p)) => run_game_repair(app, p),
        (QueueJobKind::RunnerDownload, QueueJobPayload::Runner(p)) => run_runner_download(app, p),
        (QueueJobKind::SteamrtDownload, QueueJobPayload::Steamrt(p)) => {
            run_steamrt_download(app, "steamrt3", p)
        }
        (QueueJobKind::Steamrt4Download, QueueJobPayload::Steamrt4(p)) => {
            run_steamrt_download(app, "steamrt4", p)
        }
        (QueueJobKind::ExtrasDownload, QueueJobPayload::Extras(p))
        | (QueueJobKind::XxmiDownload, QueueJobPayload::Extras(p)) => run_extras_download(app, p),
        _ => QueueJobOutcome::Failed,
    }
}

fn run_game_download(app: Arc<AppCore>, payload: DownloadGamePayload) -> QueueJobOutcome {
    let Some(install) = app.get_install(&payload.install) else {
        log::warn!("Download failed: install not found: {}", payload.install);
        return QueueJobOutcome::Failed;
    };
    let Some(gm) = app.get_game_manifest_by_id(&install.manifest_id) else {
        log::warn!("Download failed: manifest not found for install {}", install.id);
        app.show_dialog(
            "error",
            crate::config::APP_NAME,
            "dialogs.game_download_error",
            None,
            Some(&[("install_name", &install.name)]),
        );
        return QueueJobOutcome::Failed;
    };
    let Some(ver) = gm
        .game_versions
        .iter()
        .find(|v| v.metadata.version == install.version)
    else {
        log::warn!(
            "Download failed: version {} not found in manifest for {}",
            install.version,
            install.id
        );
        app.show_dialog(
            "error",
            crate::config::APP_NAME,
            "dialogs.game_download_error",
            None,
            Some(&[("install_name", &install.name)]),
        );
        return QueueJobOutcome::Failed;
    };
    let Some(mode) = classify_download_mode(&gm.biz, &ver.metadata.download_mode) else {
        app.show_dialog(
            "error",
            crate::config::APP_NAME,
            "dialogs.unsupported_download_mode",
            None,
            None,
        );
        return QueueJobOutcome::Failed;
    };

    let cancel_token = acquire_token(&app, &install.id);
    let verified = acquire_verified(&app, &install.id);
    let pt = ProgressThrottle::new(
        Arc::clone(&app),
        install.id.clone(),
        install.name.clone(),
        false,
        false,
        false,
    );

    let full_files = pick_full_game_files(&gm, ver, &payload.region);
    let audio_files = pick_full_audio_files(ver, &payload.lang);
    let install_dir = install.directory.clone();

    let ok = app.block_on(async {
        match mode {
            DownloadModeKind::Zipped => {
                for f in &full_files {
                    if cancel_token.load(Ordering::Relaxed) {
                        return false;
                    }
                    let ptc = pt.clone();
                    if !<Game as Zipped>::download(
                        f.file_url.clone(),
                        f.file_hash.clone(),
                        install_dir.clone(),
                        false,
                        false,
                        move |cur, tot, net, disk| ptc.emit_4(cur, tot, net, disk),
                        Some(Arc::clone(&cancel_token)),
                        Some(Arc::clone(&verified)),
                    )
                    .await
                    {
                        return false;
                    }
                }
                for a in &audio_files {
                    if cancel_token.load(Ordering::Relaxed) {
                        return false;
                    }
                    let ptc = pt.clone();
                    if !<Game as Zipped>::download(
                        a.file_url.clone(),
                        a.file_hash.clone(),
                        install_dir.clone(),
                        false,
                        false,
                        move |cur, tot, net, disk| ptc.emit_4(cur, tot, net, disk),
                        Some(Arc::clone(&cancel_token)),
                        Some(Arc::clone(&verified)),
                    )
                    .await
                    {
                        return false;
                    }
                }
                true
            }
            DownloadModeKind::Sophon => {
                for f in &full_files {
                    if cancel_token.load(Ordering::Relaxed) {
                        return false;
                    }
                    let ptc = pt.clone();
                    if !<Game as Sophon>::download(
                        f.file_url.clone(),
                        f.file_path.clone(),
                        install_dir.clone(),
                        move |c, t, n, d, ic, it, ph| ptc.emit_7(c, t, n, d, ic, it, ph),
                        Some(Arc::clone(&cancel_token)),
                        Some(Arc::clone(&verified)),
                    )
                    .await
                    {
                        return false;
                    }
                }
                for a in &audio_files {
                    if cancel_token.load(Ordering::Relaxed) {
                        return false;
                    }
                    let ptc = pt.clone();
                    if !<Game as Sophon>::download(
                        a.file_url.clone(),
                        a.file_path.clone(),
                        install_dir.clone(),
                        move |c, t, n, d, ic, it, ph| ptc.emit_7(c, t, n, d, ic, it, ph),
                        Some(Arc::clone(&cancel_token)),
                        Some(Arc::clone(&verified)),
                    )
                    .await
                    {
                        return false;
                    }
                }
                true
            }
            DownloadModeKind::Yostar => {
                let Some(f) = full_files.first() else {
                    return false;
                };
                let ptc = pt.clone();
                let base_url = if f.file_path.is_empty() {
                    ver.metadata.res_list_url.clone()
                } else {
                    f.file_path.clone()
                };
                <Game as Yostar>::download(
                    f.file_url.clone(),
                    base_url,
                    install_dir,
                    move |c, t, n, d, ic, it, ph| ptc.emit_7(c, t, n, d, ic, it, ph),
                    Some(Arc::clone(&cancel_token)),
                    Some(Arc::clone(&verified)),
                )
                .await
            }
            DownloadModeKind::Kuro => {
                let Some(f) = full_files.first() else {
                    return false;
                };
                let ptc = pt.clone();
                let base_url = if f.file_path.is_empty() {
                    ver.metadata.res_list_url.clone()
                } else {
                    f.file_path.clone()
                };
                <Game as Kuro>::download(
                    f.file_url.clone(),
                    base_url,
                    install_dir,
                    move |c, t, n, d, ic, it, ph| ptc.emit_7(c, t, n, d, ic, it, ph),
                    Some(Arc::clone(&cancel_token)),
                    Some(Arc::clone(&verified)),
                )
                .await
            }
        }
    });

    let was_cancelled = cancel_token.load(Ordering::Relaxed);
    let outcome = finish_tracking(&app, &install.id, was_cancelled, ok);
    if outcome == QueueJobOutcome::Completed {
        app.emit(UiEvent::DownloadComplete {
            kind: "game".to_string(),
            name: install.name.clone(),
        });
        app.emit(UiEvent::InstallsChanged);
    } else if outcome == QueueJobOutcome::Failed {
        app.show_dialog(
            "error",
            crate::config::APP_NAME,
            "dialogs.game_download_error",
            None,
            Some(&[("install_name", &install.name)]),
        );
    }
    outcome
}

fn run_game_update(app: Arc<AppCore>, payload: DownloadGamePayload) -> QueueJobOutcome {
    let Some(install) = app.get_install(&payload.install) else {
        log::warn!("Update failed: install not found: {}", payload.install);
        return QueueJobOutcome::Failed;
    };
    let Some(gm) = app.get_game_manifest_by_id(&install.manifest_id) else {
        log::warn!("Update failed: manifest not found for install {}", install.id);
        app.show_dialog(
            "error",
            crate::config::APP_NAME,
            "dialogs.game_download_error",
            None,
            Some(&[("install_name", &install.name)]),
        );
        return QueueJobOutcome::Failed;
    };
    let target_ver_str = payload
        .is_latest
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(&gm.latest_version)
        .to_string();
    let Some(target_ver) = gm
        .game_versions
        .iter()
        .find(|v| v.metadata.version == target_ver_str)
    else {
        log::warn!(
            "Update failed: target version {} not found in manifest for {}",
            target_ver_str,
            install.id
        );
        app.show_dialog(
            "error",
            crate::config::APP_NAME,
            "dialogs.game_download_error",
            None,
            Some(&[("install_name", &install.name)]),
        );
        return QueueJobOutcome::Failed;
    };
    let Some(mode) = classify_download_mode(&gm.biz, &target_ver.metadata.download_mode) else {
        app.show_dialog(
            "error",
            crate::config::APP_NAME,
            "dialogs.unsupported_update_mode",
            None,
            None,
        );
        return QueueJobOutcome::Failed;
    };

    let install_dir_p = Path::new(&install.directory);
    let preloaded = install_dir_p.join("patching/.preloaded").exists();
    let cancel_token = acquire_token(&app, &install.id);
    let verified = acquire_verified(&app, &install.id);
    let pt = ProgressThrottle::new(
        Arc::clone(&app),
        install.id.clone(),
        install.name.clone(),
        true,
        false,
        false,
    );

    let diff_game = target_ver
        .game
        .diff
        .iter()
        .find(|d| d.original_version == install.version);
    let diff_audio: Vec<_> = target_ver
        .audio
        .diff
        .iter()
        .filter(|a| a.original_version == install.version && a.language == payload.lang)
        .collect();

    let ok = match mode {
        DownloadModeKind::Zipped => {
            if let Some(dg) = diff_game {
                let res = app.block_on(async {
                    let ptc = pt.clone();
                    if !<Game as Zipped>::patch(
                        dg.file_url.clone(),
                        dg.file_hash.clone(),
                        install.directory.clone(),
                        None,
                        move |c, t, ic, it, n, d, ph| ptc.emit_7(c, t, n, d, ic, it, ph),
                        Some(Arc::clone(&cancel_token)),
                        Some(Arc::clone(&verified)),
                    )
                    .await
                    {
                        return false;
                    }
                    for da in &diff_audio {
                        if cancel_token.load(Ordering::Relaxed) {
                            return false;
                        }
                        let ptc = pt.clone();
                        if !<Game as Zipped>::patch(
                            da.file_url.clone(),
                            da.file_hash.clone(),
                            install.directory.clone(),
                            None,
                            move |c, t, ic, it, n, d, ph| ptc.emit_7(c, t, n, d, ic, it, ph),
                            Some(Arc::clone(&cancel_token)),
                            Some(Arc::clone(&verified)),
                        )
                        .await
                        {
                            return false;
                        }
                    }
                    true
                });
                if res && !dg.delete_files.is_empty() {
                    for rel in &dg.delete_files {
                        let p = install_dir_p.join(rel);
                        if p.exists() {
                            let _ = fs::remove_file(&p);
                        }
                    }
                }
                res
            } else {
                app.show_dialog(
                    "error",
                    crate::config::APP_NAME,
                    "dialogs.update_no_path",
                    None,
                    Some(&[("install_name", &install.name)]),
                );
                false
            }
        }
        DownloadModeKind::Sophon => {
            let full_files = pick_full_game_files(&gm, target_ver, &payload.region);
            let audio_files = pick_full_audio_files(target_ver, &payload.lang);
            app.block_on(async {
                for f in &full_files {
                    if cancel_token.load(Ordering::Relaxed) {
                        return false;
                    }
                    let ptc = pt.clone();
                    if !<Game as Sophon>::patch(
                        f.file_url.clone(),
                        install.version.clone(),
                        f.file_path.clone(),
                        install.directory.clone(),
                        preloaded,
                        move |c, t, n, d, ic, it, ph| ptc.emit_7(c, t, n, d, ic, it, ph),
                        Some(Arc::clone(&cancel_token)),
                        Some(Arc::clone(&verified)),
                    )
                    .await
                    {
                        return false;
                    }
                }
                for a in &audio_files {
                    if cancel_token.load(Ordering::Relaxed) {
                        return false;
                    }
                    let ptc = pt.clone();
                    if !<Game as Sophon>::patch(
                        a.file_url.clone(),
                        install.version.clone(),
                        a.file_path.clone(),
                        install.directory.clone(),
                        preloaded,
                        move |c, t, n, d, ic, it, ph| ptc.emit_7(c, t, n, d, ic, it, ph),
                        Some(Arc::clone(&cancel_token)),
                        Some(Arc::clone(&verified)),
                    )
                    .await
                    {
                        return false;
                    }
                }
                true
            })
        }
        DownloadModeKind::Yostar => {
            let Some(f) = pick_full_game_files(&gm, target_ver, &payload.region)
                .into_iter()
                .next()
            else {
                return QueueJobOutcome::Failed;
            };
            let ptc = pt.clone();
            let base_url = if f.file_path.is_empty() {
                target_ver.metadata.res_list_url.clone()
            } else {
                f.file_path.clone()
            };
            app.block_on(<Game as Yostar>::patch(
                f.file_url.clone(),
                base_url,
                install.directory.clone(),
                preloaded,
                move |c, t, n, d, ic, it, ph| ptc.emit_7(c, t, n, d, ic, it, ph),
                Some(Arc::clone(&cancel_token)),
                Some(Arc::clone(&verified)),
            ))
        }
        DownloadModeKind::Kuro => {
            let Some(dg) = diff_game else {
                app.show_dialog(
                    "error",
                    crate::config::APP_NAME,
                    "dialogs.update_no_path",
                    None,
                    Some(&[("install_name", &install.name)]),
                );
                return QueueJobOutcome::Failed;
            };
            let ptc = pt.clone();
            app.block_on(<Game as Kuro>::patch(
                dg.file_url.clone(),
                target_ver.metadata.res_list_url.clone(),
                dg.file_path.clone(),
                install.directory.clone(),
                preloaded,
                move |c, t, n, d, ic, it, ph| ptc.emit_7(c, t, n, d, ic, it, ph),
                Some(Arc::clone(&cancel_token)),
                Some(Arc::clone(&verified)),
            ))
        }
    };

    let was_cancelled = cancel_token.load(Ordering::Relaxed);
    let outcome = finish_tracking(&app, &install.id, was_cancelled, ok);
    if outcome == QueueJobOutcome::Completed {
        let _ = fs::remove_file(install_dir_p.join("patching/.preloaded"));
        let _ = fs::remove_dir_all(install_dir_p.join("patching"));
        let new_name = install.name.clone();
        app.block_on(app.db.update_install_after_update_by_id(
            &install.id,
            &new_name,
            &target_ver.assets.game_icon,
            &target_ver.assets.game_background,
            &target_ver.metadata.version,
        ));
        app.emit(UiEvent::DownloadComplete {
            kind: "update".to_string(),
            name: install.name.clone(),
        });
        app.emit(UiEvent::InstallsChanged);
    } else if outcome == QueueJobOutcome::Failed {
        app.show_dialog(
            "error",
            crate::config::APP_NAME,
            "dialogs.game_update_error",
            None,
            Some(&[("install_name", &install.name)]),
        );
    }
    outcome
}

pub fn is_preload_available(install: &LauncherInstall, gm: &GameManifest) -> bool {
    if install.steam_imported || install.version != gm.latest_version {
        return false;
    }
    let Some(pl) = gm.extra.preload.as_ref() else {
        return false;
    };
    let Some(meta) = pl.metadata.as_ref() else {
        return false;
    };
    if meta.version.is_empty() || meta.version == install.version {
        return false;
    }
    let Some(mode) = classify_download_mode(&gm.biz, &meta.download_mode) else {
        return false;
    };
    if !matches!(mode, DownloadModeKind::Sophon | DownloadModeKind::Kuro) {
        return false;
    }
    pl.game
        .as_ref()
        .map(|g| g.diff.iter().any(|d| d.original_version == install.version))
        .unwrap_or(false)
}

fn run_game_preload(app: Arc<AppCore>, payload: DownloadGamePayload) -> QueueJobOutcome {
    let Some(install) = app.get_install(&payload.install) else {
        return QueueJobOutcome::Failed;
    };
    let Some(gm) = app.get_game_manifest_by_id(&install.manifest_id) else {
        return QueueJobOutcome::Failed;
    };
    let Some(preload) = gm.extra.preload.clone() else {
        return QueueJobOutcome::Failed;
    };
    let Some(meta) = preload.metadata.clone() else {
        return QueueJobOutcome::Failed;
    };
    let Some(mode) = classify_download_mode(&gm.biz, &meta.download_mode) else {
        app.show_dialog(
            "error",
            crate::config::APP_NAME,
            "dialogs.unsupported_predownload_mode",
            None,
            None,
        );
        return QueueJobOutcome::Failed;
    };

    let cancel_token = acquire_token(&app, &install.id);
    let verified = acquire_verified(&app, &install.id);
    let pt = ProgressThrottle::new(
        Arc::clone(&app),
        install.id.clone(),
        install.name.clone(),
        false,
        false,
        true,
    );

    let diff_games: Vec<_> = preload
        .game
        .as_ref()
        .map(|g| {
            g.diff
                .iter()
                .filter(|d| d.original_version == install.version)
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let diff_audio: Vec<_> = preload
        .audio
        .as_ref()
        .map(|a| {
            a.diff
                .iter()
                .filter(|x| x.original_version == install.version && x.language == payload.lang)
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    let total_download_bytes: u64 = diff_games
        .iter()
        .map(|d| d.compressed_size.parse::<u64>().unwrap_or(0))
        .sum::<u64>()
        + diff_audio
            .iter()
            .map(|a| a.compressed_size.parse::<u64>().unwrap_or(0))
            .sum::<u64>();
    let total_install_bytes: u64 = diff_games
        .iter()
        .map(|d| d.decompressed_size.parse::<u64>().unwrap_or(0))
        .sum::<u64>()
        + diff_audio
            .iter()
            .map(|a| a.decompressed_size.parse::<u64>().unwrap_or(0))
            .sum::<u64>();
    let required_bytes = match mode {
        DownloadModeKind::Sophon => total_download_bytes,
        _ => total_install_bytes.max(total_download_bytes),
    };
    if required_bytes > 0 {
        if let Some(avail) = available(&install.directory) {
            if avail < required_bytes {
                app.show_dialog(
                    "warning",
                    crate::config::APP_NAME,
                    "dialogs.preload_insufficient_space",
                    None,
                    Some(&[("install_name", &install.name)]),
                );
                return QueueJobOutcome::Failed;
            }
        }
    }

    let ok = match mode {
        DownloadModeKind::Sophon => {
            if diff_games.is_empty() {
                app.show_dialog(
                    "warning",
                    crate::config::APP_NAME,
                    "dialogs.preload_not_supported",
                    None,
                    Some(&[("install_name", &install.name)]),
                );
                false
            } else {
                app.block_on(async {
                    let mut cum_dl = 0u64;
                    let mut cum_inst = 0u64;
                    let total_manifests = diff_games.len() + diff_audio.len();
                    let mut idx = 0usize;
                    for f in &diff_games {
                        let is_last = idx + 1 == total_manifests;
                        let ptc = pt.clone();
                        let dl_tot = total_download_bytes;
                        let inst_tot = total_install_bytes;
                        if !<Game as Sophon>::preload(
                            f.file_url.clone(),
                            install.version.clone(),
                            f.file_path.clone(),
                            install.directory.clone(),
                            move |c, t, n, d, ic, it, ph| {
                                let eff_ph = if ph == 5 && !is_last { 2 } else { ph };
                                let eff_dl_tot = if dl_tot > 0 { dl_tot } else { t };
                                let eff_inst_tot = if inst_tot > 0 { inst_tot } else { it };
                                ptc.emit_7(cum_dl + c, eff_dl_tot, n, d, cum_inst + ic, eff_inst_tot, eff_ph);
                            },
                            Some(Arc::clone(&cancel_token)),
                            Some(Arc::clone(&verified)),
                        )
                        .await
                        {
                            return false;
                        }
                        cum_dl += f.compressed_size.parse::<u64>().unwrap_or(0);
                        cum_inst += f.decompressed_size.parse::<u64>().unwrap_or(0);
                        idx += 1;
                    }
                    for a in &diff_audio {
                        let is_last = idx + 1 == total_manifests;
                        let ptc = pt.clone();
                        let dl_tot = total_download_bytes;
                        let inst_tot = total_install_bytes;
                        if !<Game as Sophon>::preload(
                            a.file_url.clone(),
                            install.version.clone(),
                            a.file_path.clone(),
                            install.directory.clone(),
                            move |c, t, n, d, ic, it, ph| {
                                let eff_ph = if ph == 5 && !is_last { 2 } else { ph };
                                let eff_dl_tot = if dl_tot > 0 { dl_tot } else { t };
                                let eff_inst_tot = if inst_tot > 0 { inst_tot } else { it };
                                ptc.emit_7(cum_dl + c, eff_dl_tot, n, d, cum_inst + ic, eff_inst_tot, eff_ph);
                            },
                            Some(Arc::clone(&cancel_token)),
                            Some(Arc::clone(&verified)),
                        )
                        .await
                        {
                            return false;
                        }
                        cum_dl += a.compressed_size.parse::<u64>().unwrap_or(0);
                        cum_inst += a.decompressed_size.parse::<u64>().unwrap_or(0);
                        idx += 1;
                    }
                    true
                })
            }
        }
        DownloadModeKind::Kuro => {
            if diff_games.is_empty() {
                app.show_dialog(
                    "warning",
                    crate::config::APP_NAME,
                    "dialogs.preload_not_supported",
                    None,
                    Some(&[("install_name", &install.name)]),
                );
                false
            } else {
                app.block_on(async {
                    let mut cum_dl = 0u64;
                    let mut cum_inst = 0u64;
                    let total_manifests = diff_games.len();
                    for (idx, dg) in diff_games.iter().enumerate() {
                        let is_last = idx + 1 == total_manifests;
                        let single = total_manifests == 1;
                        let ptc = pt.clone();
                        let dl_tot = total_download_bytes;
                        let inst_tot = total_install_bytes;
                        if !<Game as Kuro>::preload(
                            dg.file_url.clone(),
                            dg.file_path.clone(),
                            meta.res_list_url.clone(),
                            install.directory.clone(),
                            move |c, t, n, d, ic, it, ph| {
                                let eff_ph = if ph == 5 && !is_last { 2 } else { ph };
                                let (p, tt, ip, itt) = if single {
                                    (c, t, ic, it)
                                } else {
                                    (
                                        cum_dl + c,
                                        if dl_tot > 0 { dl_tot } else { t },
                                        cum_inst + ic,
                                        if inst_tot > 0 { inst_tot } else { it },
                                    )
                                };
                                ptc.emit_7(p, tt, n, d, ip, itt, eff_ph);
                            },
                            Some(Arc::clone(&cancel_token)),
                            Some(Arc::clone(&verified)),
                        )
                        .await
                        {
                            return false;
                        }
                        cum_dl += dg.compressed_size.parse::<u64>().unwrap_or(0);
                        cum_inst += dg.decompressed_size.parse::<u64>().unwrap_or(0);
                    }
                    true
                })
            }
        }
        DownloadModeKind::Zipped | DownloadModeKind::Yostar => {
            app.show_dialog(
                "warning",
                crate::config::APP_NAME,
                "dialogs.preload_not_supported",
                None,
                Some(&[("install_name", &install.name)]),
            );
            false
        }
    };

    let was_cancelled = cancel_token.load(Ordering::Relaxed);
    let outcome = finish_tracking(&app, &install.id, was_cancelled, ok);
    if outcome == QueueJobOutcome::Completed {
        let patch_dir = Path::new(&install.directory).join("patching");
        let _ = fs::create_dir_all(&patch_dir);
        let _ = fs::write(patch_dir.join(".preloaded"), b"1");
        app.emit(UiEvent::DownloadComplete {
            kind: "preload".to_string(),
            name: install.name.clone(),
        });
        app.emit(UiEvent::InstallsChanged);
    }
    outcome
}

/// Sophon repair manifests are downloaded by fischl with a `Range` request even
/// for a fresh file. The HoYo CDN can stall such requests indefinitely, leaving
/// a truncated `repairing/manifest_*` behind. Every following repair then tries
/// to resume from that broken file and fails again. Fetch the manifest without
/// `Range` ourselves and put it where fischl expects it: its downloader sees a
/// complete file and skips the request entirely.
async fn prefetch_sophon_manifest(url: &str, game_dir: &str, cancel: &Arc<AtomicBool>) -> bool {
    let filename = url
        .split('?')
        .next()
        .unwrap_or(url)
        .replace('\\', "/")
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_string();
    if url.is_empty() || filename.is_empty() {
        return false;
    }

    let dir = Path::new(game_dir).join("repairing");
    if fs::create_dir_all(&dir).is_err() {
        return false;
    }
    let dest = dir.join(&filename);

    let Ok(client) = reqwest::Client::builder()
        .user_agent("lib/fischl-rs")
        .timeout(Duration::from_secs(90))
        .build()
    else {
        return false;
    };

    let expected_len = client
        .head(url)
        .send()
        .await
        .ok()
        .and_then(|r| {
            r.headers()
                .get(reqwest::header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok())
        });

    if let Some(len) = expected_len {
        if fs::metadata(&dest).map(|m| m.len() == len).unwrap_or(false) {
            return true;
        }
    }

    for _ in 0..3 {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        let Ok(response) = client.get(url).send().await else {
            continue;
        };
        if !response.status().is_success() {
            continue;
        }
        let Ok(bytes) = response.bytes().await else {
            continue;
        };
        // A truncated response must never be handed to fischl: it would be
        // cached and resumed by every subsequent attempt.
        if expected_len.map(|len| bytes.len() as u64 != len).unwrap_or(false) {
            continue;
        }
        if bytes.len() < 4 || bytes[..4] != [0x28, 0xb5, 0x2f, 0xfd] {
            continue;
        }
        let tmp = dir.join(format!("{filename}.part"));
        if fs::write(&tmp, &bytes).is_err() {
            continue;
        }
        if fs::rename(&tmp, &dest).is_err() {
            let _ = fs::remove_file(&tmp);
            continue;
        }
        return true;
    }
    false
}

fn run_game_repair(app: Arc<AppCore>, payload: DownloadGamePayload) -> QueueJobOutcome {
    let Some(install) = app.get_install(&payload.install) else {
        log::warn!("Repair failed: install not found: {}", payload.install);
        return QueueJobOutcome::Failed;
    };
    let Some(gm) = app.get_game_manifest_by_id(&install.manifest_id) else {
        log::warn!("Repair failed: manifest not found for install {}", install.id);
        app.show_dialog(
            "error",
            crate::config::APP_NAME,
            "dialogs.game_repair_error",
            None,
            Some(&[("install_name", &install.name)]),
        );
        return QueueJobOutcome::Failed;
    };
    let Some(ver) = gm
        .game_versions
        .iter()
        .find(|v| v.metadata.version == install.version)
    else {
        log::warn!(
            "Repair failed: version {} not found in manifest for {}",
            install.version,
            install.id
        );
        app.show_dialog(
            "error",
            crate::config::APP_NAME,
            "dialogs.game_repair_error",
            None,
            Some(&[("install_name", &install.name)]),
        );
        return QueueJobOutcome::Failed;
    };
    let Some(mode) = classify_download_mode(&gm.biz, &ver.metadata.download_mode) else {
        app.show_dialog(
            "error",
            crate::config::APP_NAME,
            "dialogs.unsupported_repair_mode",
            None,
            None,
        );
        return QueueJobOutcome::Failed;
    };

    let cancel_token = acquire_token(&app, &install.id);
    let verified = acquire_verified(&app, &install.id);
    let keep_files = Arc::new(Mutex::new(HashSet::<String>::new()));
    let pt = ProgressThrottle::new(
        Arc::clone(&app),
        install.id.clone(),
        install.name.clone(),
        false,
        true,
        false,
    );

    let full_files = pick_full_game_files(&gm, ver, &payload.region);
    let audio_files = pick_full_audio_files(ver, &payload.lang);

    let ok = match mode {
        DownloadModeKind::Zipped => app.block_on(async {
            for f in &full_files {
                if cancel_token.load(Ordering::Relaxed) {
                    return false;
                }
                let ptc = pt.clone();
                if !<Game as Zipped>::download(
                    f.file_url.clone(),
                    f.file_hash.clone(),
                    install.directory.clone(),
                    false,
                    true,
                    move |c, t, n, d| ptc.emit_4(c, t, n, d),
                    Some(Arc::clone(&cancel_token)),
                    Some(Arc::clone(&verified)),
                )
                .await
                {
                    return false;
                }
            }
            for a in &audio_files {
                if cancel_token.load(Ordering::Relaxed) {
                    return false;
                }
                let ptc = pt.clone();
                if !<Game as Zipped>::download(
                    a.file_url.clone(),
                    a.file_hash.clone(),
                    install.directory.clone(),
                    false,
                    true,
                    move |c, t, n, d| ptc.emit_4(c, t, n, d),
                    Some(Arc::clone(&cancel_token)),
                    Some(Arc::clone(&verified)),
                )
                .await
                {
                    return false;
                }
            }
            true
        }),
        DownloadModeKind::Sophon => app.block_on(async {
            for f in &full_files {
                if cancel_token.load(Ordering::Relaxed) {
                    return false;
                }
                if !prefetch_sophon_manifest(&f.file_url, &install.directory, &cancel_token).await {
                    log::warn!("Repair: cannot fetch game manifest {}", f.file_url);
                    return false;
                }
                let ptc = pt.clone();
                if !<Game as Sophon>::repair_game(
                    f.file_url.clone(),
                    f.file_path.clone(),
                    install.directory.clone(),
                    install.skip_hash_check,
                    move |c, t, n, d, ic, it, ph| ptc.emit_7(c, t, n, d, ic, it, ph),
                    Some(Arc::clone(&cancel_token)),
                    Some(Arc::clone(&verified)),
                    Some(Arc::clone(&keep_files)),
                )
                .await
                {
                    return false;
                }
            }
            for a in &audio_files {
                if cancel_token.load(Ordering::Relaxed) {
                    return false;
                }
                if !prefetch_sophon_manifest(&a.file_url, &install.directory, &cancel_token).await {
                    log::warn!("Repair: cannot fetch audio manifest {}", a.file_url);
                    return false;
                }
                let ptc = pt.clone();
                if !<Game as Sophon>::repair_game(
                    a.file_url.clone(),
                    a.file_path.clone(),
                    install.directory.clone(),
                    install.skip_hash_check,
                    move |c, t, n, d, ic, it, ph| ptc.emit_7(c, t, n, d, ic, it, ph),
                    Some(Arc::clone(&cancel_token)),
                    Some(Arc::clone(&verified)),
                    Some(Arc::clone(&keep_files)),
                )
                .await
                {
                    return false;
                }
            }
            if !cancel_token.load(Ordering::Relaxed) {
                let keep = keep_files.lock().unwrap().clone();
                if !keep.is_empty() {
                    let _ = prune_unlisted(Path::new(&install.directory), &keep).await;
                }
            }
            true
        }),
        DownloadModeKind::Yostar => {
            if let Some(f) = full_files.first() {
                let ptc = pt.clone();
                let base_url = if f.file_path.is_empty() {
                    ver.metadata.res_list_url.clone()
                } else {
                    f.file_path.clone()
                };
                app.block_on(<Game as Yostar>::repair_game(
                    f.file_url.clone(),
                    base_url,
                    install.directory.clone(),
                    install.skip_hash_check,
                    move |c, t, n, d, ic, it, ph| ptc.emit_7(c, t, n, d, ic, it, ph),
                    Some(Arc::clone(&cancel_token)),
                    Some(Arc::clone(&verified)),
                ))
            } else {
                false
            }
        }
        DownloadModeKind::Kuro => {
            if let Some(f) = full_files.first() {
                let ptc = pt.clone();
                let base_url = if f.file_path.is_empty() {
                    ver.metadata.res_list_url.clone()
                } else {
                    f.file_path.clone()
                };
                app.block_on(async {
                    let res = <Game as Kuro>::repair_game(
                        f.file_url.clone(),
                        base_url,
                        install.directory.clone(),
                        install.skip_hash_check,
                        move |c, t, n, d, ic, it, ph| ptc.emit_7(c, t, n, d, ic, it, ph),
                        Some(Arc::clone(&cancel_token)),
                        Some(Arc::clone(&verified)),
                        Some(Arc::clone(&keep_files)),
                    )
                    .await;
                    if res && !cancel_token.load(Ordering::Relaxed) {
                        let keep = keep_files.lock().unwrap().clone();
                        if !keep.is_empty() {
                            let _ = prune_unlisted(Path::new(&install.directory), &keep).await;
                        }
                    }
                    res
                })
            } else {
                false
            }
        }
    };

    let was_cancelled = cancel_token.load(Ordering::Relaxed);
    let outcome = finish_tracking(&app, &install.id, was_cancelled, ok);
    if outcome == QueueJobOutcome::Completed {
        app.emit(UiEvent::DownloadComplete {
            kind: "repair".to_string(),
            name: install.name.clone(),
        });
        app.emit(UiEvent::InstallsChanged);
    } else if outcome == QueueJobOutcome::Failed {
        app.show_dialog(
            "error",
            crate::config::APP_NAME,
            "dialogs.game_repair_error",
            None,
            Some(&[("install_name", &install.name)]),
        );
    }
    outcome
}

fn run_runner_download(app: Arc<AppCore>, payload: RunnerDownloadPayload) -> QueueJobOutcome {
    let pt = ProgressThrottle::new(
        Arc::clone(&app),
        payload.runner_version.clone(),
        payload.runner_version.clone(),
        false,
        false,
        false,
    );
    let pt_dl = pt.clone();
    let pt_ext = pt.clone();

    let ok = app.block_on(download_runner(
        payload.runner_url,
        payload.runner_path.clone(),
        payload.runner_hash,
        true,
        move |c, t, n, d| pt_dl.emit_4(c, t, n, d),
        move |c, t| pt_ext.emit_extract(c, t),
    ));

    if ok {
        app.block_on(
            app.db
                .update_installed_runner_is_installed_by_version(&payload.runner_version, true),
        );
        app.emit(UiEvent::DownloadComplete {
            kind: "runner".to_string(),
            name: payload.runner_version.clone(),
        });
        app.emit(UiEvent::RunnersChanged);
        QueueJobOutcome::Completed
    } else {
        app.show_dialog(
            "error",
            crate::config::APP_NAME,
            "dialogs.runner_download_error",
            None,
            Some(&[("runner_name", &payload.runner_version)]),
        );
        app.emit(UiEvent::RunnersChanged);
        QueueJobOutcome::Failed
    }
}

fn run_steamrt_download(
    app: Arc<AppCore>,
    edition: &str,
    payload: SteamrtDownloadPayload,
) -> QueueJobOutcome {
    let dest = Path::new(&payload.steamrt_path).to_path_buf();
    let parent = dest
        .parent()
        .unwrap_or_else(|| Path::new(&payload.steamrt_path))
        .to_path_buf();
    let _ = fs::create_dir_all(&parent);
    let _ = fs::create_dir_all(&dest);

    let title = format!(
        "Steam Linux Runtime {}",
        if edition == "steamrt4" { "4" } else { "3" }
    );
    let pt = ProgressThrottle::new(
        Arc::clone(&app),
        edition.to_string(),
        title.clone(),
        payload.is_update,
        false,
        false,
    );
    let pt_dl = pt.clone();
    let pt_ext = pt.clone();

    let ok = app.block_on(download_steamrt(
        parent,
        dest,
        edition.to_string(),
        payload.version,
        move |c, t, n, d| pt_dl.emit_4(c, t, n, d),
        move |c, t| pt_ext.emit_extract(c, t),
    ));

    if ok {
        app.emit(UiEvent::DownloadComplete {
            kind: edition.to_string(),
            name: title,
        });
        app.emit(UiEvent::SteamrtChanged);
        QueueJobOutcome::Completed
    } else {
        QueueJobOutcome::Failed
    }
}

fn run_extras_download(app: Arc<AppCore>, payload: ExtrasDownloadPayload) -> QueueJobOutcome {
    let _ = fs::create_dir_all(&payload.path);
    let extract_mode = payload.package_id == "xxmi" && payload.package_type == "xxmi";
    let append_dest = payload.package_id == "xxmi" && payload.package_type != "xxmi";
    let pt = ProgressThrottle::new(
        Arc::clone(&app),
        payload.package_id.clone(),
        format!("{} ({})", payload.package_id, payload.package_type),
        payload.update_mode,
        false,
        false,
    );

    let ok = app.block_on(Extras::download_extra_package(
        payload.package_id.clone(),
        payload.package_type.clone(),
        extract_mode,
        false,
        append_dest,
        payload.path,
        move |c, t| pt.emit_4(c, t, 0, 0),
    ));

    if ok {
        app.emit(UiEvent::DownloadComplete {
            kind: "extras".to_string(),
            name: payload.package_type,
        });
        QueueJobOutcome::Completed
    } else {
        QueueJobOutcome::Failed
    }
}

pub fn enqueue_game_download(
    app: &AppCore,
    install_id: &str,
    biz: &str,
    lang: &str,
    region: &str,
) -> Result<String, String> {
    let q = app
        .downloads
        .queue
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "Queue not initialized".to_string());
    let q = match q {
        Ok(q) => q,
        Err(e) => {
            app.show_dialog(
                "error",
                crate::config::APP_NAME,
                "dialogs.game_download_error",
                None,
                Some(&[("install_name", install_id)]),
            );
            return Err(e);
        }
    };
    if q.has_job_for_id(install_id) {
        app.show_dialog(
            "warning",
            crate::config::APP_NAME,
            "dialogs.game_already_queued",
            None,
            None,
        );
        return Err("Already queued".to_string());
    }
    Ok(q.enqueue(
        QueueJobKind::GameDownload,
        QueueJobPayload::Game(DownloadGamePayload {
            install: install_id.to_string(),
            biz: biz.to_string(),
            lang: lang.to_string(),
            region: region.to_string(),
            is_latest: None,
        }),
    ))
}

pub fn enqueue_game_update(app: &AppCore, install_id: &str) -> Result<String, String> {
    let Some(install) = app.get_install(install_id) else {
        app.show_dialog(
            "error",
            crate::config::APP_NAME,
            "dialogs.game_download_error",
            None,
            Some(&[("install_name", install_id)]),
        );
        return Err("Install not found".to_string());
    };
    let Some(gm) = app.get_game_manifest_by_id(&install.manifest_id) else {
        app.show_dialog(
            "error",
            crate::config::APP_NAME,
            "dialogs.game_download_error",
            None,
            Some(&[("install_name", &install.name)]),
        );
        return Err("Manifest not found".to_string());
    };
    let q = app
        .downloads
        .queue
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "Queue not initialized".to_string());
    let q = match q {
        Ok(q) => q,
        Err(e) => {
            app.show_dialog(
                "error",
                crate::config::APP_NAME,
                "dialogs.game_download_error",
                None,
                Some(&[("install_name", &install.name)]),
            );
            return Err(e);
        }
    };
    if q.has_job_for_id(install_id) {
        app.show_dialog(
            "warning",
            crate::config::APP_NAME,
            "dialogs.game_already_queued",
            None,
            None,
        );
        return Err("Already queued".to_string());
    }
    Ok(q.enqueue(
        QueueJobKind::GameUpdate,
        QueueJobPayload::Game(DownloadGamePayload {
            install: install.id,
            biz: gm.biz,
            lang: install.audio_langs,
            region: install.region_code,
            is_latest: Some(gm.latest_version),
        }),
    ))
}

pub fn enqueue_game_preload(app: &AppCore, install_id: &str) -> Result<String, String> {
    let Some(install) = app.get_install(install_id) else {
        app.show_dialog(
            "error",
            crate::config::APP_NAME,
            "dialogs.preload_error",
            None,
            Some(&[("install_name", install_id)]),
        );
        return Err("Install not found".to_string());
    };
    let Some(gm) = app.get_game_manifest_by_id(&install.manifest_id) else {
        app.show_dialog(
            "error",
            crate::config::APP_NAME,
            "dialogs.preload_error",
            None,
            Some(&[("install_name", &install.name)]),
        );
        return Err("Manifest not found".to_string());
    };
    if !is_preload_available(&install, &gm) {
        app.show_dialog(
            "warning",
            crate::config::APP_NAME,
            "dialogs.preload_not_supported",
            None,
            Some(&[("install_name", &install.name)]),
        );
        return Err("Preload not available".to_string());
    }
    let q = app
        .downloads
        .queue
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "Queue not initialized".to_string());
    let q = match q {
        Ok(q) => q,
        Err(e) => {
            app.show_dialog(
                "error",
                crate::config::APP_NAME,
                "dialogs.preload_error",
                None,
                Some(&[("install_name", &install.name)]),
            );
            return Err(e);
        }
    };
    if q.has_job_for_id(install_id) {
        app.show_dialog(
            "warning",
            crate::config::APP_NAME,
            "dialogs.game_already_queued",
            None,
            None,
        );
        return Err("Already queued".to_string());
    }
    Ok(q.enqueue(
        QueueJobKind::GamePreload,
        QueueJobPayload::Game(DownloadGamePayload {
            install: install.id,
            biz: gm.biz,
            lang: install.audio_langs,
            region: install.region_code,
            is_latest: None,
        }),
    ))
}

pub fn enqueue_game_repair(app: &AppCore, install_id: &str) -> Result<String, String> {
    let Some(install) = app.get_install(install_id) else {
        app.show_dialog(
            "error",
            crate::config::APP_NAME,
            "dialogs.game_repair_error",
            None,
            Some(&[("install_name", install_id)]),
        );
        return Err("Install not found".to_string());
    };
    let Some(gm) = app.get_game_manifest_by_id(&install.manifest_id) else {
        app.show_dialog(
            "error",
            crate::config::APP_NAME,
            "dialogs.game_repair_error",
            None,
            Some(&[("install_name", &install.name)]),
        );
        return Err("Manifest not found".to_string());
    };
    let q = app
        .downloads
        .queue
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "Queue not initialized".to_string());
    let q = match q {
        Ok(q) => q,
        Err(e) => {
            app.show_dialog(
                "error",
                crate::config::APP_NAME,
                "dialogs.game_repair_error",
                None,
                Some(&[("install_name", &install.name)]),
            );
            return Err(e);
        }
    };
    if q.has_job_for_id(install_id) {
        app.show_dialog(
            "warning",
            crate::config::APP_NAME,
            "dialogs.game_already_queued_repair",
            None,
            None,
        );
        return Err("Already queued".to_string());
    }
    Ok(q.enqueue(
        QueueJobKind::GameRepair,
        QueueJobPayload::Game(DownloadGamePayload {
            install: install.id,
            biz: gm.biz,
            lang: install.audio_langs,
            region: install.region_code,
            is_latest: None,
        }),
    ))
}

pub fn cancel_download_for_install(app: &AppCore, install_id: &str) -> bool {
    let q = app.downloads.queue.lock().unwrap().clone();
    if let Some(ref queue) = q {
        queue.set_pausing(install_id, false);
    }
    if let Ok(tokens) = app.downloads.tokens.lock() {
        if let Some(tok) = tokens.get(install_id) {
            tok.store(true, Ordering::Relaxed);
        }
    }
    if let Some(queue) = q {
        queue.remove_by_install_id(install_id)
    } else {
        false
    }
}

pub fn pause_game_download(app: &AppCore, install_id: &str) -> bool {
    let q = app.downloads.queue.lock().unwrap().clone();
    if let Some(queue) = q {
        queue.set_pausing(install_id, true);
    }
    if let Ok(tokens) = app.downloads.tokens.lock() {
        if let Some(tok) = tokens.get(install_id) {
            tok.store(true, Ordering::Relaxed);
            return true;
        }
    }
    false
}

pub fn resume_game_download(app: &AppCore, install_id: &str) -> bool {
    let q = app.downloads.queue.lock().unwrap().clone();
    if let Some(ref queue) = q {
        if queue.resume_job(install_id) {
            return true;
        }
    }
    // Fallback for resuming incomplete staging folders after restart
    let Some(install) = app.get_install(install_id) else {
        return false;
    };
    let Some(gm) = app.get_game_manifest_by_id(&install.manifest_id) else {
        return false;
    };
    let rs = get_resume_states(&install.directory);
    if rs.repairing {
        enqueue_game_repair(app, install_id).is_ok()
    } else if rs.updating {
        enqueue_game_update(app, install_id).is_ok()
    } else if rs.downloading {
        enqueue_game_download(
            app,
            install_id,
            &gm.biz,
            &install.audio_langs,
            &install.region_code,
        )
        .is_ok()
    } else {
        false
    }
}

pub fn enqueue_steamrt_edition(
    app: &AppCore,
    edition: &'static str,
    kind: QueueJobKind,
) {
    let Some(gs) = app.get_settings() else {
        return;
    };
    let q_opt = app.downloads.queue.lock().unwrap().clone();
    let Some(queue) = q_opt else {
        return;
    };
    let steamrt_root = Path::new(&gs.default_runner_path).join("steamrt");
    let _ = fs::create_dir_all(&steamrt_root);
    let dir = steamrt_root.join(edition);
    let _ = fs::create_dir_all(&dir);

    app.rt.spawn(async move {
        let Some(remote_ver) =
            get_steamrt_version(edition.to_string(), "latest-public-beta".to_string()).await
        else {
            return;
        };
        let ver = remote_ver.trim().to_string();
        let entry = dir.join("_v2-entry-point");
        let up_to_date = entry.exists() && steamrt_up_to_date(&dir, &ver) == Some(true);
        if !up_to_date && !queue.has_job_for_id(edition) {
            let is_update = entry.exists();
            let payload = SteamrtDownloadPayload {
                steamrt_path: dir.to_string_lossy().to_string(),
                version: ver,
                is_update,
            };
            let wrapped = if edition == "steamrt4" {
                QueueJobPayload::Steamrt4(payload)
            } else {
                QueueJobPayload::Steamrt(payload)
            };
            queue.enqueue(kind, wrapped);
        }
    });
}

pub fn download_or_update_steamrt3(app: &AppCore) {
    enqueue_steamrt_edition(app, "steamrt3", QueueJobKind::SteamrtDownload);
}

pub fn download_or_update_steamrt4(app: &AppCore) {
    enqueue_steamrt_edition(app, "steamrt4", QueueJobKind::Steamrt4Download);
}

pub fn check_and_download_steamrt_async(app: &Arc<AppCore>) {
    download_or_update_steamrt3(app);
    download_or_update_steamrt4(app);
}

pub fn repair_steamrt(app: &Arc<AppCore>) {
    if let Some(gs) = app.get_settings() {
        let root = Path::new(&gs.default_runner_path).join("steamrt");
        let _ = fs::remove_dir_all(root.join("steamrt3"));
        let _ = fs::remove_dir_all(root.join("steamrt4"));
        let _ = fs::create_dir_all(root.join("steamrt3"));
        let _ = fs::create_dir_all(root.join("steamrt4"));
        check_and_download_steamrt_async(app);
        app.emit(UiEvent::SteamrtChanged);
    }
}

pub fn check_extras_on_startup_async(app: &Arc<AppCore>) {
    let app_clone = Arc::clone(app);
    app.rt.spawn(async move {
        let Some(gs) = app_clone.get_settings() else {
            return;
        };
        let installs = app_clone.get_installs();
        let any_xxmi = installs.iter().any(|i| i.use_xxmi);
        let any_fps = installs.iter().any(|i| i.use_fps_unlock);

        let xxmi_ver_file = Path::new(&gs.xxmi_path).join("VERSION.txt");
        if any_xxmi || xxmi_ver_file.exists() {
            check_single_extra(&app_clone, "xxmi", "xxmi", &gs.xxmi_path, "XXMI");
            for inst in &installs {
                if inst.use_xxmi {
                    if let Some(gm) = app_clone.get_game_manifest_by_id(&inst.manifest_id) {
                        if let Some(sub) = crate::backend::utils::get_mi_path_from_game(&gm.paths.exe_filename) {
                            check_single_extra(&app_clone, "xxmi", sub, &gs.xxmi_path, &sub.to_uppercase());
                        }
                    }
                }
            }
        }

        let fps_ver_file = Path::new(&gs.fps_unlock_path).join("VERSION.txt");
        if any_fps || fps_ver_file.exists() {
            check_single_extra(
                &app_clone,
                "keqingunlock",
                "keqing_unlock",
                &gs.fps_unlock_path,
                "KEQINGUNLOCK",
            );
        }
    });
}

fn check_single_extra(
    app: &AppCore,
    pkg_id: &str,
    pkg_type: &str,
    path: &str,
    ver_key: &str,
) {
    let Some(mf) = Extras::fetch_ttl_manifest(pkg_id.to_string()) else {
        return;
    };
    let Some(data) = mf.data else {
        return;
    };
    let Some(pkg) = data
        .packages
        .iter()
        .find(|p| p.package_name.to_ascii_lowercase().contains(pkg_type))
    else {
        return;
    };
    let ver_file = Path::new(path).join("VERSION.txt");
    let local_ver = find_package_version(&ver_file, ver_key);
    let is_update = local_ver.is_some();
    let needs_dl = match local_ver.as_deref() {
        Some(v) => compare_version(v, &pkg.version).is_lt(),
        None => true,
    };
    if needs_dl {
        let q = app.downloads.queue.lock().unwrap().clone();
        if let Some(queue) = q {
            if !queue.has_job_for_id(pkg_id) {
                queue.enqueue(
                    QueueJobKind::ExtrasDownload,
                    QueueJobPayload::Extras(ExtrasDownloadPayload {
                        path: path.to_string(),
                        package_id: pkg_id.to_string(),
                        package_type: pkg_type.to_string(),
                        update_mode: is_update,
                    }),
                );
            }
        }
    }
}

pub fn ensure_extras_for_install(app: &Arc<AppCore>, biz_exe: &str, use_xxmi: bool, use_fps: bool) {
    let Some(gs) = app.get_settings() else {
        return;
    };
    let app_clone = Arc::clone(app);
    let exe = biz_exe.to_string();
    app.rt.spawn(async move {
        if use_xxmi {
            if !Path::new(&gs.xxmi_path).join("3dmloader.exe").exists() {
                check_single_extra(&app_clone, "xxmi", "xxmi", &gs.xxmi_path, "XXMI");
            }
            if let Some(sub) = crate::backend::utils::get_mi_path_from_game(&exe) {
                if !Path::new(&gs.xxmi_path).join(sub).exists() {
                    check_single_extra(&app_clone, "xxmi", sub, &gs.xxmi_path, &sub.to_uppercase());
                }
            }
        }
        if use_fps && !Path::new(&gs.fps_unlock_path).join("keqing_unlock.exe").exists() {
            check_single_extra(
                &app_clone,
                "keqingunlock",
                "keqing_unlock",
                &gs.fps_unlock_path,
                "KEQINGUNLOCK",
            );
        }
    });
}

#[allow(clippy::too_many_arguments)]
pub fn add_install(
    app: &AppCore,
    manifest_id: &str,
    version: &str,
    name: &str,
    directory: &str,
    audio_langs: &str,
    runner_version: &str,
    runner_prefix_path: &str,
    region_code: &str,
    skip_hash_check: bool,
    use_gamemode: bool,
    use_mangohud: bool,
) -> AddInstallRsp {
    let fail = AddInstallRsp {
        success: false,
        install_id: String::new(),
        background: String::new(),
        steam_imported: false,
        skip_dl: false,
    };

    let Some(gs) = app.get_settings() else {
        return fail;
    };
    let Some(gm) = app.get_game_manifest_by_id(manifest_id) else {
        return fail;
    };
    let ver_entry = gm
        .game_versions
        .iter()
        .find(|v| v.metadata.version == version)
        .or_else(|| gm.game_versions.first());
    let Some(ver) = ver_entry else {
        return fail;
    };

    let install_id = uuid::Uuid::now_v7().to_string();
    let dir_path = Path::new(directory);
    let _ = fs::create_dir_all(dir_path);

    let prefix_dir = if runner_prefix_path.is_empty() {
        if dir_path.file_name().and_then(|n| n.to_str()) == Some("game") {
            dir_path
                .parent()
                .unwrap_or(dir_path)
                .join("prefix")
                .to_string_lossy()
                .to_string()
        } else {
            Path::new(&gs.default_runner_prefix_path)
                .join(&install_id)
                .to_string_lossy()
                .to_string()
        }
    } else {
        runner_prefix_path.to_string()
    };
    let _ = fs::create_dir_all(&prefix_dir);

    let runner_info = app.block_on(app.db.get_installed_runner_info_by_version(runner_version));
    let runner_path = runner_info
        .map(|r| r.runner_path)
        .unwrap_or_else(|| {
            Path::new(&gs.default_runner_path)
                .join(runner_version)
                .to_string_lossy()
                .to_string()
        });

    let exe_exists = !gm.paths.exe_filename.is_empty() && dir_path.join(&gm.paths.exe_filename).exists();
    let skip_dl = exe_exists;

    let steam_imported = gm.extra.steam_import_config.enabled
        && !gm.extra.steam_import_config.steam_appid_txt.is_empty()
        && dir_path.join(&gm.extra.steam_import_config.steam_appid_txt).exists();

    let display_name = if name.trim().is_empty() {
        gm.display_name.clone()
    } else {
        name.trim().to_string()
    };

    let default_graphics = gm.extra.graphics_api_options.default.clone();
    let inserted = app
        .block_on(app.db.create_installation(
            &install_id,
            manifest_id,
            &ver.metadata.version,
            audio_langs,
            &display_name,
            directory,
            &runner_path,
            &gs.default_dxvk_path,
            runner_version,
            "",
            &ver.assets.game_icon,
            &ver.assets.game_background,
            false,
            skip_hash_check,
            false,
            false,
            "",
            "",
            "",
            "",
            &prefix_dir,
            "",
            use_gamemode,
            use_mangohud,
            &gs.default_mangohud_config_path,
            region_code,
            steam_imported,
            &default_graphics,
            Json(XXMISettings::default()),
        ))
        .unwrap_or(false);

    if !inserted {
        return fail;
    }

    // Ensure runner is installed or queued
    if !runner_version.is_empty() && runner_version != "none" {
        let info = app.block_on(app.db.get_installed_runner_info_by_version(runner_version));
        if info.as_ref().map_or(true, |r| !r.is_installed) {
            crate::backend::runners::add_installed_runner(app, runner_version);
        }
    }

    if !skip_dl {
        let _ = enqueue_game_download(app, &install_id, &gm.biz, audio_langs, region_code);
    }

    app.emit(UiEvent::InstallsChanged);

    AddInstallRsp {
        success: true,
        install_id,
        background: ver.assets.game_background.clone(),
        steam_imported,
        skip_dl,
    }
}

pub fn remove_install(app: &AppCore, install_id: &str, wipe_dir: bool) -> bool {
    let Some(install) = app.get_install(install_id) else {
        return false;
    };
    let _ = cancel_download_for_install(app, install_id);
    if wipe_dir && !install.directory.is_empty() {
        let p = Path::new(&install.directory);
        if p.exists() {
            if let Err(e) = fs::remove_dir_all(p) {
                let err = e.to_string();
                app.show_dialog(
                    "warning",
                    crate::config::APP_NAME,
                    "dialogs.install_remove_dir_failed",
                    None,
                    Some(&[("error", &err)]),
                );
            }
        }
    }
    let ok = app
        .block_on(app.db.delete_installation_by_id(install_id))
        .unwrap_or(false);
    if ok {
        crate::ui::remove_custom_assets(&app.data_dir, install_id);
        app.emit(UiEvent::InstallsChanged);
    }
    ok
}

fn relocate_install_dir(
    app: &Arc<AppCore>,
    install_id: &str,
    col: &'static str,
    old_path: String,
    new_path: String,
    move_files: bool,
) {
    let iid = install_id.to_string();
    let app_clone = Arc::clone(app);

    if !move_files || old_path == new_path || !Path::new(&old_path).exists() {
        let _ = fs::create_dir_all(&new_path);
        app.block_on(app.db.update_install_string(&iid, col, &new_path));
        app.emit(UiEvent::MoveComplete(iid));
        app.emit(UiEvent::InstallsChanged);
        return;
    }

    std::thread::spawn(move || {
        let src = Path::new(&old_path);
        let dst = Path::new(&new_path);
        if let Some(parent) = dst.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let dest_empty = if dst.exists() {
            fs::read_dir(dst)
                .map(|mut d| d.next().is_none())
                .unwrap_or(false)
        } else {
            true
        };
        let renamed = if dest_empty {
            if dst.exists() {
                let _ = fs::remove_dir(dst);
            }
            fs::rename(src, dst).is_ok()
        } else {
            false
        };

        if !renamed {
            let _ = fs::create_dir_all(dst);
            let _ = crate::backend::utils::copy_dir_all(&app_clone, src, dst, &iid);
            let _ = fs::remove_dir_all(src);
        }

        app_clone.block_on(app_clone.db.update_install_string(&iid, col, &new_path));
        app_clone.emit(UiEvent::MoveComplete(iid));
        app_clone.emit(UiEvent::InstallsChanged);
    });
}

pub fn update_install_path(app: &Arc<AppCore>, install_id: &str, new_path: String, move_files: bool) {
    let Some(install) = app.get_install(install_id) else {
        return;
    };
    relocate_install_dir(
        app,
        install_id,
        "directory",
        install.directory,
        new_path,
        move_files,
    );
}

pub fn update_prefix_path(app: &Arc<AppCore>, install_id: &str, new_path: String, move_files: bool) {
    let Some(install) = app.get_install(install_id) else {
        return;
    };
    relocate_install_dir(
        app,
        install_id,
        "runner_prefix_path",
        install.runner_prefix,
        new_path,
        move_files,
    );
}

pub fn get_download_sizes(
    app: &AppCore,
    manifest_id: &str,
    version: &str,
    lang: &str,
    region: &str,
    path: &str,
) -> Option<DownloadSizesRsp> {
    let gm = app.get_game_manifest_by_id(manifest_id)?;
    let ver = gm
        .game_versions
        .iter()
        .find(|v| v.metadata.version == version)
        .or_else(|| gm.game_versions.first())?;

    let mut total_bytes = 0u64;
    for f in pick_full_game_files(&gm, ver, region) {
        total_bytes = total_bytes.saturating_add(f.decompressed_size.parse::<u64>().unwrap_or(0));
    }
    for a in pick_full_audio_files(ver, lang) {
        total_bytes = total_bytes.saturating_add(a.decompressed_size.parse::<u64>().unwrap_or(0));
    }

    let check_path = find_existing_ancestor(Path::new(path));
    let (free_raw, total_raw) = get_disk_space(&check_path);
    let free_raw = if free_raw == 0 {
        available(&check_path).unwrap_or(0)
    } else {
        free_raw
    };

    Some(DownloadSizesRsp {
        game_decompressed_size: prettify_bytes(total_bytes),
        free_disk_space: prettify_bytes(free_raw),
        total_disk_space: prettify_bytes(total_raw),
        game_decompressed_size_raw: total_bytes,
        free_disk_space_raw: free_raw,
        total_disk_space_raw: total_raw,
    })
}

fn find_existing_ancestor(p: &Path) -> std::path::PathBuf {
    let mut cur = p.to_path_buf();
    while !cur.exists() {
        let Some(parent) = cur.parent() else {
            return std::path::PathBuf::from("/");
        };
        cur = parent.to_path_buf();
    }
    cur
}

pub fn get_resume_states(dir: &str) -> ResumeStatesRsp {
    let p = Path::new(dir);
    let downloading = p.join("downloading").exists();
    let preloading = p.join("patching/.preloaded").exists();
    let updating = p.join("patching").exists() && !preloading;
    let repairing = p.join("repairing").exists();
    ResumeStatesRsp {
        downloading,
        updating,
        preloading,
        repairing,
    }
}

pub fn validate_path_exists(path: &str) -> bool {
    !path.is_empty() && Path::new(path).exists()
}

pub fn compute_global_download_size_settings(gs: &GlobalSettings) -> u64 {
    gs.download_speed_limit.max(0) as u64
}
