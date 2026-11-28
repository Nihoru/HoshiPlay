use crate::db::Database;
use crate::models::{GameManifest, RepositoryManifest, RunnerManifest};
use git2::Repository;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::hash::Hash;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

#[derive(Debug, Clone)]
pub struct LinkedHashMap<K, V> {
    order: Vec<K>,
    map: HashMap<K, V>,
}

impl<K, V> Default for LinkedHashMap<K, V> {
    fn default() -> Self {
        Self {
            order: Vec::new(),
            map: HashMap::new(),
        }
    }
}

impl<K: Eq + Hash + Clone, V: Clone> LinkedHashMap<K, V> {
    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        if !self.map.contains_key(&key) {
            self.order.push(key.clone());
        }
        self.map.insert(key, value)
    }

    pub fn get<Q: ?Sized + Eq + Hash>(&self, key: &Q) -> Option<&V>
    where
        K: std::borrow::Borrow<Q>,
    {
        self.map.get(key)
    }

    pub fn contains_key<Q: ?Sized + Eq + Hash>(&self, key: &Q) -> bool
    where
        K: std::borrow::Borrow<Q>,
    {
        self.map.contains_key(key)
    }

    pub fn values_ordered(&self) -> Vec<V> {
        self.order
            .iter()
            .filter_map(|k| self.map.get(k).cloned())
            .collect()
    }

    pub fn entries_ordered(&self) -> Vec<(K, V)> {
        self.order
            .iter()
            .filter_map(|k| self.map.get(k).map(|v| (k.clone(), v.clone())))
            .collect()
    }
}

#[derive(Default)]
pub struct ManifestLoaders {
    pub game: RwLock<LinkedHashMap<String, GameManifest>>,
    pub runner: RwLock<LinkedHashMap<String, RunnerManifest>>,
}

#[derive(Deserialize, Serialize, Debug, Clone)]
#[serde(untagged)]
enum ManifestData {
    Game(GameManifest),
    Runner(RunnerManifest),
}

fn do_fetch<'a>(
    repo: &'a Repository,
    refs: &[&str],
    remote: &'a mut git2::Remote,
) -> Result<git2::AnnotatedCommit<'a>, git2::Error> {
    let cb = git2::RemoteCallbacks::new();
    let mut fo = git2::FetchOptions::new();
    fo.remote_callbacks(cb);
    fo.download_tags(git2::AutotagOption::All);
    remote.fetch(refs, Some(&mut fo), None)?;
    let fetch_head = repo.find_reference("FETCH_HEAD")?;
    repo.reference_to_annotated_commit(&fetch_head)
}

fn fast_forward(
    repo: &Repository,
    lb: &mut git2::Reference,
    rc: &git2::AnnotatedCommit,
) -> Result<(), git2::Error> {
    let name = match lb.name() {
        Ok(s) => s.to_string(),
        Err(_) => String::from_utf8_lossy(lb.name_bytes()).to_string(),
    };
    lb.set_target(rc.id(), "")?;
    repo.set_head(&name)?;
    repo.checkout_head(Some(git2::build::CheckoutBuilder::default().force()))?;
    Ok(())
}

fn normal_merge(
    repo: &Repository,
    local: &git2::AnnotatedCommit,
    remote: &git2::AnnotatedCommit,
) -> Result<(), git2::Error> {
    let local_tree = repo.find_commit(local.id())?.tree()?;
    let remote_tree = repo.find_commit(remote.id())?.tree()?;
    let ancestor = repo
        .find_commit(repo.merge_base(local.id(), remote.id())?)?
        .tree()?;
    let mut idx = repo.merge_trees(&ancestor, &local_tree, &remote_tree, None)?;
    if idx.has_conflicts() {
        repo.checkout_index(Some(&mut idx), None)?;
        return Ok(());
    }
    let result_tree = repo.find_tree(idx.write_tree_to(repo)?)?;
    let sig = repo.signature()?;
    let local_commit = repo.find_commit(local.id())?;
    let remote_commit = repo.find_commit(remote.id())?;
    let _ = repo.commit(
        Some("HEAD"),
        &sig,
        &sig,
        "",
        &result_tree,
        &[&local_commit, &remote_commit],
    )?;
    repo.checkout_head(None)?;
    Ok(())
}

