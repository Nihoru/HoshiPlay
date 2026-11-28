use crate::app::{AppCore, UiEvent};
use crate::backend::{downloader, shortcuts};
use crate::config;
use crate::i18n;
use crate::ui::repo_dialog::present_repo_dialog;
use crate::ui::{pick_file, pick_folder, run_async, show_alert, show_confirm, widget_window};
use gtk4 as gtk;
use gtk::prelude::*;
use libadwaita as adw;
use adw::prelude::*;
use std::path::Path;
use std::sync::Arc;

#[derive(Clone)]
pub struct SettingsView {
    pub widget: gtk::Box,
    app: Arc<AppCore>,
    steamrt3_row: adw::ActionRow,
    steamrt4_row: adw::ActionRow,
}

impl SettingsView {
    pub fn new(app: Arc<AppCore>) -> Self {
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .build();

        let stack = adw::ViewStack::builder().vexpand(true).build();
        let switcher = adw::ViewSwitcher::builder()
            .stack(&stack)
            .policy(adw::ViewSwitcherPolicy::Wide)
            .halign(gtk::Align::Center)
            .margin_top(10)
            .build();
        root.append(&switcher);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&stack);

        let gs = app.get_settings().unwrap_or_default();

        // === TAB 1: GENERAL ===
        let gen_page = adw::PreferencesPage::new();
        let app_group = adw::PreferencesGroup::builder()
            .title(gtk::glib::markup_escape_text(&i18n::tr(
                "launcher_settings.general.title",
            )))
            .build();

        let locales = i18n::available_locales();
        let loc_codes: Vec<String> = locales.iter().map(|(c, _)| c.clone()).collect();
        let loc_names: Vec<String> = locales.iter().map(|(_, n)| n.clone()).collect();
        let loc_model =
            gtk::StringList::new(&loc_names.iter().map(String::as_str).collect::<Vec<_>>());
        let lang_row = adw::ComboRow::builder()
            .use_markup(false)
            .title(&i18n::tr("launcher_settings.general.language.label"))
            .subtitle(&i18n::tr("launcher_settings.general.language.description"))
            .model(&loc_model)
            .build();
        if let Some(idx) = loc_codes.iter().position(|c| *c == gs.app_lang) {
            lang_row.set_selected(idx as u32);
        }
        {
            let app2 = Arc::clone(&app);
            let codes = loc_codes.clone();
            lang_row.connect_selected_notify(move |r| {
                if let Some(code) = codes.get(r.selected() as usize) {
                    if *code == i18n::current_language() {
                        return;
                    }
                    i18n::set_language(code);
                    app2.block_on(app2.db.update_settings_string("app_lang", code));
                    app2.emit(UiEvent::SettingsChanged);
                }
            });
        }
        app_group.add(&lang_row);

        let action_vals = ["keep", "minimize", "exit"];
        let action_labels = [
            i18n::tr("launcher_settings.general.launcher_action.keep"),
            i18n::tr("launcher_settings.general.launcher_action.minimize"),
            i18n::tr("launcher_settings.general.launcher_action.exit"),
        ];
        let action_refs: Vec<&str> = action_labels.iter().map(String::as_str).collect();
        let action_model = gtk::StringList::new(&action_refs);
        let action_row = adw::ComboRow::builder()
            .use_markup(false)
            .title(&i18n::tr("launcher_settings.general.launcher_action.label"))
            .subtitle(&i18n::tr(
                "launcher_settings.general.launcher_action.description",
            ))
            .model(&action_model)
            .build();
        if let Some(idx) = action_vals.iter().position(|v| *v == gs.launcher_action) {
            action_row.set_selected(idx as u32);
        }
        {
            let app2 = Arc::clone(&app);
            action_row.connect_selected_notify(move |r| {
                if let Some(val) = action_vals.get(r.selected() as usize) {
                    app2.block_on(app2.db.update_settings_string("launcher_action", val));
                    app2.emit(UiEvent::SettingsChanged);
                }
            });
        }
        app_group.add(&action_row);

