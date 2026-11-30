mod app;
mod backend;
mod config;
mod db;
mod i18n;
mod image_cache;
mod models;
mod repo;
mod tray;
mod ui;

use app::AppCore;
use backend::{connection, download_queue, downloader, runners, utils};
use config::CliArgs;
use gtk4 as gtk;
use gtk::{gio, prelude::*};
use libadwaita as adw;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use ui::window::MainWindow;

const APP_GRESOURCE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/hoshiplay.gresource"));

fn register_embedded_resources() {
    if let Ok(resource) = gio::Resource::from_data(&gtk::glib::Bytes::from_static(APP_GRESOURCE)) {
        gio::resources_register(&resource);
    }
}

fn main() -> gtk::glib::ExitCode {
    // Must run before any worker threads allocate large image buffers.
    utils::tune_allocator();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    utils::raise_fd_limit(8192);

    // Parse initial args once so `--help` works immediately before GTK activation
    let initial_cli = CliArgs::parse_env();
    register_embedded_resources();

    let adw_app = adw::Application::builder()
        .application_id(config::APP_ID)
        .resource_base_path("/dev/hoshiplay/Launcher")
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();

    let state: Rc<RefCell<Option<(Arc<AppCore>, Rc<MainWindow>)>>> = Rc::new(RefCell::new(None));
    let initial_cli_opt = Rc::new(RefCell::new(Some(initial_cli)));

    adw_app.connect_command_line(move |app_handle, cmdline| {
        let mut launch_id: Option<String> = None;
        let args_os = cmdline.arguments();
        for a in args_os.iter().skip(1) {
            let s = a.to_string_lossy();
            if let Some(rest) = s.strip_prefix("--install=") {
                launch_id = Some(rest.to_string());
            }
        }
        // Also support `--install <ID>` form
        let args_strings: Vec<String> = args_os
            .iter()
            .skip(1)
            .map(|a| a.to_string_lossy().to_string())
            .collect();
        for pair in args_strings.windows(2) {
            if pair[0] == "--install" {
                launch_id = Some(pair[1].clone());
            }
        }

        if state.borrow().is_none() {
            gtk::Window::set_default_icon_name(config::APP_ID);
            ui::load_css();
            let cli = initial_cli_opt
                .borrow_mut()
                .take()
                .unwrap_or_else(|| CliArgs {
                    help: false,
                    install: launch_id.clone(),
                    data_dir: None,
                });

            let data_dir = config::resolve_data_dir(cli.data_dir.as_deref());
            log::info!("Using data directory: {}", data_dir.display());
            if launch_id.is_none() {
                launch_id = cli.install;
            }

            let core = match AppCore::init(data_dir) {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("Fatal initialization error: {e}");
                    return gtk::glib::ExitCode::FAILURE;
                }
            };

            let queue =
                download_queue::start_download_queue_worker(Arc::clone(&core), 1, downloader::run_queued_job);
            *core.downloads.queue.lock().unwrap() = Some(queue);

            // Background initialization tasks (non-blocking)
            tray::init_tray(Arc::clone(&core), Arc::clone(&core.window_visible));
            connection::start_connection_monitor(Arc::clone(&core));
            core.refresh_repositories_async();
            core.check_app_update_async();
            downloader::check_and_download_steamrt_async(&core);
            downloader::check_extras_on_startup_async(&core);

            let core_runners = Arc::clone(&core);
            std::thread::spawn(move || {
                runners::sync_installed_runners(&core_runners);
            });

            let mw = MainWindow::new(app_handle, Arc::clone(&core));
            mw.window.present();
            *state.borrow_mut() = Some((core, mw));
        } else if let Some((_, ref mw)) = *state.borrow() {
            mw.window.set_visible(true);
            mw.window.present();
        }

        if let Some(ref iid) = launch_id {
            if let Some((_, ref mw)) = *state.borrow() {
                mw.focus_and_launch_install(iid);
            }
        }

        gtk::glib::ExitCode::SUCCESS
    });

    adw_app.run()
}

#[cfg(test)]
mod tests {
    use crate::app::AppCore;
    use crate::backend::utils::{
        clean_game_display_title, default_install_paths, extract_authkey_from_content,
        parse_env_vars, sanitize_cmd, sanitize_game_folder_name, update_steam_compat_config,
    };
    use crate::i18n;
    use std::fs;
    use std::path::{Path, PathBuf};

