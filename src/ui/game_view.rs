use crate::app::{AppCore, DownloadProgressInfo, UiEvent};
use crate::backend::download_queue::QueueStatePayload;
use crate::backend::utils::{clean_game_display_title, compare_version};
use crate::backend::{downloader, launch, shortcuts};
use crate::i18n;
use crate::models::{ActionButtonType, GameManifest, GameRunStatus, LauncherInstall};
use crate::ui::game_settings_dialog::present_game_settings_dialog;
use crate::ui::{
    format_last_played, format_playtime, format_speed, load_image_from_url,
    load_picture_from_url, show_alert, show_confirm, ProgressMetrics,
};
use gtk4 as gtk;
use gtk::{gio, prelude::*};
use libadwaita as adw;
use adw::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone)]
pub struct GameView {
    pub widget: gtk::Box,
    app: Arc<AppCore>,
    install_id: Rc<RefCell<Option<String>>>,
    run_status: Rc<RefCell<GameRunStatus>>,
    run_status_checking: Rc<Cell<bool>>,
    run_status_dirty: Rc<Cell<bool>>,
    queue_state: Rc<RefCell<Option<QueueStatePayload>>>,
    last_progress: Rc<RefCell<Option<DownloadProgressInfo>>>,
    metrics: Rc<RefCell<ProgressMetrics>>,
    hero_pic: gtk::Picture,
    last_bg_url: Rc<RefCell<String>>,
    game_icon: gtk::Image,
    last_icon_url: Rc<RefCell<String>>,
    prev_bg_btn: gtk::Button,
    next_bg_btn: gtk::Button,
    status_chip: gtk::Label,
    pt_title_lbl: gtk::Label,
    playtime_lbl: gtk::Label,
    lp_title_lbl: gtk::Label,
    last_played_lbl: gtk::Label,
    title_lbl: gtk::Label,
    chips_box: gtk::Box,
    primary_btn: gtk::Button,
    preload_btn: gtk::Button,
    settings_btn: gtk::Button,
    log_toggle_btn: gtk::ToggleButton,
    menu_btn: gtk::MenuButton,
    action_group: gio::SimpleActionGroup,
    transfer_card: gtk::Box,
    transfer_phase: gtk::Label,
    transfer_stats: gtk::Label,
    transfer_bar: gtk::ProgressBar,
    transfer_pause_btn: gtk::Button,
    transfer_cancel_btn: gtk::Button,
    overview_group: adw::PreferencesGroup,
    dir_row: adw::ActionRow,
    open_dir_row_btn: gtk::Button,
    runner_row: adw::ActionRow,
    tweaks_row: adw::ActionRow,
    open_cfg_btn: gtk::Button,
    log_revealer: gtk::Revealer,
    log_title_lbl: gtk::Label,
    log_status_chip: gtk::Label,
    log_copy_btn: gtk::Button,
    log_clear_btn: gtk::Button,
    log_scroll: gtk::ScrolledWindow,
    log_buffer: gtk::TextBuffer,
    log_has_lines: Rc<std::cell::Cell<bool>>,
    pending_log: Rc<RefCell<String>>,
    log_flush_scheduled: Rc<Cell<bool>>,
    empty_status: adw::StatusPage,
    browse_btn: gtk::Button,
    scroll: gtk::ScrolledWindow,
}

impl GameView {
    pub fn new<F>(app: Arc<AppCore>, on_open_catalog: F) -> Self
    where
        F: Fn() + 'static,
    {
        let on_open_catalog: Rc<dyn Fn()> = Rc::new(on_open_catalog);
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .vexpand(true)
            .build();

        let empty_status = adw::StatusPage::builder()
            .icon_name("applications-games-symbolic")
            .title(&i18n::tr("gtk_ui.no_game_selected"))
            .description(&i18n::tr("gtk_ui.no_game_selected_sub"))
            .vexpand(true)
            .build();
        let browse_btn = gtk::Button::builder()
            .label(&i18n::tr("gtk_ui.browse_catalog"))
            .halign(gtk::Align::Center)
            .css_classes(["pill", "suggested-action"])
            .build();
        let oc = Rc::clone(&on_open_catalog);
        browse_btn.connect_clicked(move |_| oc());
        empty_status.set_child(Some(&browse_btn));
        root.append(&empty_status);

        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .visible(false)
            .build();
        let body = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(16)
            .css_classes(["hero-container"])
            .build();

        let overlay = gtk::Overlay::builder()
            .height_request(350)
            .hexpand(true)
            .build();
        let hero_pic = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Cover)
            .can_shrink(true)
            .hexpand(true)
            .vexpand(true)
            .build();
        overlay.set_child(Some(&hero_pic));

        let scrim = gtk::Box::builder()
            .css_classes(["hero-scrim"])
            .hexpand(true)
            .vexpand(true)
            .can_target(false)
            .build();
        overlay.add_overlay(&scrim);

        let top_bar = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .margin_top(14)
            .margin_start(18)
            .margin_end(18)
            .valign(gtk::Align::Start)
            .build();

        let status_chip = gtk::Label::builder()
            .css_classes(["accent-chip"])
            .visible(false)
            .valign(gtk::Align::Center)
            .build();
        top_bar.append(&status_chip);

        let prev_bg_btn = gtk::Button::builder()
            .icon_name("go-previous-symbolic")
            .css_classes(["circular", "floating-control-pill"])
            .tooltip_text(&i18n::tr("gtk_ui.prev_bg"))
            .visible(false)
            .valign(gtk::Align::Center)
            .build();
        let next_bg_btn = gtk::Button::builder()
            .icon_name("go-next-symbolic")
            .css_classes(["circular", "floating-control-pill"])
            .tooltip_text(&i18n::tr("gtk_ui.next_bg"))
            .visible(false)
            .valign(gtk::Align::Center)
            .build();
        top_bar.append(&prev_bg_btn);
        top_bar.append(&next_bg_btn);

        let spacer_top = gtk::Box::builder().hexpand(true).build();
        top_bar.append(&spacer_top);

        let stat_pill = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(16)
            .css_classes(["floating-stat-pill"])
            .valign(gtk::Align::Center)
            .build();
        let pt_col = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .build();
        let pt_title_lbl = gtk::Label::builder()
            .label(&i18n::tr("play_stats.play_time"))
            .halign(gtk::Align::Start)
            .css_classes(["caption", "dim-value"])
            .build();
        let playtime_lbl = gtk::Label::builder()
            .label("0")
            .halign(gtk::Align::Start)
            .css_classes(["heading"])
            .build();
        pt_col.append(&pt_title_lbl);
        pt_col.append(&playtime_lbl);

