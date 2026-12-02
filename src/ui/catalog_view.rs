use crate::app::AppCore;
use crate::backend::launch;
use crate::backend::utils::clean_game_display_title;
use crate::i18n;
use crate::models::GameCatalogEntry;
use crate::ui::cover_picture::CoverPicture;
use crate::ui::custom_game_dialog::present_add_game_dialog;
use crate::ui::game_settings_dialog::present_game_settings_dialog;
use crate::ui::install_dialog::{present_install_dialog, present_install_dialog_with_locate};
use crate::ui::repo_dialog::present_repo_dialog;
use crate::ui::{load_cover_from_url, load_image_from_url};
use gtk4 as gtk;
use gtk::prelude::*;
use libadwaita as adw;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
enum CatalogFilter {
    All,
    Installed,
    Available,
}

#[derive(Clone)]
pub struct CatalogView {
    pub widget: gtk::Box,
    app: Arc<AppCore>,
    title_lbl: gtk::Label,
    subtitle_lbl: gtk::Label,
    search_entry: gtk::SearchEntry,
    add_custom_btn: gtk::Button,
    repo_btn: gtk::Button,
    btn_all: gtk::ToggleButton,
    btn_installed: gtk::ToggleButton,
    btn_available: gtk::ToggleButton,
    filter: Rc<Cell<CatalogFilter>>,
    flow_box: gtk::FlowBox,
    empty_status: adw::StatusPage,
    on_installed: Rc<dyn Fn(String)>,
    on_open_existing: Rc<dyn Fn(String)>,
}

