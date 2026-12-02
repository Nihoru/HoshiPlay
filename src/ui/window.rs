use crate::app::{register_ui_listener, AppCore, UiEvent};
use crate::backend::utils::{clean_game_display_title, compare_version};
use crate::backend::{launch, shortcuts};
use crate::config::{APP_ID, APP_NAME};
use crate::i18n;
use crate::models::LauncherInstall;
use crate::ui::catalog_view::CatalogView;
use crate::ui::custom_game_dialog::present_add_game_dialog;
use crate::ui::downloads_view::DownloadsView;
use crate::ui::game_settings_dialog::present_game_settings_dialog;
use crate::ui::game_view::GameView;
use crate::ui::repo_dialog::present_repo_dialog;
use crate::ui::runners_view::RunnersView;
use crate::ui::settings_view::SettingsView;
use crate::ui::{load_image_from_url, show_alert};
use gtk4 as gtk;
use gtk::{gio, glib, prelude::*};
use libadwaita as adw;
use adw::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::Arc;

#[derive(Clone)]
pub struct MainWindow {
    pub window: adw::ApplicationWindow,
    app: Arc<AppCore>,
    adw_app: adw::Application,
    toast_overlay: adw::ToastOverlay,
    offline_banner: adw::Banner,
    update_banner: adw::Banner,
    sidebar_page: adw::NavigationPage,
    sidebar_section_lbl: gtk::Label,
    add_game_btn: gtk::Button,
    side_menu_btn: gtk::MenuButton,
    content_nav_page: adw::NavigationPage,
    sidebar_games: gtk::ListBox,
    sidebar_nav: gtk::ListBox,
    dl_badge: gtk::Label,
    stack: gtk::Stack,
    game_view: GameView,
    catalog_view: CatalogView,
    downloads_view: DownloadsView,
    runners_view: RunnersView,
    settings_view: Rc<RefCell<SettingsView>>,
    selected_install_id: Rc<RefCell<Option<String>>>,
    syncing_selection: Rc<Cell<bool>>,
    row_install_ids: Rc<RefCell<Vec<String>>>,
    last_lang: Rc<RefCell<String>>,
}

impl MainWindow {
    pub fn new(adw_app: &adw::Application, app: Arc<AppCore>) -> Rc<Self> {
        let window = adw::ApplicationWindow::builder()
            .application(adw_app)
            .title(APP_NAME)
            .icon_name(APP_ID)
            .default_width(1140)
            .default_height(720)
            .width_request(760)
            .height_request(500)
            .build();

        let toast_overlay = adw::ToastOverlay::new();
        let split_view = adw::NavigationSplitView::builder()
            .min_sidebar_width(250.0)
            .max_sidebar_width(305.0)
            .sidebar_width_fraction(0.24)
            .build();

        // === SIDEBAR ===
        let side_toolbar = adw::ToolbarView::new();
        let side_header = adw::HeaderBar::builder().show_end_title_buttons(false).build();
        let add_game_btn = gtk::Button::builder()
            .icon_name("list-add-symbolic")
            .tooltip_text(&i18n::tr("gtk_ui.add_game_tooltip"))
            .focus_on_click(false)
            .build();

        let side_menu = build_side_menu_model();
        let side_menu_btn = gtk::MenuButton::builder()
            .icon_name("open-menu-symbolic")
            .tooltip_text(&i18n::tr("gtk_ui.menu_tooltip"))
            .menu_model(&side_menu)
            .focus_on_click(false)
            .build();
        side_header.pack_start(&add_game_btn);
        side_header.pack_end(&side_menu_btn);
        side_toolbar.add_top_bar(&side_header);

        let side_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .build();

        let sidebar_section_lbl = gtk::Label::builder()
            .label(&i18n::tr("gtk_ui.library_section"))
            .halign(gtk::Align::Start)
            .margin_start(14)
            .margin_top(10)
            .margin_bottom(2)
            .css_classes(["sidebar-section-title"])
            .build();
        side_box.append(&sidebar_section_lbl);

        let games_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();
        let sidebar_games = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::Single)
            .css_classes(["navigation-sidebar"])
            .build();
        games_scroll.set_child(Some(&sidebar_games));
        side_box.append(&games_scroll);

