use crate::backend::download_queue::{DownloadQueueHandle, QueueStatePayload};
use crate::config;
use crate::db::Database;
use crate::i18n;
use crate::image_cache::ImageCache;
use crate::models::{GameCatalogEntry, GameManifest, GlobalSettings, LauncherInstall, NetworkStatus, RunnerManifest};
use crate::repo::{ManifestLoaders, load_manifests, setup_compatibility_repository, setup_official_repository};
use crate::tray::LauncherTray;
use gtk4::glib;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

#[derive(Debug, Clone)]
pub struct DownloadProgressInfo {
    pub job_id: String,
    pub name: String,
    pub progress: u64,
    pub total: u64,
    pub speed: u64,
    pub disk: u64,
    pub install_progress: u64,
    pub install_total: u64,
    pub phase: u8, // 0=idle, 1=verifying, 2=downloading, 3=installing, 4=validating, 5=moving
    pub is_update: bool,
    pub is_repair: bool,
    pub is_preload: bool,
}

#[derive(Debug, Clone)]
pub enum UiEvent {
    InstallsChanged,
    RepositoriesChanged,
    RunnersChanged,
    SteamrtChanged,
    SettingsChanged,
    QueueStateChanged(QueueStatePayload),
    DownloadProgress(DownloadProgressInfo),
    DownloadComplete {
        kind: String,
        name: String,
    },
    DownloadPaused {
        job_id: String,
        name: String,
    },
    DownloadRemoved(String),
    MoveProgress {
        install_id: String,
        file: String,
        current: u64,
        total: u64,
    },
    MoveComplete(String),
    LaunchLogLine {
        install_id: String,
        line: String,
    },
    LaunchLogCleared(String),
    /// Lightweight playtime tick: only the playtime label needs to change.
    /// Emitting `InstallsChanged` here used to rebuild the whole UI (and re-decode
    /// every cover image) every 10 seconds while a game was running.
    PlaytimeUpdated {
        install_id: String,
        total_playtime: i64,
    },
    GameClosed(String),
    ConnectionStatus(String),
    UpdateAvailable(bool),
    ShowDialog {
        dialog_type: String,
        title: String,
        message_key: String,
        vars: HashMap<String, String>,
        callback_id: Option<String>,
    },
    Toast(String),
    TrayToggleWindow,
    TrayShowWindow,
    TrayQuit,
    WindowMinimize,
    WindowExit,
}

type UiListener = Box<dyn Fn(&UiEvent)>;

thread_local! {
    static UI_LISTENERS: RefCell<Vec<UiListener>> = RefCell::new(Vec::new());
}

static PENDING_EVENTS: Mutex<VecDeque<UiEvent>> = Mutex::new(VecDeque::new());
static DRAIN_SCHEDULED: AtomicBool = AtomicBool::new(false);

pub fn register_ui_listener<F: Fn(&UiEvent) + 'static>(cb: F) {
    UI_LISTENERS.with(|list| {
        list.borrow_mut().push(Box::new(cb));
    });
}

fn drain_ui_events() {
    // Bound how much work a single idle iteration does so a flood of events
    // cannot starve the GTK main loop. Remaining events are picked up by the
    // next idle iteration.
    const MAX_PER_DRAIN: usize = 512;
    DRAIN_SCHEDULED.store(false, Ordering::SeqCst);
    for _ in 0..MAX_PER_DRAIN {
        let next = PENDING_EVENTS.lock().ok().and_then(|mut q| q.pop_front());
        let Some(ev) = next else { return };
        UI_LISTENERS.with(|list| {
            for listener in list.borrow().iter() {
                listener(&ev);
            }
        });
    }
    let more = PENDING_EVENTS.lock().map(|q| !q.is_empty()).unwrap_or(false);
    if more && !DRAIN_SCHEDULED.swap(true, Ordering::SeqCst) {
        glib::idle_add(|| {
            drain_ui_events();
            glib::ControlFlow::Break
        });
    }
}