fn do_merge<'a>(
    repo: &'a Repository,
    remote_branch: &str,
    fetch_commit: git2::AnnotatedCommit<'a>,
) -> Result<(), git2::Error> {
    let analysis = repo.merge_analysis(&[&fetch_commit])?;
    if analysis.0.is_fast_forward() {
        let refname = format!("refs/heads/{remote_branch}");
        match repo.find_reference(&refname) {
            Ok(mut r) => fast_forward(repo, &mut r, &fetch_commit)?,
            Err(_) => {
                repo.reference(&refname, fetch_commit.id(), true, "")?;
                repo.set_head(&refname)?;
                repo.checkout_head(Some(
                    git2::build::CheckoutBuilder::default()
                        .allow_conflicts(true)
                        .conflict_style_merge(true)
                        .force(),
                ))?;
            }
        }
    } else if analysis.0.is_normal() {
        let head_commit = repo.reference_to_annotated_commit(&repo.head()?)?;
        normal_merge(repo, &head_commit, &fetch_commit)?;
    }
    Ok(())
}

pub fn update_repository(path: &Path) -> Result<bool, git2::Error> {
    if !path.exists() {
        return Ok(false);
    }
    let repo = Repository::open(path)?;
    let branch = repo
        .head()
        .ok()
        .and_then(|h| h.shorthand().ok().map(|s| s.to_string()))
        .filter(|s| !s.is_empty() && s != "HEAD")
        .unwrap_or_else(|| "main".to_string());
    let mut remote = repo.find_remote("origin")?;
    let fetch_commit = do_fetch(&repo, &[&branch], &mut remote)?;
    do_merge(&repo, &branch, fetch_commit)?;
    log::debug!("Successfully updated repository at {}", path.display());
    Ok(true)
}

fn parse_github_repo_slug(url: &str) -> Option<(String, String)> {
    let trimmed = url.trim().trim_end_matches('/');
    if let Some(rest) = trimmed
        .strip_prefix("https://github.com/")
        .or_else(|| trimmed.strip_prefix("http://github.com/"))
    {
        let mut parts = rest.split('/');
        let user = parts.next()?.to_string();
        let repo = parts.next()?.trim_end_matches(".git").to_string();
        if !user.is_empty() && !repo.is_empty() {
            return Some((user, repo));
        }
    } else if trimmed.contains('/') && !trimmed.contains("://") {
        let mut parts = trimmed.split('/');
        let user = parts.next()?.to_string();
        let repo = parts.next()?.trim_end_matches(".git").to_string();
        if !user.is_empty() && !repo.is_empty() {
            return Some((user, repo));
        }
    }
    None
}

pub async fn setup_official_repository(db: &Database, manifests_dir: &Path) -> Result<(), String> {
    let url = "https://github.com/TwintailTeam/game-manifests.git";
    let repo_path = manifests_dir.join("TwintailTeam/game-manifests");
    let repo_manifest = repo_path.join("repository.json");

    if !manifests_dir.exists() {
        return Ok(());
    }
    if !repo_path.exists() {
        let rp_clone = repo_path.clone();
        let clone_res = tokio::task::spawn_blocking(move || Repository::clone(url, &rp_clone))
            .await
            .map_err(|e| e.to_string())?;
        if clone_res.is_ok() && repo_manifest.exists() {
            let rm = fs::File::open(&repo_manifest).map_err(|e| e.to_string())?;
            let rma: RepositoryManifest =
                serde_json::from_reader(BufReader::new(rm)).map_err(|e| e.to_string())?;
            let repo_id = uuid::Uuid::now_v7().to_string();
            let _ = db
                .create_repository(&repo_id, "TwintailTeam/game-manifests")
                .await;
            for m in rma.manifests {
                if let Ok(mf) = fs::File::open(repo_path.join(&m)) {
                    if let Ok(mi) = serde_json::from_reader::<_, GameManifest>(BufReader::new(mf)) {
                        let cuid = uuid::Uuid::now_v7().to_string();
                        let _ = db
                            .create_manifest(&cuid, &repo_id, &mi.display_name, &m, true)
                            .await;
                    }
                }
            }
            Ok(())
        } else {
            Err("dialogs.repo_clone_failed".to_string())
        }
    } else {
        let rp_upd = repo_path.clone();
        let res = tokio::task::spawn_blocking(move || update_repository(&rp_upd))
            .await
            .map_err(|e| e.to_string())?;
        if let Err(e) = res {
            log::warn!("Failed to update official game manifests: {}", e);
            return Err(e.to_string());
        }
        Ok(())
    }
}