        side_box.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

        let sidebar_nav = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::Single)
            .css_classes(["navigation-sidebar"])
            .margin_top(4)
            .margin_bottom(8)
            .build();

        let dl_badge = gtk::Label::builder()
            .css_classes(["accent-chip"])
            .visible(false)
            .valign(gtk::Align::Center)
            .build();

        populate_sidebar_nav(&sidebar_nav, &dl_badge);

        side_box.append(&sidebar_nav);
        side_toolbar.set_content(Some(&side_box));
        let sidebar_page = adw::NavigationPage::builder()
            .title(APP_NAME)
            .child(&side_toolbar)
            .build();

        // === CONTENT ===
        let content_toolbar = adw::ToolbarView::new();
        let content_header = adw::HeaderBar::new();
        content_toolbar.add_top_bar(&content_header);

        let content_vbox = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .vexpand(true)
            .build();

        let offline_banner = adw::Banner::builder()
            .title(&i18n::tr("gtk_ui.offline_banner"))
            .revealed(false)
            .build();
        let update_banner = adw::Banner::builder()
            .title(&i18n::tr("app.update_available_banner"))
            .button_label(&i18n::tr("gtk_ui.download_release"))
            .revealed(app.update_available.load(Ordering::Relaxed))
            .build();
        update_banner.connect_button_clicked(|_| {
            shortcuts::open_uri(&format!("{}/releases", crate::config::APP_REPO_URL));
        });

        content_vbox.append(&offline_banner);
        content_vbox.append(&update_banner);

        let stack = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .transition_duration(140)
            .hexpand(true)
            .vexpand(true)
            .build();

        let stack_for_game = stack.clone();
        let nav_for_game = sidebar_nav.clone();
        let game_view = GameView::new(Arc::clone(&app), move || {
            stack_for_game.set_visible_child_name("catalog");
            if let Some(row) = nav_for_game.row_at_index(0) {
                nav_for_game.select_row(Some(&row));
            }
        });

        let selected_ref = Rc::new(RefCell::new(None::<String>));
        let sel_clone = Rc::clone(&selected_ref);
        let stack_cat = stack.clone();
        let gv_cat = game_view.clone();
        let sg_cat = sidebar_games.clone();
        let nav_cat = sidebar_nav.clone();

        let sel_open = Rc::clone(&selected_ref);
        let stack_open = stack.clone();
        let gv_open = game_view.clone();
        let nav_open = sidebar_nav.clone();

        let catalog_view = CatalogView::new(
            Arc::clone(&app),
            move |new_id| {
                *sel_clone.borrow_mut() = Some(new_id.clone());
                nav_cat.unselect_all();
                gv_cat.set_install(Some(new_id));
                stack_cat.set_visible_child_name("game");
                let _ = sg_cat;
            },
            move |existing_id| {
                *sel_open.borrow_mut() = Some(existing_id.clone());
                nav_open.unselect_all();
                gv_open.set_install(Some(existing_id));
                stack_open.set_visible_child_name("game");
            },
        );

        let downloads_view = DownloadsView::new(Arc::clone(&app));
        let runners_view = RunnersView::new(Arc::clone(&app));
        let settings_view_inst = SettingsView::new(Arc::clone(&app));

        stack.add_named(&game_view.widget, Some("game"));
        stack.add_named(&catalog_view.widget, Some("catalog"));
        stack.add_named(&downloads_view.widget, Some("downloads"));
        stack.add_named(&runners_view.widget, Some("runners"));
        stack.add_named(&settings_view_inst.widget, Some("settings"));

        let settings_view = Rc::new(RefCell::new(settings_view_inst));

        content_vbox.append(&stack);
        content_toolbar.set_content(Some(&content_vbox));

        let content_nav_page = adw::NavigationPage::builder()
            .title(&i18n::tr("gtk_ui.catalog_title"))
            .child(&content_toolbar)
            .build();

        split_view.set_sidebar(Some(&sidebar_page));
        split_view.set_content(Some(&content_nav_page));
        toast_overlay.set_child(Some(&split_view));
        window.set_content(Some(&toast_overlay));

        let mw = Rc::new(Self {
            window: window.clone(),
            app: Arc::clone(&app),
            adw_app: adw_app.clone(),
            toast_overlay,
            offline_banner,
            update_banner,
            sidebar_page,
            sidebar_section_lbl,
            add_game_btn: add_game_btn.clone(),
            side_menu_btn,
            content_nav_page,
            sidebar_games,
            sidebar_nav,
            dl_badge,
            stack,
            game_view,
            catalog_view,
            downloads_view,
            runners_view,
            settings_view,
            selected_install_id: selected_ref,
            syncing_selection: Rc::new(Cell::new(false)),
            row_install_ids: Rc::new(RefCell::new(Vec::new())),
            last_lang: Rc::new(RefCell::new(i18n::current_language())),
        });

        mw.wire_actions(&add_game_btn);
        mw.populate_sidebar_games();

        let installs = mw.app.get_installs();
        if let Some(first) = installs.first() {
            mw.select_install(&first.id);
        } else {
            mw.switch_nav_page("catalog", &i18n::tr("gtk_ui.catalog_title"), 0);
        }

        let mw_weak = Rc::downgrade(&mw);
        register_ui_listener(move |ev| {
            if let Some(w) = mw_weak.upgrade() {
                w.handle_ui_event(ev);
            }
        });

        let mw_close = Rc::downgrade(&mw);
        window.connect_close_request(move |win| {
            let Some(w) = mw_close.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let hide_to_tray = w
                .app
                .get_settings()
                .map(|s| s.hide_app_to_tray)
                .unwrap_or(false);
            let has_tray = w.app.tray_handle.lock().unwrap().is_some();
            if hide_to_tray && has_tray {
                win.set_visible(false);
                w.app.window_visible.store(false, Ordering::Relaxed);
                glib::Propagation::Stop
            } else {
                w.app.window_visible.store(false, Ordering::Relaxed);
                glib::Propagation::Proceed
            }
        });

        let mw_act = Rc::downgrade(&mw);
        window.connect_is_active_notify(move |win| {
            if win.is_active() {
                if let Some(w) = mw_act.upgrade() {
                    w.game_view.refresh_run_status();
                }
            }
        });

        let key_ctrl = gtk::EventControllerKey::new();
        let mw_key = Rc::downgrade(&mw);
        key_ctrl.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                if let Some(w) = mw_key.upgrade() {
                    if w.stack.visible_child_name().as_deref() == Some("game") {
                        w.switch_nav_page("catalog", &i18n::tr("gtk_ui.catalog_title"), 0);
                        return glib::Propagation::Stop;
                    }
                }
            }
            glib::Propagation::Proceed
        });
        window.add_controller(key_ctrl);

        mw
    }

    fn wire_actions(self: &Rc<Self>, add_game_btn: &gtk::Button) {
        let win_actions = gio::SimpleActionGroup::new();

        let act_refresh = gio::SimpleAction::new("refresh_repos", None);
        {
            let mw = Rc::clone(self);
            act_refresh.connect_activate(move |_, _| {
                mw.app.refresh_repositories_async();
                mw.show_toast(&i18n::tr("gtk_ui.refreshing_repos"));
            });
        }
        win_actions.add_action(&act_refresh);

        let act_repo_mgr = gio::SimpleAction::new("repo_manager", None);
        {
            let mw = Rc::clone(self);
            act_repo_mgr.connect_activate(move |_, _| {
                present_repo_dialog(&mw.window, Arc::clone(&mw.app));
            });
        }
        win_actions.add_action(&act_repo_mgr);
        self.window.insert_action_group("win", Some(&win_actions));

        {
            let mw = Rc::clone(self);
            add_game_btn.connect_clicked(move |_| {
                let mw_created = Rc::clone(&mw);
                let mw_catalog = Rc::clone(&mw);
                present_add_game_dialog(
                    &mw.window,
                    Arc::clone(&mw.app),
                    move |new_id| {
                        mw_created.populate_sidebar_games();
                        mw_created.select_install(&new_id);
                    },
                    move || {
                        mw_catalog.switch_nav_page(
                            "catalog",
                            &i18n::tr("gtk_ui.catalog_title"),
                            0,
                        );
                    },
                );
            });
        }

        {
            let mw = Rc::clone(self);
            self.sidebar_games.connect_row_selected(move |_, row_opt| {
                if mw.syncing_selection.get() {
                    return;
                }
                let Some(row) = row_opt else {
                    return;
                };
                let idx = row.index();
                if idx < 0 {
                    return;
                }
                let iid_opt = mw.row_install_ids.borrow().get(idx as usize).cloned();
                if let Some(iid) = iid_opt {
                    mw.syncing_selection.set(true);
                    mw.sidebar_nav.unselect_all();
                    mw.syncing_selection.set(false);
                    *mw.selected_install_id.borrow_mut() = Some(iid.clone());
                    mw.game_view.set_install(Some(iid.clone()));
                    if let Some(inst) = mw.app.get_install(&iid) {
                        mw.content_nav_page
                            .set_title(&clean_game_display_title(&inst.name, &inst.version));
                    }
                    mw.stack.set_visible_child_name("game");
                }
            });
        }

        {
            let mw = Rc::clone(self);
            self.sidebar_nav.connect_row_selected(move |_, row_opt| {
                if mw.syncing_selection.get() {
                    return;
                }
                let Some(row) = row_opt else {
                    return;
                };
                let page_name = row.widget_name().to_string();
                let title = localized_nav_title(&page_name);
                mw.syncing_selection.set(true);
                mw.sidebar_games.unselect_all();
                mw.syncing_selection.set(false);
                mw.content_nav_page.set_title(&title);
                mw.stack.set_visible_child_name(&page_name);
            });
        }
    }

    pub fn select_install(&self, install_id: &str) {
        let idx_opt = self
            .row_install_ids
            .borrow()
            .iter()
            .position(|id| id == install_id);
        if let Some(idx) = idx_opt {
            self.syncing_selection.set(true);
            self.sidebar_nav.unselect_all();
            if let Some(row) = self.sidebar_games.row_at_index(idx as i32) {
                self.sidebar_games.select_row(Some(&row));
            }
            self.syncing_selection.set(false);
            *self.selected_install_id.borrow_mut() = Some(install_id.to_string());
            self.game_view.set_install(Some(install_id.to_string()));
            if let Some(inst) = self.app.get_install(install_id) {
                self.content_nav_page
                    .set_title(&clean_game_display_title(&inst.name, &inst.version));
            }
            self.stack.set_visible_child_name("game");
        }
    }

    pub fn switch_nav_page(&self, name: &str, title: &str, nav_idx: i32) {
        self.syncing_selection.set(true);
        self.sidebar_games.unselect_all();
        if let Some(row) = self.sidebar_nav.row_at_index(nav_idx) {
            self.sidebar_nav.select_row(Some(&row));
        }
        self.syncing_selection.set(false);
        self.content_nav_page.set_title(title);
        self.stack.set_visible_child_name(name);
    }

    pub fn focus_and_launch_install(&self, install_id: &str) {
        self.select_install(install_id);
        self.window.set_visible(true);
        self.window.present();
        self.app.window_visible.store(true, Ordering::Relaxed);
        launch::game_launch(&self.app, install_id);
    }

    fn show_toast(&self, text: &str) {
        let t = adw::Toast::builder().title(text).timeout(3).build();
        self.toast_overlay.add_toast(t);
    }

    fn apply_language_update(&self) {
        let cur = i18n::current_language();
        if *self.last_lang.borrow() == cur {
            return;
        }
        *self.last_lang.borrow_mut() = cur;

        self.sidebar_page.set_title(APP_NAME);
        self.sidebar_section_lbl
            .set_label(&i18n::tr("gtk_ui.library_section"));
        self.add_game_btn
            .set_tooltip_text(Some(&i18n::tr("gtk_ui.add_game_tooltip")));
        self.side_menu_btn
            .set_tooltip_text(Some(&i18n::tr("gtk_ui.menu_tooltip")));
        self.side_menu_btn
            .set_menu_model(Some(&build_side_menu_model()));
        self.offline_banner.set_title(&i18n::tr("gtk_ui.offline_banner"));
        self.update_banner
            .set_title(&i18n::tr("app.update_available_banner"));
        self.update_banner
            .set_button_label(Some(&i18n::tr("gtk_ui.download_release")));

        // Rebuild sidebar nav items safely
        self.syncing_selection.set(true);
        let active_page = self
            .stack
            .visible_child_name()
            .map(|g| g.to_string())
            .unwrap_or_default();
        self.dl_badge.unparent();
        while let Some(ch) = self.sidebar_nav.first_child() {
            self.sidebar_nav.remove(&ch);
        }
        populate_sidebar_nav(&self.sidebar_nav, &self.dl_badge);
        let nav_idx = match active_page.as_str() {
            "catalog" => Some(0),
            "downloads" => Some(1),
            "runners" => Some(2),
            "settings" => Some(3),
            _ => None,
        };
        if let Some(i) = nav_idx {
            if let Some(row) = self.sidebar_nav.row_at_index(i) {
                self.sidebar_nav.select_row(Some(&row));
            }
            self.content_nav_page
                .set_title(&localized_nav_title(&active_page));
        }
        self.syncing_selection.set(false);

        self.game_view.retranslate();
        self.catalog_view.retranslate();
        self.downloads_view.retranslate();
        self.runners_view.retranslate();
        self.populate_sidebar_games();

        // Rebuild settings view cleanly so all tabs/groups/combos update immediately
        let old_w = self.settings_view.borrow().widget.clone();
        self.stack.remove(&old_w);
        let new_sv = SettingsView::new(Arc::clone(&self.app));
        self.stack.add_named(&new_sv.widget, Some("settings"));
        *self.settings_view.borrow_mut() = new_sv;
        if active_page == "settings" {
            self.stack.set_visible_child_name("settings");
        }
    }

    fn populate_sidebar_games(&self) {
        self.syncing_selection.set(true);
        while let Some(ch) = self.sidebar_games.first_child() {
            self.sidebar_games.remove(&ch);
        }

        let installs = self.app.get_installs();
        let mut ids = Vec::with_capacity(installs.len());

        for (idx, inst) in installs.iter().enumerate() {
            ids.push(inst.id.clone());
            let row = self.build_install_row(inst, idx, installs.len());
            self.sidebar_games.append(&row);
        }

        *self.row_install_ids.borrow_mut() = ids.clone();

        let cur_sel = self.selected_install_id.borrow().clone();
        if let Some(sel) = cur_sel {
            if let Some(pos) = ids.iter().position(|id| *id == sel) {
                if self.stack.visible_child_name().as_deref() == Some("game") {
                    if let Some(row) = self.sidebar_games.row_at_index(pos as i32) {
                        self.sidebar_games.select_row(Some(&row));
                    }
                }
            } else if let Some(first) = ids.first() {
                *self.selected_install_id.borrow_mut() = Some(first.clone());
                self.game_view.set_install(Some(first.clone()));
            } else {
                *self.selected_install_id.borrow_mut() = None;
                self.game_view.set_install(None);
            }
        }

        self.syncing_selection.set(false);
    }

    fn build_install_row(
        &self,
        inst: &LauncherInstall,
        idx: usize,
        total: usize,
    ) -> gtk::ListBoxRow {
        let hbox = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(10)
            .css_classes(["sidebar-game-row"])
            .build();

        let icon = gtk::Image::builder()
            .pixel_size(32)
            .css_classes(["sidebar-game-icon"])
            .valign(gtk::Align::Center)
            .build();
        let gm = self.app.get_game_manifest_by_id(&inst.manifest_id);
        let icon_url = if !inst.game_icon.is_empty() {
            inst.game_icon.clone()
        } else {
            gm.as_ref()
                .map(|g| g.assets.game_icon.clone())
                .unwrap_or_default()
        };
        load_image_from_url(&self.app, &icon, icon_url);
        hbox.append(&icon);

        let text_col = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(1)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let clean_name = clean_game_display_title(&inst.name, &inst.version);
        let name_lbl = gtk::Label::builder()
            .label(&clean_name)
            .tooltip_text(&inst.name)
            .halign(gtk::Align::Start)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["heading"])
            .build();
        let ver_lbl = gtk::Label::builder()
            .label(format!("v{}", inst.version))
            .halign(gtk::Align::Start)
            .css_classes(["caption", "dim-label"])
            .build();
        text_col.append(&name_lbl);
        text_col.append(&ver_lbl);
        hbox.append(&text_col);

        let update_avail = gm
            .as_ref()
            .map(|g| {
                !inst.ignore_updates
                    && compare_version(&inst.version, &g.latest_version) == std::cmp::Ordering::Less
            })
            .unwrap_or(false);
        if update_avail {
            let dot = gtk::Box::builder()
                .css_classes(["update-badge-dot"])
                .tooltip_text(&i18n::tr("game_info.update_available"))
                .valign(gtk::Align::Center)
                .build();
            hbox.append(&dot);
        }

        let row_menu = gio::Menu::new();
        row_menu.append(
            Some(&i18n::tr("context_menu.installation_settings")),
            Some("row.settings"),
        );
        if idx > 0 {
            row_menu.append(Some(&i18n::tr("gtk_ui.move_up")), Some("row.move_up"));
        }
        if idx + 1 < total {
            row_menu.append(Some(&i18n::tr("gtk_ui.move_down")), Some("row.move_down"));
        }

        let row_actions = gio::SimpleActionGroup::new();
        let a_set = gio::SimpleAction::new("settings", None);
        {
            let app2 = Arc::clone(&self.app);
            let iid = inst.id.clone();
            let win = self.window.clone();
            a_set.connect_activate(move |_, _| {
                present_game_settings_dialog(&win, Arc::clone(&app2), iid.clone());
            });
        }
        row_actions.add_action(&a_set);

        let a_up = gio::SimpleAction::new("move_up", None);
        {
            let app2 = Arc::clone(&self.app);
            let iid = inst.id.clone();
            a_up.connect_activate(move |_, _| {
                reorder_install(&app2, &iid, -1);
            });
        }
        row_actions.add_action(&a_up);

        let a_dn = gio::SimpleAction::new("move_down", None);
        {
            let app2 = Arc::clone(&self.app);
            let iid = inst.id.clone();
            a_dn.connect_activate(move |_, _| {
                reorder_install(&app2, &iid, 1);
            });
        }
        row_actions.add_action(&a_dn);

        let menu_btn = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text(&i18n::tr("gtk_ui.more_actions"))
            .css_classes(["flat"])
            .menu_model(&row_menu)
            .valign(gtk::Align::Center)
            .focus_on_click(false)
            .opacity(0.85)
            .build();
        menu_btn.insert_action_group("row", Some(&row_actions));
        hbox.append(&menu_btn);

        let row = gtk::ListBoxRow::builder().child(&hbox).build();
        row.insert_action_group("row", Some(&row_actions));
        row
    }

    fn handle_ui_event(&self, ev: &UiEvent) {
        match ev {
            UiEvent::InstallsChanged => {
                self.populate_sidebar_games();
                self.game_view.refresh();
                self.catalog_view.refresh();
            }
            UiEvent::RepositoriesChanged => {
                self.populate_sidebar_games();
                self.catalog_view.refresh();
                self.game_view.refresh();
            }
            UiEvent::RunnersChanged => {
                self.runners_view.refresh();
                self.game_view.refresh();
            }
            UiEvent::SteamrtChanged => {
                self.settings_view.borrow().refresh_steamrt();
            }
            UiEvent::SettingsChanged => {
                self.apply_language_update();
                self.populate_sidebar_games();
                self.game_view.refresh();
            }
            UiEvent::QueueStateChanged(st) => {
                let active_count = st.running.len() + st.queued.len();
                if active_count > 0 {
                    self.dl_badge.set_label(&active_count.to_string());
                    self.dl_badge.set_visible(true);
                } else {
                    self.dl_badge.set_visible(false);
                }
                self.downloads_view.set_queue_state(st.clone());
                self.game_view.set_queue_state(st.clone());
                self.runners_view.refresh_with_queue_state(Some(st));
            }
            UiEvent::DownloadProgress(info) => {
                self.game_view.set_download_progress(info);
                self.downloads_view.set_progress(info);
                self.runners_view.on_progress(info);
            }
            UiEvent::DownloadComplete { kind, name } => {
                self.show_toast(&i18n::tr_vars(
                    "gtk_ui.finished_toast",
                    &[("kind", kind), ("name", name)],
                ));
                self.game_view.refresh();
                self.runners_view.refresh();
            }
            UiEvent::DownloadPaused { name, .. } => {
                self.show_toast(&i18n::tr_vars("gtk_ui.paused_toast", &[("name", name)]));
                self.game_view.refresh();
            }
            UiEvent::DownloadRemoved(_) => {
                self.game_view.refresh();
            }
            UiEvent::MoveProgress {
                file,
                current,
                total,
                ..
            } => {
                if *current % 25 == 0 || *current == *total {
                    self.show_toast(&i18n::tr_vars(
                        "gtk_ui.moving_toast",
                        &[
                            ("current", &current.to_string()),
                            ("total", &total.to_string()),
                            ("file", file),
                        ],
                    ));
                }
            }
            UiEvent::MoveComplete(_) => {
                self.show_toast(&i18n::tr("gtk_ui.moved_toast"));
                self.game_view.refresh();
            }
            UiEvent::LaunchLogLine { install_id, line } => {
                self.game_view.on_launch_log_line(install_id, line);
            }
            UiEvent::LaunchLogCleared(install_id) => {
                self.game_view.on_launch_log_cleared(install_id);
            }
            UiEvent::PlaytimeUpdated {
                install_id,
                total_playtime,
            } => {
                self.game_view
                    .on_playtime_updated(install_id, *total_playtime);
            }
            UiEvent::GameClosed(iid) => {
                self.game_view.on_game_closed(iid);
                let act = self
                    .app
                    .get_settings()
                    .map(|s| s.launcher_action)
                    .unwrap_or_default();
                if act == "minimize" {
                    self.window.set_visible(true);
                    self.window.present();
                    self.app.window_visible.store(true, Ordering::Relaxed);
                }
            }
            UiEvent::ConnectionStatus(status) => {
                self.offline_banner.set_revealed(status == "offline");
            }
            UiEvent::UpdateAvailable(avail) => {
                self.update_banner.set_revealed(*avail);
            }
            UiEvent::ShowDialog {
                dialog_type,
                title,
                message_key,
                vars,
                ..
            } => {
                let pairs: Vec<(&str, &str)> =
                    vars.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
                let msg = i18n::tr_vars(message_key, &pairs);
                let heading = match dialog_type.as_str() {
                    "error" => format!("{title} — {}", i18n::tr("gtk_ui.error_suffix")),
                    "warning" => format!("{title} — {}", i18n::tr("gtk_ui.warning_suffix")),
                    _ => title.clone(),
                };
                show_alert(&self.window, &heading, &msg, &i18n::tr("dialogs.buttons.ok"));
            }
            UiEvent::Toast(msg) => {
                self.show_toast(msg);
            }
            UiEvent::TrayToggleWindow => {
                if self.window.is_visible() {
                    self.window.set_visible(false);
                    self.app.window_visible.store(false, Ordering::Relaxed);
                } else {
                    self.window.set_visible(true);
                    self.window.present();
                    self.app.window_visible.store(true, Ordering::Relaxed);
                }
            }
            UiEvent::TrayShowWindow => {
                self.window.set_visible(true);
                self.window.present();
                self.app.window_visible.store(true, Ordering::Relaxed);
            }
            UiEvent::TrayQuit | UiEvent::WindowExit => {
                self.app.window_visible.store(false, Ordering::Relaxed);
                self.adw_app.quit();
            }
            UiEvent::WindowMinimize => {
                self.window.minimize();
            }
        }
    }
}