        let lp_col = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .build();
        let lp_title_lbl = gtk::Label::builder()
            .label(&i18n::tr("play_stats.last_played"))
            .halign(gtk::Align::Start)
            .css_classes(["caption", "dim-value"])
            .build();
        let last_played_lbl = gtk::Label::builder()
            .label(&i18n::tr("play_stats.never"))
            .halign(gtk::Align::Start)
            .css_classes(["heading"])
            .build();
        lp_col.append(&lp_title_lbl);
        lp_col.append(&last_played_lbl);

        stat_pill.append(&pt_col);
        stat_pill.append(&lp_col);
        top_bar.append(&stat_pill);
        overlay.add_overlay(&top_bar);

        let bottom_bar = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(16)
            .margin_bottom(22)
            .margin_start(24)
            .margin_end(24)
            .valign(gtk::Align::End)
            .build();

        let game_icon = gtk::Image::builder()
            .pixel_size(64)
            .css_classes(["game-hero-icon"])
            .valign(gtk::Align::Center)
            .build();
        bottom_bar.append(&game_icon);

        let title_col = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .build();
        let title_lbl = gtk::Label::builder()
            .halign(gtk::Align::Start)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["title-1"])
            .build();
        let chips_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .build();
        title_col.append(&title_lbl);
        title_col.append(&chips_box);
        bottom_bar.append(&title_col);

        let actions_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .valign(gtk::Align::Center)
            .build();

        let preload_btn = gtk::Button::builder()
            .label(&i18n::tr("action_bar.predownload_tooltip"))
            .css_classes(["pill"])
            .visible(false)
            .build();
        let primary_btn = gtk::Button::builder()
            .label(&i18n::tr("game_button.play"))
            .width_request(138)
            .css_classes(["pill", "suggested-action"])
            .build();
        let settings_btn = gtk::Button::builder()
            .icon_name("emblem-system-symbolic")
            .tooltip_text(&i18n::tr("action_bar.game_settings_tooltip"))
            .css_classes(["circular", "floating-control-pill"])
            .build();
        let log_toggle_btn = gtk::ToggleButton::builder()
            .icon_name("utilities-terminal-symbolic")
            .tooltip_text(&i18n::tr("gtk_ui.live_log_tooltip"))
            .css_classes(["circular", "floating-control-pill"])
            .build();

        let action_group = gio::SimpleActionGroup::new();
        let menu_model = build_overflow_menu_model();
        let menu_btn = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text(&i18n::tr("gtk_ui.more_actions"))
            .css_classes(["circular", "floating-control-pill"])
            .menu_model(&menu_model)
            .build();

        actions_box.append(&preload_btn);
        actions_box.append(&primary_btn);
        actions_box.append(&settings_btn);
        actions_box.append(&log_toggle_btn);
        actions_box.append(&menu_btn);
        bottom_bar.append(&actions_box);
        overlay.add_overlay(&bottom_bar);
        body.append(&overlay);

        let clamp = adw::Clamp::builder()
            .maximum_size(960)
            .tightening_threshold(600)
            .margin_start(20)
            .margin_end(20)
            .margin_bottom(28)
            .build();
        let lower_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(16)
            .build();

        let transfer_card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .css_classes(["catalog-card"])
            .visible(false)
            .build();
        let t_top = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .build();
        // Keep the requested size of this card constant. GtkStack measures all
        // of its children even when another page is visible, so changing text
        // here would resize the toplevel on every progress tick (visible as
        // window jitter under tiling WMs such as niri).
        let transfer_phase = gtk::Label::builder()
            .halign(gtk::Align::Fill)
            .hexpand(true)
            .xalign(0.0)
            .width_chars(24)
            .max_width_chars(24)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["heading"])
            .build();
        let transfer_stats = gtk::Label::builder()
            .halign(gtk::Align::End)
            .xalign(1.0)
            .width_chars(78)
            .max_width_chars(78)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["caption", "mono", "dim-value"])
            .build();
        t_top.append(&transfer_phase);
        t_top.append(&transfer_stats);
        let transfer_bar = gtk::ProgressBar::builder().hexpand(true).build();
        let t_btns = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .halign(gtk::Align::End)
            .build();
        let transfer_pause_btn = gtk::Button::builder()
            .label(&i18n::tr("game_button.pause"))
            .build();
        let transfer_cancel_btn = gtk::Button::builder()
            .label(&i18n::tr("gtk_ui.cancel"))
            .css_classes(["destructive-action"])
            .build();
        t_btns.append(&transfer_pause_btn);
        t_btns.append(&transfer_cancel_btn);
        transfer_card.append(&t_top);
        transfer_card.append(&transfer_bar);
        transfer_card.append(&t_btns);
        lower_box.append(&transfer_card);

        let overview_group = adw::PreferencesGroup::builder()
            .title(gtk::glib::markup_escape_text(&i18n::tr("gtk_ui.overview_title")))
            .build();
        let dir_row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&i18n::tr("gtk_ui.game_folder"))
            .subtitle_lines(2)
            .build();
        let open_dir_row_btn = gtk::Button::builder()
            .icon_name("folder-open-symbolic")
            .tooltip_text(&i18n::tr("game_settings.manage.open_game_folder"))
            .valign(gtk::Align::Center)
            .build();
        dir_row.add_suffix(&open_dir_row_btn);

        let runner_row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&i18n::tr("gtk_ui.runner_label"))
            .subtitle_lines(2)
            .build();
        let tweaks_row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&i18n::tr("gtk_ui.tweaks_label"))
            .subtitle_lines(2)
            .build();
        let open_cfg_btn = gtk::Button::builder()
            .label(&i18n::tr("gtk_ui.configure"))
            .valign(gtk::Align::Center)
            .build();
        tweaks_row.add_suffix(&open_cfg_btn);

        overview_group.add(&dir_row);
        overview_group.add(&runner_row);
        overview_group.add(&tweaks_row);
        lower_box.append(&overview_group);

        let log_revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(180)
            .reveal_child(false)
            .build();
        let log_card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .css_classes(["diagnostic-card"])
            .build();
        let log_hdr = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .build();
        let log_title_lbl = gtk::Label::builder()
            .label(&i18n::tr("gtk_ui.live_log_title"))
            .halign(gtk::Align::Start)
            .hexpand(true)
            .css_classes(["heading"])
            .build();
        let log_status_chip = gtk::Label::builder()
            .label(&i18n::tr("gtk_ui.live_log_idle"))
            .css_classes(["meta-chip"])
            .valign(gtk::Align::Center)
            .build();
        let log_copy_btn = gtk::Button::builder()
            .icon_name("edit-copy-symbolic")
            .tooltip_text(&i18n::tr("gtk_ui.live_log_copy"))
            .css_classes(["flat"])
            .valign(gtk::Align::Center)
            .build();
        let log_clear_btn = gtk::Button::builder()
            .icon_name("edit-clear-all-symbolic")
            .tooltip_text(&i18n::tr("gtk_ui.live_log_clear"))
            .css_classes(["flat"])
            .valign(gtk::Align::Center)
            .build();
        log_hdr.append(&log_title_lbl);
        log_hdr.append(&log_status_chip);
        log_hdr.append(&log_copy_btn);
        log_hdr.append(&log_clear_btn);

        let log_scroll = gtk::ScrolledWindow::builder()
            .height_request(210)
            .hexpand(true)
            .css_classes(["diagnostic-console"])
            .build();
        let log_buffer = gtk::TextBuffer::new(None);
        log_buffer.set_text(&i18n::tr("gtk_ui.live_log_empty"));
        let log_view = gtk::TextView::builder()
            .buffer(&log_buffer)
            .editable(false)
            .cursor_visible(false)
            .monospace(true)
            .wrap_mode(gtk::WrapMode::WordChar)
            .build();
        log_scroll.set_child(Some(&log_view));
        log_card.append(&log_hdr);
        log_card.append(&log_scroll);
        log_revealer.set_child(Some(&log_card));
        lower_box.append(&log_revealer);

        clamp.set_child(Some(&lower_box));
        body.append(&clamp);
        scroll.set_child(Some(&body));
        root.append(&scroll);

        let view = Self {
            widget: root.clone(),
            app: Arc::clone(&app),
            install_id: Rc::new(RefCell::new(None)),
            run_status: Rc::new(RefCell::new(GameRunStatus::Idle)),
            run_status_checking: Rc::new(Cell::new(false)),
            run_status_dirty: Rc::new(Cell::new(false)),
            queue_state: Rc::new(RefCell::new(None)),
            last_progress: Rc::new(RefCell::new(None)),
            metrics: Rc::new(RefCell::new(ProgressMetrics::default())),
            hero_pic,
            last_bg_url: Rc::new(RefCell::new(String::new())),
            game_icon,
            last_icon_url: Rc::new(RefCell::new(String::new())),
            prev_bg_btn,
            next_bg_btn,
            status_chip,
            pt_title_lbl,
            playtime_lbl,
            lp_title_lbl,
            last_played_lbl,
            title_lbl,
            chips_box,
            primary_btn,
            preload_btn,
            settings_btn,
            log_toggle_btn,
            menu_btn,
            action_group,
            transfer_card,
            transfer_phase,
            transfer_stats,
            transfer_bar,
            transfer_pause_btn,
            transfer_cancel_btn,
            overview_group,
            dir_row,
            open_dir_row_btn: open_dir_row_btn.clone(),
            runner_row,
            tweaks_row,
            open_cfg_btn: open_cfg_btn.clone(),
            log_revealer,
            log_title_lbl,
            log_status_chip,
            log_copy_btn,
            log_clear_btn,
            log_scroll,
            log_buffer,
            log_has_lines: Rc::new(std::cell::Cell::new(false)),
            pending_log: Rc::new(RefCell::new(String::new())),
            log_flush_scheduled: Rc::new(Cell::new(false)),
            empty_status,
            browse_btn,
            scroll,
        };

        view.wire_signals(&open_dir_row_btn, &open_cfg_btn);
        view
    }

    pub fn retranslate(&self) {
        self.empty_status.set_title(&i18n::tr("gtk_ui.no_game_selected"));
        self.empty_status
            .set_description(Some(&i18n::tr("gtk_ui.no_game_selected_sub")));
        self.browse_btn.set_label(&i18n::tr("gtk_ui.browse_catalog"));
        self.prev_bg_btn
            .set_tooltip_text(Some(&i18n::tr("gtk_ui.prev_bg")));
        self.next_bg_btn
            .set_tooltip_text(Some(&i18n::tr("gtk_ui.next_bg")));
        self.pt_title_lbl.set_label(&i18n::tr("play_stats.play_time"));
        self.lp_title_lbl
            .set_label(&i18n::tr("play_stats.last_played"));
        self.settings_btn
            .set_tooltip_text(Some(&i18n::tr("action_bar.game_settings_tooltip")));
        self.log_toggle_btn
            .set_tooltip_text(Some(&i18n::tr("gtk_ui.live_log_tooltip")));
        self.menu_btn
            .set_tooltip_text(Some(&i18n::tr("gtk_ui.more_actions")));
        self.menu_btn
            .set_menu_model(Some(&build_overflow_menu_model()));
        self.transfer_cancel_btn.set_label(&i18n::tr("gtk_ui.cancel"));
        self.overview_group
            .set_title(&i18n::tr("gtk_ui.overview_title"));
        self.dir_row.set_title(&i18n::tr("gtk_ui.game_folder"));
        self.open_dir_row_btn
            .set_tooltip_text(Some(&i18n::tr("game_settings.manage.open_game_folder")));
        self.runner_row.set_title(&i18n::tr("gtk_ui.runner_label"));
        self.tweaks_row.set_title(&i18n::tr("gtk_ui.tweaks_label"));
        self.open_cfg_btn.set_label(&i18n::tr("gtk_ui.configure"));
        self.log_title_lbl.set_label(&i18n::tr("gtk_ui.live_log_title"));
        self.log_copy_btn
            .set_tooltip_text(Some(&i18n::tr("gtk_ui.live_log_copy")));
        self.log_clear_btn
            .set_tooltip_text(Some(&i18n::tr("gtk_ui.live_log_clear")));
        if !self.log_has_lines.get() {
            self.log_buffer.set_text(&i18n::tr("gtk_ui.live_log_empty"));
        }
        self.refresh();
    }

    fn wire_signals(&self, open_dir_row_btn: &gtk::Button, open_cfg_btn: &gtk::Button) {
        self.widget.insert_action_group("game", Some(&self.action_group));

        {
            let v = self.clone();
            self.prev_bg_btn.connect_clicked(move |_| v.cycle_background(-1));
        }
        {
            let v = self.clone();
            self.next_bg_btn.connect_clicked(move |_| v.cycle_background(1));
        }
        {
            let v = self.clone();
            self.primary_btn.connect_clicked(move |_| v.handle_primary_click());
        }
        {
            let v = self.clone();
            self.preload_btn.connect_clicked(move |_| {
                let Some(iid) = v.install_id.borrow().clone() else {
                    return;
                };
                if downloader::enqueue_game_preload(&v.app, &iid).is_ok() {
                    v.app.emit(UiEvent::Toast(i18n::tr("gtk_ui.preload_queued")));
                }
            });
        }
        {
            let v = self.clone();
            self.settings_btn.connect_clicked(move |_| {
                if let Some(iid) = v.install_id.borrow().clone() {
                    present_game_settings_dialog(&v.widget, Arc::clone(&v.app), iid);
                }
            });
        }
        {
            let v = self.clone();
            self.log_toggle_btn.connect_toggled(move |btn| {
                let open = btn.is_active();
                v.log_revealer.set_reveal_child(open);
                if open {
                    v.scroll_log_to_bottom();
                }
            });
        }
        {
            let v = self.clone();
            self.log_copy_btn.connect_clicked(move |_| {
                let (start, end) = v.log_buffer.bounds();
                let txt = v.log_buffer.text(&start, &end, false);
                if let Some(disp) = gtk::gdk::Display::default() {
                    disp.clipboard().set_text(&txt);
                    v.app.emit(UiEvent::Toast(i18n::tr("gtk_ui.live_log_copied")));
                }
            });
        }
        {
            let v = self.clone();
            self.log_clear_btn.connect_clicked(move |_| {
                if let Some(iid) = v.install_id.borrow().clone() {
                    v.app.clear_launch_log(&iid);
                }
            });
        }
        {
            let v = self.clone();
            open_cfg_btn.connect_clicked(move |_| {
                if let Some(iid) = v.install_id.borrow().clone() {
                    present_game_settings_dialog(&v.widget, Arc::clone(&v.app), iid);
                }
            });
        }
        {
            let v = self.clone();
            open_dir_row_btn.connect_clicked(move |_| {
                if let Some(iid) = v.install_id.borrow().clone() {
                    let mid = v
                        .app
                        .get_install(&iid)
                        .map(|i| i.manifest_id)
                        .unwrap_or_default();
                    shortcuts::open_folder(&v.app, &mid, &iid, "", "install");
                }
            });
        }
        {
            let v = self.clone();
            self.transfer_pause_btn.connect_clicked(move |_| {
                let Some(iid) = v.install_id.borrow().clone() else {
                    return;
                };
                let st = v.queue_state.borrow().clone();
                let is_running = st
                    .as_ref()
                    .map(|q| q.running.iter().any(|r| r.install_id == iid))
                    .unwrap_or(false);
                if is_running {
                    downloader::pause_game_download(&v.app, &iid);
                } else {
                    downloader::resume_game_download(&v.app, &iid);
                }
            });
        }
        {
            let v = self.clone();
            self.transfer_cancel_btn.connect_clicked(move |_| {
                let Some(iid) = v.install_id.borrow().clone() else {
                    return;
                };
                let app2 = Arc::clone(&v.app);
                show_confirm(
                    &v.widget,
                    &i18n::tr("gtk_ui.cancel_download_q"),
                    &i18n::tr("gtk_ui.cancel_download_msg"),
                    &i18n::tr("gtk_ui.keep"),
                    &i18n::tr("gtk_ui.cancel_download"),
                    true,
                    move || {
                        downloader::cancel_download_for_install(&app2, &iid);
                    },
                );
            });
        }

        self.add_game_action("repair", |v, iid| {
            let app2 = Arc::clone(&v.app);
            show_confirm(
                &v.widget,
                &i18n::tr("gtk_ui.repair_confirm_q"),
                &i18n::tr("gtk_ui.repair_confirm_body"),
                &i18n::tr("gtk_ui.cancel"),
                &i18n::tr("gtk_ui.start_repair"),
                false,
                move || {
                    let _ = downloader::enqueue_game_repair(&app2, &iid);
                },
            );
        });
        self.add_game_action("force_play", |v, iid| {
            launch::game_launch(&v.app, &iid);
        });
        self.add_game_action("cancel_dl", |v, iid| {
            downloader::cancel_download_for_install(&v.app, &iid);
        });
        self.add_game_action("open_dir", |v, iid| {
            let mid = v
                .app
                .get_install(&iid)
                .map(|i| i.manifest_id)
                .unwrap_or_default();
            shortcuts::open_folder(&v.app, &mid, &iid, "", "install");
        });
        self.add_game_action("open_prefix", |v, iid| {
            let mid = v
                .app
                .get_install(&iid)
                .map(|i| i.manifest_id)
                .unwrap_or_default();
            shortcuts::open_folder(&v.app, &mid, &iid, "", "runner_prefix");
        });
        self.add_game_action("open_screenshots", |v, iid| {
            let mid = v
                .app
                .get_install(&iid)
                .map(|i| i.manifest_id)
                .unwrap_or_default();
            shortcuts::open_folder(&v.app, &mid, &iid, "", "screenshots");
        });
        self.add_game_action("open_logs", |v, iid| {
            let mid = v
                .app
                .get_install(&iid)
                .map(|i| i.manifest_id)
                .unwrap_or_default();
            shortcuts::open_folder(&v.app, &mid, &iid, "", "engine_log");
        });
        self.add_game_action("shortcut_desktop", |v, iid| {
            let Some(inst) = v.app.get_install(&iid) else {
                return;
            };
            if shortcuts::desktop_shortcut_exists(&inst) {
                shortcuts::remove_shortcut(&v.app, &iid, "desktop");
            } else {
                shortcuts::add_shortcut(&v.app, &iid, "desktop");
            }
        });
        self.add_game_action("shortcut_steam", |v, iid| {
            let Some(inst) = v.app.get_install(&iid) else {
                return;
            };
            if !inst.shortcut_is_steam {
                shortcuts::add_shortcut(&v.app, &iid, "steam");
            } else {
                shortcuts::remove_shortcut(&v.app, &iid, "steam");
            }
        });
    }

    fn add_game_action<F>(&self, name: &str, f: F)
    where
        F: Fn(&GameView, String) + 'static,
    {
        let act = gio::SimpleAction::new(name, None);
        let v = self.clone();
        act.connect_activate(move |_, _| {
            if let Some(iid) = v.install_id.borrow().clone() {
                f(&v, iid);
            }
        });
        self.action_group.add_action(&act);
    }

    pub fn set_install(&self, install_id: Option<String>) {
        let changed = *self.install_id.borrow() != install_id;
        *self.install_id.borrow_mut() = install_id;
        if changed {
            *self.last_progress.borrow_mut() = None;
        }
        self.refresh();
    }

    pub fn set_queue_state(&self, state: QueueStatePayload) {
        *self.queue_state.borrow_mut() = Some(state);
        self.refresh_button_and_transfer();
    }

    pub fn set_download_progress(&self, info: &DownloadProgressInfo) {
        if self.install_id.borrow().as_deref() == Some(info.job_id.as_str()) {
            *self.last_progress.borrow_mut() = Some(info.clone());
            self.render_transfer_card();
        }
    }

    pub fn refresh_run_status(&self) {
        let Some(iid) = self.install_id.borrow().clone() else {
            return;
        };
        if self.run_status_checking.get() {
            self.run_status_dirty.set(true);
            return;
        }
        self.run_status_checking.set(true);
        self.run_status_dirty.set(false);
        let app = Arc::clone(&self.app);
        let iid_bg = iid.clone();
        let view = self.clone();
        crate::ui::run_async(
            &self.app,
            async move { launch::check_game_running(&app, &iid_bg) },
            move |st| {
                view.run_status_checking.set(false);
                if view.install_id.borrow().as_deref() == Some(iid.as_str())
                    && *view.run_status.borrow() != st
                {
                    *view.run_status.borrow_mut() = st;
                    view.refresh_button_and_transfer();
                }
                if view.run_status_dirty.replace(false) {
                    view.refresh_run_status();
                }
            },
        );
    }

    pub fn on_game_closed(&self, iid: &str) {
        if self.install_id.borrow().as_deref() == Some(iid) {
            *self.run_status.borrow_mut() = GameRunStatus::Idle;
            self.refresh();
        }
    }

    pub fn on_launch_log_line(&self, iid: &str, line: &str) {
        if self.install_id.borrow().as_deref() != Some(iid) {
            return;
        }
        // Coalesce bursts of log lines: games can emit thousands of lines per
        // second and updating the TextBuffer for each one is expensive. The
        // event queue is drained quickly, then one buffer update happens per
        // main-loop idle iteration.
        {
            let mut pending = self.pending_log.borrow_mut();
            if !pending.is_empty() {
                pending.push('\n');
            }
            pending.push_str(line);
        }
        if !self.log_flush_scheduled.replace(true) {
            let v = self.clone();
            gtk::glib::idle_add_local_once(move || v.flush_pending_log());
        }
    }

    fn flush_pending_log(&self) {
        self.log_flush_scheduled.set(false);
        let text = {
            let mut pending = self.pending_log.borrow_mut();
            if pending.is_empty() {
                return;
            }
            std::mem::take(&mut *pending)
        };
        if !self.log_has_lines.get() {
            self.log_buffer.set_text(&text);
            self.log_has_lines.set(true);
        } else {
            let mut end = self.log_buffer.end_iter();
            self.log_buffer.insert(&mut end, &format!("\n{text}"));
        }
        let lines = self.log_buffer.line_count();
        if lines > 400 {
            let mut start = self.log_buffer.start_iter();
            if let Some(mut cut) = self.log_buffer.iter_at_line(lines - 400) {
                self.log_buffer.delete(&mut start, &mut cut);
            }
        }
        if self.log_revealer.reveals_child() {
            self.scroll_log_to_bottom();
        }
    }

    pub fn on_launch_log_cleared(&self, iid: &str) {
        if self.install_id.borrow().as_deref() == Some(iid) {
            self.pending_log.borrow_mut().clear();
            self.log_has_lines.set(false);
            self.log_buffer.set_text(&i18n::tr("gtk_ui.live_log_empty"));
        }
    }

    pub fn on_playtime_updated(&self, iid: &str, total_playtime: i64) {
        if self.install_id.borrow().as_deref() == Some(iid) {
            self.playtime_lbl
                .set_label(&format_playtime(total_playtime));
        }
    }

    fn sync_log_view(&self, iid: &str) {
        // A pending flush would duplicate lines that are already in the ring buffer.
        self.pending_log.borrow_mut().clear();
        let lines = self.app.get_launch_log(iid);
        if lines.is_empty() {
            self.log_has_lines.set(false);
            self.log_buffer.set_text(&i18n::tr("gtk_ui.live_log_empty"));
        } else {
            self.log_has_lines.set(true);
            self.log_buffer.set_text(&lines.join("\n"));
            if self.log_revealer.reveals_child() {
                self.scroll_log_to_bottom();
            }
        }
    }

    fn scroll_log_to_bottom(&self) {
        let sc = self.log_scroll.clone();
        gtk::glib::idle_add_local_once(move || {
            let adj = sc.vadjustment();
            adj.set_value((adj.upper() - adj.page_size()).max(0.0));
        });
    }

    pub fn refresh(&self) {
        let Some(iid) = self.install_id.borrow().clone() else {
            self.scroll.set_visible(false);
            self.empty_status.set_visible(true);
            return;
        };
        let Some(inst) = self.app.get_install(&iid) else {
            self.scroll.set_visible(false);
            self.empty_status.set_visible(true);
            return;
        };
        self.empty_status.set_visible(false);
        self.scroll.set_visible(true);

        let gm = self.app.get_game_manifest_by_id(&inst.manifest_id);

        let bg_url = resolve_bg_url(&inst, gm.as_ref());
        if *self.last_bg_url.borrow() != bg_url {
            *self.last_bg_url.borrow_mut() = bg_url.clone();
            load_picture_from_url(&self.app, &self.hero_pic, bg_url);
        }

        let icon_url = if !inst.game_icon.is_empty() {
            inst.game_icon.clone()
        } else {
            gm.as_ref()
                .map(|g| g.assets.game_icon.clone())
                .unwrap_or_default()
        };
        if *self.last_icon_url.borrow() != icon_url {
            *self.last_icon_url.borrow_mut() = icon_url.clone();
            load_image_from_url(&self.app, &self.game_icon, icon_url);
        }

        let bgs = gm
            .as_ref()
            .map(collect_unique_backgrounds)
            .unwrap_or_default();
        let has_multi_bg = bgs.len() > 1;
        self.prev_bg_btn.set_visible(has_multi_bg);
        self.next_bg_btn.set_visible(has_multi_bg);

        self.playtime_lbl
            .set_label(&format_playtime(inst.total_playtime));
        self.last_played_lbl
            .set_label(&format_last_played(&inst.last_played_time));

        let display_title = clean_game_display_title(&inst.name, &inst.version);
        self.title_lbl.set_label(&display_title);
        self.title_lbl.set_tooltip_text(Some(&inst.name));

        while let Some(c) = self.chips_box.first_child() {
            self.chips_box.remove(&c);
        }
        self.chips_box.append(
            &gtk::Label::builder()
                .label(format!("v{}", inst.version))
                .css_classes(["meta-chip"])
                .build(),
        );
        if !inst.runner_version.is_empty() && inst.runner_version != "none" {
            let runner_chip = if inst.runner_version == "native" {
                i18n::tr("gtk_ui.custom_mode_native")
            } else {
                inst.runner_version.clone()
            };
            self.chips_box.append(
                &gtk::Label::builder()
                    .label(&runner_chip)
                    .css_classes(["meta-chip"])
                    .build(),
            );
        }
        if !inst.audio_langs.is_empty() && inst.audio_langs != "none" {
            self.chips_box.append(
                &gtk::Label::builder()
                    .label(inst.audio_langs.to_uppercase())
                    .css_classes(["meta-chip"])
                    .build(),
            );
        }
        if inst.steam_imported {
            self.chips_box.append(
                &gtk::Label::builder()
                    .label("Steam")
                    .css_classes(["accent-chip"])
                    .build(),
            );
        }

        self.dir_row.set_subtitle(&inst.directory);
        let runner_sub = if inst.runner_version == "native" {
            i18n::tr("gtk_ui.custom_mode_native")
        } else if inst.runner_version.is_empty() || inst.runner_version == "none" {
            i18n::tr("gtk_ui.none_configured")
        } else {
            format!(
                "{}  •  {}: {}",
                inst.runner_version,
                i18n::tr("install_game.prefix_path.label"),
                inst.runner_prefix
            )
        };
        self.runner_row.set_subtitle(&runner_sub);

        let mut features = Vec::new();
        if inst.use_xxmi {
            features.push("XXMI");
        }
        if inst.use_fps_unlock {
            features.push("FPS Unlock");
        }
        if inst.use_gamemode {
            features.push("GameMode");
        }
        if inst.use_mangohud {
            features.push("MangoHud");
        }
        if inst.use_gamescope {
            features.push("Gamescope");
        }
        if inst.show_discord_rpc {
            features.push("Discord RPC");
        }
        let tweaks_str = if features.is_empty() {
            i18n::tr("gtk_ui.default_launch_cfg")
        } else {
            features.join(" • ")
        };
        self.tweaks_row.set_subtitle(&tweaks_str);

        self.sync_log_view(&iid);
        self.refresh_button_and_transfer();
    }

    fn refresh_button_and_transfer(&self) {
        let Some(iid) = self.install_id.borrow().clone() else {
            return;
        };
        let Some(inst) = self.app.get_install(&iid) else {
            return;
        };
        let gm = self.app.get_game_manifest_by_id(&inst.manifest_id);
        let rs = downloader::get_resume_states(&inst.directory);
        let st = self.queue_state.borrow().clone();
        let run_st = *self.run_status.borrow();

        let is_running_job = st
            .as_ref()
            .map(|q| q.running.iter().any(|r| r.install_id == iid))
            .unwrap_or(false);
        let is_queued_job = st
            .as_ref()
            .map(|q| q.queued.iter().any(|r| r.install_id == iid))
            .unwrap_or(false);
        let is_paused_job = st
            .as_ref()
            .map(|q| q.paused_jobs.iter().any(|r| r.install_id == iid))
            .unwrap_or(false);

        let exe_missing = launch::resolve_install_exe_path(&inst, gm.as_ref())
            .is_none_or(|p| !p.exists());

        let update_available = gm
            .as_ref()
            .map(|g| {
                !inst.ignore_updates
                    && compare_version(&inst.version, &g.latest_version) == std::cmp::Ordering::Less
            })
            .unwrap_or(false);

        let btn_type = if is_running_job {
            ActionButtonType::Pause
        } else if is_queued_job {
            ActionButtonType::Queued
        } else if is_paused_job || rs.downloading || rs.updating || rs.repairing {
            ActionButtonType::Resume
        } else if gm.is_some() && (!downloader::validate_path_exists(&inst.directory) || exe_missing) {
            ActionButtonType::Download
        } else if update_available {
            ActionButtonType::Update
        } else {
            ActionButtonType::Launch
        };

        for cls in ["suggested-action", "warning-action", "success-action"] {
            self.primary_btn.remove_css_class(cls);
        }

        if run_st != GameRunStatus::Idle {
            self.log_status_chip.set_label(&i18n::tr("gtk_ui.live_log_active"));
            self.log_status_chip.remove_css_class("meta-chip");
            self.log_status_chip.add_css_class("accent-chip");
            self.primary_btn.set_sensitive(false);
            self.primary_btn.set_label(&match run_st {
                GameRunStatus::Preparing => i18n::tr("game_button.preparing"),
                GameRunStatus::Launching => i18n::tr("game_button.launching"),
                GameRunStatus::Running => i18n::tr("game_button.running"),
                GameRunStatus::Idle => i18n::tr("game_button.play"),
            });
            self.status_chip.set_label(&i18n::tr("game_button.running"));
            self.status_chip.set_visible(true);
        } else {
            self.log_status_chip.set_label(&i18n::tr("gtk_ui.live_log_idle"));
            self.log_status_chip.remove_css_class("accent-chip");
            self.log_status_chip.add_css_class("meta-chip");
            self.primary_btn.set_sensitive(true);
            match btn_type {
                ActionButtonType::Launch => {
                    self.primary_btn.set_label(&i18n::tr("game_button.play"));
                    self.primary_btn.add_css_class("suggested-action");
                    self.status_chip.set_visible(false);
                }
                ActionButtonType::Update => {
                    self.primary_btn.set_label(&i18n::tr("game_button.update"));
                    self.primary_btn.add_css_class("warning-action");
                    if let Some(ref g) = gm {
                        self.status_chip.set_label(&format!(
                            "{} ({})",
                            i18n::tr("game_info.update_available"),
                            g.latest_version
                        ));
                        self.status_chip.set_visible(true);
                    }
                }
                ActionButtonType::Download => {
                    self.primary_btn.set_label(&i18n::tr("game_button.install"));
                    self.primary_btn.add_css_class("suggested-action");
                    self.status_chip.set_visible(false);
                }
                ActionButtonType::Resume => {
                    self.primary_btn.set_label(&i18n::tr("game_button.resume"));
                    self.primary_btn.add_css_class("suggested-action");
                    self.status_chip
                        .set_label(&i18n::tr("downloads_page.status.paused"));
                    self.status_chip.set_visible(true);
                }
                ActionButtonType::Pause => {
                    self.primary_btn.set_label(&i18n::tr("game_button.pause"));
                    self.status_chip
                        .set_label(&i18n::tr("downloads_page.status.downloading"));
                    self.status_chip.set_visible(true);
                }
                ActionButtonType::Queued => {
                    self.primary_btn.set_label(&i18n::tr("game_button.queued"));
                    self.status_chip
                        .set_label(&i18n::tr("downloads_page.status.queued"));
                    self.status_chip.set_visible(true);
                }
            }
        }

        let has_preload = gm
            .as_ref()
            .map(|g| downloader::is_preload_available(&inst, g))
            .unwrap_or(false);
        if has_preload && btn_type == ActionButtonType::Launch {
            self.preload_btn.set_visible(true);
            if rs.preloading {
                self.preload_btn.set_label(&i18n::tr("gtk_ui.preloaded_btn"));
                self.preload_btn.set_sensitive(false);
            } else {
                self.preload_btn
                    .set_label(&i18n::tr("action_bar.predownload_tooltip"));
                self.preload_btn
                    .set_sensitive(!is_running_job && !is_queued_job);
            }
        } else {
            self.preload_btn.set_visible(false);
        }

        if let Some(a) = self.action_group.lookup_action("repair") {
            let _ = a
                .downcast_ref::<gio::SimpleAction>()
                .map(|sa| sa.set_enabled(gm.is_some()));
        }
        if let Some(a) = self.action_group.lookup_action("force_play") {
            let _ = a
                .downcast_ref::<gio::SimpleAction>()
                .map(|sa| sa.set_enabled(btn_type == ActionButtonType::Update));
        }
        if let Some(a) = self.action_group.lookup_action("cancel_dl") {
            let _ = a.downcast_ref::<gio::SimpleAction>().map(|sa| {
                sa.set_enabled(
                    is_running_job
                        || is_queued_job
                        || is_paused_job
                        || rs.downloading
                        || rs.updating
                        || rs.repairing,
                )
            });
        }

        self.render_transfer_card();
    }

    fn render_transfer_card(&self) {
        let Some(iid) = self.install_id.borrow().clone() else {
            self.transfer_card.set_visible(false);
            return;
        };
        let st = self.queue_state.borrow().clone();
        let is_running = st
            .as_ref()
            .map(|q| q.running.iter().any(|r| r.install_id == iid))
            .unwrap_or(false);
        let is_paused = st
            .as_ref()
            .map(|q| q.paused_jobs.iter().any(|r| r.install_id == iid))
            .unwrap_or(false);
        let is_queued = st
            .as_ref()
            .map(|q| q.queued.iter().any(|r| r.install_id == iid))
            .unwrap_or(false);

        if !is_running && !is_paused && !is_queued {
            self.transfer_card.set_visible(false);
            return;
        }

        self.transfer_card.set_visible(true);
        self.transfer_pause_btn.set_visible(is_running || is_paused);
        let tp_lbl = if is_running {
            i18n::tr("game_button.pause")
        } else {
            i18n::tr("game_button.resume")
        };
        self.transfer_pause_btn.set_label(&tp_lbl);

        if is_queued {
            self.transfer_phase
                .set_label(&i18n::tr("downloads_page.status.queued"));
            self.transfer_stats.set_label("");
            self.transfer_bar.set_fraction(0.0);
            return;
        }
        if is_paused {
            self.transfer_phase.set_label(&i18n::tr("downloads_page.paused"));
            self.transfer_stats.set_label("");
            return;
        }

        if let Some(p) = self.last_progress.borrow().as_ref() {
            let phase_name = match p.phase {
                1 => i18n::tr("gtk_ui.verifying"),
                2 => i18n::tr("downloads_page.downloading"),
                3 => i18n::tr("downloads_page.installing"),
                4 => i18n::tr("gtk_ui.validating"),
                5 => i18n::tr("gtk_ui.finalizing"),
                _ => i18n::tr("gtk_ui.working"),
            };
            let (cur, tot) = if p.phase == 3 && p.install_total > 0 {
                (p.install_progress, p.install_total)
            } else {
                (p.progress, p.total)
            };
            let frac = if tot > 0 {
                (cur as f64 / tot as f64).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let (net, disk, eta) = {
                let mut rate = self.metrics.borrow_mut();
                rate.update(p, cur);
                rate.display(p, cur, tot)
            };
            self.transfer_phase
                .set_label(&format!("{phase_name} — {:.1}%", frac * 100.0));
            self.transfer_bar.set_fraction(frac);
            self.transfer_stats.set_label(&format!(
                "{} / {}  •  {}: {}  •  {}: {}  •  {} {}",
                fischl::utils::prettify_bytes(cur),
                fischl::utils::prettify_bytes(tot),
                i18n::tr("downloads_page.network"),
                format_speed(net),
                i18n::tr("downloads_page.disk"),
                format_speed(disk),
                i18n::tr("downloads_page.estimate_label"),
                eta
            ));
        } else {
            self.transfer_phase.set_label(&i18n::tr("gtk_ui.preparing"));
            self.transfer_stats.set_label("");
            self.transfer_bar.set_fraction(0.0);
        }
    }

    fn handle_primary_click(&self) {
        let Some(iid) = self.install_id.borrow().clone() else {
            return;
        };
        let Some(inst) = self.app.get_install(&iid) else {
            return;
        };
        let gm = self.app.get_game_manifest_by_id(&inst.manifest_id);
        let rs = downloader::get_resume_states(&inst.directory);
        let st = self.queue_state.borrow().clone();

        if st
            .as_ref()
            .map(|q| q.running.iter().any(|r| r.install_id == iid))
            .unwrap_or(false)
        {
            downloader::pause_game_download(&self.app, &iid);
            return;
        }
        if st
            .as_ref()
            .map(|q| q.paused_jobs.iter().any(|r| r.install_id == iid))
            .unwrap_or(false)
            || rs.downloading
            || rs.updating
            || rs.repairing
        {
            downloader::resume_game_download(&self.app, &iid);
            return;
        }
        if st
            .as_ref()
            .map(|q| q.queued.iter().any(|r| r.install_id == iid))
            .unwrap_or(false)
        {
            if let Some(q) = st.and_then(|s| s.queued.into_iter().find(|r| r.install_id == iid)) {
                let h = self.app.downloads.queue.lock().unwrap().clone();
                if let Some(queue) = h {
                    queue.activate_job(&q.id);
                }
            }
            return;
        }

        let exe_missing = launch::resolve_install_exe_path(&inst, gm.as_ref())
            .is_none_or(|p| !p.exists());
        if gm.is_none() && exe_missing {
            show_alert(
                &self.widget,
                &inst.name,
                &i18n::tr("gtk_ui.custom_exe_missing_msg"),
                &i18n::tr("dialogs.buttons.ok"),
            );
            return;
        }
        if gm.is_some() && (!downloader::validate_path_exists(&inst.directory) || exe_missing) {
            let biz = gm.as_ref().map(|g| g.biz.clone()).unwrap_or_default();
            let _ = downloader::enqueue_game_download(
                &self.app,
                &iid,
                &biz,
                &inst.audio_langs,
                &inst.region_code,
            );
            return;
        }

        let update_needed = gm
            .as_ref()
            .map(|g| {
                !inst.ignore_updates
                    && compare_version(&inst.version, &g.latest_version) == std::cmp::Ordering::Less
            })
            .unwrap_or(false);
        if update_needed {
            let _ = downloader::enqueue_game_update(&self.app, &iid);
            return;
        }

        if launch::game_launch(&self.app, &iid) {
            *self.run_status.borrow_mut() = GameRunStatus::Launching;
            self.refresh_button_and_transfer();
        }
    }

    fn cycle_background(&self, delta: isize) {
        let Some(iid) = self.install_id.borrow().clone() else {
            return;
        };
        let Some(inst) = self.app.get_install(&iid) else {
            return;
        };
        let Some(gm) = self.app.get_game_manifest_by_id(&inst.manifest_id) else {
            return;
        };
        let bgs = collect_unique_backgrounds(&gm);
        if bgs.len() <= 1 {
            return;
        }
        let cur_idx = bgs
            .iter()
            .position(|u| *u == inst.game_background)
            .unwrap_or(0) as isize;
        let next_idx = (cur_idx + delta).rem_euclid(bgs.len() as isize) as usize;
        let next_url = bgs[next_idx].clone();
        self.app.block_on(
            self.app
                .db
                .update_install_string(&iid, "game_background", &next_url),
        );
        self.app.emit(UiEvent::InstallsChanged);
    }
}