pub async fn setup_compatibility_repository(
    db: &Database,
    manifests_dir: &Path,
) -> Result<(), String> {
    let url = "https://github.com/TwintailTeam/runner-manifests.git";
    let repo_path = manifests_dir.join("TwintailTeam/runner-manifests");
    let repo_manifest = repo_path.join("repository.json");

    if !manifests_dir.exists() {
        return Ok(());
    }
    if !repo_path.exists() {
        let rp_clone = repo_path.clone();
        let clone_res = tokio::task::spawn_blocking(move || Repository::clone(url, &rp_clone))
            .await
            .map_err(|e| e.to_string())?;
        if clone_res.is_ok() && repo_manifest.exists() {
            let rm = fs::File::open(&repo_manifest).map_err(|e| e.to_string())?;
            let rma: RepositoryManifest =
                serde_json::from_reader(BufReader::new(rm)).map_err(|e| e.to_string())?;
            let repo_id = uuid::Uuid::now_v7().to_string();
            let _ = db
                .create_repository(&repo_id, "TwintailTeam/runner-manifests")
                .await;
            for m in rma.manifests {
                if let Ok(mf) = fs::File::open(repo_path.join(&m)) {
                    if let Ok(mi) =
                        serde_json::from_reader::<_, RunnerManifest>(BufReader::new(mf))
                    {
                        let cuid = uuid::Uuid::now_v7().to_string();
                        let _ = db
                            .create_manifest(&cuid, &repo_id, &mi.display_name, &m, true)
                            .await;
                    }
                }
            }
            Ok(())
        } else {
            Err("dialogs.repo_clone_failed".to_string())
        }
    } else {
        let rp_upd = repo_path.clone();
        let res = tokio::task::spawn_blocking(move || update_repository(&rp_upd))
            .await
            .map_err(|e| e.to_string())?;
        if let Err(e) = res {
            log::warn!("Failed to update compatibility manifests: {}", e);
            return Err(e.to_string());
        }
        Ok(())
    }
}