    static LANG_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn test_i18n_and_vars() {
        use crate::backend::download_queue::QueueJobKind;

        let _guard = LANG_TEST_LOCK.lock().unwrap();
        i18n::set_language("en_US");
        let locales = i18n::available_locales();
        assert!(locales.iter().any(|(c, _)| c == "en_US"));
        assert!(locales.iter().any(|(c, _)| c == "ru_RU"));
        let msg = i18n::tr_vars(
            "dialogs.runner_already_installed",
            &[("runner_version", "proton-test")],
        );
        assert!(msg.contains("proton-test"));
        assert_eq!(i18n::tr("gtk_ui.catalog_title"), "Game Catalog");

        i18n::set_language("ru_RU");
        let banner = i18n::tr("app.update_available_banner");
        assert!(!banner.is_empty());
        assert_eq!(i18n::tr("gtk_ui.catalog_title"), "Каталог игр");
        assert_ne!(i18n::tr("game_button.play"), "game_button.play");

        for kind in [
            QueueJobKind::GameDownload,
            QueueJobKind::GameUpdate,
            QueueJobKind::GamePreload,
            QueueJobKind::GameRepair,
            QueueJobKind::RunnerDownload,
            QueueJobKind::ExtrasDownload,
        ] {
            i18n::set_language("ru_RU");
            assert_ne!(i18n::tr(kind.label_key()), kind.label_key());
            i18n::set_language("en_US");
            assert_ne!(i18n::tr(kind.label_key()), kind.label_key());
        }
        i18n::set_language("en_US");
    }

    #[test]
    fn test_game_folder_naming_and_paths() {
        assert_eq!(
            sanitize_game_folder_name("GenshinImpact (Global)"),
            "Genshin Impact"
        );
        assert_eq!(
            sanitize_game_folder_name("Honkai: StarRail (Global)"),
            "Honkai Star Rail"
        );
        assert_eq!(sanitize_game_folder_name("Arknights (Global)"), "Arknights");
        assert_eq!(
            sanitize_game_folder_name("ZenlessZoneZero (Global)"),
            "Zenless Zone Zero"
        );
        assert_eq!(
            clean_game_display_title("GenshinImpact 7.2.0 (Global)", "7.2.0"),
            "Genshin Impact"
        );
        let (gd, pd) = default_install_paths(
            Path::new("/tmp/nonexistent-games-root"),
            "WutheringWaves (Global)",
            &[],
        );
        assert_eq!(gd, Path::new("/tmp/nonexistent-games-root/Wuthering Waves/game"));
        assert_eq!(pd, Path::new("/tmp/nonexistent-games-root/Wuthering Waves/prefix"));
    }

    #[test]
    fn test_backend_command_helpers() {
        let envs = parse_env_vars("DXVK_HUD=fps;PROTON_ENABLE_WAYLAND=1;BADLINE");
        assert_eq!(
            envs,
            vec![
                ("DXVK_HUD".to_string(), "fps".to_string()),
                ("PROTON_ENABLE_WAYLAND".to_string(), "1".to_string()),
            ]
        );
        assert_eq!(
            sanitize_cmd("FOO=bar MANGOHUD=1 gamemoderun %command%"),
            "gamemoderun %command%"
        );
        let cfg = update_steam_compat_config(vec!["seccomp", "cmdlineappend:--test"]);
        assert!(cfg.contains("seccomp"));
        assert!(extract_authkey_from_content(
            "noise https://sdk.hoyoverse.com/webview_gacha?authkey=ABCDEF1234567890&foo=bar\""
        )
        .as_deref()
            == Some("ABCDEF1234567890"));
    }

