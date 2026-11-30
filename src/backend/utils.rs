use crate::app::{AppCore, UiEvent};
use crate::models::XXMISettings;
use sqlx::types::Json;
use std::fs;
use std::io::{self, BufRead};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

pub fn raise_fd_limit(new_limit: i32) {
    type RlimT = u64;
    #[repr(C)]
    struct Rlimit {
        rlim_cur: RlimT,
        rlim_max: RlimT,
    }
    const RLIMIT_NOFILE: i32 = 7;
    unsafe extern "C" {
        fn getrlimit(resource: i32, rlp: *mut Rlimit) -> i32;
        fn setrlimit(resource: i32, rlp: *const Rlimit) -> i32;
    }
    let mut cur = Rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    unsafe {
        getrlimit(RLIMIT_NOFILE, &mut cur);
    }
    if cur.rlim_cur >= cur.rlim_max {
        return;
    }
    let v = if new_limit == 999999 {
        cur.rlim_max
    } else {
        (new_limit as RlimT).min(cur.rlim_max)
    };
    let mut new = Rlimit {
        rlim_cur: v,
        rlim_max: cur.rlim_max,
    };
    unsafe {
        setrlimit(RLIMIT_NOFILE, &mut new);
    }
}

/// Tune the glibc allocator for a GTK application that repeatedly decodes large
/// images on short-lived worker threads.
///
/// By default glibc keeps growing the per-thread `mmap` threshold (up to 32 MiB),
/// so big decode buffers stop being `mmap`ed and instead live in per-thread
/// arenas. Those arenas are never returned to the OS, which made the launcher
/// grow from ~280 MB to ~550 MB after a gaming session even though every buffer
/// had been freed. Pinning the threshold keeps large buffers `mmap`-backed so
/// they are released immediately, and disabling the dynamic threshold keeps the
/// behaviour stable.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn tune_allocator() {
    const M_TRIM_THRESHOLD: i32 = -1;
    const M_MMAP_THRESHOLD: i32 = -3;
    const THRESHOLD: i32 = 512 * 1024;

    unsafe extern "C" {
        fn mallopt(param: i32, value: i32) -> i32;
    }
    unsafe {
        // Setting M_MMAP_THRESHOLD also disables glibc's dynamic threshold growth.
        mallopt(M_MMAP_THRESHOLD, THRESHOLD);
        mallopt(M_TRIM_THRESHOLD, THRESHOLD);
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn tune_allocator() {}

/// Ask glibc to return free heap pages to the OS. Cheap enough to call after
/// batches of image decoding and when a game session ends.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn trim_allocator() {
    unsafe extern "C" {
        fn malloc_trim(pad: usize) -> i32;
    }
    unsafe {
        let _ = malloc_trim(0);
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn trim_allocator() {}

pub fn prevent_system_idle(is_idle: bool) -> Option<keepawake::KeepAwake> {
    if !is_idle {
        return None;
    }
    keepawake::Builder::default()
        .display(false)
        .sleep(false)
        .idle(true)
        .reason("HoshiPlay game session active")
        .app_name(crate::config::APP_NAME)
        .app_reverse_domain(crate::config::APP_ID)
        .create()
        .ok()
}

pub fn copy_dir_all(
    app: &AppCore,
    src: impl AsRef<Path>,
    dst: impl AsRef<Path>,
    install_id: &str,
) -> io::Result<()> {
    fn dir_size(path: &Path) -> io::Result<u64> {
        let mut size = 0;
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let meta = entry.metadata()?;
            if meta.is_dir() {
                size += dir_size(&entry.path())?;
            } else {
                size += meta.len();
            }
        }
        Ok(size)
    }

    fs::create_dir_all(&dst)?;
    let totalsize = dir_size(src.as_ref()).unwrap_or(0);
    let tracker = Arc::new(AtomicU64::new(0));
    copy_dir_inner(app, src.as_ref(), dst.as_ref(), install_id, totalsize, &tracker)
}

fn copy_dir_inner(
    app: &AppCore,
    src: &Path,
    dst: &Path,
    install_id: &str,
    totalsize: u64,
    tracker: &Arc<AtomicU64>,
) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    let mut files_to_remove = Vec::new();
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let f = entry.file_name();
        let ep = entry.path();
        if ep == dst {
            continue;
        }
        let meta = fs::symlink_metadata(&ep)?;
        if meta.file_type().is_symlink() {
            let target_path = fs::read_link(&ep)?;
            let _ = std::os::unix::fs::symlink(target_path, dst.join(&f));
            files_to_remove.push(ep);
        } else if meta.is_dir() {
            copy_dir_inner(app, &ep, &dst.join(&f), install_id, totalsize, tracker)?;
            files_to_remove.push(ep);
        } else {
            let size = entry.metadata()?.len();
            let cur = tracker.fetch_add(size, Ordering::SeqCst) + size;
            if let Err(e) = fs::copy(&ep, dst.join(&f)) {
                log::warn!("Failed to copy {}: {}", ep.display(), e);
            }
            app.emit(UiEvent::MoveProgress {
                install_id: install_id.to_string(),
                file: f.to_string_lossy().to_string(),
                current: cur,
                total: totalsize,
            });
            files_to_remove.push(ep);
        }
    }
    for file_path in files_to_remove {
        if file_path.is_file() || file_path.is_symlink() {
            let _ = fs::remove_file(file_path);
        } else {
            let _ = fs::remove_dir_all(file_path);
        }
    }
    Ok(())
}