impl CatalogView {
    pub fn new<F1, F2>(app: Arc<AppCore>, on_installed: F1, on_open_existing: F2) -> Self
    where
        F1: Fn(String) + 'static,
        F2: Fn(String) + 'static,
    {
        let on_installed: Rc<dyn Fn(String)> = Rc::new(on_installed);
        let on_open_existing: Rc<dyn Fn(String)> = Rc::new(on_open_existing);
        let filter = Rc::new(Cell::new(CatalogFilter::All));

        let outer = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .vexpand(true)
            .build();

        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();

        let clamp = adw::Clamp::builder()
            .maximum_size(1100)
            .tightening_threshold(640)
            .margin_top(18)
            .margin_bottom(28)
            .margin_start(20)
            .margin_end(20)
            .build();

        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(14)
            .build();

        // Top toolbar strip
        let top_bar = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(12)
            .build();
        let title_col = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(3)
            .hexpand(true)
            .build();
        let title_lbl = gtk::Label::builder()
            .label(&i18n::tr("gtk_ui.catalog_title"))
            .halign(gtk::Align::Start)
            .css_classes(["title-2"])
            .build();
        let subtitle_lbl = gtk::Label::builder()
            .label(&i18n::tr("gtk_ui.catalog_subtitle"))
            .halign(gtk::Align::Start)
            .wrap(true)
            .css_classes(["caption", "dim-label"])
            .build();
        title_col.append(&title_lbl);
        title_col.append(&subtitle_lbl);
        top_bar.append(&title_col);

        let search_entry = gtk::SearchEntry::builder()
            .placeholder_text(&i18n::tr("gtk_ui.search_games"))
            .width_request(210)
            .valign(gtk::Align::Center)
            .build();
        let add_custom_btn = gtk::Button::builder()
            .icon_name("list-add-symbolic")
            .tooltip_text(&i18n::tr("gtk_ui.add_custom_game_title"))
            .valign(gtk::Align::Center)
            .build();
        let repo_btn = gtk::Button::builder()
            .icon_name("folder-remote-symbolic")
            .tooltip_text(&i18n::tr("repo_manager.title"))
            .valign(gtk::Align::Center)
            .build();
        top_bar.append(&search_entry);
        top_bar.append(&add_custom_btn);
        top_bar.append(&repo_btn);
        root.append(&top_bar);

        // Filter bar
        let filter_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .css_classes(["linked"])
            .halign(gtk::Align::Start)
            .build();
        let btn_all = gtk::ToggleButton::builder()
            .label(&i18n::tr("gtk_ui.filter_all"))
            .active(true)
            .build();
        let btn_installed = gtk::ToggleButton::builder()
            .label(&i18n::tr("gtk_ui.filter_installed"))
            .group(&btn_all)
            .build();
        let btn_available = gtk::ToggleButton::builder()
            .label(&i18n::tr("gtk_ui.filter_available"))
            .group(&btn_all)
            .build();
        filter_box.append(&btn_all);
        filter_box.append(&btn_installed);
        filter_box.append(&btn_available);
        root.append(&filter_box);

        let flow_box = gtk::FlowBox::builder()
            .valign(gtk::Align::Start)
            .max_children_per_line(4)
            .min_children_per_line(1)
            .row_spacing(16)
            .column_spacing(16)
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            .build();

        let empty_status = adw::StatusPage::builder()
            .icon_name("system-search-symbolic")
            .title(&i18n::tr("gtk_ui.no_manifests"))
            .description(&i18n::tr("gtk_ui.no_manifests_sub"))
            .visible(false)
            .vexpand(true)
            .build();

        root.append(&flow_box);
        root.append(&empty_status);

        clamp.set_child(Some(&root));
        scroll.set_child(Some(&clamp));
        outer.append(&scroll);

        let view = Self {
            widget: outer.clone(),
            app: Arc::clone(&app),
            title_lbl,
            subtitle_lbl,
            search_entry: search_entry.clone(),
            add_custom_btn: add_custom_btn.clone(),
            repo_btn: repo_btn.clone(),
            btn_all: btn_all.clone(),
            btn_installed: btn_installed.clone(),
            btn_available: btn_available.clone(),
            filter,
            flow_box,
            empty_status,
            on_installed: Rc::clone(&on_installed),
            on_open_existing,
        };

        {
            let v = view.clone();
            search_entry.connect_search_changed(move |_| v.refresh());
        }
        {
            let v = view.clone();
            btn_all.connect_toggled(move |b| {
                if b.is_active() {
                    v.filter.set(CatalogFilter::All);
                    v.refresh();
                }
            });
        }
        {
            let v = view.clone();
            btn_installed.connect_toggled(move |b| {
                if b.is_active() {
                    v.filter.set(CatalogFilter::Installed);
                    v.refresh();
                }
            });
        }
        {
            let v = view.clone();
            btn_available.connect_toggled(move |b| {
                if b.is_active() {
                    v.filter.set(CatalogFilter::Available);
                    v.refresh();
                }
            });
        }
        {
            let app_c = Arc::clone(&app);
            let w = outer.clone();
            let on_inst = Rc::clone(&on_installed);
            add_custom_btn.connect_clicked(move |_| {
                let cb = Rc::clone(&on_inst);
                present_add_game_dialog(&w, Arc::clone(&app_c), move |iid| cb(iid), || {});
            });
        }
        {
            let app_r = Arc::clone(&app);
            let w = outer;
            repo_btn.connect_clicked(move |_| {
                present_repo_dialog(&w, Arc::clone(&app_r));
            });
        }

        view.refresh();
        view
    }

    pub fn retranslate(&self) {
        self.title_lbl.set_label(&i18n::tr("gtk_ui.catalog_title"));
        self.subtitle_lbl.set_label(&i18n::tr("gtk_ui.catalog_subtitle"));
        self.search_entry
            .set_placeholder_text(Some(&i18n::tr("gtk_ui.search_games")));
        self.add_custom_btn
            .set_tooltip_text(Some(&i18n::tr("gtk_ui.add_custom_game_title")));
        self.repo_btn
            .set_tooltip_text(Some(&i18n::tr("repo_manager.title")));
        self.btn_all.set_label(&i18n::tr("gtk_ui.filter_all"));
        self.btn_installed
            .set_label(&i18n::tr("gtk_ui.filter_installed"));
        self.btn_available
            .set_label(&i18n::tr("gtk_ui.filter_available"));
        self.empty_status.set_title(&i18n::tr("gtk_ui.no_manifests"));
        self.empty_status
            .set_description(Some(&i18n::tr("gtk_ui.no_manifests_sub")));
        self.refresh();
    }