    #[test]
    fn test_open_copy_of_storage_db_and_manifests() {
        let _guard = LANG_TEST_LOCK.lock().unwrap();
        let native_dir = crate::config::native_data_dir();
        let flatpak_dir = crate::config::flatpak_data_dir();
        let data_dir_src = if native_dir.join("storage.db").exists() {
            native_dir
        } else {
            flatpak_dir
        };
        let src_db = data_dir_src.join("storage.db");
        if !src_db.exists() {
            return;
        }
        let temp_dir = PathBuf::from(format!("/tmp/hoshiplay-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();
        fs::copy(&src_db, temp_dir.join("storage.db")).unwrap();

        let src_manifests = data_dir_src.join("manifests");
        if src_manifests.exists() {
            let _ = std::os::unix::fs::symlink(&src_manifests, temp_dir.join("manifests"));
        }

        let core = AppCore::init(temp_dir.clone()).expect("AppCore::init on DB copy failed");
        let settings = core.get_settings().expect("Settings missing");
        assert!(!settings.default_game_path.is_empty());
        let installs = core.get_installs();
        assert!(!installs.is_empty(), "Expected existing Flatpak installs to be loaded");

        let catalog = core.get_game_catalog();
        assert!(
            !catalog.is_empty(),
            "Expected game manifests to load alongside copied storage.db"
        );
        let runners = core.get_compatibility_manifests(None);
        assert!(!runners.is_empty());

        // Empty `{}` preload in manifests must not advertise preload availability
        let inst0 = &installs[0];
        let gm0 = core
            .get_game_manifest_by_id(&inst0.manifest_id)
            .expect("manifest missing");
        assert!(!crate::backend::downloader::is_preload_available(inst0, &gm0));
        assert!(crate::backend::downloader::enqueue_game_preload(&core, &inst0.id).is_err());

        // Realistic preload JSON fixture -> true for matching version & non-steam install
        let mut gm_pl = gm0.clone();
        gm_pl.biz = "hkrpg_global".to_string();
        gm_pl.latest_version = "4.6.0".to_string();
        let preload_json = serde_json::json!({
            "metadata": {
                "versioned_name": "Honkai Star Rail 4.7.0",
                "version": "4.7.0",
                "download_mode": "DOWNLOAD_MODE_CHUNK",
                "game_hash": "",
                "index_file": "",
                "res_list_url": "",
                "diff_list_url": {
                    "game": "",
                    "en_us": "",
                    "zh_cn": "",
                    "ja_jp": "",
                    "ko_kr": ""
                }
            },
            "game": {
                "full": [],
                "diff": [{
                    "file_url": "https://example.invalid/diff",
                    "compressed_size": "100",
                    "decompressed_size": "200",
                    "file_hash": "",
                    "file_path": "https://example.invalid/chunks",
                    "diff_type": "",
                    "original_version": "4.6.0",
                    "delete_files": []
                }]
            },
            "audio": { "full": [], "diff": [] }
        });
        gm_pl.extra.preload = Some(serde_json::from_value(preload_json).unwrap());
        let mut inst_pl = inst0.clone();
        inst_pl.steam_imported = false;
        inst_pl.version = "4.6.0".to_string();
        assert!(crate::backend::downloader::is_preload_available(&inst_pl, &gm_pl));
        inst_pl.steam_imported = true;
        assert!(!crate::backend::downloader::is_preload_available(&inst_pl, &gm_pl));
        inst_pl.steam_imported = false;
        inst_pl.version = "4.7.0".to_string();
        assert!(!crate::backend::downloader::is_preload_available(&inst_pl, &gm_pl));

        // Regression test: queue actions on the GTK main thread must never deadlock with UI QueueStateChanged handlers
        let queue = crate::backend::download_queue::start_download_queue_worker(
            std::sync::Arc::clone(&core),
            1,
            crate::backend::downloader::run_queued_job,
        );
        *core.downloads.queue.lock().unwrap() = Some(queue.clone());
        let iid = inst0.id.clone();

        if gtk4::init().is_ok() && libadwaita::init().is_ok() {
            let dv = crate::ui::downloads_view::DownloadsView::new(std::sync::Arc::clone(&core));
            let rv = crate::ui::runners_view::RunnersView::new(std::sync::Arc::clone(&core));
            let gv = crate::ui::game_view::GameView::new(std::sync::Arc::clone(&core), || {});
            gv.set_install(Some(iid));
            let dv2 = dv.clone();
            let rv2 = rv.clone();
            let gv2 = gv.clone();
            let handled = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let handled_c = std::sync::Arc::clone(&handled);
            crate::app::register_ui_listener(move |ev| {
                if let crate::app::UiEvent::QueueStateChanged(st) = ev {
                    dv2.set_queue_state(st.clone());
                    gv2.set_queue_state(st.clone());
                    rv2.refresh_with_queue_state(Some(st));
                    handled_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            });
            queue.set_paused(true);
            queue.set_paused(false);
            let ctx = gtk4::glib::MainContext::default();
            for _ in 0..20 {
                while ctx.iteration(false) {}
                if handled.load(std::sync::atomic::Ordering::SeqCst) >= 2 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(handled.load(std::sync::atomic::Ordering::SeqCst) >= 2);
        }

        // Launch log ring buffer test
        core.append_launch_log("inst-x", "line 1\n");
        core.append_launch_log("inst-x", "line 2");
        assert_eq!(core.get_launch_log("inst-x"), vec!["line 1", "line 2"]);
        core.clear_launch_log("inst-x");
        assert!(core.get_launch_log("inst-x").is_empty());

        // Fast /proc scanner test
        let t_proc = std::time::Instant::now();
        let hit = crate::backend::launch::find_running_process_match(&[
            "definitely_missing_proc_xyz_12345",
            "hoshiplay",
        ]);
        let proc_ms = t_proc.elapsed().as_millis();
        assert_ne!(hit, Some(0), "Non-existent process unexpectedly matched");
        assert!(proc_ms < 250, "Process scan too slow: {proc_ms}ms");

        // Custom / third-party game database, custom assets, launch helpers, and i18n test
        let custom_dir = temp_dir.join("custom_test_game");
        let custom_exe = custom_dir.join("game.x86_64");
        let custom_icon_src = custom_dir.join("icon.png");
        let custom_cover_src = custom_dir.join("cover.svg");
        fs::create_dir_all(&custom_dir).unwrap();
        fs::write(&custom_exe, b"#!/bin/sh\necho ok\n").unwrap();
        fs::write(&custom_icon_src, b"not-empty-icon").unwrap();
        fs::write(&custom_cover_src, b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>").unwrap();

        let custom_id = "test-custom-game-id";
        let saved_icon = crate::ui::persist_custom_asset(
            &core.data_dir,
            custom_id,
            "icon",
            custom_icon_src.to_str().unwrap(),
        );
        let saved_cover = crate::ui::persist_custom_asset(
            &core.data_dir,
            custom_id,
            "cover",
            custom_cover_src.to_str().unwrap(),
        );
        assert!(std::path::Path::new(&saved_icon).is_file());
        assert!(std::path::Path::new(&saved_cover).is_file());

        let created = core
            .block_on(core.db.create_custom_installation(
                custom_id,
                "Test Native Game",
                "1.0",
                custom_dir.to_str().unwrap(),
                custom_exe.to_str().unwrap(),
                "",
                "native",
                "",
                &saved_icon,
                &saved_cover,
                "--windowed",
            ))
            .unwrap();
        assert!(created, "Expected custom installation insert to succeed");

        let custom_inst = core
            .block_on(core.db.get_install_info_by_id(custom_id))
            .expect("Expected saved custom installation");
        assert_eq!(custom_inst.manifest_id, crate::models::CUSTOM_MANIFEST_ID);
        assert_eq!(custom_inst.custom_exe, custom_exe.to_str().unwrap());
        assert!(crate::backend::launch::is_native_runner(&custom_inst));
        assert_eq!(
            crate::backend::launch::resolve_install_exe_path(&custom_inst, None),
            Some(custom_exe)
        );

        let catalog = core.get_game_catalog();
        assert!(
            !catalog
                .iter()
                .any(|c| c.manifest_id == crate::models::CUSTOM_MANIFEST_ID
                    || c.repository_id == crate::models::CUSTOM_REPO_ID),
            "Custom internal manifest must stay hidden from game catalog"
        );

        crate::ui::remove_custom_assets(&core.data_dir, custom_id);
        assert!(!std::path::Path::new(&saved_icon).exists());
        assert!(!std::path::Path::new(&saved_cover).exists());

        let prev_lang = crate::i18n::current_language();
        for lang in ["en_US", "ru_RU"] {
            crate::i18n::set_language(lang);
            for key in [
                "gtk_ui.add_custom_game_title",
                "gtk_ui.add_custom_confirm",
                "gtk_ui.open_catalog_hint_title",
                "gtk_ui.open_catalog_hint_sub",
                "gtk_ui.custom_preview_placeholder",
                "gtk_ui.custom_appearance_group",
                "gtk_ui.custom_version_label",
                "gtk_ui.custom_icon_label",
                "gtk_ui.custom_cover_label",
                "gtk_ui.custom_not_selected",
                "gtk_ui.custom_default_asset",
                "gtk_ui.custom_launch_group",
                "gtk_ui.custom_exe_label",
                "gtk_ui.custom_launch_mode",
                "gtk_ui.custom_mode_runner",
                "gtk_ui.custom_mode_native",
                "gtk_ui.custom_validation_error",
                "gtk_ui.custom_exe_missing_msg",
            ] {
                assert_ne!(
                    crate::i18n::tr(key),
                    key,
                    "Missing translation for {key} in {lang}"
                );
            }
        }
        crate::i18n::set_language(&prev_lang);

        core.block_on(core.db.close());
        let _ = fs::remove_dir_all(&temp_dir);
    }
}