pub fn get_mi_path_from_game(exe_name: &str) -> Option<&'static str> {
    if exe_name.is_empty() {
        return None;
    }
    let exe = exe_name.split('/').last().unwrap_or(exe_name);
    match exe.to_ascii_lowercase().as_str() {
        "genshinimpact.exe" => Some("gimi"),
        "starrail.exe" => Some("srmi"),
        "zenlesszonezero.exe" => Some("zzmi"),
        "bh3.exe" => Some("himi"),
        "client-win64-shipping.exe" => Some("wwmi"),
        "endfield.exe" => Some("efmi"),
        "stellasora.exe" => Some("ssmi"),
        _ => None,
    }
}

pub fn compare_version(a: &str, b: &str) -> std::cmp::Ordering {
    fn parse(s: &str) -> (u64, u64, u64) {
        let ss = s.replace('-', ".");
        let mut it = ss.split('.');
        let major = it.next().unwrap_or("1").parse().unwrap_or(1);
        let minor = it.next().unwrap_or("0").parse().unwrap_or(0);
        let patch = it.next().unwrap_or("0").parse().unwrap_or(0);
        (major, minor, patch)
    }
    parse(a).cmp(&parse(b))
}

pub fn find_package_version(file_path: &Path, package_name: &str) -> Option<String> {
    let file = fs::File::open(file_path).ok()?;
    let reader = io::BufReader::new(file);
    for line in reader.lines().flatten() {
        if let Some((key, value)) = line.split_once('=') {
            if key.trim().eq_ignore_ascii_case(package_name) {
                return Some(value.trim().to_string());
            }
        }
    }
    None
}

pub fn is_runner_lower(min_runner_versions: &[String], runner_version: &str) -> bool {
    let Some(idx) = runner_version.find("proton-") else {
        return false;
    };
    let (left, right) = runner_version.split_at(idx);
    let cand_ver = left.strip_suffix('-').unwrap_or(left).replace('-', ".");
    for s in min_runner_versions {
        let Some(idx) = s.find("proton-") else {
            continue;
        };
        let (l, r) = s.split_at(idx);
        let ver = l.strip_suffix('-').unwrap_or(l).replace('-', ".");
        if r == right && compare_version(&cand_ver, &ver).is_lt() {
            return true;
        }
    }
    false
}

pub fn is_using_overriden_runner(installed_runner: &str, override_runner: &str) -> bool {
    fn family_suffix(s: &str) -> Option<&str> {
        let idx = s.rfind("proton-")?;
        Some(&s[idx..])
    }
    let Some(override_family) = family_suffix(override_runner) else {
        return false;
    };
    let Some(installed_family) = family_suffix(installed_runner) else {
        return false;
    };
    installed_family == override_family
}