        add_settings_switch(
            &app_group,
            &app,
            "hide_app_to_tray",
            &i18n::tr("launcher_settings.general.hide_app_to_tray.label"),
            Some(&i18n::tr(
                "launcher_settings.general.hide_app_to_tray.description",
            )),
            gs.hide_app_to_tray,
        );
        add_settings_switch(
            &app_group,
            &app,
            "hide_manifests",
            &i18n::tr("gtk_ui.hide_manifests"),
            None,
            gs.hide_manifests,
        );
        add_settings_switch(
            &app_group,
            &app,
            "third_party_repo_updates",
            &i18n::tr("gtk_ui.auto_update_3p"),
            Some(&i18n::tr("gtk_ui.auto_update_3p_sub")),
            gs.third_party_repo_updates != 0,
        );
        gen_page.add(&app_group);

        let dl_group = adw::PreferencesGroup::builder()
            .title(gtk::glib::markup_escape_text(&i18n::tr(
                "launcher_settings.downloads.title",
            )))
            .build();
        let speed_spin = adw::SpinRow::with_range(0.0, 1_000_000.0, 512.0);
        speed_spin.set_use_markup(false);
        speed_spin.set_title(&i18n::tr("launcher_settings.downloads.speed_limit.label"));
        speed_spin.set_subtitle(&i18n::tr(
            "launcher_settings.downloads.speed_limit.description",
        ));
        speed_spin.set_value(gs.download_speed_limit.max(0) as f64);
        {
            let app2 = Arc::clone(&app);
            speed_spin.connect_value_notify(move |r| {
                let val = r.value().max(0.0) as i64;
                fischl::utils::downloader::set_global_download_speed_limit_kb(val as u64);
                app2.block_on(app2.db.update_settings_download_speed_limit(val));
            });
        }
        dl_group.add(&speed_spin);
        gen_page.add(&dl_group);

        stack.add_titled_with_icon(
            &gen_page,
            Some("general"),
            &i18n::tr("launcher_settings.tabs.general"),
            "preferences-system-symbolic",
        );

        // === TAB 2: PATHS & STORAGE ===
        let paths_page = adw::PreferencesPage::new();