    pub fn refresh(&self) {
        while let Some(ch) = self.flow_box.first_child() {
            self.flow_box.remove(&ch);
        }

        let q = self.search_entry.text().to_lowercase();
        let active_filter = self.filter.get();
        let installs = self.app.get_installs();
        let catalog = self.app.get_game_catalog();

        let filtered: Vec<GameCatalogEntry> = catalog
            .into_iter()
            .filter(|e| {
                if !e.enabled {
                    return false;
                }
                let matches_q = q.is_empty()
                    || e.manifest.display_name.to_lowercase().contains(&q)
                    || e.manifest.biz.to_lowercase().contains(&q);
                if !matches_q {
                    return false;
                }
                let is_installed = installs.iter().any(|i| i.manifest_id == e.manifest_id);
                match active_filter {
                    CatalogFilter::All => true,
                    CatalogFilter::Installed => is_installed,
                    CatalogFilter::Available => !is_installed,
                }
            })
            .collect();

        if filtered.is_empty() {
            self.empty_status.set_visible(true);
            self.flow_box.set_visible(false);
            return;
        }
        self.empty_status.set_visible(false);
        self.flow_box.set_visible(true);

        // Sort installed games first when viewing "All" so your library shows right at the top cleanly
        let mut entries_with_installs: Vec<(GameCatalogEntry, Vec<String>)> = filtered
            .into_iter()
            .map(|e| {
                let matched: Vec<String> = installs
                    .iter()
                    .filter(|i| i.manifest_id == e.manifest_id)
                    .map(|i| i.id.clone())
                    .collect();
                (e, matched)
            })
            .collect();
        if active_filter == CatalogFilter::All {
            entries_with_installs.sort_by_key(|(_, ids)| if ids.is_empty() { 1 } else { 0 });
        }

        for (entry, matched_ids) in entries_with_installs {
            let card = self.build_card(entry, matched_ids);
            self.flow_box.insert(&card, -1);
        }
    }

    fn build_card(&self, entry: GameCatalogEntry, matched_ids: Vec<String>) -> gtk::Box {
        let gm = &entry.manifest;
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(0)
            .overflow(gtk::Overflow::Hidden)
            .css_classes(["catalog-game-card"])
            .build();

        // Compact edge-to-edge 16:9 artwork cover (never expands past natural card size)
        let art_overlay = gtk::Overlay::builder().build();
        let cover = CoverPicture::new(210, 260, 146);
        let bg_url = gm
            .game_versions
            .first()
            .map(|v| v.assets.game_background.clone())
            .filter(|u| !u.is_empty())
            .unwrap_or_else(|| gm.assets.game_background.clone());
        load_cover_from_url(&self.app, &cover, bg_url);
        art_overlay.set_child(Some(&cover));

        let scrim = gtk::Box::builder()
            .css_classes(["catalog-cover-scrim"])
            .hexpand(true)
            .vexpand(true)
            .can_target(false)
            .build();
        art_overlay.add_overlay(&scrim);

        let icon = gtk::Image::builder()
            .pixel_size(42)
            .css_classes(["game-hero-icon"])
            .halign(gtk::Align::Start)
            .valign(gtk::Align::End)
            .margin_start(12)
            .margin_bottom(10)
            .build();
        load_image_from_url(&self.app, &icon, gm.assets.game_icon.clone());
        art_overlay.add_overlay(&icon);

        let installed_count = matched_ids.len();
        if installed_count > 0 {
            let badge_txt = if installed_count == 1 {
                i18n::tr("gtk_ui.installed_badge")
            } else {
                i18n::tr_vars(
                    "gtk_ui.installed_count_badge",
                    &[("count", &installed_count.to_string())],
                )
            };
            let badge = gtk::Label::builder()
                .label(&badge_txt)
                .css_classes(["installed-badge"])
                .halign(gtk::Align::End)
                .valign(gtk::Align::Start)
                .margin_top(10)
                .margin_end(10)
                .build();
            art_overlay.add_overlay(&badge);
        } else {
            let ver_badge = gtk::Label::builder()
                .label(format!("v{}", gm.latest_version))
                .css_classes(["version-pill-overlay"])
                .halign(gtk::Align::End)
                .valign(gtk::Align::Start)
                .margin_top(10)
                .margin_end(10)
                .build();
            art_overlay.add_overlay(&ver_badge);
        }

        card.append(&art_overlay);

        // Card footer body
        let footer = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .margin_top(10)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();

        let clean_title = clean_game_display_title(&gm.display_name, &gm.latest_version);
        let title = gtk::Label::builder()
            .label(&clean_title)
            .tooltip_text(&gm.display_name)
            .halign(gtk::Align::Start)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["heading"])
            .build();