pub fn empty_dir<P: AsRef<Path>>(dir: P) -> io::Result<()> {
    const EXCEPTIONS: &[&str] = &[
        "Mods/",
        "mods/",
        "ShaderCache/",
        "ShaderFixes/",
        "d3dx_user.ini",
        "gimi/",
        "srmi/",
        "zzmi/",
        "himi/",
        "wwmi/",
        "ssmi/",
        "efmi/",
    ];
    if dir.as_ref().exists() {
        for entry in fs::read_dir(dir.as_ref())? {
            let entry = entry?;
            let path = entry.path();
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                let is_dir = path.is_dir();
                let should_skip = EXCEPTIONS.iter().any(|&ex| {
                    if let Some(prefix) = ex.strip_suffix('/') {
                        is_dir && name.contains(prefix)
                    } else {
                        !is_dir && name == ex
                    }
                });
                if should_skip {
                    continue;
                }
                if is_dir {
                    fs::remove_dir_all(&path)?;
                } else {
                    fs::remove_file(&path)?;
                }
            }
        }
    }
    Ok(())
}

pub fn update_steam_compat_config(append_items: Vec<&str>) -> String {
    let existing = std::env::var("STEAM_COMPAT_CONFIG").unwrap_or_default();
    let mut compat_flags: Vec<String> = Vec::new();
    let mut cmdline_appends: Vec<String> = Vec::new();
    let mut config = existing.as_str();
    while !config.is_empty() {
        let (cur, remainder) = match config.split_once(',') {
            Some((c, r)) => (c, r),
            None => (config, ""),
        };
        if cur.starts_with("cmdlineappend:") {
            let mut full_arg = cur.to_string();
            let mut remaining = remainder;
            while full_arg.ends_with('\\') && !remaining.is_empty() {
                let (next_part, new_remainder) = match remaining.split_once(',') {
                    Some((n, r)) => (n, r),
                    None => (remaining, ""),
                };
                full_arg = format!("{}{}", &full_arg[..full_arg.len() - 1], next_part);
                remaining = new_remainder;
            }
            let arg = full_arg[14..].replace("\\\\", "\\");
            cmdline_appends.push(arg);
        } else if !cur.trim().is_empty() {
            compat_flags.push(cur.to_string());
        }
        config = remainder;
    }
    for item in append_items {
        if item.starts_with("cmdlineappend:") {
            let arg = item[14..].replace("\\\\", "\\");
            cmdline_appends.push(arg);
        } else {
            compat_flags.push(item.to_string());
        }
    }
    let mut new_parts: Vec<String> = compat_flags;
    for append_arg in &cmdline_appends {
        let escaped_arg = append_arg.replace('\\', "\\\\").replace(',', "\\,");
        new_parts.push(format!("cmdlineappend:{escaped_arg}"));
    }
    new_parts.join(",")
}

