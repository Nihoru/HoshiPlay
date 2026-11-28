use crate::app::{AppCore, UiEvent};
use crate::backend::{downloader, launch, runners, shortcuts};
use crate::i18n;
use crate::ui::cover_picture::CoverPicture;
use crate::ui::{
    load_cover_from_url, load_image_from_url, persist_custom_asset, pick_file, pick_folder,
    pick_image_file, show_alert, show_confirm, widget_window,
};
use gtk4 as gtk;
use gtk::prelude::*;
use libadwaita as adw;
use adw::prelude::*;
use std::path::Path;
use std::sync::Arc;

pub fn present_game_settings_dialog(
    parent: &impl IsA<gtk::Widget>,
    app: Arc<AppCore>,
    install_id: String,
) {
    let Some(inst) = app.get_install(&install_id) else {
        return;
    };
    let gm = app.get_game_manifest_by_id(&inst.manifest_id);

    let dlg = adw::PreferencesDialog::builder()
        .title(&format!("{} — {}", inst.name, i18n::tr("action_bar.game_settings_tooltip")))
        .content_width(680)
        .content_height(680)
        .build();

    // === PAGE 1: GENERAL ===
    let general_page = adw::PreferencesPage::builder()
        .title(&i18n::tr("game_settings.tabs.general"))
        .icon_name("preferences-system-symbolic")
        .build();

    let info_group = adw::PreferencesGroup::builder()
        .title(gtk::glib::markup_escape_text(&i18n::tr(
            "game_settings.general.title",
        )))
        .build();

    let name_row = adw::EntryRow::builder()
        .use_markup(false)
        .title(&i18n::tr("gtk_ui.install_display_name"))
        .text(&inst.name)
        .show_apply_button(true)
        .build();
    {
        let app2 = Arc::clone(&app);
        let iid = inst.id.clone();
        name_row.connect_apply(move |row| {
            let new_name = row.text().trim().to_string();
            if new_name.is_empty() {
                return;
            }
            app2.block_on(app2.db.update_install_string(&iid, "name", &new_name));
            shortcuts::sync_desktop_shortcut(&app2, &iid, &new_name);
            app2.emit(UiEvent::InstallsChanged);
            app2.emit(UiEvent::Toast("OK".to_string()));
        });
    }
    info_group.add(&name_row);

    let dir_row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&i18n::tr("game_settings.general.install_location.label"))
        .subtitle(&inst.directory)
        .subtitle_lines(2)
        .build();
    let move_btn = gtk::Button::builder()
        .label(&i18n::tr("gtk_ui.change_move"))
        .valign(gtk::Align::Center)
        .build();
    let open_dir_btn = gtk::Button::builder()
        .icon_name("folder-open-symbolic")
        .tooltip_text(&i18n::tr("game_settings.manage.open_game_folder"))
        .valign(gtk::Align::Center)
        .build();
    dir_row.add_suffix(&open_dir_btn);
    dir_row.add_suffix(&move_btn);
    info_group.add(&dir_row);

    {
        let app2 = Arc::clone(&app);
        let iid = inst.id.clone();
        let mid = inst.manifest_id.clone();
        open_dir_btn.connect_clicked(move |_| {
            shortcuts::open_folder(&app2, &mid, &iid, "", "install");
        });
    }
    wire_relocate_folder_button(
        &move_btn,
        &dlg,
        &dir_row,
        &app,
        &inst.id,
        inst.directory.clone(),
        &i18n::tr("game_settings.general.install_location.label"),
        "gtk_ui.move_game_body",
        false,
    );

    if gm.is_none() {
        let exe_row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&i18n::tr("gtk_ui.custom_exe_label"))
            .subtitle(if inst.custom_exe.is_empty() {
                i18n::tr("gtk_ui.custom_not_selected")
            } else {
                inst.custom_exe.clone()
            })
            .subtitle_lines(2)
            .build();
        let exe_pick_btn = gtk::Button::builder()
            .label(&i18n::tr("gtk_ui.browse"))
            .valign(gtk::Align::Center)
            .build();
        exe_row.add_suffix(&exe_pick_btn);
        {
            let app2 = Arc::clone(&app);
            let iid = inst.id.clone();
            let row_w = exe_row.clone();
            let dlg_w = dlg.clone();
            let init_dir = if !inst.custom_exe.is_empty() {
                inst.custom_exe.clone()
            } else {
                inst.directory.clone()
            };
            exe_pick_btn.connect_clicked(move |_| {
                let win = widget_window(&dlg_w);
                let app3 = Arc::clone(&app2);
                let id3 = iid.clone();
                let r3 = row_w.clone();
                pick_file(win.as_ref(), &i18n::tr("gtk_ui.custom_exe_label"), Some(&init_dir), move |p| {
                    app3.block_on(app3.db.update_install_string(&id3, "custom_exe", &p));
                    r3.set_subtitle(&p);
                    app3.emit(UiEvent::InstallsChanged);
                });
            });
        }
        info_group.add(&exe_row);
    }

    // Custom Icon & Cover rows (available for custom and official games)
    {
        let fallback_icon = gm
            .as_ref()
            .map(|g| g.assets.game_icon.clone())
            .unwrap_or_default();
        let cur_icon_display = if inst.game_icon.is_empty() {
            fallback_icon.clone()
        } else {
            inst.game_icon.clone()
        };
        let icon_row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&i18n::tr("gtk_ui.custom_icon_label"))
            .subtitle(if inst.game_icon.is_empty() {
                i18n::tr("gtk_ui.custom_default_asset")
            } else {
                inst.game_icon.clone()
            })
            .subtitle_lines(1)
            .build();
        let icon_thumb = gtk::Image::builder()
            .pixel_size(28)
            .valign(gtk::Align::Center)
            .build();
        load_image_from_url(&app, &icon_thumb, cur_icon_display);
        let icon_clear_btn = gtk::Button::builder()
            .icon_name("edit-clear-symbolic")
            .tooltip_text(&i18n::tr("gtk_ui.live_log_clear"))
            .css_classes(["flat"])
            .valign(gtk::Align::Center)
            .visible(!inst.game_icon.is_empty() && inst.game_icon != fallback_icon)
            .build();
        let icon_pick_btn = gtk::Button::builder()
            .label(&i18n::tr("gtk_ui.browse"))
            .valign(gtk::Align::Center)
            .build();
        icon_row.add_prefix(&icon_thumb);
        icon_row.add_suffix(&icon_clear_btn);
        icon_row.add_suffix(&icon_pick_btn);
        {
            let app2 = Arc::clone(&app);
            let iid = inst.id.clone();
            let row_w = icon_row.clone();
            let th_w = icon_thumb.clone();
            let clr_w = icon_clear_btn.clone();
            let dlg_w = dlg.clone();
            let init_icon = inst.game_icon.clone();
            icon_pick_btn.connect_clicked(move |_| {
                let win = widget_window(&dlg_w);
                let app3 = Arc::clone(&app2);
                let id3 = iid.clone();
                let r3 = row_w.clone();
                let th3 = th_w.clone();
                let clr3 = clr_w.clone();
                let init_opt = if init_icon.is_empty() { None } else { Some(init_icon.as_str()) };
                pick_image_file(win.as_ref(), &i18n::tr("gtk_ui.custom_icon_label"), init_opt, move |p| {
                    let stored = persist_custom_asset(&app3.data_dir, &id3, "icon", &p);
                    app3.block_on(app3.db.update_install_string(&id3, "game_icon", &stored));
                    r3.set_subtitle(&stored);
                    load_image_from_url(&app3, &th3, stored);
                    clr3.set_visible(true);
                    app3.emit(UiEvent::InstallsChanged);
                });
            });
        }
        {
            let app2 = Arc::clone(&app);
            let iid = inst.id.clone();
            let row_w = icon_row.clone();
            let th_w = icon_thumb.clone();
            let fb = fallback_icon;
            icon_clear_btn.connect_clicked(move |b| {
                app2.block_on(app2.db.update_install_string(&iid, "game_icon", &fb));
                row_w.set_subtitle(&i18n::tr("gtk_ui.custom_default_asset"));
                load_image_from_url(&app2, &th_w, fb.clone());
                b.set_visible(false);
                app2.emit(UiEvent::InstallsChanged);
            });
        }
        info_group.add(&icon_row);

        let fallback_cover = gm
            .as_ref()
            .map(|g| g.assets.game_background.clone())
            .unwrap_or_default();
        let cur_cover_display = if inst.game_background.is_empty() {
            fallback_cover.clone()
        } else {
            inst.game_background.clone()
        };
        let cover_row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&i18n::tr("gtk_ui.custom_cover_label"))
            .subtitle(if inst.game_background.is_empty() {
                i18n::tr("gtk_ui.custom_not_selected")
            } else {
                inst.game_background.clone()
            })
            .subtitle_lines(1)
            .build();
        let cover_thumb = CoverPicture::new(56, 56, 32);
        cover_thumb.set_valign(gtk::Align::Center);
        load_cover_from_url(&app, &cover_thumb, cur_cover_display);
        let cover_clear_btn = gtk::Button::builder()
            .icon_name("edit-clear-symbolic")
            .tooltip_text(&i18n::tr("gtk_ui.live_log_clear"))
            .css_classes(["flat"])
            .valign(gtk::Align::Center)
            .visible(!inst.game_background.is_empty() && inst.game_background != fallback_cover)
            .build();
        let cover_pick_btn = gtk::Button::builder()
            .label(&i18n::tr("gtk_ui.browse"))
            .valign(gtk::Align::Center)
            .build();
        cover_row.add_prefix(&cover_thumb);
        cover_row.add_suffix(&cover_clear_btn);
        cover_row.add_suffix(&cover_pick_btn);
        {
            let app2 = Arc::clone(&app);
            let iid = inst.id.clone();
            let row_w = cover_row.clone();
            let th_w = cover_thumb.clone();
            let clr_w = cover_clear_btn.clone();
            let dlg_w = dlg.clone();
            let init_cov = inst.game_background.clone();
            cover_pick_btn.connect_clicked(move |_| {
                let win = widget_window(&dlg_w);
                let app3 = Arc::clone(&app2);
                let id3 = iid.clone();
                let r3 = row_w.clone();
                let th3 = th_w.clone();
                let clr3 = clr_w.clone();
                let init_opt = if init_cov.is_empty() { None } else { Some(init_cov.as_str()) };
                pick_image_file(win.as_ref(), &i18n::tr("gtk_ui.custom_cover_label"), init_opt, move |p| {
                    let stored = persist_custom_asset(&app3.data_dir, &id3, "cover", &p);
                    app3.block_on(app3.db.update_install_string(&id3, "game_background", &stored));
                    r3.set_subtitle(&stored);
                    load_cover_from_url(&app3, &th3, stored);
                    clr3.set_visible(true);
                    app3.emit(UiEvent::InstallsChanged);
                });
            });
        }
        {
            let app2 = Arc::clone(&app);
            let iid = inst.id.clone();
            let row_w = cover_row.clone();
            let th_w = cover_thumb.clone();
            let fb = fallback_cover;
            cover_clear_btn.connect_clicked(move |b| {
                app2.block_on(app2.db.update_install_string(&iid, "game_background", &fb));
                row_w.set_subtitle(&i18n::tr("gtk_ui.custom_default_asset"));
                load_cover_from_url(&app2, &th_w, fb.clone());
                b.set_visible(false);
                app2.emit(UiEvent::InstallsChanged);
            });
        }
        info_group.add(&cover_row);
    }

    if let Some(ref gmf) = gm {
        if let Some(ver) = gmf
            .game_versions
            .iter()
            .find(|v| v.metadata.version == inst.version)
        {
            let mut langs: Vec<String> = Vec::new();
            for a in &ver.audio.full {
                if !a.language.is_empty() && !langs.contains(&a.language) {
                    langs.push(a.language.clone());
                }
            }
            if !langs.is_empty() {
                let model =
                    gtk::StringList::new(&langs.iter().map(String::as_str).collect::<Vec<_>>());
                let audio_row = adw::ComboRow::builder()
                    .use_markup(false)
                    .title(&i18n::tr("gtk_ui.voice_audio_lang"))
                    .model(&model)
                    .build();
                if let Some(idx) = langs.iter().position(|l| *l == inst.audio_langs) {
                    audio_row.set_selected(idx as u32);
                }
                let app2 = Arc::clone(&app);
                let iid = inst.id.clone();
                audio_row.connect_selected_notify(move |row| {
                    if let Some(val) = langs.get(row.selected() as usize) {
                        app2.block_on(app2.db.update_install_string(&iid, "audio_langs", val));
                        app2.emit(UiEvent::InstallsChanged);
                    }
                });
                info_group.add(&audio_row);
            }
        }
    }
    general_page.add(&info_group);

    let behavior_group = adw::PreferencesGroup::builder()
        .title(gtk::glib::markup_escape_text(&i18n::tr(
            "gtk_ui.updates_integration",
        )))
        .build();
    add_install_switch(
        &behavior_group,
        &app,
        &inst.id,
        "ignore_updates",
        &i18n::tr("game_settings.general.skip_version_checks.label"),
        Some(&i18n::tr("game_settings.general.skip_version_checks.description")),
        inst.ignore_updates,
    );
    add_install_switch(
        &behavior_group,
        &app,
        &inst.id,
        "skip_hash_check",
        &i18n::tr("game_settings.general.skip_hash_validation.label"),
        Some(&i18n::tr("game_settings.general.skip_hash_validation.description")),
        inst.skip_hash_check,
    );
    add_install_switch(
        &behavior_group,
        &app,
        &inst.id,
        "show_discord_rpc",
        &i18n::tr("game_settings.general.discord_rpc.label"),
        Some(&i18n::tr("game_settings.general.discord_rpc.description")),
        inst.show_discord_rpc,
    );
    add_install_switch(
        &behavior_group,
        &app,
        &inst.id,
        "disable_system_idle",
        &i18n::tr("game_settings.launch.prevent_idle.label"),
        Some(&i18n::tr("game_settings.launch.prevent_idle.description")),
        inst.disable_system_idle,
    );
    general_page.add(&behavior_group);

    let maint_group = adw::PreferencesGroup::builder()
        .title(gtk::glib::markup_escape_text(&i18n::tr(
            "gtk_ui.shortcuts_maintenance",
        )))
        .build();

    let repair_row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&i18n::tr("game_settings.manage.repair_game"))
        .subtitle(&i18n::tr("game_settings.manage.repair_game.description"))
        .activatable(true)
        .build();
    repair_row.add_suffix(&gtk::Image::from_icon_name("system-software-install-symbolic"));
    {
        let app2 = Arc::clone(&app);
        let iid = inst.id.clone();
        let d_p = dlg.clone();
        repair_row.connect_activated(move |_| {
            let a = Arc::clone(&app2);
            let id = iid.clone();
            show_confirm(
                &d_p,
                &i18n::tr("gtk_ui.repair_confirm_q"),
                &i18n::tr("gtk_ui.repair_confirm_body"),
                &i18n::tr("gtk_ui.cancel"),
                &i18n::tr("gtk_ui.start_repair"),
                false,
                move || {
                    let _ = downloader::enqueue_game_repair(&a, &id);
                },
            );
        });
    }
    maint_group.add(&repair_row);

    let desktop_row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&i18n::tr("gtk_ui.desktop_shortcut_title"))
        .subtitle(&i18n::tr("gtk_ui.desktop_shortcut_sub"))
        .build();
    let desktop_exists = shortcuts::desktop_shortcut_exists(&inst);
    let desktop_btn_label = if desktop_exists {
        i18n::tr("context_menu.remove_from_desktop")
    } else {
        i18n::tr("context_menu.add_to_desktop")
    };
    let desktop_btn = gtk::Button::builder()
        .label(&desktop_btn_label)
        .valign(gtk::Align::Center)
        .build();
    desktop_row.add_suffix(&desktop_btn);
    {
        let app2 = Arc::clone(&app);
        let iid = inst.id.clone();
        desktop_btn.connect_clicked(move |btn| {
            let cur_inst = app2.get_install(&iid);
            let exists = cur_inst.as_ref().map_or(false, shortcuts::desktop_shortcut_exists);
            if exists {
                shortcuts::remove_shortcut(&app2, &iid, "desktop");
                btn.set_label(&i18n::tr("context_menu.add_to_desktop"));
            } else {
                shortcuts::add_shortcut(&app2, &iid, "desktop");
                btn.set_label(&i18n::tr("context_menu.remove_from_desktop"));
            }
        });
    }
    maint_group.add(&desktop_row);

    if !inst.steam_imported {
        let steam_row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&i18n::tr("gtk_ui.steam_shortcut_title"))
            .subtitle(&i18n::tr("gtk_ui.steam_shortcut_sub"))
            .build();
        let steam_btn_label = if inst.shortcut_is_steam {
            i18n::tr("context_menu.remove_from_steam")
        } else {
            i18n::tr("context_menu.add_to_steam")
        };
        let steam_btn = gtk::Button::builder()
            .label(&steam_btn_label)
            .valign(gtk::Align::Center)
            .build();
        steam_row.add_suffix(&steam_btn);
        {
            let app2 = Arc::clone(&app);
            let iid = inst.id.clone();
            steam_btn.connect_clicked(move |btn| {
                let is_added = app2
                    .get_install(&iid)
                    .map(|i| i.shortcut_is_steam)
                    .unwrap_or(false);
                if is_added {
                    shortcuts::remove_shortcut(&app2, &iid, "steam");
                    btn.set_label(&i18n::tr("context_menu.add_to_steam"));
                } else {
                    shortcuts::add_shortcut(&app2, &iid, "steam");
                    btn.set_label(&i18n::tr("context_menu.remove_from_steam"));
                }
            });
        }
        maint_group.add(&steam_row);
    }

    if let Some(ref gmf) = gm {
        if matches!(
            gmf.biz.as_str(),
            "hk4e_global" | "hkrpg_global" | "nap_global"
        ) {
            let wish_row = adw::ActionRow::builder()
                .use_markup(false)
                .title(&i18n::tr("game_settings.manage.copy_pullurl"))
                .subtitle(&i18n::tr("game_settings.manage.copy_pullurl.description"))
                .build();
            let auth_btn = gtk::Button::builder()
                .label(&i18n::tr("game_settings.manage.copy_authkey"))
                .valign(gtk::Align::Center)
                .build();
            let url_btn = gtk::Button::builder()
                .label(&i18n::tr("game_settings.manage.copy_pullurl"))
                .valign(gtk::Align::Center)
                .build();
            wish_row.add_suffix(&auth_btn);
            wish_row.add_suffix(&url_btn);
            {
                let app2 = Arc::clone(&app);
                let iid = inst.id.clone();
                let d_p = dlg.clone();
                auth_btn.connect_clicked(move |_| {
                    if let Some(val) = shortcuts::extract_auth_value(&app2, &iid, "authkey") {
                        if let Some(disp) = gtk::gdk::Display::default() {
                            disp.clipboard().set_text(&val);
                        }
                        app2.emit(UiEvent::Toast(i18n::tr(
                            "game_settings.manage.copy_authkey.copied",
                        )));
                    } else {
                        show_alert(
                            &d_p,
                            &i18n::tr("game_settings.manage.copy_authkey.failed"),
                            &i18n::tr("game_settings.manage.copy_authkey.failed_description"),
                            &i18n::tr("dialogs.buttons.ok"),
                        );
                    }
                });
            }
            {
                let app2 = Arc::clone(&app);
                let iid = inst.id.clone();
                let d_p = dlg.clone();
                url_btn.connect_clicked(move |_| {
                    if let Some(val) = shortcuts::extract_auth_value(&app2, &iid, "pullurl") {
                        if let Some(disp) = gtk::gdk::Display::default() {
                            disp.clipboard().set_text(&val);
                        }
                        app2.emit(UiEvent::Toast(i18n::tr(
                            "game_settings.manage.copy_pullurl.copied",
                        )));
                    } else {
                        show_alert(
                            &d_p,
                            &i18n::tr("game_settings.manage.copy_pullurl.failed"),
                            &i18n::tr("game_settings.manage.copy_pullurl.failed_description"),
                            &i18n::tr("dialogs.buttons.ok"),
                        );
                    }
                });
            }
            maint_group.add(&wish_row);
        }
    }

    general_page.add(&maint_group);
    dlg.add(&general_page);

    // === PAGE 2: LAUNCH & TOOLS ===
    let launch_page = adw::PreferencesPage::builder()
        .title(&i18n::tr("game_settings.tabs.launch"))
        .icon_name("media-playback-start-symbolic")
        .build();

    let cmd_group = adw::PreferencesGroup::builder()
        .title(gtk::glib::markup_escape_text(&i18n::tr(
            "game_settings.launch.title",
        )))
        .build();

    add_install_entry(
        &cmd_group,
        &app,
        &inst.id,
        "launch_args",
        &i18n::tr("game_settings.launch.args.label"),
        &inst.launch_args,
    );
    add_install_entry(
        &cmd_group,
        &app,
        &inst.id,
        "env_vars",
        &format!(
            "{} (KEY=VALUE;KEY2=VALUE2)",
            i18n::tr("game_settings.launch.env_vars.label")
        ),
        &inst.env_vars,
    );
    add_install_entry(
        &cmd_group,
        &app,
        &inst.id,
        "pre_launch_command",
        &i18n::tr("game_settings.launch.pre_launch_cmd.label"),
        &inst.pre_launch_command,
    );
    add_install_entry(
        &cmd_group,
        &app,
        &inst.id,
        "launch_command",
        &format!(
            "{} (%command%)",
            i18n::tr("game_settings.launch.custom_launch_cmd.label")
        ),
        &inst.launch_command,
    );

    if let Some(ref gmf) = gm {
        if gmf.extra.switches.graphics_api && !gmf.extra.graphics_api_options.options.is_empty() {
            let opts = gmf.extra.graphics_api_options.options.clone();
            let labels: Vec<String> = opts.iter().map(|o| o.name.clone()).collect();
            let model = gtk::StringList::new(&labels.iter().map(String::as_str).collect::<Vec<_>>());
            let gfx_row = adw::ComboRow::builder()
                .use_markup(false)
                .title(&i18n::tr("game_settings.launch.graphics_api.label"))
                .model(&model)
                .build();
            let cur_val = if inst.graphics_api.is_empty() {
                gmf.extra.graphics_api_options.default.clone()
            } else {
                inst.graphics_api.clone()
            };
            if let Some(idx) = opts.iter().position(|o| o.value == cur_val) {
                gfx_row.set_selected(idx as u32);
            }
            let app2 = Arc::clone(&app);
            let iid = inst.id.clone();
            gfx_row.connect_selected_notify(move |row| {
                if let Some(opt) = opts.get(row.selected() as usize) {
                    app2.block_on(app2.db.update_install_string(&iid, "graphics_api", &opt.value));
                    app2.emit(UiEvent::InstallsChanged);
                }
            });
            cmd_group.add(&gfx_row);
        }
    }
    launch_page.add(&cmd_group);

    let perf_group = adw::PreferencesGroup::builder()
        .title(gtk::glib::markup_escape_text(&i18n::tr(
            "game_settings.tabs.linux",
        )))
        .build();
    add_install_switch(
        &perf_group,
        &app,
        &inst.id,
        "use_gamemode",
        &i18n::tr("game_settings.linux.gamemode.label"),
        Some(&i18n::tr("game_settings.linux.gamemode.description")),
        inst.use_gamemode,
    );
    add_install_switch(
        &perf_group,
        &app,
        &inst.id,
        "use_mangohud",
        &i18n::tr("game_settings.linux.mangohud.label"),
        Some(&i18n::tr("game_settings.linux.mangohud.description")),
        inst.use_mangohud,
    );

    let mango_cfg_row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&i18n::tr("game_settings.linux.mangohud_config.label"))
        .subtitle(&inst.mangohud_config_path)
        .subtitle_lines(2)
        .build();
    let mango_btn = gtk::Button::builder()
        .icon_name("document-open-symbolic")
        .valign(gtk::Align::Center)
        .build();
    mango_cfg_row.add_suffix(&mango_btn);
    {
        let app2 = Arc::clone(&app);
        let iid = inst.id.clone();
        let cur = inst.mangohud_config_path.clone();
        let r = mango_cfg_row.clone();
        let dp = dlg.clone();
        mango_btn.connect_clicked(move |_| {
            let win = widget_window(&dp);
            let app3 = Arc::clone(&app2);
            let iid3 = iid.clone();
            let r3 = r.clone();
            pick_file(
                win.as_ref(),
                &i18n::tr("game_settings.linux.mangohud_config.label"),
                Some(&cur),
                move |path| {
                    r3.set_subtitle(&path);
                    app3.block_on(
                        app3.db
                            .update_install_string(&iid3, "mangohud_config_path", &path),
                    );
                    app3.emit(UiEvent::InstallsChanged);
                },
            );
        });
    }
    perf_group.add(&mango_cfg_row);

    add_install_switch(
        &perf_group,
        &app,
        &inst.id,
        "use_gamescope",
        &i18n::tr("game_settings.linux.gamescope.label"),
        Some(&i18n::tr("game_settings.linux.gamescope.description")),
        inst.use_gamescope,
    );
    add_install_entry(
        &perf_group,
        &app,
        &inst.id,
        "gamescope_args",
        &i18n::tr("game_settings.linux.gamescope_args.label"),
        &inst.gamescope_args,
    );

    if gm.as_ref().map(|g| g.extra.switches.fps_unlocker).unwrap_or(false) {
        let gmf = gm.as_ref().unwrap();
        let fps_sw = adw::SwitchRow::builder()
            .use_markup(false)
            .title(&i18n::tr("game_settings.fps_unlocker.enable.label"))
            .subtitle(&i18n::tr("game_settings.fps_unlocker.enable.description"))
            .active(inst.use_fps_unlock)
            .build();
        let app2 = Arc::clone(&app);
        let iid = inst.id.clone();
        let exe_f = gmf.paths.exe_filename.clone();
        fps_sw.connect_active_notify(move |row| {
            let en = row.is_active();
            app2.block_on(app2.db.update_install_bool(&iid, "use_fps_unlock", en));
            if en {
                downloader::ensure_extras_for_install(&app2, &exe_f, false, true);
            }
            app2.emit(UiEvent::InstallsChanged);
        });
        perf_group.add(&fps_sw);

        if !gmf.extra.fps_unlock_options.is_empty() {
            let fps_opts = gmf.extra.fps_unlock_options.clone();
            let model =
                gtk::StringList::new(&fps_opts.iter().map(String::as_str).collect::<Vec<_>>());
            let fps_row = adw::ComboRow::builder()
                .use_markup(false)
                .title(&i18n::tr("game_settings.fps_unlocker.target.label"))
                .model(&model)
                .build();
            if let Some(idx) = fps_opts.iter().position(|f| *f == inst.fps_value) {
                fps_row.set_selected(idx as u32);
            }
            let app2 = Arc::clone(&app);
            let iid = inst.id.clone();
            fps_row.connect_selected_notify(move |row| {
                if let Some(val) = fps_opts.get(row.selected() as usize) {
                    app2.block_on(app2.db.update_install_string(&iid, "fps_value", val));
                    app2.emit(UiEvent::InstallsChanged);
                }
            });
            perf_group.add(&fps_row);
        } else {
            add_install_entry(
                &perf_group,
                &app,
                &inst.id,
                "fps_value",
                &i18n::tr("game_settings.fps_unlocker.target.label"),
                &inst.fps_value,
            );
        }
    }

    launch_page.add(&perf_group);
    dlg.add(&launch_page);

    // === PAGE 3: XXMI ===
    if gm.as_ref().map(|g| g.extra.switches.xxmi).unwrap_or(false) {
        let gmf = gm.as_ref().unwrap();
        let xxmi_page = adw::PreferencesPage::builder()
            .title(&i18n::tr("game_settings.tabs.xxmi"))
            .icon_name("applications-graphics-symbolic")
            .build();

        let xx_group = adw::PreferencesGroup::builder()
            .title(gtk::glib::markup_escape_text(&i18n::tr(
                "game_settings.xxmi.title",
            )))
            .build();

        let use_xxmi = adw::SwitchRow::builder()
            .use_markup(false)
            .title(&i18n::tr("game_settings.xxmi.enable.label"))
            .subtitle(&i18n::tr("game_settings.xxmi.enable.description"))
            .active(inst.use_xxmi)
            .build();
        {
            let app2 = Arc::clone(&app);
            let iid = inst.id.clone();
            let exe_f = gmf.paths.exe_filename.clone();
            use_xxmi.connect_active_notify(move |row| {
                let en = row.is_active();
                app2.block_on(app2.db.update_install_bool(&iid, "use_xxmi", en));
                if en {
                    downloader::ensure_extras_for_install(&app2, &exe_f, true, false);
                }
                app2.emit(UiEvent::InstallsChanged);
            });
        }
        xx_group.add(&use_xxmi);

        let xx = inst.xxmi_config.0.clone();
        let hunting_row = adw::SwitchRow::builder()
            .use_markup(false)
            .title(&i18n::tr("game_settings.xxmi.hunting_mode.label"))
            .subtitle(&i18n::tr("game_settings.xxmi.hunting_mode.description"))
            .active(xx.hunting_mode > 0)
            .build();
        let dump_row = adw::SwitchRow::builder()
            .use_markup(false)
            .title(&i18n::tr("game_settings.xxmi.dump_shaders.label"))
            .subtitle(&i18n::tr("game_settings.xxmi.dump_shaders.description"))
            .active(xx.dump_shaders)
            .build();
        let admin_row = adw::SwitchRow::builder()
            .use_markup(false)
            .title(&i18n::tr("gtk_ui.xxmi_require_admin"))
            .active(xx.require_admin)
            .build();
        let cache_row = adw::SwitchRow::builder()
            .use_markup(false)
            .title(&i18n::tr("game_settings.xxmi.cache_shaders.label"))
            .subtitle(&i18n::tr("game_settings.xxmi.cache_shaders.description"))
            .active(xx.cache_shaders > 0)
            .build();
        let init_delay = adw::SpinRow::with_range(0.0, 10000.0, 50.0);
        init_delay.set_title(&i18n::tr("gtk_ui.xxmi_dll_init_delay"));
        init_delay.set_value(xx.dll_init_delay as f64);

        let close_delay = adw::SpinRow::with_range(0.0, 10000.0, 50.0);
        close_delay.set_title(&i18n::tr("gtk_ui.xxmi_close_delay"));
        close_delay.set_value(xx.close_delay as f64);

        let warn_spin = adw::SpinRow::with_range(0.0, 5.0, 1.0);
        warn_spin.set_use_markup(false);
        warn_spin.set_title(&i18n::tr("game_settings.xxmi.show_warnings.label"));
        warn_spin.set_value(xx.show_warnings as f64);

        let save_xxmi = {
            let app2 = Arc::clone(&app);
            let iid = inst.id.clone();
            let h = hunting_row.clone();
            let d = dump_row.clone();
            let a = admin_row.clone();
            let c = cache_row.clone();
            let idl = init_delay.clone();
            let cdl = close_delay.clone();
            let w = warn_spin.clone();
            move || {
                let cfg = crate::models::XXMISettings {
                    hunting_mode: if h.is_active() { 1 } else { 0 },
                    require_admin: a.is_active(),
                    dll_init_delay: idl.value() as u64,
                    close_delay: cdl.value() as u64,
                    show_warnings: w.value() as u64,
                    dump_shaders: d.is_active(),
                    cache_shaders: if c.is_active() { 1 } else { 0 },
                };
                app2.block_on(
                    app2.db
                        .update_install_xxmi_config(&iid, sqlx::types::Json(cfg)),
                );
                app2.emit(UiEvent::InstallsChanged);
            }
        };

        let s1 = save_xxmi.clone();
        hunting_row.connect_active_notify(move |_| s1());
        let s2 = save_xxmi.clone();
        dump_row.connect_active_notify(move |_| s2());
        let s3 = save_xxmi.clone();
        admin_row.connect_active_notify(move |_| s3());
        let s4 = save_xxmi.clone();
        cache_row.connect_active_notify(move |_| s4());
        let s5 = save_xxmi.clone();
        init_delay.connect_value_notify(move |_| s5());
        let s6 = save_xxmi.clone();
        close_delay.connect_value_notify(move |_| s6());
        let s7 = save_xxmi;
        warn_spin.connect_value_notify(move |_| s7());

        xx_group.add(&hunting_row);
        xx_group.add(&cache_row);
        xx_group.add(&dump_row);
        xx_group.add(&admin_row);
        xx_group.add(&init_delay);
        xx_group.add(&close_delay);
        xx_group.add(&warn_spin);

        let open_xxmi = adw::ActionRow::builder()
            .use_markup(false)
            .title(&i18n::tr("game_settings.manage.open_mods_folder"))
            .subtitle(&i18n::tr("game_settings.manage.open_mods_folder.description"))
            .activatable(true)
            .build();
        open_xxmi.add_suffix(&gtk::Image::from_icon_name("folder-open-symbolic"));
        {
            let app2 = Arc::clone(&app);
            let iid = inst.id.clone();
            let mid = inst.manifest_id.clone();
            open_xxmi.connect_activated(move |_| {
                shortcuts::open_folder(&app2, &mid, &iid, "", "mods");
            });
        }
        xx_group.add(&open_xxmi);
        xxmi_page.add(&xx_group);
        dlg.add(&xxmi_page);
    }

    // === PAGE 4: LINUX / COMPATIBILITY ===
    let linux_page = adw::PreferencesPage::builder()
        .title(&i18n::tr("game_settings.linux.title"))
        .icon_name("application-x-executable-symbolic")
        .build();

    let runner_group = adw::PreferencesGroup::builder()
        .title(gtk::glib::markup_escape_text(&i18n::tr(
            "game_settings.linux.runner_version.label",
        )))
        .build();

    let biz_opt = gm.as_ref().map(|g| g.biz.as_str());
    let installed_runners = runners::list_installed_runners(&app);
    let compat_manifests = app.get_compatibility_manifests(biz_opt);
    let inst_tag = i18n::tr("runners_page.installed_label");
    let mut r_versions: Vec<String> = Vec::new();
    let mut r_labels: Vec<String> = Vec::new();
    if gm.is_none() {
        r_versions.push("native".to_string());
        r_labels.push(i18n::tr("gtk_ui.custom_mode_native"));
    }
    if !inst.runner_version.is_empty() && inst.runner_version != "none" && inst.runner_version != "native" {
        r_versions.push(inst.runner_version.clone());
        let is_inst = installed_runners
            .iter()
            .any(|ir| ir.version == inst.runner_version && ir.is_installed);
        r_labels.push(if is_inst {
            format!("{} ({inst_tag})", inst.runner_version)
        } else {
            inst.runner_version.clone()
        });
    }
    for ir in &installed_runners {
        if ir.is_installed && !r_versions.contains(&ir.version) {
            r_versions.push(ir.version.clone());
            r_labels.push(format!("{} ({inst_tag})", ir.version));
        }
    }
    for rm in &compat_manifests {
        for rv in &rm.versions {
            if !r_versions.contains(&rv.version) {
                r_versions.push(rv.version.clone());
                r_labels.push(rv.version.clone());
            }
        }
    }

    let r_model = gtk::StringList::new(&r_labels.iter().map(String::as_str).collect::<Vec<_>>());
    let runner_combo = adw::ComboRow::builder()
        .use_markup(false)
        .title(&i18n::tr("game_settings.linux.runner_version.label"))
        .model(&r_model)
        .build();
    if let Some(idx) = r_versions.iter().position(|v| *v == inst.runner_version) {
        runner_combo.set_selected(idx as u32);
    }
    {
        let app2 = Arc::clone(&app);
        let iid = inst.id.clone();
        let r_vers = r_versions.clone();
        runner_combo.connect_selected_notify(move |row| {
            let Some(chosen) = r_vers.get(row.selected() as usize) else {
                return;
            };
            if chosen == "native" {
                app2.block_on(async {
                    app2.db
                        .update_install_string(&iid, "runner_version", "native")
                        .await;
                    app2.db
                        .update_install_string(&iid, "runner_path", "")
                        .await;
                });
                app2.emit(UiEvent::InstallsChanged);
                return;
            }
            let gs = app2.get_settings().unwrap_or_default();
            let existing = app2.block_on(app2.db.get_installed_runner_info_by_version(chosen));
            let rpath = existing
                .as_ref()
                .map(|r| r.runner_path.clone())
                .unwrap_or_else(|| {
                    Path::new(&gs.default_runner_path)
                        .join(chosen)
                        .to_string_lossy()
                        .to_string()
                });
            if existing.as_ref().map_or(true, |r| !r.is_installed) {
                runners::add_installed_runner(&app2, chosen);
            }
            app2.block_on(async {
                app2.db
                    .update_install_string(&iid, "runner_version", chosen)
                    .await;
                app2.db
                    .update_install_string(&iid, "runner_path", &rpath)
                    .await;
            });
            app2.emit(UiEvent::InstallsChanged);
        });
    }
    runner_group.add(&runner_combo);

    let prefix_row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&i18n::tr("game_settings.linux.prefix_location.label"))
        .subtitle(&inst.runner_prefix)
        .subtitle_lines(2)
        .build();
    let pref_open_btn = gtk::Button::builder()
        .icon_name("folder-open-symbolic")
        .tooltip_text(&i18n::tr("game_settings.manage.open_prefix_folder"))
        .valign(gtk::Align::Center)
        .build();
    let pref_pick_btn = gtk::Button::builder()
        .label(&i18n::tr("gtk_ui.change_move"))
        .valign(gtk::Align::Center)
        .build();
    prefix_row.add_suffix(&pref_open_btn);
    prefix_row.add_suffix(&pref_pick_btn);
    {
        let app2 = Arc::clone(&app);
        let iid = inst.id.clone();
        let mid = inst.manifest_id.clone();
        pref_open_btn.connect_clicked(move |_| {
            shortcuts::open_folder(&app2, &mid, &iid, "", "runner_prefix");
        });
    }
    wire_relocate_folder_button(
        &pref_pick_btn,
        &dlg,
        &prefix_row,
        &app,
        &inst.id,
        inst.runner_prefix.clone(),
        &i18n::tr("game_settings.linux.prefix_location.label"),
        "gtk_ui.move_prefix_body",
        true,
    );

    runner_group.add(&prefix_row);
    linux_page.add(&runner_group);

    let tools_group = adw::PreferencesGroup::builder()
        .title(gtk::glib::markup_escape_text(&i18n::tr(
            "game_settings.tabs.manage",
        )))
        .build();

    let winecfg_row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&i18n::tr("game_settings.manage.open_winecfg"))
        .subtitle(&i18n::tr("game_settings.manage.open_winecfg.description"))
        .activatable(true)
        .build();
    winecfg_row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    {
        let app2 = Arc::clone(&app);
        let iid = inst.id.clone();
        winecfg_row.connect_activated(move |_| {
            shortcuts::open_in_prefix(&app2, &iid, "winecfg.exe");
        });
    }
    tools_group.add(&winecfg_row);

    let control_row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&i18n::tr("game_settings.manage.open_control_panel"))
        .subtitle(&i18n::tr(
            "game_settings.manage.open_control_panel.description",
        ))
        .activatable(true)
        .build();
    control_row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    {
        let app2 = Arc::clone(&app);
        let iid = inst.id.clone();
        control_row.connect_activated(move |_| {
            shortcuts::open_in_prefix(&app2, &iid, "control.exe");
        });
    }
    tools_group.add(&control_row);

    let cmd_row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&i18n::tr("game_settings.manage.open_cmd"))
        .subtitle(&i18n::tr("game_settings.manage.open_cmd.description"))
        .activatable(true)
        .build();
    cmd_row.add_suffix(&gtk::Image::from_icon_name("utilities-terminal-symbolic"));
    {
        let app2 = Arc::clone(&app);
        let iid = inst.id.clone();
        cmd_row.connect_activated(move |_| {
            shortcuts::open_in_prefix(&app2, &iid, "cmd.exe");
        });
    }
    tools_group.add(&cmd_row);

    let logs_row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&i18n::tr("game_settings.manage.open_engine_log"))
        .subtitle(&i18n::tr("game_settings.manage.open_engine_log.description"))
        .activatable(true)
        .build();
    logs_row.add_suffix(&gtk::Image::from_icon_name("folder-open-symbolic"));
    {
        let app2 = Arc::clone(&app);
        let iid = inst.id.clone();
        let mid = inst.manifest_id.clone();
        logs_row.connect_activated(move |_| {
            shortcuts::open_folder(&app2, &mid, &iid, "", "engine_log");
        });
    }
    tools_group.add(&logs_row);

    let ss_row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&i18n::tr("gtk_ui.screenshots_title"))
        .activatable(true)
        .build();
    ss_row.add_suffix(&gtk::Image::from_icon_name("folder-pictures-symbolic"));
    {
        let app2 = Arc::clone(&app);
        let iid = inst.id.clone();
        let mid = inst.manifest_id.clone();
        ss_row.connect_activated(move |_| {
            shortcuts::open_folder(&app2, &mid, &iid, "", "screenshots");
        });
    }
    tools_group.add(&ss_row);

    let kill_row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&i18n::tr("gtk_ui.kill_game_title"))
        .activatable(true)
        .build();
    kill_row.add_suffix(&gtk::Image::from_icon_name("process-stop-symbolic"));
    {
        let app2 = Arc::clone(&app);
        let iid = inst.id.clone();
        kill_row.connect_activated(move |_| {
            launch::kill_game(&app2, &iid);
        });
    }
    tools_group.add(&kill_row);

    let reset_pfx_row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&i18n::tr("gtk_ui.reset_prefix_title"))
        .subtitle(&i18n::tr("gtk_ui.reset_prefix_sub"))
        .activatable(true)
        .build();
    reset_pfx_row.add_suffix(&gtk::Image::from_icon_name("edit-clear-all-symbolic"));
    {
        let app2 = Arc::clone(&app);
        let iid = inst.id.clone();
        let dp = dlg.clone();
        reset_pfx_row.connect_activated(move |_| {
            let a = Arc::clone(&app2);
            let id = iid.clone();
            show_confirm(
                &dp,
                &i18n::tr("gtk_ui.reset_prefix_q"),
                &i18n::tr("gtk_ui.reset_prefix_body"),
                &i18n::tr("gtk_ui.cancel"),
                &i18n::tr("gtk_ui.reset_prefix_btn"),
                true,
                move || {
                    shortcuts::empty_folder(&a, &id, "runner_prefix");
                },
            );
        });
    }
    tools_group.add(&reset_pfx_row);

    linux_page.add(&tools_group);
    dlg.add(&linux_page);

    // === PAGE 5: UNINSTALL ===
    let uninstall_page = adw::PreferencesPage::builder()
        .title(&i18n::tr("game_settings.tabs.uninstall"))
        .icon_name("user-trash-symbolic")
        .build();

    let un_group = adw::PreferencesGroup::builder()
        .title(gtk::glib::markup_escape_text(&i18n::tr(
            "game_settings.uninstall.name",
        )))
        .description(gtk::glib::markup_escape_text(&i18n::tr(
            "game_settings.uninstall.description",
        )))
        .build();

    let unregister_row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&i18n::tr("gtk_ui.remove_entry_title"))
        .subtitle(&i18n::tr("gtk_ui.remove_entry_sub"))
        .build();
    let unregister_btn = gtk::Button::builder()
        .label(&i18n::tr("gtk_ui.remove_entry_btn"))
        .valign(gtk::Align::Center)
        .build();
    unregister_row.add_suffix(&unregister_btn);
    {
        let app2 = Arc::clone(&app);
        let iid = inst.id.clone();
        let iname = inst.name.clone();
        let dp = dlg.clone();
        unregister_btn.connect_clicked(move |_| {
            let a = Arc::clone(&app2);
            let id = iid.clone();
            let d_inner = dp.clone();
            show_confirm(
                &dp,
                &i18n::tr("gtk_ui.remove_entry_title"),
                &i18n::tr_vars("gtk_ui.remove_entry_body", &[("name", &iname)]),
                &i18n::tr("gtk_ui.cancel"),
                &i18n::tr("gtk_ui.remove_entry_btn"),
                false,
                move || {
                    downloader::remove_install(&a, &id, false);
                    d_inner.close();
                },
            );
        });
    }
    un_group.add(&unregister_row);

    let wipe_row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&i18n::tr("gtk_ui.wipe_title"))
        .subtitle(&i18n::tr_vars("gtk_ui.wipe_sub", &[("path", &inst.directory)]))
        .build();
    let wipe_btn = gtk::Button::builder()
        .label(&i18n::tr("gtk_ui.wipe_btn"))
        .css_classes(["destructive-action"])
        .valign(gtk::Align::Center)
        .build();
    wipe_row.add_suffix(&wipe_btn);
    {
        let app2 = Arc::clone(&app);
        let iid = inst.id.clone();
        let iname = inst.name.clone();
        let idir = inst.directory.clone();
        let dp = dlg.clone();
        wipe_btn.connect_clicked(move |_| {
            let a = Arc::clone(&app2);
            let id = iid.clone();
            let d_inner = dp.clone();
            show_confirm(
                &dp,
                &i18n::tr("gtk_ui.wipe_q"),
                &i18n::tr_vars(
                    "gtk_ui.wipe_body",
                    &[("name", &iname), ("path", &idir)],
                ),
                &i18n::tr("gtk_ui.cancel"),
                &i18n::tr("gtk_ui.wipe_confirm"),
                true,
                move || {
                    downloader::remove_install(&a, &id, true);
                    d_inner.close();
                },
            );
        });
    }
    un_group.add(&wipe_row);

    uninstall_page.add(&un_group);
    dlg.add(&uninstall_page);

    dlg.present(Some(parent));
}