        let meta_line = if gm.display_name.contains("(Global)") {
            format!("v{}  •  Global", gm.latest_version)
        } else {
            format!("v{}", gm.latest_version)
        };
        let meta = gtk::Label::builder()
            .label(&meta_line)
            .halign(gtk::Align::Start)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["caption", "dim-label"])
            .build();

        footer.append(&title);
        footer.append(&meta);

        let btn_row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .margin_top(2)
            .build();

        if let Some(first_id) = matched_ids.into_iter().next() {
            let play_btn = gtk::Button::builder()
                .label(&i18n::tr("game_button.play"))
                .css_classes(["suggested-action"])
                .hexpand(true)
                .build();
            let app_play = Arc::clone(&self.app);
            let play_id = first_id.clone();
            play_btn.connect_clicked(move |_| {
                launch::game_launch(&app_play, &play_id);
            });
            btn_row.append(&play_btn);

            let settings_btn = gtk::Button::builder()
                .icon_name("emblem-system-symbolic")
                .tooltip_text(&i18n::tr("action_bar.game_settings_tooltip"))
                .build();
            let app_cfg = Arc::clone(&self.app);
            let parent_w = self.widget.clone();
            let cfg_id = first_id.clone();
            settings_btn.connect_clicked(move |_| {
                present_game_settings_dialog(&parent_w, Arc::clone(&app_cfg), cfg_id.clone());
            });
            btn_row.append(&settings_btn);

            art_overlay.set_cursor_from_name(Some("pointer"));
            title.set_cursor_from_name(Some("pointer"));
            meta.set_cursor_from_name(Some("pointer"));

            let click = gtk::GestureClick::new();
            let card_w = card.clone();
            let btn_row_w = btn_row.clone();
            let on_open = Rc::clone(&self.on_open_existing);
            click.connect_released(move |_, _, x, y| {
                let hit_btn = card_w
                    .pick(x, y, gtk::PickFlags::DEFAULT)
                    .is_some_and(|w| w == btn_row_w || w.is_ancestor(&btn_row_w));
                if !hit_btn {
                    on_open(first_id.clone());
                }
            });
            card.add_controller(click);
        } else {
            let install_btn = gtk::Button::builder()
                .label(&i18n::tr("install_game.install_button"))
                .css_classes(["suggested-action"])
                .hexpand(true)
                .build();
            let app_c = Arc::clone(&self.app);
            let parent_w = self.widget.clone();
            let on_inst = Rc::clone(&self.on_installed);
            let entry_c = entry.clone();
            install_btn.connect_clicked(move |_| {
                let cb = Rc::clone(&on_inst);
                present_install_dialog_with_locate(
                    &parent_w,
                    Arc::clone(&app_c),
                    entry_c.clone(),
                    false,
                    move |iid| cb(iid),
                );
            });
            btn_row.append(&install_btn);

            let locate_btn = gtk::Button::builder()
                .icon_name("folder-open-symbolic")
                .tooltip_text(&i18n::tr("gtk_ui.locate_existing_tooltip"))
                .build();
            let app_l = Arc::clone(&self.app);
            let parent_wl = self.widget.clone();
            let on_inst_l = Rc::clone(&self.on_installed);
            let entry_l = entry.clone();
            locate_btn.connect_clicked(move |_| {
                let cb = Rc::clone(&on_inst_l);
                present_install_dialog_with_locate(
                    &parent_wl,
                    Arc::clone(&app_l),
                    entry_l.clone(),
                    true,
                    move |iid| cb(iid),
                );
            });
            btn_row.append(&locate_btn);
        }

        footer.append(&btn_row);
        card.append(&footer);
        card
    }
}