fn build_side_menu_model() -> gio::Menu {
    let side_menu = gio::Menu::new();
    side_menu.append(Some(&i18n::tr("gtk_ui.refresh_repos")), Some("win.refresh_repos"));
    side_menu.append(Some(&i18n::tr("repo_manager.title")), Some("win.repo_manager"));
    side_menu
}

fn populate_sidebar_nav(sidebar_nav: &gtk::ListBox, dl_badge: &gtk::Label) {
    sidebar_nav.append(&build_nav_row(
        "catalog",
        &i18n::tr("gtk_ui.catalog_title"),
        "view-grid-symbolic",
        None,
    ));
    sidebar_nav.append(&build_nav_row(
        "downloads",
        &i18n::tr("sidebar.downloads"),
        "folder-download-symbolic",
        Some(dl_badge),
    ));
    sidebar_nav.append(&build_nav_row(
        "runners",
        &i18n::tr("sidebar.runners"),
        "application-x-executable-symbolic",
        None,
    ));
    sidebar_nav.append(&build_nav_row(
        "settings",
        &i18n::tr("sidebar.settings"),
        "emblem-system-symbolic",
        None,
    ));
}

fn localized_nav_title(page_name: &str) -> String {
    match page_name {
        "catalog" => i18n::tr("gtk_ui.catalog_title"),
        "downloads" => i18n::tr("sidebar.downloads"),
        "runners" => i18n::tr("runners_page.title"),
        "settings" => i18n::tr("launcher_settings.title"),
        _ => i18n::tr("gtk_ui.library_section"),
    }
}

