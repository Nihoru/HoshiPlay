use crate::app::AppCore;
use crate::backend::downloader;
use crate::backend::utils::{clean_game_display_title, default_install_paths};
use crate::i18n;
use crate::models::GameCatalogEntry;
use crate::ui::{load_image_from_url, pick_folder, show_alert, widget_window};
use gtk4 as gtk;
use gtk::prelude::*;
use libadwaita as adw;
use adw::prelude::*;
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

pub fn present_install_dialog<F>(
    parent: &impl IsA<gtk::Widget>,
    app: Arc<AppCore>,
    entry: GameCatalogEntry,
    on_created: F,
) where
    F: Fn(String) + 'static,
{
    present_install_dialog_with_locate(parent, app, entry, false, on_created);
}

pub fn present_install_dialog_with_locate<F>(
    parent: &impl IsA<gtk::Widget>,
    app: Arc<AppCore>,
    entry: GameCatalogEntry,
    auto_locate: bool,
    on_created: F,
) where
    F: Fn(String) + 'static,
{
    let gm = entry.manifest.clone();
    let gs = app.get_settings().unwrap_or_default();
    let existing = app.get_installs();

    let clean_title = clean_game_display_title(&gm.display_name, &gm.latest_version);
    let (default_game_path, default_prefix_path) =
        default_install_paths(Path::new(&gs.default_game_path), &gm.display_name, &existing);
    let default_dir = default_game_path.to_string_lossy().to_string();
    let default_prefix = default_prefix_path.to_string_lossy().to_string();

    let dlg = adw::Dialog::builder()
        .title(&i18n::tr_vars(
            "gtk_ui.install_title_fmt",
            &[("name", &clean_title)],
        ))
        .content_width(560)
        .content_height(650)
        .build();

    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::builder().show_end_title_buttons(false).build();
    let cancel_btn = gtk::Button::builder()
        .label(&i18n::tr("install_game.cancel"))
        .build();
    let confirm_btn = gtk::Button::builder()
        .label(&i18n::tr("install_game.install_button"))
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

    let top_card = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .css_classes(["catalog-card"])
        .build();
    let icon_img = gtk::Image::builder()
        .pixel_size(52)
        .css_classes(["game-hero-icon"])
        .build();
    load_image_from_url(&app, &icon_img, gm.assets.game_icon.clone());
    let title_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .valign(gtk::Align::Center)
        .build();
    title_box.append(
        &gtk::Label::builder()
            .label(&clean_title)
            .halign(gtk::Align::Start)
            .css_classes(["title-3"])
            .build(),
    );
    title_box.append(
        &gtk::Label::builder()
            .label(&i18n::tr_vars(
                "gtk_ui.latest_ver_fmt",
                &[("ver", &gm.latest_version)],
            ))
            .halign(gtk::Align::Start)
            .css_classes(["caption", "dim-label"])
            .build(),
    );
    top_card.append(&icon_img);
    top_card.append(&title_box);
    root.append(&top_card);

    let ver_group = adw::PreferencesGroup::builder()
        .title(&i18n::tr("install_game.game_specific_title"))
        .build();

    let name_row = adw::EntryRow::builder()
        .title(&i18n::tr("gtk_ui.install_display_name"))
        .text(&clean_title)
        .build();
    ver_group.add(&name_row);

    let versions: Vec<String> = gm
        .game_versions
        .iter()
        .map(|v| v.metadata.version.clone())
        .collect();
    let ver_model = gtk::StringList::new(&versions.iter().map(String::as_str).collect::<Vec<_>>());
    let ver_row = adw::ComboRow::builder()
        .title(&i18n::tr("launcher_settings.about.version_label"))
        .model(&ver_model)
        .build();
    if let Some(idx) = versions.iter().position(|v| *v == gm.latest_version) {
        ver_row.set_selected(idx as u32);
    }
    ver_group.add(&ver_row);

    let audio_langs = collect_audio_langs(&gm, ver_row.selected() as usize);
    let audio_items: Vec<String> = if audio_langs.is_empty() {
        vec!["none".to_string()]
    } else {
        audio_langs
    };
    let audio_model =
        gtk::StringList::new(&audio_items.iter().map(String::as_str).collect::<Vec<_>>());
    let audio_row = adw::ComboRow::builder()
        .title(&i18n::tr("gtk_ui.voice_audio_lang"))
        .model(&audio_model)
        .visible(audio_items.first().map(|s| s != "none").unwrap_or(false))
        .build();
    if let Some(en_idx) = audio_items.iter().position(|l| l == "en-us") {
        audio_row.set_selected(en_idx as u32);
    }
    ver_group.add(&audio_row);

    let regions = collect_regions(&gm, ver_row.selected() as usize);
    let region_items: Vec<String> = if regions.is_empty() {
        vec![String::new()]
    } else {
        regions
    };
    let region_model =
        gtk::StringList::new(&region_items.iter().map(String::as_str).collect::<Vec<_>>());
    let region_row = adw::ComboRow::builder()
        .title(&i18n::tr("install_game.region.label"))
        .model(&region_model)
        .visible(gm.biz == "bh3_global" || region_items.len() > 1)
        .build();
    ver_group.add(&region_row);
    root.append(&ver_group);

    let current_dir = Rc::new(RefCell::new(default_dir.clone()));
    let prefix_dir = Rc::new(RefCell::new(default_prefix.clone()));
    let custom_prefix = Rc::new(Cell::new(false));

    let storage_group = adw::PreferencesGroup::builder()
        .title(gtk::glib::markup_escape_text(&i18n::tr(
            "gtk_ui.location_storage",
        )))
        .build();

    let dir_row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&i18n::tr("install_game.install_path"))
        .subtitle(&default_dir)
        .subtitle_lines(2)
        .build();
    let browse_dir_btn = gtk::Button::builder()
        .icon_name("folder-open-symbolic")
        .valign(gtk::Align::Center)
        .tooltip_text(&i18n::tr("gtk_ui.browse"))
        .build();
    dir_row.add_suffix(&browse_dir_btn);
    dir_row.set_activatable_widget(Some(&browse_dir_btn));
    storage_group.add(&dir_row);

    let disk_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .margin_top(6)
        .margin_bottom(4)
        .build();
    let size_summary = gtk::Label::builder()
        .halign(gtk::Align::Start)
        .css_classes(["caption"])
        .build();
    let disk_bar = gtk::LevelBar::builder()
        .min_value(0.0)
        .max_value(1.0)
        .hexpand(true)
        .build();
    let existing_hint = gtk::Label::builder()
        .halign(gtk::Align::Start)
        .css_classes(["caption", "accent"])
        .visible(false)
        .build();
    disk_box.append(&size_summary);
    disk_box.append(&disk_bar);
    disk_box.append(&existing_hint);
    storage_group.add(&disk_box);
    root.append(&storage_group);

    let compat_group = adw::PreferencesGroup::builder()
        .title(gtk::glib::markup_escape_text(&i18n::tr(
            "install_game.linux_title",
        )))
        .build();

    let installed_runners = crate::backend::runners::list_installed_runners(&app);
    let compat_manifests = app.get_compatibility_manifests(Some(&gm.biz));
    let mut runner_versions: Vec<String> = Vec::new();
    let mut runner_labels: Vec<String> = Vec::new();
    let inst_tag = i18n::tr("runners_page.installed_label");
    for ir in &installed_runners {
        if ir.is_installed {
            let ovr = &gm.extra.compat_overrides.override_runner.linux;
            if ovr.enabled
                && !ovr.runner_version.is_empty()
                && !crate::backend::utils::is_using_overriden_runner(
                    &ir.version,
                    &ovr.runner_version,
                )
            {
                continue;
            }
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
    if runner_versions.is_empty() {
        runner_versions.push("none".to_string());
        runner_labels.push("None".to_string());
    }

    let runner_model =
        gtk::StringList::new(&runner_labels.iter().map(String::as_str).collect::<Vec<_>>());
    let runner_row = adw::ComboRow::builder()
        .use_markup(false)
        .title(&i18n::tr("game_settings.linux.runner_version.label"))
        .model(&runner_model)
        .build();
    compat_group.add(&runner_row);

    let prefix_row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&i18n::tr("install_game.prefix_path.label"))
        .subtitle(&default_prefix)
        .subtitle_lines(2)
        .build();
    let prefix_btn = gtk::Button::builder()
        .icon_name("folder-open-symbolic")
        .valign(gtk::Align::Center)
        .build();
    prefix_row.add_suffix(&prefix_btn);
    compat_group.add(&prefix_row);

    let skip_hash_row = adw::SwitchRow::builder()
        .use_markup(false)
        .title(&i18n::tr("game_settings.general.skip_hash_validation.label"))
        .subtitle(&i18n::tr(
            "game_settings.general.skip_hash_validation.description",
        ))
        .active(false)
        .build();
    let gamemode_row = adw::SwitchRow::builder()
        .use_markup(false)
        .title(&i18n::tr("game_settings.linux.gamemode.label"))
        .active(false)
        .build();
    let mangohud_row = adw::SwitchRow::builder()
        .use_markup(false)
        .title(&i18n::tr("game_settings.linux.mangohud.label"))
        .active(false)
        .build();

    compat_group.add(&skip_hash_row);
    compat_group.add(&gamemode_row);
    compat_group.add(&mangohud_row);
    root.append(&compat_group);

    scroll.set_child(Some(&root));
    toolbar.set_content(Some(&scroll));
    dlg.set_child(Some(&toolbar));

    let refresh_sizes: Rc<dyn Fn()> = {
        let app_s = Arc::clone(&app);
        let gm_s = gm.clone();
        let entry_id = entry.manifest_id.clone();
        let cur_dir = Rc::clone(&current_dir);
        let ver_r = ver_row.clone();
        let aud_r = audio_row.clone();
        let reg_r = region_row.clone();
        let vers = versions.clone();
        let auds = audio_items.clone();
        let regs = region_items.clone();
        let sz_lbl = size_summary.clone();
        let bar = disk_bar.clone();
        let hint = existing_hint.clone();
        let cbtn = confirm_btn.clone();

        Rc::new(move || {
            let dir = cur_dir.borrow().clone();
            let v_str = vers
                .get(ver_r.selected() as usize)
                .cloned()
                .unwrap_or_else(|| gm_s.latest_version.clone());
            let a_str = auds
                .get(aud_r.selected() as usize)
                .cloned()
                .unwrap_or_default();
            let r_str = regs
                .get(reg_r.selected() as usize)
                .cloned()
                .unwrap_or_default();

            let exe_exists = !gm_s.paths.exe_filename.is_empty()
                && Path::new(&dir).join(&gm_s.paths.exe_filename).exists();
            if exe_exists {
                hint.set_label(&i18n::tr_vars(
                    "gtk_ui.existing_detected_fmt",
                    &[("exe", &gm_s.paths.exe_filename)],
                ));
                hint.set_visible(true);
                cbtn.set_label(&i18n::tr("install_game.locate_button"));
                sz_lbl.set_label(&i18n::tr("gtk_ui.ready_import"));
                bar.set_value(0.2);
                bar.remove_css_class("error");
            } else {
                hint.set_visible(false);
                cbtn.set_label(&i18n::tr("install_game.install_button"));
                if let Some(sizes) = downloader::get_download_sizes(
                    &app_s, &entry_id, &v_str, &a_str, &r_str, &dir,
                ) {
                    let enough = sizes.free_disk_space_raw >= sizes.game_decompressed_size_raw;
                    sz_lbl.set_label(&i18n::tr_vars(
                        "gtk_ui.size_summary_fmt",
                        &[
                            ("req", &sizes.game_decompressed_size),
                            ("free", &sizes.free_disk_space),
                            ("total", &sizes.total_disk_space),
                        ],
                    ));
                    let frac = if sizes.total_disk_space_raw > 0 {
                        (sizes.game_decompressed_size_raw as f64
                            / sizes.total_disk_space_raw as f64)
                            .clamp(0.02, 1.0)
                    } else {
                        0.1
                    };
                    bar.set_value(frac);
                    if !enough {
                        bar.add_css_class("error");
                    } else {
                        bar.remove_css_class("error");
                    }
                }
            }
        })
    };

    refresh_sizes();

    let rs_v = Rc::clone(&refresh_sizes);
    ver_row.connect_selected_notify(move |_| rs_v());
    let rs_a = Rc::clone(&refresh_sizes);
    audio_row.connect_selected_notify(move |_| rs_a());
    let rs_r = Rc::clone(&refresh_sizes);
    region_row.connect_selected_notify(move |_| rs_r());

    let cur_dir_b = Rc::clone(&current_dir);
    let pref_sync = Rc::clone(&prefix_dir);
    let cust_pfx = Rc::clone(&custom_prefix);
    let pr_sync = prefix_row.clone();
    let dr = dir_row.clone();
    let rs_d = Rc::clone(&refresh_sizes);
    let dlg_b = dlg.clone();
    let parent_win_b = widget_window(parent);
    browse_dir_btn.connect_clicked(move |_| {
        let cur = cur_dir_b.borrow().clone();
        let cd = Rc::clone(&cur_dir_b);
        let ps = Rc::clone(&pref_sync);
        let cp = Rc::clone(&cust_pfx);
        let prs = pr_sync.clone();
        let drow = dr.clone();
        let rs2 = Rc::clone(&rs_d);
        let win = widget_window(&dlg_b).or_else(|| parent_win_b.clone());
        pick_folder(
            win.as_ref(),
            &i18n::tr("install_game.install_path"),
            Some(&cur),
            move |path| {
                *cd.borrow_mut() = path.clone();
                drow.set_subtitle(&path);
                if !cp.get() {
                    let p_obj = Path::new(&path);
                    let sibling = if p_obj.file_name().and_then(|n| n.to_str()) == Some("game") {
                        p_obj
                            .parent()
                            .unwrap_or(p_obj)
                            .join("prefix")
                            .to_string_lossy()
                            .to_string()
                    } else {
                        p_obj
                            .parent()
                            .unwrap_or(p_obj)
                            .join(format!(
                                "{}-prefix",
                                p_obj
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("game")
                            ))
                            .to_string_lossy()
                            .to_string()
                    };
                    *ps.borrow_mut() = sibling.clone();
                    prs.set_subtitle(&sibling);
                }
                rs2();
            },
        );
    });

    let pref_b = Rc::clone(&prefix_dir);
    let cust_pfx_b = Rc::clone(&custom_prefix);
    let pr = prefix_row.clone();
    let dlg_p = dlg.clone();
    prefix_btn.connect_clicked(move |_| {
        let cur = pref_b.borrow().clone();
        let pb = Rc::clone(&pref_b);
        let cp = Rc::clone(&cust_pfx_b);
        let prow = pr.clone();
        let win = widget_window(&dlg_p);
        pick_folder(
            win.as_ref(),
            &i18n::tr("install_game.prefix_path.label"),
            Some(&cur),
            move |path| {
                cp.set(true);
                *pb.borrow_mut() = path.clone();
                prow.set_subtitle(&path);
            },
        );
    });

    let dlg_c = dlg.clone();
    cancel_btn.connect_clicked(move |_| {
        dlg_c.close();
    });

    let app_ok = Arc::clone(&app);
    let dlg_ok = dlg.clone();
    let on_created_rc = Rc::new(on_created);
    confirm_btn.connect_clicked(move |_| {
        let v_str = versions
            .get(ver_row.selected() as usize)
            .cloned()
            .unwrap_or_else(|| gm.latest_version.clone());
        let a_str = audio_items
            .get(audio_row.selected() as usize)
            .cloned()
            .unwrap_or_else(|| "en-us".to_string());
        let r_str = region_items
            .get(region_row.selected() as usize)
            .cloned()
            .unwrap_or_default();
        let run_ver = runner_versions
            .get(runner_row.selected() as usize)
            .cloned()
            .unwrap_or_else(|| "none".to_string());
        let dir = current_dir.borrow().clone();
        let pref = prefix_dir.borrow().clone();
        let name = name_row.text().to_string();

        let rsp = downloader::add_install(
            &app_ok,
            &entry.manifest_id,
            &v_str,
            &name,
            &dir,
            &a_str,
            &run_ver,
            &pref,
            &r_str,
            skip_hash_row.is_active(),
            gamemode_row.is_active(),
            mangohud_row.is_active(),
        );
        if rsp.success {
            dlg_ok.close();
            (on_created_rc)(rsp.install_id);
        } else {
            show_alert(
                &dlg_ok,
                &i18n::tr("gtk_ui.error_suffix"),
                &i18n::tr("gtk_ui.install_create_failed"),
                &i18n::tr("dialogs.buttons.ok"),
            );
        }
    });

    dlg.present(Some(parent));
    if auto_locate {
        let btn = browse_dir_btn.clone();
        gtk::glib::idle_add_local_once(move || {
            btn.emit_clicked();
        });
    }
}

fn collect_audio_langs(gm: &crate::models::GameManifest, idx: usize) -> Vec<String> {
    let Some(v) = gm.game_versions.get(idx).or_else(|| gm.game_versions.first()) else {
        return Vec::new();
    };
    let mut seen = Vec::new();
    for a in &v.audio.full {
        if !a.language.is_empty() && !seen.contains(&a.language) {
            seen.push(a.language.clone());
        }
    }
    seen
}

fn collect_regions(gm: &crate::models::GameManifest, idx: usize) -> Vec<String> {
    let Some(v) = gm.game_versions.get(idx).or_else(|| gm.game_versions.first()) else {
        return Vec::new();
    };
    let mut seen = Vec::new();
    for f in &v.game.full {
        if !f.region_code.is_empty() && !seen.contains(&f.region_code) {
            seen.push(f.region_code.clone());
        }
    }
    seen
}