pub async fn clone_new_repository(
    db: &Database,
    manifests_dir: &Path,
    url_or_slug: &str,
    branch_override: Option<&str>,
) -> Result<bool, String> {
    let (user, repo_name) = parse_github_repo_slug(url_or_slug)
        .ok_or_else(|| "Invalid GitHub repository URL or owner/repo".to_string())?;
    let clone_url = if url_or_slug.contains("://") {
        url_or_slug.trim().to_string()
    } else {
        format!("https://github.com/{user}/{repo_name}.git")
    };

    let repo_path = manifests_dir.join(format!("{user}/{repo_name}"));
    let repo_manifest = repo_path.join("repository.json");

    if !manifests_dir.exists() {
        fs::create_dir_all(manifests_dir).map_err(|e| e.to_string())?;
    }

    if !repo_path.exists() {
        let rp = repo_path.clone();
        let cu = clone_url.clone();
        let br = branch_override
            .map(|b| b.trim().to_string())
            .filter(|b| !b.is_empty());
        let repo_res = tokio::task::spawn_blocking(move || {
            if let Some(branch) = br {
                git2::build::RepoBuilder::new()
                    .branch(&branch)
                    .clone(&cu, &rp)
            } else {
                Repository::clone(&cu, &rp)
            }
        })
        .await
        .map_err(|e| e.to_string())?;

        if repo_res.is_ok() && repo_manifest.exists() {
            let rm = fs::File::open(&repo_manifest).map_err(|e| e.to_string())?;
            let rma: RepositoryManifest =
                serde_json::from_reader(BufReader::new(rm)).map_err(|e| e.to_string())?;
            let repo_id = uuid::Uuid::now_v7().to_string();
            let _ = db
                .create_repository(&repo_id, &format!("{user}/{repo_name}"))
                .await;
            for m in rma.manifests {
                if let Ok(mf) = fs::File::open(repo_path.join(&m)) {
                    if let Ok(mi) = serde_json::from_reader::<_, GameManifest>(BufReader::new(mf)) {
                        let cuid = uuid::Uuid::now_v7().to_string();
                        let _ = db
                            .create_manifest(&cuid, &repo_id, &mi.display_name, &m, true)
                            .await;
                    }
                }
            }
            Ok(true)
        } else {
            if repo_path.exists() {
                let _ = fs::remove_dir_all(&repo_path);
            }
            Ok(false)
        }
    } else {
        let rp = repo_path.clone();
        let _ = tokio::task::spawn_blocking(move || update_repository(&rp)).await;
        Ok(false)
    }
}

pub fn runner_from_runner_version(
    loaders: &ManifestLoaders,
    runner_version: &str,
) -> Option<String> {
    if runner_version.is_empty() {
        return None;
    }
    if let Ok(guard) = loaders.runner.read() {
        for (filename, manifest) in guard.entries_ordered() {
            if manifest.versions.iter().any(|v| v.version == runner_version) {
                return Some(filename);
            }
        }
    }
    let rl = runner_version.to_lowercase();
    let rslt = if rl.contains("proton-cachyos") {
        "proton_cachyos.json"
    } else if rl.contains("proton-ge") || rl.contains("ge-proton") {
        "proton_ge.json"
    } else if rl.contains("proton-twintail") {
        "proton_twintail.json"
    } else if rl.contains("proton-umu") {
        "proton_umu.json"
    } else if rl.contains("proton-vanilla") {
        "proton_vanilla.json"
    } else if rl.contains("proton-em") {
        "proton_em.json"
    } else if rl.contains("proton-wineland") {
        "proton_wineland.json"
    } else if rl.contains("proton-agmg") {
        "proton_agmg.json"
    } else if rl.contains("wine-staging-tkg") {
        "wine_staging_tkg.json"
    } else if rl.contains("wine-staging") {
        "wine_staging.json"
    } else if rl.contains("wine-ge-proton") {
        "wine_ge_proton.json"
    } else if rl.contains("wine-vaniglia") {
        "wine_vaniglia.json"
    } else if rl.contains("wine-vanilla") {
        "wine_vanilla.json"
    } else if rl.contains("wine-soda") {
        "wine_soda.json"
    } else if rl.contains("wine-lutris") {
        "wine_lutris.json"
    } else if rl.contains("wine-caffe") {
        "wine_caffe.json"
    } else if rl.contains("gplasync") {
        "dxvk_gplasync.json"
    } else if rl.contains("async") {
        "dxvk_async.json"
    } else if rl.contains("vanilla") {
        "dxvk_vanilla.json"
    } else {
        "proton_cachyos.json"
    };
    Some(rslt.to_string())
}

