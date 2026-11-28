use crate::app::{AppCore, UiEvent};
use crate::backend::runners;
use crate::backend::utils::sanitize_game_folder_name;
use crate::i18n;
use crate::ui::cover_picture::CoverPicture;
use crate::ui::{
    load_cover_from_url, load_image_from_url, persist_custom_asset, pick_file, pick_folder,
    pick_image_file, show_alert, widget_window,
};
use gtk4 as gtk;
use gtk::prelude::*;
use libadwaita as adw;
use adw::prelude::*;
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

pub fn present_add_game_dialog<F1, F2>(
    parent: &impl IsA<gtk::Widget>,
    app: Arc<AppCore>,
    on_created: F1,
    on_open_catalog: F2,
) where
    F1: Fn(String) + 'static,
    F2: Fn() + 'static,
{
    let gs = app.get_settings().unwrap_or_default();
    let installed_runners = runners::list_installed_runners(&app);
    let compat_manifests = app.get_compatibility_manifests(None);

    let mut runner_versions: Vec<String> = Vec::new();
    let mut runner_labels: Vec<String> = Vec::new();
    let inst_tag = i18n::tr("runners_page.installed_label");
    for ir in &installed_runners {
        if ir.is_installed && !runner_versions.contains(&ir.version) {
            runner_versions.push(ir.version.clone());
            runner_labels.push(format!("{} ({inst_tag})", ir.version));
        }
    }
    for rm in &compat_manifests {
        for rv in &rm.versions {
            if !runner_versions.contains(&rv.version) {
                runner_versions.push(rv.version.clone());
                runner_labels.push(rv.version.clone());
            }
        }
    }

    let dlg = adw::Dialog::builder()
        .title(&i18n::tr("gtk_ui.add_custom_game_title"))
        .content_width(580)
        .content_height(690)
        .build();

    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::builder().show_end_title_buttons(false).build();
    let cancel_btn = gtk::Button::builder()
        .label(&i18n::tr("install_game.cancel"))
        .build();
    let confirm_btn = gtk::Button::builder()
        .label(&i18n::tr("gtk_ui.add_custom_confirm"))
        .css_classes(["suggested-action"])
        .build();
    header.pack_start(&cancel_btn);
    header.pack_end(&confirm_btn);
    toolbar.add_top_bar(&header);

    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();
    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(16)
        .margin_top(16)
        .margin_bottom(24)
        .margin_start(18)
        .margin_end(18)
        .build();

    // Quick jump to official supported catalog
    let catalog_group = adw::PreferencesGroup::new();
    let catalog_row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&i18n::tr("gtk_ui.open_catalog_hint_title"))
        .subtitle(&i18n::tr("gtk_ui.open_catalog_hint_sub"))
        .activatable(true)
        .build();
    catalog_row.add_prefix(&gtk::Image::from_icon_name("view-grid-symbolic"));
    catalog_row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    {
        let dlg_c = dlg.clone();
        catalog_row.connect_activated(move |_| {
            dlg_c.close();
            on_open_catalog();
        });
    }
    catalog_group.add(&catalog_row);
    root.append(&catalog_group);

    // Live Card Preview
    let preview_card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .css_classes(["catalog-game-card"])
        .overflow(gtk::Overflow::Hidden)
        .build();
    let preview_overlay = gtk::Overlay::builder().height_request(156).build();
    let preview_cover = CoverPicture::new(320, 520, 156);
    preview_overlay.set_child(Some(&preview_cover));
    let preview_scrim = gtk::Box::builder()
        .hexpand(true)
        .vexpand(true)
        .css_classes(["catalog-cover-scrim"])
        .can_target(false)
        .build();
    preview_overlay.add_overlay(&preview_scrim);

    let preview_bottom = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .margin_start(14)
        .margin_end(14)
        .margin_bottom(12)
        .valign(gtk::Align::End)
        .build();
    let preview_icon = gtk::Image::builder()
        .pixel_size(48)
        .icon_name("applications-games-symbolic")
        .css_classes(["game-hero-icon"])
        .build();
    let preview_text = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(3)
        .valign(gtk::Align::Center)
        .hexpand(true)
        .build();
    let preview_title = gtk::Label::builder()
        .label(&i18n::tr("gtk_ui.custom_preview_placeholder"))
        .halign(gtk::Align::Start)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["title-3"])
        .build();
    let preview_sub = gtk::Label::builder()
        .halign(gtk::Align::Start)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["caption", "dim-label"])
        .build();
    preview_text.append(&preview_title);
    preview_text.append(&preview_sub);
    preview_bottom.append(&preview_icon);
    preview_bottom.append(&preview_text);
    preview_overlay.add_overlay(&preview_bottom);
    preview_card.append(&preview_overlay);
    root.append(&preview_card);

    // State
    let exe_state = Rc::new(RefCell::new(String::new()));
    let dir_state = Rc::new(RefCell::new(String::new()));
    let custom_dir_edited = Rc::new(Cell::new(false));
    let prefix_state = Rc::new(RefCell::new(String::new()));
    let custom_prefix_edited = Rc::new(Cell::new(false));
    let icon_state = Rc::new(RefCell::new(String::new()));
    let cover_state = Rc::new(RefCell::new(String::new()));

    // === CARD & APPEARANCE GROUP ===
    let card_group = adw::PreferencesGroup::builder()
        .title(gtk::glib::markup_escape_text(&i18n::tr(
            "gtk_ui.custom_appearance_group",
        )))
        .build();

    let name_row = adw::EntryRow::builder()
        .use_markup(false)
        .title(&i18n::tr("gtk_ui.install_display_name"))
        .build();
    let ver_row = adw::EntryRow::builder()
        .use_markup(false)
        .title(&i18n::tr("gtk_ui.custom_version_label"))
        .text("1.0")
        .build();
    card_group.add(&name_row);
    card_group.add(&ver_row);

    // Icon picker row
    let icon_row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&i18n::tr("gtk_ui.custom_icon_label"))
        .subtitle(&i18n::tr("gtk_ui.custom_not_selected"))
        .subtitle_lines(1)
        .build();
    let icon_thumb = gtk::Image::builder()
        .pixel_size(28)
        .icon_name("applications-games-symbolic")
        .valign(gtk::Align::Center)
        .build();
    let icon_pick_btn = gtk::Button::builder()
        .label(&i18n::tr("gtk_ui.browse"))
        .valign(gtk::Align::Center)
        .build();
    let icon_clear_btn = gtk::Button::builder()
        .icon_name("edit-clear-symbolic")
        .tooltip_text(&i18n::tr("gtk_ui.live_log_clear"))
        .css_classes(["flat"])
        .valign(gtk::Align::Center)
        .visible(false)
        .build();
    icon_row.add_prefix(&icon_thumb);
    icon_row.add_suffix(&icon_clear_btn);
    icon_row.add_suffix(&icon_pick_btn);
    card_group.add(&icon_row);

    // Cover picker row
    let cover_row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&i18n::tr("gtk_ui.custom_cover_label"))
        .subtitle(&i18n::tr("gtk_ui.custom_not_selected"))
        .subtitle_lines(1)
        .build();
    let cover_thumb = CoverPicture::new(56, 56, 32);
    cover_thumb.set_valign(gtk::Align::Center);
    let cover_pick_btn = gtk::Button::builder()
        .label(&i18n::tr("gtk_ui.browse"))
        .valign(gtk::Align::Center)
        .build();
    let cover_clear_btn = gtk::Button::builder()
        .icon_name("edit-clear-symbolic")
        .tooltip_text(&i18n::tr("gtk_ui.live_log_clear"))
        .css_classes(["flat"])
        .valign(gtk::Align::Center)
        .visible(false)
        .build();
    cover_row.add_prefix(&cover_thumb);
    cover_row.add_suffix(&cover_clear_btn);
    cover_row.add_suffix(&cover_pick_btn);
    card_group.add(&cover_row);
    root.append(&card_group);

    // === FILES & LAUNCH GROUP ===
    let launch_group = adw::PreferencesGroup::builder()
        .title(gtk::glib::markup_escape_text(&i18n::tr(
            "gtk_ui.custom_launch_group",
        )))
        .build();

    let exe_row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&i18n::tr("gtk_ui.custom_exe_label"))
        .subtitle(&i18n::tr("gtk_ui.custom_not_selected"))
        .subtitle_lines(2)
        .build();
    let exe_pick_btn = gtk::Button::builder()
        .label(&i18n::tr("gtk_ui.browse"))
        .valign(gtk::Align::Center)
        .build();
    exe_row.add_suffix(&exe_pick_btn);
    launch_group.add(&exe_row);

    let dir_row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&i18n::tr("gtk_ui.game_folder"))
        .subtitle(&i18n::tr("gtk_ui.custom_not_selected"))
        .subtitle_lines(2)
        .build();
    let dir_pick_btn = gtk::Button::builder()
        .label(&i18n::tr("gtk_ui.browse"))
        .valign(gtk::Align::Center)
        .build();
    dir_row.add_suffix(&dir_pick_btn);
    launch_group.add(&dir_row);

    let mode_labels = [
        i18n::tr("gtk_ui.custom_mode_runner"),
        i18n::tr("gtk_ui.custom_mode_native"),
    ];
    let mode_model = gtk::StringList::new(&[mode_labels[0].as_str(), mode_labels[1].as_str()]);
    let mode_row = adw::ComboRow::builder()
        .use_markup(false)
        .title(&i18n::tr("gtk_ui.custom_launch_mode"))
        .model(&mode_model)
        .selected(if runner_versions.is_empty() { 1 } else { 0 })
        .build();
    launch_group.add(&mode_row);

    let r_model = gtk::StringList::new(
        &runner_labels
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
    );
    let runner_row = adw::ComboRow::builder()
        .use_markup(false)
        .title(&i18n::tr("install_game.runner_version.label"))
        .model(&r_model)
        .visible(!runner_versions.is_empty() && mode_row.selected() == 0)
        .build();
    if let Some(pref_idx) = runner_versions.iter().position(|v| v.contains("proton")) {
        runner_row.set_selected(pref_idx as u32);
    }
    launch_group.add(&runner_row);

    let prefix_row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&i18n::tr("install_game.prefix_path.label"))
        .subtitle(&gs.default_runner_prefix_path)
        .subtitle_lines(2)
        .visible(mode_row.selected() == 0)
        .build();
    let prefix_pick_btn = gtk::Button::builder()
        .label(&i18n::tr("gtk_ui.browse"))
        .valign(gtk::Align::Center)
        .build();
    prefix_row.add_suffix(&prefix_pick_btn);
    launch_group.add(&prefix_row);

    let args_row = adw::EntryRow::builder()
        .use_markup(false)
        .title(&i18n::tr("game_settings.launch.args.label"))
        .build();
    launch_group.add(&args_row);
    root.append(&launch_group);

    scroll.set_child(Some(&root));
    toolbar.set_content(Some(&scroll));
    dlg.set_child(Some(&toolbar));

    // Preview sync helper
    let sync_preview: Rc<Box<dyn Fn()>> = {
        let name_r = name_row.clone();
        let ver_r = ver_row.clone();
        let mode_r = mode_row.clone();
        let runner_r = runner_row.clone();
        let r_vers = runner_versions.clone();
        let prev_t = preview_title.clone();
        let prev_s = preview_sub.clone();
        let gs_def = gs.default_game_path.clone();
        let gs_pfx = gs.default_runner_prefix_path.clone();
        let pfx_st = Rc::clone(&prefix_state);
        let pfx_ed = Rc::clone(&custom_prefix_edited);
        let pfx_row = prefix_row.clone();
        Rc::new(Box::new(move || {
            let title_txt = name_r.text().trim().to_string();
            let display_title = if title_txt.is_empty() {
                i18n::tr("gtk_ui.custom_preview_placeholder")
            } else {
                title_txt.clone()
            };
            prev_t.set_label(&display_title);

            let ver_txt = ver_r.text().trim().to_string();
            let runner_desc = if mode_r.selected() == 1 || r_vers.is_empty() {
                i18n::tr("gtk_ui.custom_mode_native")
            } else {
                r_vers
                    .get(runner_r.selected() as usize)
                    .cloned()
                    .unwrap_or_else(|| i18n::tr("gtk_ui.none_configured"))
            };
            let sub = if ver_txt.is_empty() {
                runner_desc
            } else {
                format!("v{ver_txt}  •  {runner_desc}")
            };
            prev_s.set_label(&sub);

            if !pfx_ed.get() && !title_txt.is_empty() {
                let folder_name = sanitize_game_folder_name(&title_txt);
                let base_root = if !gs_def.trim().is_empty() {
                    Path::new(&gs_def).join(&folder_name).join("prefix")
                } else {
                    Path::new(&gs_pfx).join(&folder_name)
                };
                let p_str = base_root.to_string_lossy().to_string();
                *pfx_st.borrow_mut() = p_str.clone();
                pfx_row.set_subtitle(&p_str);
            }
        }))
    };
    sync_preview();

    {
        let sp = Rc::clone(&sync_preview);
        name_row.connect_changed(move |_| sp());
    }
    {
        let sp = Rc::clone(&sync_preview);
        ver_row.connect_changed(move |_| sp());
    }
    {
        let sp = Rc::clone(&sync_preview);
        runner_row.connect_selected_notify(move |_| sp());
    }
    {
        let sp = Rc::clone(&sync_preview);
        let r_row = runner_row.clone();
        let p_row = prefix_row.clone();
        let has_runners = !runner_versions.is_empty();
        mode_row.connect_selected_notify(move |m| {
            let use_runner = m.selected() == 0;
            r_row.set_visible(use_runner && has_runners);
            p_row.set_visible(use_runner);
            sp();
        });
    }

    // Pick icon
    {
        let dlg_i = dlg.clone();
        let app_i = Arc::clone(&app);
        let icon_st = Rc::clone(&icon_state);
        let icon_r = icon_row.clone();
        let thumb = icon_thumb.clone();
        let prev_i = preview_icon.clone();
        let clear_b = icon_clear_btn.clone();
        icon_pick_btn.connect_clicked(move |_| {
            let win = widget_window(&dlg_i);
            let app_c = Arc::clone(&app_i);
            let st = Rc::clone(&icon_st);
            let row = icon_r.clone();
            let th = thumb.clone();
            let pi = prev_i.clone();
            let cb = clear_b.clone();
            let init = st.borrow().clone();
            pick_image_file(
                win.as_ref(),
                &i18n::tr("gtk_ui.custom_icon_label"),
                if init.is_empty() { None } else { Some(&init) },
                move |path| {
                    *st.borrow_mut() = path.clone();
                    row.set_subtitle(&path);
                    load_image_from_url(&app_c, &th, path.clone());
                    load_image_from_url(&app_c, &pi, path);
                    cb.set_visible(true);
                },
            );
        });
    }
    {
        let icon_st = Rc::clone(&icon_state);
        let icon_r = icon_row.clone();
        let thumb = icon_thumb.clone();
        let prev_i = preview_icon.clone();
        icon_clear_btn.connect_clicked(move |b| {
            icon_st.borrow_mut().clear();
            icon_r.set_subtitle(&i18n::tr("gtk_ui.custom_not_selected"));
            thumb.set_icon_name(Some("applications-games-symbolic"));
            prev_i.set_icon_name(Some("applications-games-symbolic"));
            b.set_visible(false);
        });
    }

    // Pick cover
    {
        let dlg_c = dlg.clone();
        let app_c = Arc::clone(&app);
        let cov_st = Rc::clone(&cover_state);
        let cov_r = cover_row.clone();
        let thumb = cover_thumb.clone();
        let prev_c = preview_cover.clone();
        let clear_b = cover_clear_btn.clone();
        cover_pick_btn.connect_clicked(move |_| {
            let win = widget_window(&dlg_c);
            let app_bg = Arc::clone(&app_c);
            let st = Rc::clone(&cov_st);
            let row = cov_r.clone();
            let th = thumb.clone();
            let pc = prev_c.clone();
            let cb = clear_b.clone();
            let init = st.borrow().clone();
            pick_image_file(
                win.as_ref(),
                &i18n::tr("gtk_ui.custom_cover_label"),
                if init.is_empty() { None } else { Some(&init) },
                move |path| {
                    *st.borrow_mut() = path.clone();
                    row.set_subtitle(&path);
                    load_cover_from_url(&app_bg, &th, path.clone());
                    load_cover_from_url(&app_bg, &pc, path);
                    cb.set_visible(true);
                },
            );
        });
    }
    {
        let cov_st = Rc::clone(&cover_state);
        let cov_r = cover_row.clone();
        let thumb = cover_thumb.clone();
        let prev_c = preview_cover.clone();
        cover_clear_btn.connect_clicked(move |b| {
            cov_st.borrow_mut().clear();
            cov_r.set_subtitle(&i18n::tr("gtk_ui.custom_not_selected"));
            thumb.set_texture(None);
            prev_c.set_texture(None);
            b.set_visible(false);
        });
    }

    // Pick executable
    {
        let dlg_e = dlg.clone();
        let exe_st = Rc::clone(&exe_state);
        let exe_r = exe_row.clone();
        let dir_st = Rc::clone(&dir_state);
        let dir_ed = Rc::clone(&custom_dir_edited);
        let dir_r = dir_row.clone();
        let name_r = name_row.clone();
        let mode_r = mode_row.clone();
        let sp = Rc::clone(&sync_preview);
        let has_runners = !runner_versions.is_empty();
        let init_root = gs.default_game_path.clone();
        exe_pick_btn.connect_clicked(move |_| {
            let win = widget_window(&dlg_e);
            let e_st = Rc::clone(&exe_st);
            let e_row = exe_r.clone();
            let d_st = Rc::clone(&dir_st);
            let d_ed = Rc::clone(&dir_ed);
            let d_row = dir_r.clone();
            let n_row = name_r.clone();
            let m_row = mode_r.clone();
            let sync_p = Rc::clone(&sp);
            let init = if !e_st.borrow().is_empty() {
                e_st.borrow().clone()
            } else {
                init_root.clone()
            };
            pick_file(
                win.as_ref(),
                &i18n::tr("gtk_ui.custom_exe_label"),
                Some(&init),
                move |path| {
                    *e_st.borrow_mut() = path.clone();
                    e_row.set_subtitle(&path);
                    let p = Path::new(&path);
                    if !d_ed.get() {
                        if let Some(parent_dir) = p.parent() {
                            let d_str = parent_dir.to_string_lossy().to_string();
                            *d_st.borrow_mut() = d_str.clone();
                            d_row.set_subtitle(&d_str);
                        }
                    }
                    if n_row.text().trim().is_empty() {
                        if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                            let clean = stem.replace('_', " ").trim().to_string();
                            if !clean.is_empty() {
                                n_row.set_text(&clean);
                            }
                        }
                    }
                    let ext = p
                        .extension()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if matches!(ext.as_str(), "exe" | "msi" | "bat") && has_runners {
                        m_row.set_selected(0);
                    } else if ext.is_empty() || matches!(ext.as_str(), "sh" | "appimage" | "run") {
                        m_row.set_selected(1);
                    }
                    sync_p();
                },
            );
        });
    }

    // Pick directory & prefix
    {
        let dlg_d = dlg.clone();
        let d_st = Rc::clone(&dir_state);
        let d_ed = Rc::clone(&custom_dir_edited);
        let d_row = dir_row.clone();
        let init_root = gs.default_game_path.clone();
        dir_pick_btn.connect_clicked(move |_| {
            let win = widget_window(&dlg_d);
            let st = Rc::clone(&d_st);
            let ed = Rc::clone(&d_ed);
            let r = d_row.clone();
            let init = if !st.borrow().is_empty() {
                st.borrow().clone()
            } else {
                init_root.clone()
            };
            pick_folder(win.as_ref(), &i18n::tr("gtk_ui.game_folder"), Some(&init), move |p| {
                *st.borrow_mut() = p.clone();
                ed.set(true);
                r.set_subtitle(&p);
            });
        });
    }
    {
        let dlg_p = dlg.clone();
        let p_st = Rc::clone(&prefix_state);
        let p_ed = Rc::clone(&custom_prefix_edited);
        let p_row = prefix_row.clone();
        let init_root = gs.default_runner_prefix_path.clone();
        prefix_pick_btn.connect_clicked(move |_| {
            let win = widget_window(&dlg_p);
            let st = Rc::clone(&p_st);
            let ed = Rc::clone(&p_ed);
            let r = p_row.clone();
            let init = if !st.borrow().is_empty() {
                st.borrow().clone()
            } else {
                init_root.clone()
            };
            pick_folder(
                win.as_ref(),
                &i18n::tr("install_game.prefix_path.label"),
                Some(&init),
                move |p| {
                    *st.borrow_mut() = p.clone();
                    ed.set(true);
                    r.set_subtitle(&p);
                },
            );
        });
    }

    {
        let d = dlg.clone();
        cancel_btn.connect_clicked(move |_| {
            d.close();
        });
    }

    {
        let d = dlg.clone();
        let app_ok = Arc::clone(&app);
        let on_c = Rc::new(on_created);
        confirm_btn.connect_clicked(move |_| {
            let name = name_row.text().trim().to_string();
            let exe = exe_state.borrow().trim().to_string();
            if name.is_empty() || exe.is_empty() || !Path::new(&exe).is_file() {
                show_alert(
                    &d,
                    &i18n::tr("gtk_ui.add_custom_game_title"),
                    &i18n::tr("gtk_ui.custom_validation_error"),
                    &i18n::tr("dialogs.buttons.ok"),
                );
                return;
            }
            let version = {
                let v = ver_row.text().trim().to_string();
                if v.is_empty() { "1.0".to_string() } else { v }
            };
            let dir = {
                let raw = dir_state.borrow().trim().to_string();
                if !raw.is_empty() {
                    raw
                } else {
                    Path::new(&exe)
                        .parent()
                        .map(|p| p.to_string_lossy().to_string())
                        .unwrap_or_default()
                }
            };

            let use_runner = mode_row.selected() == 0 && !runner_versions.is_empty();
            let (runner_version, runner_path, runner_prefix) = if use_runner {
                let rv = runner_versions
                    .get(runner_row.selected() as usize)
                    .cloned()
                    .unwrap_or_default();
                let gs_cur = app_ok.get_settings().unwrap_or_default();
                let existing = app_ok.block_on(app_ok.db.get_installed_runner_info_by_version(&rv));
                let rpath = existing
                    .as_ref()
                    .map(|r| r.runner_path.clone())
                    .unwrap_or_else(|| {
                        Path::new(&gs_cur.default_runner_path)
                            .join(&rv)
                            .to_string_lossy()
                            .to_string()
                    });
                if existing.as_ref().is_none_or(|r| !r.is_installed) {
                    runners::add_installed_runner(&app_ok, &rv);
                }
                let pfx = prefix_state.borrow().trim().to_string();
                let _ = std::fs::create_dir_all(&pfx);
                (rv, rpath, pfx)
            } else {
                ("native".to_string(), String::new(), String::new())
            };

            let iid = uuid::Uuid::now_v7().to_string();
            let saved_icon = persist_custom_asset(&app_ok.data_dir, &iid, "icon", &icon_state.borrow());
            let saved_cover = persist_custom_asset(&app_ok.data_dir, &iid, "cover", &cover_state.borrow());
            let args = args_row.text().trim().to_string();

            match app_ok.block_on(app_ok.db.create_custom_installation(
                &iid,
                &name,
                &version,
                &dir,
                &exe,
                &runner_path,
                &runner_version,
                &runner_prefix,
                &saved_icon,
                &saved_cover,
                &args,
            )) {
                Ok(true) => {
                    app_ok.emit(UiEvent::InstallsChanged);
                    d.close();
                    on_c(iid);
                }
                _ => {
                    crate::ui::remove_custom_assets(&app_ok.data_dir, &iid);
                    show_alert(
                        &d,
                        &i18n::tr("gtk_ui.add_custom_game_title"),
                        &i18n::tr("gtk_ui.install_create_failed"),
                        &i18n::tr("dialogs.buttons.ok"),
                    );
                }
            }
        });
    }

    dlg.present(Some(parent));
}