        let data_group = adw::PreferencesGroup::builder()
            .title(gtk::glib::markup_escape_text(&i18n::tr("gtk_ui.data_dir_group")))
            .description(gtk::glib::markup_escape_text(&i18n::tr(
                "gtk_ui.data_dir_desc",
            )))
            .build();
        let active_data_row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&i18n::tr("gtk_ui.active_data_dir"))
            .subtitle(&app.data_dir.to_string_lossy().to_string())
            .subtitle_lines(2)
            .build();
        let open_dd_btn = gtk::Button::builder()
            .icon_name("folder-open-symbolic")
            .tooltip_text(&i18n::tr("gtk_ui.open"))
            .valign(gtk::Align::Center)
            .build();
        let change_dd_btn = gtk::Button::builder()
            .label(&i18n::tr("install_game.change"))
            .valign(gtk::Align::Center)
            .build();
        active_data_row.add_suffix(&open_dd_btn);
        active_data_row.add_suffix(&change_dd_btn);
        {
            let dd = app.data_dir.clone();
            open_dd_btn.connect_clicked(move |_| {
                shortcuts::open_uri(&format!("file://{}", dd.to_string_lossy()));
            });
        }
        {
            let app2 = Arc::clone(&app);
            let row_w = root.clone();
            let row_clone = active_data_row.clone();
            change_dd_btn.connect_clicked(move |_| {
                let win = widget_window(&row_w);
                let rw = row_w.clone();
                let rc = row_clone.clone();
                let cur = app2.data_dir.to_string_lossy().to_string();
                pick_folder(
                    win.as_ref(),
                    &i18n::tr("gtk_ui.data_dir_group"),
                    Some(&cur),
                    move |chosen| {
                        let mut cfg = config::load_config();
                        cfg.data_dir = Some(chosen.clone());
                        if let Err(e) = config::save_config(&cfg) {
                            show_alert(
                                &rw,
                                &i18n::tr("gtk_ui.error_suffix"),
                                &e.to_string(),
                                &i18n::tr("dialogs.buttons.ok"),
                            );
                            return;
                        }
                        rc.set_subtitle(&chosen);
                        show_alert(
                            &rw,
                            &i18n::tr("gtk_ui.data_dir_updated"),
                            &i18n::tr_vars("gtk_ui.data_dir_saved_body", &[("path", &chosen)]),
                            &i18n::tr("dialogs.buttons.ok"),
                        );
                    },
                );
            });
        }
        data_group.add(&active_data_row);
        paths_page.add(&data_group);

        let dir_group = adw::PreferencesGroup::builder()
            .title(gtk::glib::markup_escape_text(&i18n::tr(
                "launcher_settings.tabs.files",
            )))
            .build();
        add_settings_path_row(
            &dir_group,
            &app,
            &root,
            "default_game_path",
            &i18n::tr("launcher_settings.files.default_game_path.label"),
            &gs.default_game_path,
            false,
        );
        add_settings_path_row(
            &dir_group,
            &app,
            &root,
            "default_runner_path",
            &i18n::tr("launcher_settings.linux.default_runner_path.label"),
            &gs.default_runner_path,
            false,
        );
        add_settings_path_row(
            &dir_group,
            &app,
            &root,
            "default_runner_prefix_path",
            &i18n::tr("launcher_settings.linux.default_prefix_path.label"),
            &gs.default_runner_prefix_path,
            false,
        );
        add_settings_path_row(
            &dir_group,
            &app,
            &root,
            "xxmi_path",
            &i18n::tr("launcher_settings.files.xxmi_path.label"),
            &gs.xxmi_path,
            false,
        );
        add_settings_path_row(
            &dir_group,
            &app,
            &root,
            "fps_unlock_path",
            &i18n::tr("launcher_settings.files.fps_unlock_path.label"),
            &gs.fps_unlock_path,
            false,
        );
        add_settings_path_row(
            &dir_group,
            &app,
            &root,
            "default_dxvk_path",
            "DXVK",
            &gs.default_dxvk_path,
            false,
        );
        add_settings_path_row(
            &dir_group,
            &app,
            &root,
            "default_mangohud_config_path",
            &i18n::tr("launcher_settings.linux.mangohud_config.label"),
            &gs.default_mangohud_config_path,
            true,
        );
        paths_page.add(&dir_group);

        let cache_group = adw::PreferencesGroup::builder()
            .title(gtk::glib::markup_escape_text(&i18n::tr(
                "gtk_ui.cache_group_title",
            )))
            .build();
        let (c_bytes, c_count) = app.images.disk_stats();
        let cache_sub = i18n::tr_vars(
            "gtk_ui.cache_stats_fmt",
            &[
                ("size", &fischl::utils::prettify_bytes(c_bytes)),
                ("count", &c_count.to_string()),
            ],
        );
        let cache_row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&i18n::tr("gtk_ui.cache_row_title"))
            .subtitle(&cache_sub)
            .build();
        let clear_cache_btn = gtk::Button::builder()
            .label(&i18n::tr("gtk_ui.cache_clear_btn"))
            .valign(gtk::Align::Center)
            .sensitive(c_count > 0)
            .build();
        {
            let app_c = Arc::clone(&app);
            let row_c = cache_row.clone();
            clear_cache_btn.connect_clicked(move |b| {
                app_c.images.clear_disk_cache();
                let (nb, nc) = app_c.images.disk_stats();
                row_c.set_subtitle(&i18n::tr_vars(
                    "gtk_ui.cache_stats_fmt",
                    &[
                        ("size", &fischl::utils::prettify_bytes(nb)),
                        ("count", &nc.to_string()),
                    ],
                ));
                b.set_sensitive(nc > 0);
                app_c.emit(UiEvent::Toast(i18n::tr("gtk_ui.cache_cleared_toast")));
            });
        }
        cache_row.add_suffix(&clear_cache_btn);
        cache_group.add(&cache_row);
        paths_page.add(&cache_group);

        stack.add_titled_with_icon(
            &paths_page,
            Some("paths"),
            &i18n::tr("launcher_settings.tabs.files"),
            "folder-symbolic",
        );

        // === TAB 3: REPOSITORIES & LINUX ===
        let sys_page = adw::PreferencesPage::new();

        let repo_group = adw::PreferencesGroup::builder()
            .title(gtk::glib::markup_escape_text(&i18n::tr("sidebar.repositories")))
            .build();
        let manage_repos_row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&i18n::tr("repo_manager.title"))
            .subtitle(&i18n::tr("repo_manager.add_repo_title"))
            .activatable(true)
            .build();
        manage_repos_row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        {
            let app2 = Arc::clone(&app);
            let rw = root.clone();
            manage_repos_row.connect_activated(move |_| {
                present_repo_dialog(&rw, Arc::clone(&app2));
            });
        }
        repo_group.add(&manage_repos_row);

        let sync_repos_row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&i18n::tr("gtk_ui.refresh_repos"))
            .subtitle(&i18n::tr("gtk_ui.refresh_repos_sub"))
            .activatable(true)
            .build();
        sync_repos_row.add_suffix(&gtk::Image::from_icon_name("view-refresh-symbolic"));
        {
            let app2 = Arc::clone(&app);
            sync_repos_row.connect_activated(move |_| {
                app2.refresh_repositories_async();
                app2.emit(UiEvent::Toast(i18n::tr("gtk_ui.refreshing_repos")));
            });
        }
        repo_group.add(&sync_repos_row);
        sys_page.add(&repo_group);

        let rt_group = adw::PreferencesGroup::builder()
            .title(gtk::glib::markup_escape_text(&i18n::tr("gtk_ui.steamrt_group")))
            .description(gtk::glib::markup_escape_text(&i18n::tr(
                "gtk_ui.steamrt_group_desc",
            )))
            .build();

        let steamrt3_row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&i18n::tr("gtk_ui.steamrt3"))
            .build();
        let steamrt4_row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&i18n::tr("gtk_ui.steamrt4"))
            .build();
        rt_group.add(&steamrt3_row);
        rt_group.add(&steamrt4_row);

        let diag_row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&i18n::tr("launcher_settings.linux.steamrt3_diagnostics"))
            .activatable(true)
            .build();
        diag_row.add_suffix(&gtk::Image::from_icon_name("utilities-terminal-symbolic"));
        {
            let app2 = Arc::clone(&app);
            let rw = root.clone();
            diag_row.connect_activated(move |_| {
                run_steamrt_diag(&rw, &app2);
            });
        }
        rt_group.add(&diag_row);

        let repair_rt_row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&i18n::tr("launcher_settings.linux.repair_steamrt"))
            .subtitle(&i18n::tr("gtk_ui.steamrt_repair_sub"))
            .activatable(true)
            .build();
        repair_rt_row.add_suffix(&gtk::Image::from_icon_name("system-software-install-symbolic"));
        {
            let app2 = Arc::clone(&app);
            let rw = root.clone();
            repair_rt_row.connect_activated(move |_| {
                let a = Arc::clone(&app2);
                show_confirm(
                    &rw,
                    &i18n::tr("gtk_ui.steamrt_repair_q"),
                    &i18n::tr("gtk_ui.steamrt_repair_body"),
                    &i18n::tr("gtk_ui.cancel"),
                    &i18n::tr("launcher_settings.linux.repair_steamrt"),
                    false,
                    move || {
                        downloader::repair_steamrt(&a);
                    },
                );
            });
        }
        rt_group.add(&repair_rt_row);
        sys_page.add(&rt_group);

        stack.add_titled_with_icon(
            &sys_page,
            Some("linux"),
            &i18n::tr("gtk_ui.repos_linux_tab"),
            "application-x-executable-symbolic",
        );

        // === TAB 4: ABOUT ===
        let about_page = adw::PreferencesPage::new();
        let hero_group = adw::PreferencesGroup::new();
        let hero_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .halign(gtk::Align::Center)
            .margin_top(6)
            .margin_bottom(10)
            .build();
        let app_icon_img = gtk::Image::builder()
            .icon_name(config::APP_ID)
            .pixel_size(84)
            .build();
        let app_title_lbl = gtk::Label::builder()
            .label(config::APP_NAME)
            .css_classes(["title-1"])
            .build();
        hero_box.append(&app_icon_img);
        hero_box.append(&app_title_lbl);
        hero_group.add(&hero_box);
        about_page.add(&hero_group);

        let about_group = adw::PreferencesGroup::new();
        about_group.add(
            &adw::ActionRow::builder()
                .use_markup(false)
                .title(&i18n::tr("launcher_settings.about.version_label"))
                .subtitle(config::APP_VERSION)
                .build(),
        );
        about_group.add(
            &adw::ActionRow::builder()
                .use_markup(false)
                .title(&i18n::tr("gtk_ui.about_stack_title"))
                .subtitle("Rust • GTK4 • Libadwaita • Noctalia")
                .build(),
        );
        let gh_row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&i18n::tr("launcher_settings.about.github"))
            .subtitle(config::APP_REPO_URL)
            .activatable(true)
            .build();
        gh_row.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
        gh_row.connect_activated(|_| {
            shortcuts::open_uri(config::APP_REPO_URL);
        });
        about_group.add(&gh_row);

        let upstream_row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&i18n::tr("gtk_ui.upstream_credit"))
            .subtitle(config::UPSTREAM_REPO_URL)
            .activatable(true)
            .build();
        upstream_row.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
        upstream_row.connect_activated(|_| {
            shortcuts::open_uri(config::UPSTREAM_REPO_URL);
        });
        about_group.add(&upstream_row);
        about_page.add(&about_group);

        stack.add_titled_with_icon(
            &about_page,
            Some("about"),
            &i18n::tr("launcher_settings.tabs.about"),
            "help-about-symbolic",
        );

        let view = Self {
            widget: root,
            app,
            steamrt3_row,
            steamrt4_row,
        };
        view.refresh_steamrt();
        view
    }

    pub fn refresh_steamrt(&self) {
        let Some(gs) = self.app.get_settings() else {
            return;
        };
        let root = Path::new(&gs.default_runner_path).join("steamrt");
        update_steamrt_row(&self.steamrt3_row, &root.join("steamrt3"));
        update_steamrt_row(&self.steamrt4_row, &root.join("steamrt4"));
    }
}