pub struct DownloadState {
    pub tokens: Mutex<HashMap<String, Arc<AtomicBool>>>,
    pub queue: Mutex<Option<DownloadQueueHandle>>,
    pub verified_files: Mutex<HashMap<String, Arc<Mutex<HashSet<String>>>>>,
}

impl Default for DownloadState {
    fn default() -> Self {
        Self {
            tokens: Mutex::new(HashMap::new()),
            queue: Mutex::new(None),
            verified_files: Mutex::new(HashMap::new()),
        }
    }
}

pub struct AppCore {
    pub data_dir: PathBuf,
    pub res_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub rt: tokio::runtime::Runtime,
    pub db: Database,
    pub loaders: ManifestLoaders,
    pub images: Arc<ImageCache>,
    pub downloads: DownloadState,
    pub update_available: AtomicBool,
    pub network_status: RwLock<NetworkStatus>,
    pub tray_handle: Mutex<Option<ksni::Handle<LauncherTray>>>,
    pub window_visible: Arc<AtomicBool>,
    pub launch_logs: Mutex<HashMap<String, VecDeque<String>>>,
}

impl AppCore {
    pub fn init(data_dir: PathBuf) -> Result<Arc<Self>, String> {
        let _ = fs::create_dir_all(&data_dir);
        let res_dir = config::ensure_runtime_resources(&data_dir);
        let cache_dir = config::cache_dir();
        let _ = fs::create_dir_all(&cache_dir);

        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("Failed to create Tokio runtime: {e}"))?;

        let db = rt
            .block_on(Database::connect_and_migrate(&data_dir))
            .map_err(|e| format!("Failed to open database: {e}"))?;

        let core = Arc::new(Self {
            data_dir,
            res_dir,
            cache_dir: cache_dir.clone(),
            rt,
            db,
            loaders: ManifestLoaders::default(),
            images: ImageCache::new(cache_dir),
            downloads: DownloadState::default(),
            update_available: AtomicBool::new(false),
            network_status: RwLock::new(NetworkStatus {
                status: "online".to_string(),
                latency_ms: None,
                message: String::new(),
            }),
            tray_handle: Mutex::new(None),
            window_visible: Arc::new(AtomicBool::new(true)),
            launch_logs: Mutex::new(HashMap::new()),
        });

        // Setup/fix empty default paths without overwriting existing values
        core.setup_or_fix_default_paths();

        // Sync speed limit and language from DB immediately
        if let Some(gs) = core.get_settings() {
            fischl::utils::downloader::set_global_download_speed_limit_kb(
                gs.download_speed_limit.max(0) as u64,
            );
            i18n::set_language(&gs.app_lang);
        }

        // Load already cloned manifests synchronously from disk so UI is populated immediately!
        core.block_on(load_manifests(&core.db, &core.loaders, &core.data_dir));