pub fn apply_patch(res_dir: &Path, dir: &str, patch_type: &str, mode: &str) {
    let dir = Path::new(dir);
    if !dir.exists() {
        return;
    }
    match patch_type {
        "aki" => {
            let f = dir.join("Client/Binaries/Win64/ThirdParty/KrPcSdk_Global/KRSDKRes/KRSDK.bin");
            if f.exists() {
                if let Ok(mut data) = fs::read(&f) {
                    let (from, to) = match mode {
                        "add" => (b"KR_ChannelID=240".as_slice(), b"KR_ChannelID=205".as_slice()),
                        "remove" => (b"KR_ChannelID=205".as_slice(), b"KR_ChannelID=240".as_slice()),
                        _ => return,
                    };
                    if let Some(pos) = data.windows(from.len()).position(|w| w == from) {
                        data[pos..pos + to.len()].copy_from_slice(to);
                        let _ = fs::write(&f, &data);
                    }
                }
            }
        }
        "sparkle" => {
            let target_old = dir.join("dbghelp.dll");
            if target_old.exists() {
                let _ = fs::remove_file(&target_old);
            }
            match mode {
                "add" => {
                    let patch = res_dir.join("hkrpg_patch.dll");
                    let target = dir.join("jsproxy.dll");
                    if patch.exists() {
                        let _ = fs::remove_file(&target);
                        let _ = fs::copy(&patch, &target);
                    }
                }
                "remove" => {
                    let target = dir.join("jsproxy.dll");
                    if target.exists() {
                        let _ = fs::remove_file(&target);
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
}

pub fn apply_xxmi_tweaks(package: &Path, mut data: Json<XXMISettings>) -> Json<XXMISettings> {
    if package.exists() {
        let cfg = package.join("d3dx.ini");
        if cfg.exists() {
            let actions = if data.dump_shaders {
                "clipboard hlsl asm regex"
            } else {
                "clipboard"
            };
            let mut managed: Vec<(&str, &str, String)> = vec![
                ("Hunting", "hunting", data.hunting_mode.to_string()),
                ("Hunting", "marking_actions", actions.to_string()),
                ("Logging", "show_warnings", data.show_warnings.to_string()),
                ("Rendering", "cache_shaders", data.cache_shaders.to_string()),
            ];

            let pkg_str = package.to_string_lossy();
            if pkg_str.contains("gimi") || pkg_str.contains("zzmi") {
                data.require_admin = false;
                data.dll_init_delay = 500;
                data.close_delay = 20;
                managed.push(("Loader", "require_admin", data.require_admin.to_string()));
                managed.push(("Loader", "delay", data.close_delay.to_string()));
                managed.push((
                    "System",
                    "dll_initialization_delay",
                    data.dll_init_delay.to_string(),
                ));
            }

            if let Ok(content) = fs::read_to_string(&cfg) {
                let mut out: Vec<String> = Vec::new();
                let mut cur = String::new();
                let mut written = vec![false; managed.len()];
                for line in content.lines() {
                    let tr = line.trim();
                    if tr.starts_with('[') && tr.ends_with(']') {
                        for (i, (s, k, v)) in managed.iter().enumerate() {
                            if !written[i] && *s == cur.as_str() {
                                out.push(format!("{k} = {v}"));
                                written[i] = true;
                            }
                        }
                        cur = tr[1..tr.len() - 1].to_string();
                        out.push(line.to_string());
                    } else if !tr.starts_with(';') && !tr.starts_with('#') && tr.contains('=') {
                        let key = tr.splitn(2, '=').next().unwrap_or("").trim();
                        if let Some(i) = managed
                            .iter()
                            .position(|(s, k, _)| *s == cur.as_str() && *k == key)
                        {
                            out.push(format!("{} = {}", managed[i].1, managed[i].2));
                            written[i] = true;
                        } else {
                            out.push(line.to_string());
                        }
                    } else {
                        out.push(line.to_string());
                    }
                }
                for (i, (s, k, v)) in managed.iter().enumerate() {
                    if !written[i] && *s == cur.as_str() {
                        out.push(format!("{k} = {v}"));
                    }
                }
                let _ = fs::write(&cfg, out.join("\n"));
            }
        }
    }
    data
}

pub fn apply_wwmi_tweaks(base: &Path, xxmi_path: &str) {
    let xxmi_base = Path::new(xxmi_path);
    let d3dcompiler = xxmi_base.join("d3dcompiler_47.dll");
    if d3dcompiler.exists() {
        let d3d_target = base.join("Client/Binaries/Win64/d3dcompiler_47.dll");
        let _ = std::os::unix::fs::symlink(&d3dcompiler, &d3d_target);
    }
}

pub fn get_steam_appid() -> u32 {
    if let Ok(path) = std::env::var("STEAM_COMPAT_TRANSCODED_MEDIA_PATH") {
        if let Some(last) = Path::new(&path).components().last() {
            if let Some(val) = last.as_os_str().to_str() {
                if let Ok(id) = val.parse::<u32>() {
                    return id;
                }
            }
        }
    }
    if let Ok(path) = std::env::var("STEAM_COMPAT_MEDIA_PATH") {
        let parts: Vec<_> = Path::new(&path).components().collect();
        if parts.len() >= 2 {
            if let Some(val) = parts[parts.len() - 2].as_os_str().to_str() {
                if let Ok(id) = val.parse::<u32>() {
                    return id;
                }
            }
        }
    }
    if let Ok(path) = std::env::var("STEAM_FOSSILIZE_DUMP_PATH") {
        let parts: Vec<_> = Path::new(&path).components().collect();
        if parts.len() >= 3 {
            if let Some(val) = parts[parts.len() - 3].as_os_str().to_str() {
                if let Ok(id) = val.parse::<u32>() {
                    return id;
                }
            }
        }
    }
    if let Ok(path) = std::env::var("DXVK_STATE_CACHE_PATH") {
        let parts: Vec<_> = Path::new(&path).components().collect();
        if parts.len() >= 2 {
            if let Some(val) = parts[parts.len() - 2].as_os_str().to_str() {
                if let Ok(id) = val.parse::<u32>() {
                    return id;
                }
            }
        }
    }
    if let Ok(id_str) = std::env::var("SteamGameId") {
        if let Ok(id) = id_str.parse::<u64>() {
            return (id >> 32) as u32;
        }
    }
    0
}

#[derive(Debug, Clone, Copy)]
pub enum SteamRTType {
    Soldier,
    SteamRT3,
    SteamRT3Arm64,
    SteamRT4,
    SteamRT4Arm64,
}

impl SteamRTType {
    pub fn runtime_name(&self) -> &'static str {
        match self {
            SteamRTType::Soldier => "soldier",
            SteamRTType::SteamRT3 | SteamRTType::SteamRT3Arm64 => "steamrt3",
            SteamRTType::SteamRT4 | SteamRTType::SteamRT4Arm64 => "steamrt4",
        }
    }

    pub fn from_tool_appid(appid: &str) -> Option<Self> {
        match appid {
            "1391110" => Some(SteamRTType::Soldier),
            "1628350" => Some(SteamRTType::SteamRT3),
            "3810310" => Some(SteamRTType::SteamRT3Arm64),
            "4183110" => Some(SteamRTType::SteamRT4),
            "4185400" => Some(SteamRTType::SteamRT4Arm64),
            _ => None,
        }
    }
}

pub fn get_steam_tool_appid(path: &Path) -> String {
    let manifest_path = path.join("toolmanifest.vdf");
    if let Ok(manifest_str) = fs::read_to_string(&manifest_path) {
        for line in manifest_str.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("\"require_tool_appid\"") {
                if let Some(start) = trimmed.rfind('"') {
                    if let Some(value_start) = trimmed[..start].rfind('"') {
                        let appid = &trimmed[value_start + 1..start];
                        if let Some(runtime) = SteamRTType::from_tool_appid(appid) {
                            return runtime.runtime_name().to_string();
                        }
                    }
                }
            }
        }
    }
    String::new()
}

pub fn get_steam_tool_name(path: &Path) -> String {
    let manifest_path = path.join("compatibilitytool.vdf");
    if let Ok(manifest_str) = fs::read_to_string(&manifest_path) {
        for line in manifest_str.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("\"display_name\"") {
                if let Some(start) = trimmed.rfind('"') {
                    if let Some(value_start) = trimmed[..start].rfind('"') {
                        return trimmed[value_start + 1..start].to_string();
                    }
                }
            }
        }
    }
    String::new()
}

fn collect_authkey_urls(content: &str) -> Vec<&str> {
    let mut rslt = Vec::new();
    let mut offset = 0;
    while offset < content.len() {
        let Some(next) = content[offset..].find("https://") else {
            break;
        };
        let start = offset + next;
        let sliced = &content[start..];
        let end = sliced
            .find(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '<' || c == '>')
            .unwrap_or(sliced.len());
        let url = &sliced[..end];
        if url.contains("authkey=") {
            rslt.push(url);
        }
        offset = start + "https://".len();
    }
    rslt
}

pub fn extract_authkey_from_content(content: &str) -> Option<String> {
    let urls = collect_authkey_urls(content);
    for url in urls.into_iter().rev() {
        let lowered = url.to_ascii_lowercase();
        if !lowered.contains("webview_gacha") {
            continue;
        }
        if let Ok(uri) = fischl::utils::parse_url(url.to_string()) {
            for (key, value) in uri.query_pairs() {
                if key.eq_ignore_ascii_case("authkey") && value.len() > 10 {
                    return Some(value.into_owned());
                }
            }
        }
    }
    None
}

pub fn extract_pullurl_from_content(content: &str, biz: &str) -> Option<String> {
    if biz == "wuwa_global" {
        let decrypted: String = content
            .bytes()
            .map(|byte| (byte ^ if (byte & 0x0F) % 2 == 1 { 0xA5 } else { 0xEF }) as char)
            .collect();
        let mut urls = Vec::new();
        let mut offset = 0;
        while offset < decrypted.len() {
            let Some(next) = decrypted[offset..].find("https://") else {
                break;
            };
            let start = offset + next;
            let sliced = &decrypted[start..];
            let end = sliced
                .find(|c: char| {
                    c.is_whitespace() || c == '"' || c == '\'' || c == '<' || c == '>'
                })
                .unwrap_or(sliced.len());
            urls.push(&sliced[..end]);
            offset = start + "https://".len();
        }
        for url in urls.into_iter().rev() {
            if !url.to_ascii_lowercase().contains("aki-game") {
                continue;
            }
            if fischl::utils::parse_url(url.to_string()).is_ok() {
                return Some(url.to_string());
            }
        }
        return None;
    }

    let urls = collect_authkey_urls(content);
    for url in urls.into_iter().rev() {
        if !url.to_ascii_lowercase().contains("webview_gacha") {
            continue;
        }
        if fischl::utils::parse_url(url.to_string()).is_ok() {
            return Some(url.to_string());
        }
    }
    None
}

pub fn get_engine_log_from_game(base: &str, game_biz: &str, region_code: &str) -> String {
    let b = game_biz.to_ascii_lowercase();
    if b.contains("hk4e_global") {
        return "miHoYo/Genshin Impact/output_log.txt".to_string();
    }
    if b.contains("hkrpg_global") {
        return "Cognosphere/Star Rail/Player.log".to_string();
    }
    if b.contains("nap_global") {
        return "miHoYo/ZenlessZoneZero/Player.log".to_string();
    }
    if b.contains("bh3_global") {
        let rc = region_code.to_ascii_lowercase();
        if rc.contains("glb_official") {
            return "miHoYo/Honkai Impact 3rd/output_log.txt".to_string();
        }
        if rc.contains("overseas_official") {
            return "miHoYo/Honkai Impact 3/output_log.txt".to_string();
        }
        if rc.contains("kr_official") {
            return "miHoYo/붕괴3rd/output_log.txt".to_string();
        }
        if rc.contains("asia_offcial") || rc.contains("jp_official") {
            return "miHoYo/崩壊3rd/output_log.txt".to_string();
        }
        return "miHoYo/Honkai Impact 3rd/output_log.txt".to_string();
    }
    if b.contains("hyg_global") {
        return "miHoYo/PetitPlanet/Player.log".to_string();
    }
    if b.contains("wuwa_global") {
        return "Client/Saved/Logs/Client.log".to_string();
    }
    if b.contains("pgr_global") {
        return fs::read_dir(PathBuf::from(base).join("kurogame/PGR/log"))
            .ok()
            .and_then(|e| {
                e.filter_map(|e| e.ok())
                    .max_by_key(|e| e.file_name())
                    .map(|e| format!("kurogame/PGR/log/{}", e.file_name().to_string_lossy()))
            })
            .unwrap_or_default();
    }
    if b.contains("endfield_global") {
        return "Gryphline/Endfield/Player.log".to_string();
    }
    String::new()
}

pub fn sanitize_cmd(cmd: &str) -> String {
    let mut s = cmd.trim_start();
    loop {
        let eq = match s.find('=') {
            Some(i) if i > 0 => i,
            _ => break,
        };
        let key = &s[..eq];
        if !key
            .bytes()
            .next()
            .map_or(false, |b| b.is_ascii_alphabetic() || b == b'_')
            || !key
                .bytes()
                .skip(1)
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            break;
        }
        let val = &s[eq + 1..];
        let skip = if val.starts_with('"') {
            val[1..].find('"').map_or(val.len(), |i| i + 2)
        } else if val.starts_with('\'') {
            val[1..].find('\'').map_or(val.len(), |i| i + 2)
        } else {
            val.find(' ').unwrap_or(val.len())
        };
        s = s[eq + 1 + skip..].trim_start();
    }
    s.to_string()
}

pub fn parse_env_vars(envs: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for env in envs.split(';') {
        if env.trim().is_empty() {
            continue;
        }
        let mut tmp = env.splitn(2, '=');
        if let (Some(k), Some(v)) = (tmp.next(), tmp.next()) {
            let k = k.trim();
            if !k.is_empty() {
                out.push((k.to_string(), v.replace('"', "")));
            }
        }
    }
    out
}

pub fn default_game_root_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("Games")
}