#[allow(clippy::too_many_arguments)]
fn wire_relocate_folder_button(
    btn: &gtk::Button,
    dlg: &adw::PreferencesDialog,
    row: &adw::ActionRow,
    app: &Arc<AppCore>,
    install_id: &str,
    cur_path: String,
    picker_title: &str,
    body_key: &'static str,
    is_prefix: bool,
) {
    let app2 = Arc::clone(app);
    let iid = install_id.to_string();
    let drow = row.clone();
    let d_parent = dlg.clone();
    let title = picker_title.to_string();
    btn.connect_clicked(move |_| {
        let win = widget_window(&d_parent);
        let app3 = Arc::clone(&app2);
        let iid3 = iid.clone();
        let dr3 = drow.clone();
        let dp3 = d_parent.clone();
        let cp3 = cur_path.clone();
        let cp4 = cur_path.clone();
        pick_folder(win.as_ref(), &title, Some(&cp3), move |new_dir| {
            if new_dir == cp4 {
                return;
            }
            let alert = adw::AlertDialog::builder()
                .heading(&i18n::tr("gtk_ui.move_files_q"))
                .body(&i18n::tr_vars(body_key, &[("path", &new_dir)]))
                .build();
            alert.add_response("cancel", &i18n::tr("gtk_ui.cancel"));
            alert.add_response("path_only", &i18n::tr("gtk_ui.update_path_only_btn"));
            alert.add_response("move", &i18n::tr("gtk_ui.move_files_btn"));
            alert.set_response_appearance("move", adw::ResponseAppearance::Suggested);
            alert.set_default_response(Some("move"));
            alert.connect_response(None, move |_, resp| {
                if resp == "move" || resp == "path_only" {
                    let move_files = resp == "move";
                    dr3.set_subtitle(&new_dir);
                    if is_prefix {
                        downloader::update_prefix_path(&app3, &iid3, new_dir.clone(), move_files);
                    } else {
                        downloader::update_install_path(&app3, &iid3, new_dir.clone(), move_files);
                    }
                }
            });
            alert.present(Some(&dp3));
        });
    });
}

fn add_install_switch(
    group: &adw::PreferencesGroup,
    app: &Arc<AppCore>,
    install_id: &str,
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
    let iid = install_id.to_string();
    row.connect_active_notify(move |r| {
        app2.block_on(app2.db.update_install_bool(&iid, col, r.is_active()));
        app2.emit(UiEvent::InstallsChanged);
    });
    group.add(&row);
}

fn add_install_entry(
    group: &adw::PreferencesGroup,
    app: &Arc<AppCore>,
    install_id: &str,
    col: &'static str,
    title: &str,
    initial: &str,
) {
    let row = adw::EntryRow::builder()
        .use_markup(false)
        .title(title)
        .text(initial)
        .show_apply_button(true)
        .build();
    let app2 = Arc::clone(app);
    let iid = install_id.to_string();
    row.connect_apply(move |r| {
        let val = r.text().to_string();
        app2.block_on(app2.db.update_install_string(&iid, col, &val));
        app2.emit(UiEvent::InstallsChanged);
        app2.emit(UiEvent::Toast("OK".to_string()));
    });
    group.add(&row);
}