fn build_nav_row(
    page_name: &str,
    label: &str,
    icon_name: &str,
    suffix: Option<&gtk::Label>,
) -> gtk::ListBoxRow {
    let hbox = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .css_classes(["sidebar-nav-row"])
        .build();
    hbox.append(&gtk::Image::from_icon_name(icon_name));
    hbox.append(
        &gtk::Label::builder()
            .label(label)
            .halign(gtk::Align::Start)
            .hexpand(true)
            .build(),
    );
    if let Some(s) = suffix {
        hbox.append(s);
    }
    gtk::ListBoxRow::builder()
        .name(page_name)
        .child(&hbox)
        .build()
}

fn reorder_install(app: &AppCore, install_id: &str, delta: isize) {
    let mut installs = app.get_installs();
    let Some(idx) = installs.iter().position(|i| i.id == install_id) else {
        return;
    };
    let target = idx as isize + delta;
    if target < 0 || target >= installs.len() as isize {
        return;
    }
    installs.swap(idx, target as usize);
    let updates: Vec<(String, i32)> = installs
        .into_iter()
        .enumerate()
        .map(|(i, inst)| (inst.id, i as i32))
        .collect();
    app.block_on(app.db.update_installs_order(&updates));
    app.emit(UiEvent::InstallsChanged);
}
