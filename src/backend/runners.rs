use crate::app::{AppCore, UiEvent};
use crate::backend::download_queue::{QueueJobKind, QueueJobPayload, RunnerDownloadPayload};
use crate::models::LauncherRunner;
use crate::repo::runner_from_runner_version;
use std::collections::HashSet;
use std::fs;
use std::path::Path;

pub fn list_installed_runners(app: &AppCore) -> Vec<LauncherRunner> {
    app.block_on(app.db.get_installed_runners())
        .into_iter()
        .filter(|r| !r.version.to_ascii_lowercase().contains("dxvk"))
        .collect()
}

pub fn is_steamrt_installed(app: &AppCore) -> bool {
    let Some(gs) = app.get_settings() else {
        return false;
    };
    let steamrt_path = Path::new(&gs.default_runner_path).join("steamrt");
    if !steamrt_path.exists() {
        return false;
    }
    fs::read_dir(&steamrt_path)
        .map(|mut entries| entries.next().is_some())
        .unwrap_or(false)
}

pub fn sync_installed_runners(app: &AppCore) {
    let Some(s) = app.get_settings() else {
        return;
    };
    let runners = Path::new(&s.default_runner_path);
    if !runners.exists() {
        return;
    }

    let all_runners = app.block_on(app.db.get_installed_runners());
    for r in all_runners {
        let dir_path = runners.join(&r.version);
        if !dir_path.exists() && r.version != "steamrt" {
            app.block_on(
                app.db
                    .update_installed_runner_is_installed_by_version(&r.version, false),
            );
        }
    }

    if let Ok(entries) = fs::read_dir(runners) {
        for d in entries.flatten() {
            let path = d.path();
            if path.is_dir() {
                if let Some(dir_name) = path.file_name().and_then(|n| n.to_str()) {
                    if dir_name == "steamrt" {
                        continue;
                    }
                    if let Ok(mut subdir) = fs::read_dir(&path) {
                        if subdir.next().is_some() {
                            let existing = app.block_on(
                                app.db.get_installed_runner_info_by_version(dir_name),
                            );
                            if existing.is_none() {
                                let _ = app.block_on(app.db.create_installed_runner(
                                    dir_name,
                                    true,
                                    &path.to_string_lossy(),
                                ));
                            } else {
                                app.block_on(
                                    app.db
                                        .update_installed_runner_is_installed_by_version(dir_name, true),
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    // Auto-redownload missing runners required by installed games
    let installs = app.get_installs();
    let mut queued_versions = HashSet::new();
    for inst in &installs {
        let rv = &inst.runner_version;
        if rv.is_empty() || rv == "none" || queued_versions.contains(rv) {
            continue;
        }
        let runner_info = app.block_on(app.db.get_installed_runner_info_by_version(rv));
        if runner_info.as_ref().map_or(false, |r| r.is_installed) {
            continue;
        }

        let Some(manifest_file) = runner_from_runner_version(&app.loaders, rv) else {
            continue;
        };
        let Some(compat) = app.get_compatibility(&manifest_file) else {
            continue;
        };
        let Some(runner_ver) = compat.versions.into_iter().find(|v| v.version == *rv) else {
            continue;
        };

        let (dl_url, dl_hash) = select_runner_url(&runner_ver);
        let runner_path = runners.join(rv);
        if !runner_path.exists() {
            let _ = fs::create_dir_all(&runner_path);
        }
        if runner_info.is_none() {
            let _ = app.block_on(app.db.create_installed_runner(
                rv,
                false,
                &runner_path.to_string_lossy(),
            ));
        }
        let q = app.downloads.queue.lock().unwrap().clone();
        if let Some(queue) = q {
            queue.enqueue(
                QueueJobKind::RunnerDownload,
                QueueJobPayload::Runner(RunnerDownloadPayload {
                    runner_version: rv.clone(),
                    runner_url: dl_url,
                    runner_path: runner_path.to_string_lossy().to_string(),
                    runner_hash: dl_hash,
                }),
            );
            queued_versions.insert(rv.clone());
        }
    }
    app.emit(UiEvent::RunnersChanged);
}

pub fn select_runner_url(runner_ver: &crate::models::RunnerVersion) -> (String, String) {
    let mut dl_url = runner_ver.url.clone();
    let mut dl_hash = runner_ver.hash.clone();
    if let Some(ref urls) = runner_ver.urls {
        #[cfg(target_arch = "x86_64")]
        {
            if !urls.x86_64.is_empty() {
                dl_url = urls.x86_64.clone();
                dl_hash = urls.x86_64_hash.clone();
            }
        }
        #[cfg(target_arch = "aarch64")]
        {
            if !urls.aarch64.is_empty() {
                dl_url = urls.aarch64.clone();
                dl_hash = urls.aarch64_hash.clone();
            }
        }
    }
    (dl_url, dl_hash)
}

pub fn add_installed_runner(app: &AppCore, runner_version: &str) -> bool {
    if runner_version.is_empty() {
        return false;
    }
    let Some(gs) = app.get_settings() else {
        return false;
    };
    let manifest_file = runner_from_runner_version(&app.loaders, runner_version).unwrap_or_default();
    let Some(rm) = app.get_compatibility(&manifest_file) else {
        return false;
    };
    let Some(runnerp) = rm.versions.into_iter().find(|v| v.version == runner_version) else {
        return false;
    };
    let runner_path = Path::new(&gs.default_runner_path).join(runner_version);
    if !runner_path.exists() && fs::create_dir_all(&runner_path).is_err() {
        return false;
    }
    let ir = app.block_on(app.db.get_installed_runner_info_by_version(runner_version));
    let is_empty = fs::read_dir(&runner_path)
        .map(|mut d| d.next().is_none())
        .unwrap_or(true);
    if is_empty {
        let q = app.downloads.queue.lock().unwrap().clone();
        if let Some(ref queue) = q {
            if queue.has_job_for_id(runner_version.to_string()) {
                app.show_dialog(
                    "warning",
                    crate::config::APP_NAME,
                    "dialogs.runner_already_queued",
                    None,
                    Some(&[("runner_version", runner_version)]),
                );
                return false;
            }
        }
        let (dl_url, dl_hash) = select_runner_url(&runnerp);
        if let Some(queue) = q {
            queue.enqueue(
                QueueJobKind::RunnerDownload,
                QueueJobPayload::Runner(RunnerDownloadPayload {
                    runner_version: runner_version.to_string(),
                    runner_url: dl_url,
                    runner_path: runner_path.to_string_lossy().to_string(),
                    runner_hash: dl_hash,
                }),
            );
        }
        if ir.is_some() {
            app.block_on(
                app.db
                    .update_installed_runner_is_installed_by_version(runner_version, false),
            );
        } else {
            let _ = app.block_on(app.db.create_installed_runner(
                runner_version,
                false,
                &runner_path.to_string_lossy(),
            ));
        }
        app.emit(UiEvent::RunnersChanged);
        true
    } else {
        app.show_dialog(
            "info",
            crate::config::APP_NAME,
            "dialogs.runner_already_installed",
            None,
            Some(&[("runner_version", runner_version)]),
        );
        false
    }
}

pub fn remove_installed_runner(app: &AppCore, runner_version: &str) -> bool {
    if runner_version.is_empty() {
        return false;
    }
    let Some(gs) = app.get_settings() else {
        return false;
    };
    let runner_path = Path::new(&gs.default_runner_path).join(runner_version);
    if !runner_path.exists() {
        app.show_dialog(
            "info",
            crate::config::APP_NAME,
            "dialogs.runner_not_installed",
            None,
            Some(&[("runner_version", runner_version)]),
        );
        return false;
    }
    let has_files = fs::read_dir(&runner_path)
        .map(|mut d| d.next().is_some())
        .unwrap_or(false);
    if !has_files {
        app.show_dialog(
            "info",
            crate::config::APP_NAME,
            "dialogs.runner_not_installed",
            None,
            Some(&[("runner_version", runner_version)]),
        );
        return false;
    }

    let _ = fs::remove_dir_all(&runner_path);
    app.block_on(
        app.db
            .update_installed_runner_is_installed_by_version(runner_version, false),
    );

    let installs = app.get_installs();
    for i in installs {
        if i.runner_version == runner_version {
            let avr = app.block_on(app.db.get_installed_runners());
            if let Some(first) = avr
                .iter()
                .find(|r| r.is_installed && !r.version.to_ascii_lowercase().contains("dxvk"))
            {
                app.block_on(async {
                    app.db
                        .update_install_string(&i.id, "runner_version", &first.version)
                        .await;
                    app.db
                        .update_install_string(&i.id, "runner_path", &first.runner_path)
                        .await;
                });
            }
        }
    }
    app.emit(UiEvent::RunnersChanged);
    app.emit(UiEvent::InstallsChanged);
    true
}