/// Convert a manifest `display_name` (e.g. `"GenshinImpact (Global)"`) into a clean folder name
/// (`"Genshin Impact"`, `"Honkai Star Rail"`, `"Arknights"`).
pub fn sanitize_game_folder_name(display_name: &str) -> String {
    let mut base = display_name.trim().to_string();
    // Strip trailing region tags like "(Global)", "(CN)", "(Asia)", etc.
    if let Some(idx) = base.rfind('(') {
        if base.ends_with(')') && idx > 0 {
            base = base[..idx].trim().to_string();
        }
    }
    // Insert space between lowercase -> uppercase transitions (e.g., GenshinImpact -> Genshin Impact)
    let mut spaced = String::with_capacity(base.len() + 8);
    let mut prev: Option<char> = None;
    for ch in base.chars() {
        if matches!(ch, ':' | '/' | '\\' | '?' | '*' | '"' | '<' | '>' | '|') {
            if !spaced.ends_with(' ') {
                spaced.push(' ');
            }
            prev = Some(' ');
            continue;
        }
        if let Some(p) = prev {
            if p.is_ascii_lowercase() && ch.is_ascii_uppercase() {
                spaced.push(' ');
            }
        }
        spaced.push(ch);
        prev = Some(ch);
    }
    let collapsed: Vec<&str> = spaced.split_whitespace().collect();
    let res = collapsed.join(" ");
    if res.is_empty() {
        "Game".to_string()
    } else {
        res
    }
}