fn update_steamrt_row(row: &adw::ActionRow, dir: &Path) {
    let entry = dir.join("_v2-entry-point");
    if !entry.exists() {
        row.set_subtitle(&i18n::tr("gtk_ui.steamrt_missing"));
        return;
    }
    let ver_file = dir.join("VERSIONS.txt");
    let alt_ver = dir.join("version.txt");
    let ver = std::fs::read_to_string(&alt_ver)
        .or_else(|_| std::fs::read_to_string(&ver_file))
        .ok()
        .and_then(|s| s.lines().next().map(|l| l.trim().to_string()))
        .filter(|s| !s.is_empty());

    match ver {
        Some(v) => row.set_subtitle(&i18n::tr_vars("gtk_ui.steamrt_installed", &[("ver", &v)])),
        None => row.set_subtitle(&dir.to_string_lossy()),
    }
}

fn run_steamrt_diag(parent: &impl IsA<gtk::Widget>, app: &Arc<AppCore>) {
    let Some(gs) = app.get_settings() else {
        return;
    };
    let ep = Path::new(&gs.default_runner_path).join("steamrt/steamrt3/_v2-entry-point");
    if !ep.exists() {
        show_alert(
            parent,
            &i18n::tr("gtk_ui.steamrt3"),
            &i18n::tr("gtk_ui.steamrt_missing"),
            &i18n::tr("dialogs.buttons.ok"),
        );
        return;
    }
    let ep_clone = ep.clone();
    let p_weak = parent.downgrade();
    run_async(
        app,
        async move {
            tokio::task::spawn_blocking(move || {
                let out = std::process::Command::new(ep_clone)
                    .args(["--verb=waitforexitandrun", "--", "steam-runtime-system-info"])
                    .output();
                match out {
                    Ok(o) => {
                        let s = String::from_utf8_lossy(&o.stdout).to_string();
                        if s.trim().is_empty() {
                            String::from_utf8_lossy(&o.stderr).to_string()
                        } else {
                            s
                        }
                    }
                    Err(e) => format!("Failed to run diagnostics: {e}"),
                }
            })
            .await
            .unwrap_or_default()
        },
        move |text| {
            let Some(p) = p_weak.upgrade() else {
                return;
            };
            let dlg = adw::Dialog::builder()
                .title(&i18n::tr("launcher_settings.linux.steamrt3_diagnostics"))
                .content_width(660)
                .content_height(520)
                .build();
            let tb = adw::ToolbarView::new();
            tb.add_top_bar(&adw::HeaderBar::new());
            let scroll = gtk::ScrolledWindow::builder().vexpand(true).build();
            let tv = gtk::TextView::builder()
                .editable(false)
                .monospace(true)
                .top_margin(12)
                .bottom_margin(12)
                .left_margin(12)
                .right_margin(12)
                .build();
            tv.buffer().set_text(&text);
            scroll.set_child(Some(&tv));
            tb.set_content(Some(&scroll));
            dlg.set_child(Some(&tb));
            dlg.present(Some(&p));
        },
    );
}