fn build_overflow_menu_model() -> gio::Menu {
    let menu_model = gio::Menu::new();
    let menu_sec1 = gio::Menu::new();
    menu_sec1.append(Some(&i18n::tr("game_settings.manage.repair_game")), Some("game.repair"));
    menu_sec1.append(Some(&i18n::tr("gtk_ui.force_play")), Some("game.force_play"));
    menu_sec1.append(Some(&i18n::tr("gtk_ui.cancel_download")), Some("game.cancel_dl"));
    let menu_sec2 = gio::Menu::new();
    menu_sec2.append(
        Some(&i18n::tr("game_settings.manage.open_game_folder")),
        Some("game.open_dir"),
    );
    menu_sec2.append(
        Some(&i18n::tr("game_settings.manage.open_prefix_folder")),
        Some("game.open_prefix"),
    );
    menu_sec2.append(
        Some(&i18n::tr("gtk_ui.screenshots_title")),
        Some("game.open_screenshots"),
    );
    menu_sec2.append(
        Some(&i18n::tr("game_settings.manage.open_engine_log")),
        Some("game.open_logs"),
    );
    let menu_sec3 = gio::Menu::new();
    menu_sec3.append(
        Some(&i18n::tr("gtk_ui.desktop_shortcut_title")),
        Some("game.shortcut_desktop"),
    );
    menu_sec3.append(
        Some(&i18n::tr("gtk_ui.steam_shortcut_title")),
        Some("game.shortcut_steam"),
    );
    menu_model.append_section(None, &menu_sec1);
    menu_model.append_section(None, &menu_sec2);
    menu_model.append_section(None, &menu_sec3);
    menu_model
}

fn resolve_bg_url(inst: &LauncherInstall, gm: Option<&GameManifest>) -> String {
    if !inst.game_background.is_empty() {
        return inst.game_background.clone();
    }
    if let Some(g) = gm {
        if let Some(ver) = g
            .game_versions
            .iter()
            .find(|v| v.metadata.version == inst.version)
        {
            if !ver.assets.game_background.is_empty() {
                return ver.assets.game_background.clone();
            }
        }
        return g.assets.game_background.clone();
    }
    String::new()
}

fn collect_unique_backgrounds(gm: &GameManifest) -> Vec<String> {
    let mut out = Vec::new();
    for v in &gm.game_versions {
        let url = v.assets.game_background.trim();
        if !url.is_empty() && !out.iter().any(|u| u == url) {
            out.push(url.to_string());
        }
    }
    if !gm.assets.game_background.is_empty()
        && !out.iter().any(|u| u == &gm.assets.game_background)
    {
        out.push(gm.assets.game_background.clone());
    }
    out
}
