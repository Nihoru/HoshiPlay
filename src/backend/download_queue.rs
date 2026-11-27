use crate::app::{AppCore, UiEvent};
use crate::models::{GameManifest, LauncherInstall};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::{Arc, Condvar, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QueueJobKind {
    GameDownload,
    GameUpdate,
    GamePreload,
    GameRepair,
    RunnerDownload,
    SteamrtDownload,
    Steamrt4Download,
    XxmiDownload,
    ExtrasDownload,
}

impl QueueJobKind {
    pub fn label_key(&self) -> &'static str {
        match self {
            Self::GameDownload => "downloads.kind_game_download",
            Self::GameUpdate => "downloads.kind_game_update",
            Self::GamePreload => "downloads.kind_game_preload",
            Self::GameRepair => "downloads.kind_game_repair",
            Self::RunnerDownload => "downloads.kind_runner_download",
            Self::SteamrtDownload => "downloads.kind_steamrt_download",
            Self::Steamrt4Download => "downloads.kind_steamrt4_download",
            Self::XxmiDownload => "downloads.kind_xxmi_download",
            Self::ExtrasDownload => "downloads.kind_extras_download",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QueueJobStatus {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
    Paused,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadGamePayload {
    pub install: String,
    pub biz: String,
    pub lang: String,
    pub region: String,
    pub is_latest: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunnerDownloadPayload {
    pub runner_version: String,
    pub runner_url: String,
    pub runner_path: String,
    pub runner_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SteamrtDownloadPayload {
    pub steamrt_path: String,
    pub version: String,
    pub is_update: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtrasDownloadPayload {
    pub path: String,
    pub package_id: String,
    pub package_type: String,
    pub update_mode: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum QueueJobPayload {
    Game(DownloadGamePayload),
    Runner(RunnerDownloadPayload),
    Steamrt(SteamrtDownloadPayload),
    Steamrt4(SteamrtDownloadPayload),
    Extras(ExtrasDownloadPayload),
}

impl QueueJobPayload {
    pub fn install_id(&self) -> String {
        match self {
            Self::Game(p) => p.install.clone(),
            Self::Runner(p) => p.runner_version.clone(),
            Self::Steamrt(_) => "steamrt3".to_string(),
            Self::Steamrt4(_) => "steamrt4".to_string(),
            Self::Extras(p) => p.package_id.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueueJob {
    pub id: String,
    pub kind: QueueJobKind,
    pub payload: QueueJobPayload,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueueJobView {
    pub id: String,
    pub kind: QueueJobKind,
    pub install_id: String,
    pub name: String,
    pub status: QueueJobStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueueStatePayload {
    pub max_concurrent: usize,
    pub paused: bool,
    pub auto_paused: bool,
    pub running: Vec<QueueJobView>,
    pub queued: Vec<QueueJobView>,
    pub completed: Vec<QueueJobView>,
    pub paused_jobs: Vec<QueueJobView>,
    pub pausing_installs: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueJobOutcome {
    Completed,
    Failed,
    Cancelled,
}

#[derive(Clone)]
struct JobEntry {
    job: QueueJob,
    name: String,
    status: QueueJobStatus,
}

impl JobEntry {
    fn to_view(&self) -> QueueJobView {
        QueueJobView {
            id: self.job.id.clone(),
            kind: self.job.kind,
            install_id: self.job.payload.install_id(),
            name: self.name.clone(),
            status: self.status,
        }
    }
}

struct QueueInner {
    max_concurrent: usize,
    paused: bool,
    auto_paused: bool,
    running: Vec<JobEntry>,
    queued: Vec<JobEntry>,
    completed: Vec<JobEntry>,
    paused_jobs: Vec<JobEntry>,
    pausing_installs: HashSet<String>,
    dropped_job_ids: HashSet<String>,
}

impl QueueInner {
    fn snapshot(&self) -> QueueStatePayload {
        QueueStatePayload {
            max_concurrent: self.max_concurrent,
            paused: self.paused,
            auto_paused: self.auto_paused,
            running: self.running.iter().map(JobEntry::to_view).collect(),
            queued: self.queued.iter().map(JobEntry::to_view).collect(),
            completed: self.completed.iter().map(JobEntry::to_view).collect(),
            paused_jobs: self.paused_jobs.iter().map(JobEntry::to_view).collect(),
            pausing_installs: self.pausing_installs.iter().cloned().collect(),
        }
    }
}

#[derive(Clone)]
pub struct DownloadQueueHandle {
    app: Arc<AppCore>,
    inner: Arc<Mutex<QueueInner>>,
    cv: Arc<Condvar>,
}

fn resolve_job_name(app: &AppCore, payload: &QueueJobPayload) -> String {
    match payload {
        QueueJobPayload::Game(g) => {
            if let Some(inst) = app.get_install(&g.install) {
                return inst.name;
            }
            if let Some(gm) = app.get_game_manifest(&format!("{}.json", g.biz)) {
                return gm.display_name;
            }
            g.biz.clone()
        }
        QueueJobPayload::Runner(r) => r.runner_version.clone(),
        QueueJobPayload::Steamrt(s) => format!("Steam Linux Runtime 3 ({})", s.version),
        QueueJobPayload::Steamrt4(s) => format!("Steam Linux Runtime 4 ({})", s.version),
        QueueJobPayload::Extras(e) => e.package_id.clone(),
    }
}

impl DownloadQueueHandle {
    fn emit_snapshot(&self, snap: QueueStatePayload) {
        self.app.emit(UiEvent::QueueStateChanged(snap));
    }

    pub fn enqueue(&self, kind: QueueJobKind, payload: QueueJobPayload) -> String {
        let id = uuid::Uuid::now_v7().to_string();
        let name = resolve_job_name(&self.app, &payload);
        let install_id = payload.install_id();

        let job = QueueJob {
            id: id.clone(),
            kind,
            payload,
        };
        let snap = {
            let mut inner = self.inner.lock().unwrap();
            // Replace any previously paused job for the same install id so there are no stale entries
            inner
                .paused_jobs
                .retain(|e| e.job.payload.install_id() != install_id);
            inner.queued.push(JobEntry {
                job,
                name,
                status: QueueJobStatus::Queued,
            });
            inner.snapshot()
        };
        self.cv.notify_all();
        self.emit_snapshot(snap);
        id
    }

    pub fn move_up<S: AsRef<str>>(&self, job_id: S) -> bool {
        let job_id = job_id.as_ref();
        let snap_opt = {
            let mut inner = self.inner.lock().unwrap();
            if let Some(idx) = inner.queued.iter().position(|j| j.job.id == job_id) {
                if idx > 0 {
                    inner.queued.swap(idx, idx - 1);
                    Some(inner.snapshot())
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(snap) = snap_opt {
            self.emit_snapshot(snap);
            true
        } else {
            false
        }
    }

    pub fn move_down<S: AsRef<str>>(&self, job_id: S) -> bool {
        let job_id = job_id.as_ref();
        let snap_opt = {
            let mut inner = self.inner.lock().unwrap();
            if let Some(idx) = inner.queued.iter().position(|j| j.job.id == job_id) {
                if idx + 1 < inner.queued.len() {
                    inner.queued.swap(idx, idx + 1);
                    Some(inner.snapshot())
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(snap) = snap_opt {
            self.emit_snapshot(snap);
            true
        } else {
            false
        }
    }

    pub fn reorder<S: AsRef<str>>(&self, job_id: S, new_position: usize) -> bool {
        let job_id = job_id.as_ref();
        let snap_opt = {
            let mut inner = self.inner.lock().unwrap();
            if let Some(idx) = inner.queued.iter().position(|j| j.job.id == job_id) {
                let entry = inner.queued.remove(idx);
                let target = new_position.min(inner.queued.len());
                inner.queued.insert(target, entry);
                Some(inner.snapshot())
            } else {
                None
            }
        };
        if let Some(snap) = snap_opt {
            self.emit_snapshot(snap);
            true
        } else {
            false
        }
    }

    pub fn remove<S: AsRef<str>>(&self, job_id: S) -> bool {
        let job_id = job_id.as_ref();
        let (snap_opt, removed_install) = {
            let mut inner = self.inner.lock().unwrap();
            let mut rem_inst: Option<String> = None;

            if let Some(idx) = inner.queued.iter().position(|j| j.job.id == job_id) {
                let entry = inner.queued.remove(idx);
                rem_inst = Some(entry.job.payload.install_id());
            } else if let Some(idx) = inner.paused_jobs.iter().position(|j| j.job.id == job_id) {
                let entry = inner.paused_jobs.remove(idx);
                rem_inst = Some(entry.job.payload.install_id());
            } else if let Some(idx) = inner.completed.iter().position(|j| j.job.id == job_id) {
                inner.completed.remove(idx);
                return {
                    let snap = inner.snapshot();
                    drop(inner);
                    self.emit_snapshot(snap);
                    true
                };
            } else if let Some(entry) = inner.running.iter().find(|j| j.job.id == job_id) {
                let inst_id = entry.job.payload.install_id();
                inner.dropped_job_ids.insert(job_id.to_string());
                inner.pausing_installs.remove(&inst_id);
                rem_inst = Some(inst_id.clone());
                if let Ok(tokens) = self.app.downloads.tokens.lock() {
                    if let Some(tok) = tokens.get(&inst_id) {
                        tok.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                }
            }

            if rem_inst.is_some() {
                (Some(inner.snapshot()), rem_inst)
            } else {
                (None, None)
            }
        };

        if let Some(snap) = snap_opt {
            self.emit_snapshot(snap);
        }
        if let Some(inst) = removed_install {
            self.app.emit(UiEvent::DownloadRemoved(inst));
            true
        } else {
            false
        }
    }

    pub fn remove_by_install_id<S: AsRef<str>>(&self, install_id: S) -> bool {
        let install_id = install_id.as_ref();
        let snap_opt = {
            let mut inner = self.inner.lock().unwrap();
            let before = inner.queued.len() + inner.paused_jobs.len() + inner.completed.len();
            inner
                .queued
                .retain(|e| e.job.payload.install_id() != install_id);
            inner
                .paused_jobs
                .retain(|e| e.job.payload.install_id() != install_id);
            inner
                .completed
                .retain(|e| e.job.payload.install_id() != install_id);
            let running_ids: Vec<String> = inner
                .running
                .iter()
                .filter(|e| e.job.payload.install_id() == install_id)
                .map(|e| e.job.id.clone())
                .collect();
            let has_running = !running_ids.is_empty();
            for id in running_ids {
                inner.dropped_job_ids.insert(id);
            }
            if has_running {
                if let Ok(tokens) = self.app.downloads.tokens.lock() {
                    if let Some(tok) = tokens.get(install_id) {
                        tok.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                }
            }
            inner.pausing_installs.remove(install_id);
            let after = inner.queued.len() + inner.paused_jobs.len() + inner.completed.len();
            if before != after || has_running {
                Some(inner.snapshot())
            } else {
                None
            }
        };
        if let Some(snap) = snap_opt {
            self.emit_snapshot(snap);
            self.app
                .emit(UiEvent::DownloadRemoved(install_id.to_string()));
            true
        } else {
            false
        }
    }

    pub fn set_paused(&self, paused: bool) {
        let snap = {
            let mut inner = self.inner.lock().unwrap();
            inner.paused = paused;
            if !paused {
                inner.auto_paused = false;
            }
            inner.snapshot()
        };
        self.cv.notify_all();
        self.emit_snapshot(snap);
    }

    pub fn activate_job<S: AsRef<str>>(&self, job_id: S) -> Option<String> {
        let job_id = job_id.as_ref();
        let res = {
            let mut inner = self.inner.lock().unwrap();
            if let Some(idx) = inner.queued.iter().position(|j| j.job.id == job_id) {
                let entry = inner.queued.remove(idx);
                let out = entry.job.id.clone();
                inner.queued.insert(0, entry);
                inner.paused = false;
                inner.auto_paused = false;
                Some((out, inner.snapshot()))
            } else if let Some(idx) = inner.paused_jobs.iter().position(|j| j.job.id == job_id) {
                let mut entry = inner.paused_jobs.remove(idx);
                entry.status = QueueJobStatus::Queued;
                let out = entry.job.id.clone();
                inner.queued.insert(0, entry);
                inner.paused = false;
                inner.auto_paused = false;
                Some((out, inner.snapshot()))
            } else {
                None
            }
        };
        if let Some((out, snap)) = res {
            self.cv.notify_all();
            self.emit_snapshot(snap);
            Some(out)
        } else {
            None
        }
    }

    pub fn get_state(&self) -> Option<QueueStatePayload> {
        self.inner.lock().ok().map(|i| i.snapshot())
    }

    pub fn resume_job<S: AsRef<str>>(&self, install_id: S) -> bool {
        let install_id = install_id.as_ref();
        let snap_opt = {
            let mut inner = self.inner.lock().unwrap();
            if let Some(idx) = inner
                .paused_jobs
                .iter()
                .position(|e| e.job.payload.install_id() == install_id)
            {
                let mut entry = inner.paused_jobs.remove(idx);
                entry.status = QueueJobStatus::Queued;
                inner.queued.insert(0, entry);
                inner.paused = false;
                inner.auto_paused = false;
                Some(inner.snapshot())
            } else {
                None
            }
        };
        if let Some(snap) = snap_opt {
            self.cv.notify_all();
            self.emit_snapshot(snap);
            true
        } else {
            false
        }
    }

    pub fn set_pausing<S: AsRef<str>>(&self, install_id: S, pausing: bool) {
        let install_id = install_id.as_ref();
        let snap = {
            let mut inner = self.inner.lock().unwrap();
            if pausing {
                inner.pausing_installs.insert(install_id.to_string());
            } else {
                inner.pausing_installs.remove(install_id);
            }
            inner.snapshot()
        };
        self.emit_snapshot(snap);
    }

    pub fn clear_completed(&self) {
        let snap = {
            let mut inner = self.inner.lock().unwrap();
            inner.completed.clear();
            inner.snapshot()
        };
        self.emit_snapshot(snap);
    }

    pub fn auto_pause(&self) {
        let snap_opt = {
            let mut inner = self.inner.lock().unwrap();
            if !inner.auto_paused {
                inner.auto_paused = true;
                inner.paused = true;
                Some(inner.snapshot())
            } else {
                None
            }
        };
        if let Some(snap) = snap_opt {
            self.emit_snapshot(snap);
        }
    }

    pub fn auto_resume(&self) -> bool {
        let snap_opt = {
            let mut inner = self.inner.lock().unwrap();
            if inner.auto_paused {
                inner.auto_paused = false;
                inner.paused = false;
                Some(inner.snapshot())
            } else {
                None
            }
        };
        if let Some(snap) = snap_opt {
            self.cv.notify_all();
            self.emit_snapshot(snap);
            true
        } else {
            false
        }
    }

    pub fn is_auto_paused(&self) -> bool {
        self.inner
            .lock()
            .map(|i| i.auto_paused)
            .unwrap_or(false)
    }

    pub fn has_job_for_id<S: AsRef<str>>(&self, install_id: S) -> bool {
        let id = install_id.as_ref();
        let Ok(inner) = self.inner.lock() else {
            return false;
        };
        inner.running.iter().any(|j| j.job.payload.install_id() == id)
            || inner.queued.iter().any(|j| j.job.payload.install_id() == id)
            || inner
                .paused_jobs
                .iter()
                .any(|j| j.job.payload.install_id() == id)
    }
}

pub fn start_download_queue_worker(
    app: Arc<AppCore>,
    initial_max_concurrent: usize,
    run_job: fn(Arc<AppCore>, QueueJob) -> QueueJobOutcome,
) -> DownloadQueueHandle {
    let inner = Arc::new(Mutex::new(QueueInner {
        max_concurrent: initial_max_concurrent.max(1),
        paused: false,
        auto_paused: false,
        running: Vec::new(),
        queued: Vec::new(),
        completed: Vec::new(),
        paused_jobs: Vec::new(),
        pausing_installs: HashSet::new(),
        dropped_job_ids: HashSet::new(),
    }));
    let cv = Arc::new(Condvar::new());

    let handle = DownloadQueueHandle {
        app: Arc::clone(&app),
        inner: Arc::clone(&inner),
        cv: Arc::clone(&cv),
    };

    let worker_handle = handle.clone();
    std::thread::Builder::new()
        .name("ttl-download-queue".to_string())
        .spawn(move || loop {
            let (next_entry, snap) = {
                let mut guard = worker_handle.inner.lock().unwrap();
                loop {
                    if !guard.paused
                        && guard.running.len() < guard.max_concurrent
                        && !guard.queued.is_empty()
                    {
                        let mut entry = guard.queued.remove(0);
                        entry.status = QueueJobStatus::Running;
                        guard.running.push(entry.clone());
                        let s = guard.snapshot();
                        break (entry, s);
                    }
                    guard = worker_handle.cv.wait(guard).unwrap();
                }
            };
            worker_handle.emit_snapshot(snap);

            let app_for_job = Arc::clone(&worker_handle.app);
            let h_for_done = worker_handle.clone();
            std::thread::spawn(move || {
                let job_id = next_entry.job.id.clone();
                let install_id = next_entry.job.payload.install_id();
                let name = next_entry.name.clone();
                let outcome = run_job(Arc::clone(&app_for_job), next_entry.job.clone());

                let (snap, paused_ev) = {
                    let mut guard = h_for_done.inner.lock().unwrap();
                    guard.running.retain(|e| e.job.id != job_id);

                    let dropped = guard.dropped_job_ids.remove(&job_id);
                    let was_pausing = guard.pausing_installs.remove(&install_id);
                    let mut p_ev = None;

                    if !dropped {
                        if outcome == QueueJobOutcome::Cancelled && was_pausing {
                            let mut paused_entry = next_entry;
                            paused_entry.status = QueueJobStatus::Paused;
                            guard.paused_jobs.push(paused_entry);
                            p_ev = Some(UiEvent::DownloadPaused {
                                job_id: job_id.clone(),
                                name,
                            });
                        } else {
                            let mut finished = next_entry;
                            finished.status = match outcome {
                                QueueJobOutcome::Completed => QueueJobStatus::Completed,
                                QueueJobOutcome::Failed => QueueJobStatus::Failed,
                                QueueJobOutcome::Cancelled => QueueJobStatus::Cancelled,
                            };
                            guard.completed.insert(0, finished);
                            if guard.completed.len() > 25 {
                                guard.completed.truncate(25);
                            }
                        }
                    }
                    (guard.snapshot(), p_ev)
                };
                h_for_done.cv.notify_all();
                if let Some(ev) = paused_ev {
                    app_for_job.emit(ev);
                }
                h_for_done.emit_snapshot(snap);
            });
        })
        .expect("Failed to spawn download queue worker thread");

    handle
}

pub fn pick_audio_lang_fallback(gm: &GameManifest, inst: &LauncherInstall) -> String {
    if !inst.audio_langs.is_empty() {
        return inst.audio_langs.clone();
    }
    gm.game_versions
        .iter()
        .find(|v| v.metadata.version == inst.version)
        .and_then(|v| v.audio.full.first().map(|a| a.language.clone()))
        .unwrap_or_else(|| "en-us".to_string())
}
