use crate::app::{AppCore, DownloadProgressInfo};
use crate::backend::download_queue::{QueueJobStatus, QueueJobView, QueueStatePayload};
use crate::backend::downloader;
use crate::i18n;
use crate::ui::cover_picture::CoverPicture;
use crate::ui::{
    format_speed, load_cover_from_url_sized, show_confirm, ProgressMetrics,
};
use gtk4 as gtk;
use gtk::prelude::*;
use libadwaita as adw;
use adw::prelude::*;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Copy)]
struct SpeedSample {
    net: u64,
    disk: u64,
}

#[derive(Clone)]
pub struct DownloadsView {
    pub widget: gtk::ScrolledWindow,
    app: Arc<AppCore>,
    queue_state: Rc<RefCell<Option<QueueStatePayload>>>,
    last_progress: Rc<RefCell<Option<DownloadProgressInfo>>>,
    history: Rc<RefCell<VecDeque<SpeedSample>>>,
    rate: Rc<RefCell<ProgressMetrics>>,
    title_lbl: gtk::Label,
    sub_lbl: gtk::Label,
    pause_all_btn: gtk::Button,
    clear_done_btn: gtk::Button,
    empty_status: adw::StatusPage,
    active_card: gtk::Box,
    active_bg: CoverPicture,
    last_active_bg_url: Rc<RefCell<String>>,
    active_job_id: Rc<RefCell<Option<String>>>,
    active_kind_key: Rc<RefCell<Option<&'static str>>>,
    active_title: gtk::Label,
    active_phase: gtk::Label,
    active_bar: gtk::ProgressBar,
    active_stats: gtk::Label,
    active_pause_btn: gtk::Button,
    active_cancel_btn: gtk::Button,
    legend_lbl: gtk::Label,
    chart_area: gtk::DrawingArea,
    queued_group: adw::PreferencesGroup,
    queued_rows: Rc<RefCell<Vec<adw::ActionRow>>>,
    completed_group: adw::PreferencesGroup,
    completed_rows: Rc<RefCell<Vec<adw::ActionRow>>>,
}