pub async fn load_manifests(
    db: &Database,
    loaders: &ManifestLoaders,
    data_path: &Path,
) {
    let manifests_path = data_path.join("manifests");
    if !manifests_path.exists() {
        let _ = fs::create_dir_all(&manifests_path);
        return;
    }

    let mut new_game_map = LinkedHashMap::default();
    let mut new_runner_map = LinkedHashMap::default();
    let mut found_tables: Vec<(String, String, PathBuf)> = Vec::new();
    let mut missing_manifests: Vec<(String, PathBuf)> = Vec::new();

    if let Ok(owners) = fs::read_dir(&manifests_path) {
        for owner_entry in owners.flatten() {
            let owner_path = owner_entry.path();
            if !owner_path.is_dir() {
                continue;
            }
            if let Ok(repos) = fs::read_dir(&owner_path) {
                for repo_entry in repos.flatten() {
                    let repo_dir = repo_entry.path();
                    if !repo_dir.is_dir() {
                        continue;
                    }
                    let repo_manifest = repo_dir.join("repository.json");
                    if !repo_manifest.exists() {
                        continue;
                    }
                    let Ok(rm_file) = fs::File::open(&repo_manifest) else {
                        continue;
                    };
                    let Ok(rma) =
                        serde_json::from_reader::<_, RepositoryManifest>(BufReader::new(rm_file))
                    else {
                        continue;
                    };

                    for m in rma.manifests {
                        let mp = repo_dir.join(&m);
                        if mp.exists() {
                            if let Ok(file) = fs::File::open(&mp) {
                                if let Ok(manifest_data) =
                                    serde_json::from_reader::<_, ManifestData>(BufReader::new(file))
                                {
                                    match manifest_data {
                                        ManifestData::Game(mi) => {
                                            found_tables.push((
                                                m.clone(),
                                                mi.display_name.clone(),
                                                repo_dir.clone(),
                                            ));
                                            new_game_map.insert(m, mi);
                                        }
                                        ManifestData::Runner(ri) => {
                                            found_tables.push((
                                                m.clone(),
                                                ri.display_name.clone(),
                                                repo_dir.clone(),
                                            ));
                                            new_runner_map.insert(m, ri);
                                        }
                                    }
                                }
                            }
                        } else {
                            missing_manifests.push((m, repo_dir.clone()));
                        }
                    }
                }
            }
        }
    }

    // Update database manifest entries
    for (filename, display_name, repo_dir) in found_tables {
        let dbm = db.get_manifest_info_by_filename(&filename).await;
        if dbm.is_none() {
            if let (Some(user), Some(repo_name)) = (
                repo_dir
                    .parent()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str()),
                repo_dir.file_name().and_then(|n| n.to_str()),
            ) {
                if let Some(dbr) = db
                    .get_repository_info_by_github_id(&format!("{user}/{repo_name}"))
                    .await
                {
                    let cuid = uuid::Uuid::now_v7().to_string();
                    let _ = db
                        .create_manifest(&cuid, &dbr.id, &display_name, &filename, true)
                        .await;
                }
            }
        } else if let Some(m) = dbm {
            if !m.enabled {
                db.update_manifest_enabled_by_id(&m.id, true).await;
            }
        }
    }

    // Handle removed/deprecated manifests cleanly
    for (m, _repo_dir) in missing_manifests {
        if let Some(ml) = db.get_manifest_info_by_filename(&m).await {
            let _ = db.delete_manifest_by_id(&ml.id).await;
        }
    }

    {
        let mut g = loaders.game.write().unwrap();
        *g = new_game_map;
    }
    {
        let mut r = loaders.runner.write().unwrap();
        *r = new_runner_map;
    }

    // Cleanup unloaded manifests
    let repos = db.get_repositories().await;
    let game_keys = loaders.game.read().unwrap().clone();
    let runner_keys = loaders.runner.read().unwrap().clone();
    for repo in repos {
        if repo.id == crate::models::CUSTOM_REPO_ID {
            continue;
        }
        for m in db.get_manifests_by_repository_id(&repo.id).await {
            let loaded = game_keys.contains_key(&m.filename) || runner_keys.contains_key(&m.filename);
            if !loaded && m.enabled {
                db.update_manifest_enabled_by_id(&m.id, false).await;
            }
        }
    }
}