/// Clean an install's display name for sidebar/card subtitles (removes redundant region/version clutter).
pub fn clean_game_display_title(raw_name: &str, version: &str) -> String {
    let mut base = raw_name.trim().to_string();
    if let Some(idx) = base.rfind('(') {
        if base.ends_with(')') && idx > 0 {
            let tag = &base[idx + 1..base.len() - 1];
            if matches!(
                tag.trim(),
                "Global" | "CN" | "OS" | "TW" | "KR" | "JP" | "Asia" | "SEA" | "Bilibili"
            ) {
                base = base[..idx].trim().to_string();
            }
        }
    }
    if !version.is_empty() {
        let stripped = base.strip_suffix(version).map(str::trim);
        if let Some(s) = stripped {
            if !s.is_empty() {
                base = s.to_string();
            }
        }
    }
    // Keep readable CamelCase spacing cleanly
    let mut spaced = String::with_capacity(base.len() + 6);
    let mut prev: Option<char> = None;
    for ch in base.chars() {
        if let Some(p) = prev {
            if p.is_ascii_lowercase() && ch.is_ascii_uppercase() {
                spaced.push(' ');
            }
        }
        spaced.push(ch);
        prev = Some(ch);
    }
    spaced
}

/// Compute default `(<root>/<CleanName>/game, <root>/<CleanName>/prefix)` avoiding collisions with
/// other existing installs.
pub fn default_install_paths(
    base_root: &Path,
    display_name: &str,
    existing: &[crate::models::LauncherInstall],
) -> (PathBuf, PathBuf) {
    let clean = sanitize_game_folder_name(display_name);
    let mut candidate = base_root.join(&clean);
    let mut n = 2usize;
    loop {
        let game_dir = candidate.join("game");
        let pfx_dir = candidate.join("prefix");
        let in_use = existing.iter().any(|inst| {
            Path::new(&inst.directory) == game_dir
                || Path::new(&inst.directory) == candidate
                || Path::new(&inst.runner_prefix) == pfx_dir
        });
        if !in_use && !game_dir.exists() {
            return (game_dir, pfx_dir);
        }
        candidate = base_root.join(format!("{clean} ({n})"));
        n += 1;
    }
}