impl DownloadsView {
    pub fn new(app: Arc<AppCore>) -> Self {
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();
        let clamp = adw::Clamp::builder()
            .maximum_size(940)
            .tightening_threshold(600)
            .margin_top(16)
            .margin_bottom(28)
            .margin_start(20)
            .margin_end(20)
            .build();
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(16)
            .build();

        let hdr = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(10)
            .build();
        let title_col = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .hexpand(true)
            .build();
        let title_lbl = gtk::Label::builder()
            .label(&i18n::tr("sidebar.downloads"))
            .halign(gtk::Align::Start)
            .css_classes(["title-2"])
            .build();
        // Fixed natural widths keep the toplevel's requested size constant
        // while the text changes. Tiling compositors (niri) otherwise resize
        // the window on every progress update and it visibly twitches.
        let sub_lbl = gtk::Label::builder()
            .label(&i18n::tr("downloads_page.no_active_downloads_sub"))
            .halign(gtk::Align::Start)
            .width_chars(48)
            .css_classes(["caption", "dim-label"])
            .build();
        title_col.append(&title_lbl);
        title_col.append(&sub_lbl);

        let pause_all_btn = gtk::Button::builder()
            .label(&i18n::tr("gtk_ui.pause_queue"))
            .valign(gtk::Align::Center)
            .build();
        let clear_done_btn = gtk::Button::builder()
            .label(&i18n::tr("downloads_page.clear_all"))
            .valign(gtk::Align::Center)
            .sensitive(false)
            .build();
        hdr.append(&title_col);
        hdr.append(&pause_all_btn);
        hdr.append(&clear_done_btn);
        root.append(&hdr);

        let empty_status = adw::StatusPage::builder()
            .icon_name("folder-download-symbolic")
            .title(&i18n::tr("downloads_page.no_active_downloads"))
            .description(&i18n::tr("downloads_page.no_active_downloads_sub"))
            .vexpand(true)
            .build();
        root.append(&empty_status);

        let active_card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .css_classes(["downloads-hero-card"])
            .visible(false)
            .build();

        // The cover is a custom widget with a fixed height: a plain
        // GtkPicture reports the artwork's natural size and would make the
        // banner grow to several hundred pixels tall.
        let banner_overlay = gtk::Overlay::builder().hexpand(true).build();
        let active_bg = CoverPicture::new(240, 480, 164);
        active_bg.set_hexpand(true);
        active_bg.set_corner_radius(13.0);
        banner_overlay.set_child(Some(&active_bg));
        let fade = gtk::Box::builder()
            .css_classes(["downloads-banner-fade"])
            .hexpand(true)
            .vexpand(true)
            .can_target(false)
            .build();
        banner_overlay.add_overlay(&fade);

        let ov_content = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(14)
            .margin_start(18)
            .margin_end(18)
            .margin_top(12)
            .margin_bottom(16)
            .valign(gtk::Align::End)
            .build();
        let left_info = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let active_title = gtk::Label::builder()
            .halign(gtk::Align::Fill)
            .hexpand(true)
            .xalign(0.0)
            .width_chars(28)
            .max_width_chars(28)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["title-2"])
            .build();
        let active_phase = gtk::Label::builder()
            .halign(gtk::Align::Fill)
            .hexpand(true)
            .xalign(0.0)
            .width_chars(42)
            .max_width_chars(42)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["caption", "accent"])
            .build();
        left_info.append(&active_title);
        left_info.append(&active_phase);
        ov_content.append(&left_info);

        let ov_btns = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .valign(gtk::Align::Center)
            .build();
        let active_pause_btn = gtk::Button::builder()
            .label(&i18n::tr("game_button.pause"))
            .build();
        let active_cancel_btn = gtk::Button::builder()
            .label(&i18n::tr("gtk_ui.cancel"))
            .css_classes(["destructive-action"])
            .build();
        ov_btns.append(&active_pause_btn);
        ov_btns.append(&active_cancel_btn);
        ov_content.append(&ov_btns);
        banner_overlay.add_overlay(&ov_content);
        active_card.append(&banner_overlay);

        let body_pad = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .margin_start(16)
            .margin_end(16)
            .margin_bottom(14)
            .build();
        let active_bar = gtk::ProgressBar::builder().hexpand(true).build();
        let stats_line = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(12)
            .build();
        let active_stats = gtk::Label::builder()
            .halign(gtk::Align::Fill)
            .hexpand(true)
            .xalign(0.0)
            .width_chars(78)
            .max_width_chars(78)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["caption", "mono", "dim-value"])
            .build();
        let legend_lbl = gtk::Label::builder()
            .label(&format!(
                "● {}   ● {}",
                i18n::tr("downloads_page.network"),
                i18n::tr("downloads_page.disk")
            ))
            .css_classes(["caption", "accent"])
            .build();
        stats_line.append(&active_stats);
        stats_line.append(&legend_lbl);

        let chart_area = gtk::DrawingArea::builder()
            .height_request(78)
            .hexpand(true)
            .css_classes(["downloads-chart"])
            .build();

        body_pad.append(&active_bar);
        body_pad.append(&stats_line);
        body_pad.append(&chart_area);
        active_card.append(&body_pad);
        root.append(&active_card);

        let queued_group = adw::PreferencesGroup::builder()
            .title(gtk::glib::markup_escape_text(&i18n::tr_vars(
                "downloads_page.queue_title",
                &[("count", "0")],
            )))
            .visible(false)
            .build();
        root.append(&queued_group);

        let completed_group = adw::PreferencesGroup::builder()
            .title(gtk::glib::markup_escape_text(&i18n::tr(
                "downloads_page.completed_title",
            )))
            .visible(false)
            .build();
        root.append(&completed_group);

        clamp.set_child(Some(&root));
        scroll.set_child(Some(&clamp));

        let history: Rc<RefCell<VecDeque<SpeedSample>>> =
            Rc::new(RefCell::new(VecDeque::with_capacity(64)));
        let hist_draw = Rc::clone(&history);
        let probe_draw = legend_lbl.clone();
        chart_area.set_draw_func(move |area, cr, width, height| {
            let samples = hist_draw.borrow();
            let w = width as f64;
            let h = height as f64;
            let fg = area.color();
            let accent = probe_draw.color();

            let top = 5.0;
            let bottom = h - 5.0;

            cr.set_line_width(1.0);
            cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, 0.10);
            cr.move_to(0.0, bottom);
            cr.line_to(w, bottom);
            let _ = cr.stroke();

            if samples.len() < 2 {
                return;
            }
            let max_val = samples
                .iter()
                .map(|s| s.net.max(s.disk))
                .max()
                .unwrap_or(1)
                .max(1024) as f64;

            let n = samples.len();
            let step = w / (n.saturating_sub(1).max(1) as f64);
            let y_for = |v: u64| bottom - ((v as f64 / max_val) * (bottom - top));

            cr.move_to(0.0, bottom);
            for (i, s) in samples.iter().enumerate() {
                cr.line_to(i as f64 * step, y_for(s.net));
            }
            cr.line_to((n - 1) as f64 * step, bottom);
            cr.close_path();
            cr.set_source_rgba(
                accent.red() as f64,
                accent.green() as f64,
                accent.blue() as f64,
                0.12,
            );
            let _ = cr.fill();

            cr.set_line_width(2.0);
            for (i, s) in samples.iter().enumerate() {
                let x = i as f64 * step;
                let y = y_for(s.net);
                if i == 0 {
                    cr.move_to(x, y);
                } else {
                    cr.line_to(x, y);
                }
            }
            cr.set_source_rgba(
                accent.red() as f64,
                accent.green() as f64,
                accent.blue() as f64,
                0.92,
            );
            let _ = cr.stroke();

            cr.set_line_width(1.5);
            for (i, s) in samples.iter().enumerate() {
                let x = i as f64 * step;
                let y = y_for(s.disk);
                if i == 0 {
                    cr.move_to(x, y);
                } else {
                    cr.line_to(x, y);
                }
            }
            cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, 0.45);
            let _ = cr.stroke();
        });

        let view = Self {
            widget: scroll,
            app: Arc::clone(&app),
            queue_state: Rc::new(RefCell::new(None)),
            last_progress: Rc::new(RefCell::new(None)),
            history,
            rate: Rc::new(RefCell::new(ProgressMetrics::default())),
            title_lbl,
            sub_lbl,
            pause_all_btn: pause_all_btn.clone(),
            clear_done_btn: clear_done_btn.clone(),
            empty_status,
            active_card,
            active_bg,
            last_active_bg_url: Rc::new(RefCell::new(String::new())),
            active_job_id: Rc::new(RefCell::new(None)),
            active_kind_key: Rc::new(RefCell::new(None)),
            active_title,
            active_phase,
            active_bar,
            active_stats,
            active_pause_btn: active_pause_btn.clone(),
            active_cancel_btn: active_cancel_btn.clone(),
            legend_lbl,
            chart_area,
            queued_group,
            queued_rows: Rc::new(RefCell::new(Vec::new())),
            completed_group,
            completed_rows: Rc::new(RefCell::new(Vec::new())),
        };

        {
            let v = view.clone();
            pause_all_btn.connect_clicked(move |_| {
                let paused = v
                    .queue_state
                    .borrow()
                    .as_ref()
                    .map(|q| q.paused)
                    .unwrap_or(false);
                if let Some(q) = v.app.downloads.queue.lock().unwrap().clone() {
                    q.set_paused(!paused);
                }
            });
        }
        {
            let v = view.clone();
            clear_done_btn.connect_clicked(move |_| {
                if let Some(q) = v.app.downloads.queue.lock().unwrap().clone() {
                    q.clear_completed();
                }
            });
        }
        {
            let v = view.clone();
            active_pause_btn.connect_clicked(move |_| {
                if let Some(job) = v
                    .queue_state
                    .borrow()
                    .as_ref()
                    .and_then(|q| q.running.first().cloned())
                {
                    downloader::pause_game_download(&v.app, &job.install_id);
                }
            });
        }
        {
            let v = view.clone();
            active_cancel_btn.connect_clicked(move |_| {
                let Some(job) = v
                    .queue_state
                    .borrow()
                    .as_ref()
                    .and_then(|q| q.running.first().cloned())
                else {
                    return;
                };
                let app2 = Arc::clone(&v.app);
                let jid = job.id.clone();
                show_confirm(
                    &v.widget,
                    &i18n::tr("gtk_ui.cancel_download_q"),
                    &job.name,
                    &i18n::tr("gtk_ui.keep"),
                    &i18n::tr("gtk_ui.cancel_download"),
                    true,
                    move || {
                        if let Some(q) = app2.downloads.queue.lock().unwrap().clone() {
                            q.remove(&jid);
                        }
                    },
                );
            });
        }

        if let Some(q) = app.downloads.queue.lock().unwrap().clone() {
            if let Some(st) = q.get_state() {
                view.set_queue_state(st);
            }
        }

        view
    }

    pub fn retranslate(&self) {
        self.title_lbl.set_label(&i18n::tr("sidebar.downloads"));
        self.sub_lbl
            .set_label(&i18n::tr("downloads_page.no_active_downloads_sub"));
        self.clear_done_btn
            .set_label(&i18n::tr("downloads_page.clear_all"));
        self.empty_status
            .set_title(&i18n::tr("downloads_page.no_active_downloads"));
        self.empty_status
            .set_description(Some(&i18n::tr("downloads_page.no_active_downloads_sub")));
        self.active_pause_btn
            .set_label(&i18n::tr("game_button.pause"));
        self.active_cancel_btn.set_label(&i18n::tr("gtk_ui.cancel"));
        self.legend_lbl.set_label(&format!(
            "● {}   ● {}",
            i18n::tr("downloads_page.network"),
            i18n::tr("downloads_page.disk")
        ));
        self.completed_group
            .set_title(&i18n::tr("downloads_page.completed_title"));
        if let Some(st) = self.queue_state.borrow().clone() {
            self.set_queue_state(st);
        } else {
            self.pause_all_btn.set_label(&i18n::tr("gtk_ui.pause_queue"));
        }
    }

    pub fn set_queue_state(&self, st: QueueStatePayload) {
        let pause_lbl = if st.paused {
            i18n::tr("gtk_ui.resume_queue")
        } else {
            i18n::tr("gtk_ui.pause_queue")
        };
        self.pause_all_btn.set_label(&pause_lbl);
        self.clear_done_btn.set_sensitive(!st.completed.is_empty());

        let any_items = !st.running.is_empty()
            || !st.queued.is_empty()
            || !st.paused_jobs.is_empty()
            || !st.completed.is_empty();
        self.empty_status.set_visible(!any_items);
        // Keep the subtitle in the layout at a constant width; hiding it would
        // change the window's requested width while a download is running.
        let sub_text = if any_items {
            String::new()
        } else {
            i18n::tr("downloads_page.no_active_downloads_sub")
        };
        self.sub_lbl.set_label(&sub_text);

        if let Some(run) = st.running.first() {
            self.active_card.set_visible(true);
            self.active_title.set_label(&run.name);
            *self.active_kind_key.borrow_mut() = Some(run.kind.label_key());
            let job_changed = self.active_job_id.borrow().as_deref() != Some(run.id.as_str());
            if job_changed {
                *self.active_job_id.borrow_mut() = Some(run.id.clone());
                self.history.borrow_mut().clear();
                self.chart_area.set_visible(false);
            }
            let can_pause = matches!(
                run.kind,
                crate::backend::download_queue::QueueJobKind::GameDownload
                    | crate::backend::download_queue::QueueJobKind::GameUpdate
                    | crate::backend::download_queue::QueueJobKind::GamePreload
                    | crate::backend::download_queue::QueueJobKind::GameRepair
            );
            self.active_pause_btn.set_visible(can_pause);

            let bg_url = self
                .app
                .get_install(&run.install_id)
                .map(|i| i.game_background)
                .unwrap_or_default();
            if *self.last_active_bg_url.borrow() != bg_url {
                *self.last_active_bg_url.borrow_mut() = bg_url.clone();
                load_cover_from_url_sized(&self.app, &self.active_bg, bg_url, (1280, 720));
            }
        } else {
            self.active_card.set_visible(false);
            *self.active_kind_key.borrow_mut() = None;
            *self.active_job_id.borrow_mut() = None;
            self.history.borrow_mut().clear();
            self.chart_area.set_visible(false);
            *self.last_progress.borrow_mut() = None;
        }

        for row in self.queued_rows.borrow_mut().drain(..) {
            self.queued_group.remove(&row);
        }
        let q_count = st.queued.len() + st.paused_jobs.len();
        self.queued_group.set_visible(q_count > 0);
        self.queued_group.set_title(&i18n::tr_vars(
            "downloads_page.queue_title",
            &[("count", &q_count.to_string())],
        ));

        for job in &st.paused_jobs {
            let row = self.build_job_row(job, true, false, false);
            self.queued_group.add(&row);
            self.queued_rows.borrow_mut().push(row);
        }
        let q_len = st.queued.len();
        for (idx, job) in st.queued.iter().enumerate() {
            let row = self.build_job_row(job, false, idx > 0, idx + 1 < q_len);
            self.queued_group.add(&row);
            self.queued_rows.borrow_mut().push(row);
        }

        for row in self.completed_rows.borrow_mut().drain(..) {
            self.completed_group.remove(&row);
        }
        self.completed_group.set_visible(!st.completed.is_empty());
        for job in &st.completed {
            let status_txt = match job.status {
                QueueJobStatus::Completed => i18n::tr("downloads_page.status.completed"),
                QueueJobStatus::Failed => i18n::tr("downloads_page.status.failed"),
                QueueJobStatus::Cancelled => i18n::tr("gtk_ui.cancel"),
                _ => String::new(),
            };
            let row = adw::ActionRow::builder()
                .use_markup(false)
                .title(&job.name)
                .subtitle(&format!("{status_txt}  •  {}", i18n::tr(job.kind.label_key())))
                .build();
            let rm_btn = gtk::Button::builder()
                .icon_name("window-close-symbolic")
                .css_classes(["flat"])
                .valign(gtk::Align::Center)
                .build();
            let app2 = Arc::clone(&self.app);
            let jid = job.id.clone();
            rm_btn.connect_clicked(move |_| {
                if let Some(q) = app2.downloads.queue.lock().unwrap().clone() {
                    q.remove(&jid);
                }
            });
            row.add_suffix(&rm_btn);
            self.completed_group.add(&row);
            self.completed_rows.borrow_mut().push(row);
        }

        *self.queue_state.borrow_mut() = Some(st);
    }

    pub fn set_progress(&self, info: &DownloadProgressInfo) {
        *self.last_progress.borrow_mut() = Some(info.clone());
        self.active_title.set_label(&info.name);
        let phase_name = match info.phase {
            1 => i18n::tr("gtk_ui.verifying"),
            2 => i18n::tr("downloads_page.downloading"),
            3 => i18n::tr("downloads_page.installing"),
            4 => i18n::tr("gtk_ui.validating"),
            5 => i18n::tr("gtk_ui.finalizing"),
            _ => i18n::tr("gtk_ui.transferring"),
        };
        let (cur, tot) = if info.phase == 3 && info.install_total > 0 {
            (info.install_progress, info.install_total)
        } else {
            (info.progress, info.total)
        };

        // Measure the overall rate from progress itself: during repair most of
        // the progress comes from locally validated files, so the backend's
        // network counter alone gives a meaningless ETA (and can spike when a
        // partial file is resumed).
        let (net, disk, eta) = {
            let mut rate = self.rate.borrow_mut();
            rate.update(info, cur);
            rate.display(info, cur, tot)
        };

        {
            let mut h = self.history.borrow_mut();
            if h.len() >= 60 {
                h.pop_front();
            }
            h.push_back(SpeedSample { net, disk });
            // A one-sample chart is just an empty box; show it once there is
            // an actual line to draw.
            self.chart_area.set_visible(h.len() >= 2);
        }

        let frac = if tot > 0 {
            (cur as f64 / tot as f64).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let phase_lbl = if let Some(kk) = *self.active_kind_key.borrow() {
            format!("{}  •  {phase_name} ({:.1}%)", i18n::tr(kk), frac * 100.0)
        } else {
            format!("{phase_name} ({:.1}%)", frac * 100.0)
        };
        self.active_phase.set_label(&phase_lbl);
        self.active_bar.set_fraction(frac);
        self.active_stats.set_label(&format!(
            "{} / {}   •   {}: {}   •   {}: {}   •   {} {}",
            fischl::utils::prettify_bytes(cur),
            fischl::utils::prettify_bytes(tot),
            i18n::tr("downloads_page.network"),
            format_speed(net),
            i18n::tr("downloads_page.disk"),
            format_speed(disk),
            i18n::tr("downloads_page.estimate_label"),
            eta,
        ));
        self.chart_area.queue_draw();
    }

    fn build_job_row(
        &self,
        job: &QueueJobView,
        is_paused: bool,
        can_up: bool,
        can_down: bool,
    ) -> adw::ActionRow {
        let sub = format!(
            "{}  •  {}",
            if is_paused {
                i18n::tr("downloads_page.status.paused")
            } else {
                i18n::tr("downloads_page.status.queued")
            },
            i18n::tr(job.kind.label_key())
        );
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&job.name)
            .subtitle(&sub)
            .build();

        if is_paused {
            let res_btn = gtk::Button::builder()
                .label(&i18n::tr("game_button.resume"))
                .css_classes(["suggested-action"])
                .valign(gtk::Align::Center)
                .build();
            let app2 = Arc::clone(&self.app);
            let iid = job.install_id.clone();
            res_btn.connect_clicked(move |_| {
                downloader::resume_game_download(&app2, &iid);
            });
            row.add_suffix(&res_btn);
        } else {
            let start_btn = gtk::Button::builder()
                .icon_name("media-playback-start-symbolic")
                .tooltip_text(&i18n::tr("downloads_page.start_now_tooltip"))
                .css_classes(["flat"])
                .valign(gtk::Align::Center)
                .build();
            let app2 = Arc::clone(&self.app);
            let jid = job.id.clone();
            start_btn.connect_clicked(move |_| {
                if let Some(q) = app2.downloads.queue.lock().unwrap().clone() {
                    q.activate_job(&jid);
                }
            });
            row.add_suffix(&start_btn);

            if can_up {
                let up_btn = gtk::Button::builder()
                    .icon_name("go-up-symbolic")
                    .tooltip_text(&i18n::tr("downloads_page.move_up_tooltip"))
                    .css_classes(["flat"])
                    .valign(gtk::Align::Center)
                    .build();
                let app2 = Arc::clone(&self.app);
                let jid = job.id.clone();
                up_btn.connect_clicked(move |_| {
                    if let Some(q) = app2.downloads.queue.lock().unwrap().clone() {
                        q.move_up(&jid);
                    }
                });
                row.add_suffix(&up_btn);
            }
            if can_down {
                let dn_btn = gtk::Button::builder()
                    .icon_name("go-down-symbolic")
                    .tooltip_text(&i18n::tr("downloads_page.move_down_tooltip"))
                    .css_classes(["flat"])
                    .valign(gtk::Align::Center)
                    .build();
                let app2 = Arc::clone(&self.app);
                let jid = job.id.clone();
                dn_btn.connect_clicked(move |_| {
                    if let Some(q) = app2.downloads.queue.lock().unwrap().clone() {
                        q.move_down(&jid);
                    }
                });
                row.add_suffix(&dn_btn);
            }
        }

        let rm_btn = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .css_classes(["flat", "destructive-action"])
            .tooltip_text(&i18n::tr("downloads_page.remove_tooltip"))
            .valign(gtk::Align::Center)
            .build();
        let app2 = Arc::clone(&self.app);
        let jid = job.id.clone();
        rm_btn.connect_clicked(move |_| {
            if let Some(q) = app2.downloads.queue.lock().unwrap().clone() {
                q.remove(&jid);
            }
        });
        row.add_suffix(&rm_btn);
        row
    }
}