        Ok(core)
    }

    pub fn block_on<F: std::future::Future>(&self, f: F) -> F::Output {
        if tokio::runtime::Handle::try_current().is_ok() {
            tokio::task::block_in_place(|| self.rt.block_on(f))
        } else {
            self.rt.block_on(f)
        }
    }

    pub fn append_launch_log(&self, install_id: &str, line: impl Into<String>) {
        let raw = line.into();
        let trimmed = raw.trim_end_matches(&['\r', '\n'][..]).to_string();
        if trimmed.is_empty() {
            return;
        }
        if let Ok(mut map) = self.launch_logs.lock() {
            let buf = map
                .entry(install_id.to_string())
                .or_insert_with(|| VecDeque::with_capacity(420));
            if buf.len() >= 400 {
                buf.pop_front();
            }
            buf.push_back(trimmed.clone());
        }
        self.emit(UiEvent::LaunchLogLine {
            install_id: install_id.to_string(),
            line: trimmed,
        });
    }

    pub fn clear_launch_log(&self, install_id: &str) {
        if let Ok(mut map) = self.launch_logs.lock() {
            map.remove(install_id);
        }
        self.emit(UiEvent::LaunchLogCleared(install_id.to_string()));
    }

    pub fn get_launch_log(&self, install_id: &str) -> Vec<String> {
        self.launch_logs
            .lock()
            .ok()
            .and_then(|map| map.get(install_id).map(|dq| dq.iter().cloned().collect()))
            .unwrap_or_default()
    }

    pub fn emit(&self, ev: UiEvent) {
        /// Consecutive log lines for the same install are merged into one queued
        /// event. A game can emit tens of thousands of lines per second; without
        /// this the queue grows without bound between main-loop drains.
        const MAX_COALESCED_LOG: usize = 32 * 1024;
        if let Ok(mut q) = PENDING_EVENTS.lock() {
            match ev {
                UiEvent::LaunchLogLine { install_id, line } => {
                    let merged = match q.back_mut() {
                        Some(UiEvent::LaunchLogLine {
                            install_id: last_id,
                            line: last_line,
                        }) if *last_id == install_id && last_line.len() < MAX_COALESCED_LOG => {
                            last_line.push('\n');
                            last_line.push_str(&line);
                            true
                        }
                        _ => false,
                    };
                    if !merged {
                        q.push_back(UiEvent::LaunchLogLine { install_id, line });
                    }
                }
                other => q.push_back(other),
            }
        }
        if !DRAIN_SCHEDULED.swap(true, Ordering::SeqCst) {
            glib::idle_add(|| {
                drain_ui_events();
                glib::ControlFlow::Break
            });
        }
    }

    pub fn show_dialog(
        &self,
        dialog_type: &str,
        title: &str,
        message_key: &str,
        callback_id: Option<&str>,
        vars: Option<&[(&str, &str)]>,
    ) {
        let mut map = HashMap::new();
        if let Some(vs) = vars {
            for (k, v) in vs {
                map.insert((*k).to_string(), (*v).to_string());
            }
        }
        self.emit(UiEvent::ShowDialog {
            dialog_type: dialog_type.to_string(),
            title: title.to_string(),
            message_key: message_key.to_string(),
            vars: map,
            callback_id: callback_id.map(|s| s.to_string()),
        });
    }

    pub fn get_settings(&self) -> Option<GlobalSettings> {
        self.block_on(self.db.get_settings())
    }

    pub fn get_installs(&self) -> Vec<LauncherInstall> {
        self.block_on(self.db.get_installs())
    }

    pub fn get_install(&self, id: &str) -> Option<LauncherInstall> {
        self.block_on(self.db.get_install_info_by_id(id))
    }

    pub fn get_game_manifest(&self, filename: &str) -> Option<GameManifest> {
        self.loaders.game.read().ok()?.get(filename).cloned()
    }

    pub fn get_game_manifest_by_id(&self, manifest_id: &str) -> Option<GameManifest> {
        let m = self.block_on(self.db.get_manifest_info_by_id(manifest_id))?;
        if m.enabled {
            self.get_game_manifest(&m.filename)
        } else {
            None
        }
    }

    pub fn get_game_catalog(&self) -> Vec<GameCatalogEntry> {
        let db_manifests = self.block_on(async {
            let mut all = Vec::new();
            for repo in self.db.get_repositories().await {
                if repo.id != crate::models::CUSTOM_REPO_ID {
                    all.extend(self.db.get_manifests_by_repository_id(&repo.id).await);
                }
            }
            all
        });
        let games = self
            .loaders
            .game
            .read()
            .map(|g| g.values_ordered())
            .unwrap_or_default();
        let mut out = Vec::new();
        for gm in games {
            let matching = db_manifests.iter().find(|m| {
                m.filename.to_lowercase().trim_end_matches(".json") == gm.biz.to_lowercase()
            });
            if let Some(dbm) = matching {
                out.push(GameCatalogEntry {
                    manifest_id: dbm.id.clone(),
                    repository_id: dbm.repository_id.clone(),
                    enabled: dbm.enabled,
                    filename: dbm.filename.clone(),
                    manifest: gm,
                });
            }
        }
        out
    }

    pub fn get_compatibility_manifests(&self, biz: Option<&str>) -> Vec<RunnerManifest> {
        let override_version: Option<String> = biz.and_then(|b| {
            let gm = self.get_game_manifest(&format!("{b}.json"))?;
            let ovr = &gm.extra.compat_overrides.override_runner.linux;
            if ovr.enabled && !ovr.runner_version.is_empty() {
                Some(ovr.runner_version.clone())
            } else {
                None
            }
        });

        let runners = self
            .loaders
            .runner
            .read()
            .map(|r| r.values_ordered())
            .unwrap_or_default();

        let mut out = Vec::new();
        for mut value in runners {
            #[cfg(target_arch = "aarch64")]
            {
                if !value.aarch64_supported {
                    continue;
                }
                value.versions.retain(|ver| {
                    ver.urls
                        .as_ref()
                        .map(|u| !u.aarch64.is_empty())
                        .unwrap_or(false)
                });
            }
            if let Some(ref ov) = override_version {
                value.versions.retain(|ver| {
                    crate::backend::utils::is_using_overriden_runner(&ver.version, ov)
                });
            }
            out.push(value);
        }
        out
    }

    pub fn get_compatibility(&self, filename: &str) -> Option<RunnerManifest> {
        self.loaders.runner.read().ok()?.get(filename).cloned()
    }

    pub fn setup_or_fix_default_paths(&self) {
        let defgpath = crate::backend::utils::default_game_root_path();
        let xxmipath = self.data_dir.join("extras").join("xxmi");
        let fpsunlockpath = self.data_dir.join("extras").join("fps_unlock");
        let comppath = self.data_dir.join("compatibility");
        let wine = comppath.join("runners");
        let dxvk = comppath.join("dxvk");
        let prefixes = comppath.join("prefixes");
        let mangohudcfg = dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("/tmp"))
            .join(".config/MangoHud/MangoHud.conf");

        let steamrtpath = wine.join("steamrt");
        let steamrt3 = steamrtpath.join("steamrt3");
        let steamrt4 = steamrtpath.join("steamrt4");
        let _ = fs::create_dir_all(&steamrt3);
        let _ = fs::create_dir_all(&steamrt4);

        if let Some(g) = self.get_settings() {
            self.block_on(async {
                if g.default_game_path.is_empty() {
                    let _ = fs::create_dir_all(&defgpath);
                    self.db
                        .update_settings_string("default_game_path", &defgpath.to_string_lossy())
                        .await;
                }
                if g.xxmi_path.is_empty() {
                    let _ = fs::create_dir_all(&xxmipath);
                    self.db
                        .update_settings_string("xxmi_path", &xxmipath.to_string_lossy())
                        .await;
                }
                if g.fps_unlock_path.is_empty() {
                    let _ = fs::create_dir_all(&fpsunlockpath);
                    self.db
                        .update_settings_string("fps_unlock_path", &fpsunlockpath.to_string_lossy())
                        .await;
                }
                if g.default_runner_path.is_empty() {
                    let _ = fs::create_dir_all(&wine);
                    self.db
                        .update_settings_string("default_runner_path", &wine.to_string_lossy())
                        .await;
                }
                if g.default_dxvk_path.is_empty() {
                    let _ = fs::create_dir_all(&dxvk);
                    self.db
                        .update_settings_string("default_dxvk_path", &dxvk.to_string_lossy())
                        .await;
                }
                if g.default_runner_prefix_path.is_empty() {
                    let _ = fs::create_dir_all(&prefixes);
                    self.db
                        .update_settings_string(
                            "default_runner_prefix_path",
                            &prefixes.to_string_lossy(),
                        )
                        .await;
                }
                if g.default_mangohud_config_path.is_empty() {
                    self.db
                        .update_settings_string(
                            "default_mangohud_config_path",
                            &mangohudcfg.to_string_lossy(),
                        )
                        .await;
                }
            });
        }
    }

    pub fn sync_install_backgrounds(&self) {
        let installs = self.get_installs();
        for i in installs {
            let Some(gm) = self.get_game_manifest_by_id(&i.manifest_id) else {
                continue;
            };
            let Some(cur) = gm
                .game_versions
                .iter()
                .find(|e| e.metadata.version == i.version)
            else {
                continue;
            };
            let bg = cur.assets.game_background.clone();
            if !i.ignore_updates && i.game_background != bg {
                self.block_on(self.db.update_install_after_update_by_id(
                    &i.id,
                    &i.name,
                    &i.game_icon,
                    &bg,
                    &i.version,
                ));
            }
        }
    }

    pub fn refresh_repositories_async(self: &Arc<Self>) {
        let app = Arc::clone(self);
        self.rt.spawn(async move {
            let manifests_dir = app.data_dir.join("manifests");
            let _ = fs::create_dir_all(&manifests_dir);

            if let Err(e) = setup_official_repository(&app.db, &manifests_dir).await {
                if e == "dialogs.repo_clone_failed" {
                    app.show_dialog("error", crate::config::APP_NAME, &e, None, None);
                } else {
                    app.show_dialog(
                        "warning",
                        crate::config::APP_NAME,
                        "dialogs.repo_fetch_game_manifest_failed",
                        None,
                        Some(&[("error", &e)]),
                    );
                }
            }
            if let Err(e) = setup_compatibility_repository(&app.db, &manifests_dir).await {
                if e == "dialogs.repo_clone_failed" {
                    app.show_dialog("error", crate::config::APP_NAME, &e, None, None);
                } else {
                    app.show_dialog(
                        "warning",
                        crate::config::APP_NAME,
                        "dialogs.repo_fetch_compat_failed",
                        None,
                        Some(&[("error", &e)]),
                    );
                }
            }
            // Also update third-party repos if configured
            if let Some(gs) = app.get_settings() {
                if gs.third_party_repo_updates != 0 {
                    for repo in app.db.get_repositories().await {
                        if repo.id != crate::models::CUSTOM_REPO_ID
                            && repo.github_id != "TwintailTeam/game-manifests"
                            && repo.github_id != "TwintailTeam/runner-manifests"
                        {
                            let rp = manifests_dir.join(&repo.github_id);
                            let _ = tokio::task::spawn_blocking(move || {
                                crate::repo::update_repository(&rp)
                            })
                            .await;
                        }
                    }
                }
            }
            load_manifests(&app.db, &app.loaders, &app.data_dir).await;
            app.sync_install_backgrounds();
            app.emit(UiEvent::RepositoriesChanged);
            app.emit(UiEvent::InstallsChanged);
            app.emit(UiEvent::RunnersChanged);
        });
    }

    pub fn check_app_update_async(self: &Arc<Self>) {
        let app = Arc::clone(self);
        self.rt.spawn(async move {
            let res = tokio::task::spawn_blocking(|| {
                let r = fischl::utils::get_github_release(config::APP_REPO.to_string())?;
                let raw_tag = r.tag_name.unwrap_or_default();
                let v = raw_tag
                    .trim_start_matches("ttl-v")
                    .trim_start_matches('v')
                    .to_string();
                if v.is_empty() {
                    return None;
                }
                Some(
                    crate::backend::utils::compare_version(config::APP_VERSION, &v)
                        == std::cmp::Ordering::Less,
                )
            })
            .await
            .ok()
            .flatten()
            .unwrap_or(false);
            if res {
                app.update_available.store(true, Ordering::Relaxed);
                app.emit(UiEvent::UpdateAvailable(true));
            }
        });
    }
}