fn add_settings_switch(
    group: &adw::PreferencesGroup,
    app: &Arc<AppCore>,
    col: &'static str,
    title: &str,
    subtitle: Option<&str>,
    initial: bool,
) {
    let mut b = adw::SwitchRow::builder()
        .use_markup(false)
        .title(title)
        .active(initial);
    if let Some(sub) = subtitle {
        b = b.subtitle(sub);
    }
    let row = b.build();
    let app2 = Arc::clone(app);
    row.connect_active_notify(move |r| {
        app2.block_on(app2.db.update_settings_bool(col, r.is_active()));
        app2.emit(UiEvent::SettingsChanged);
    });
    group.add(&row);
}

fn add_settings_path_row(
    group: &adw::PreferencesGroup,
    app: &Arc<AppCore>,
    parent: &impl IsA<gtk::Widget>,
    col: &'static str,
    title: &str,
    initial: &str,
    is_file: bool,
) {
    let row = adw::ActionRow::builder()
        .use_markup(false)
        .title(title)
        .subtitle(initial)
        .subtitle_lines(2)
        .build();
    let open_btn = gtk::Button::builder()
        .icon_name("folder-open-symbolic")
        .tooltip_text(&i18n::tr("gtk_ui.open"))
        .valign(gtk::Align::Center)
        .build();
    let browse_btn = gtk::Button::builder()
        .label(&i18n::tr("gtk_ui.browse"))
        .valign(gtk::Align::Center)
        .build();
    row.add_suffix(&open_btn);
    row.add_suffix(&browse_btn);

    {
        let r_ref = row.clone();
        open_btn.connect_clicked(move |_| {
            if let Some(sub) = r_ref.subtitle() {
                let p = Path::new(sub.as_str());
                let target = if p.is_file() {
                    p.parent().unwrap_or(p)
                } else {
                    p
                };
                shortcuts::open_uri(&format!("file://{}", target.to_string_lossy()));
            }
        });
    }
    {
        let app2 = Arc::clone(app);
        let p_ref = parent.clone();
        let r_ref = row.clone();
        let ttl = title.to_string();
        browse_btn.connect_clicked(move |_| {
            let cur = r_ref.subtitle().map(|s| s.to_string()).unwrap_or_default();
            let win = widget_window(&p_ref);
            let app3 = Arc::clone(&app2);
            let r3 = r_ref.clone();
            let on_pick = move |chosen: String| {
                r3.set_subtitle(&chosen);
                app3.block_on(app3.db.update_settings_string(col, &chosen));
                app3.emit(UiEvent::SettingsChanged);
            };
            if is_file {
                pick_file(win.as_ref(), &ttl, Some(&cur), on_pick);
            } else {
                pick_folder(win.as_ref(), &ttl, Some(&cur), on_pick);
            }
        });
    }
    group.add(&row);
}
