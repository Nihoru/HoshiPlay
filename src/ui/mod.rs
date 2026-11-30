pub mod catalog_view;
pub mod cover_picture;
pub mod custom_game_dialog;
pub mod downloads_view;
pub mod game_settings_dialog;
pub mod game_view;
pub mod install_dialog;
pub mod repo_dialog;
pub mod runners_view;
pub mod settings_view;
pub mod window;

use crate::app::AppCore;
use gtk4 as gtk;
use gtk::{gdk, gio, glib, prelude::*};
use libadwaita as adw;
use adw::prelude::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

type MainCallback = Box<dyn FnOnce()>;

static ASYNC_CB_SEQ: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static ASYNC_CBS: RefCell<HashMap<u64, MainCallback>> = RefCell::new(HashMap::new());
}

pub fn run_async<F, T, C>(app: &Arc<AppCore>, fut: F, on_done: C)
where
    F: std::future::Future<Output = T> + Send + 'static,
    T: Send + 'static,
    C: FnOnce(T) + 'static,
{
    let id = ASYNC_CB_SEQ.fetch_add(1, Ordering::Relaxed);
    let slot: Arc<std::sync::Mutex<Option<T>>> = Arc::new(std::sync::Mutex::new(None));
    let slot_bg = Arc::clone(&slot);
    let slot_main = Arc::clone(&slot);

    ASYNC_CBS.with(|m| {
        m.borrow_mut().insert(
            id,
            Box::new(move || {
                if let Some(val) = slot_main.lock().ok().and_then(|mut g| g.take()) {
                    on_done(val);
                }
            }),
        );
    });

    app.rt.spawn(async move {
        let out = fut.await;
        if let Ok(mut g) = slot_bg.lock() {
            *g = Some(out);
        }
        glib::MainContext::default().invoke(move || {
            let cb = ASYNC_CBS.with(|m| m.borrow_mut().remove(&id));
            if let Some(f) = cb {
                f();
            }
        });
    });
}

const STYLE_CSS: &str = include_str!("style.css");

pub fn load_css() {
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::Default);

    let provider = gtk::CssProvider::new();
    provider.load_from_string(STYLE_CSS);
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        gtk::IconTheme::for_display(&display).add_resource_path("/dev/hoshiplay/Launcher/icons");
    }
}

pub fn pick_folder<F>(
    parent: Option<&gtk::Window>,
    title: &str,
    initial: Option<&str>,
    on_selected: F,
) where
    F: FnOnce(String) + 'static,
{
    let dialog = gtk::FileDialog::builder().title(title).modal(true).build();
    if let Some(init) = initial {
        let p = Path::new(init);
        if p.exists() {
            dialog.set_initial_folder(Some(&gio::File::for_path(p)));
        }
    }
    dialog.select_folder(parent, gio::Cancellable::NONE, move |res| {
        if let Ok(file) = res {
            if let Some(path) = file.path() {
                on_selected(path.to_string_lossy().to_string());
            }
        }
    });
}

pub fn pick_file<F>(parent: Option<&gtk::Window>, title: &str, initial: Option<&str>, on_selected: F)
where
    F: FnOnce(String) + 'static,
{
    let dialog = gtk::FileDialog::builder().title(title).modal(true).build();
    if let Some(init) = initial {
        let p = Path::new(init);
        let dir = if p.is_file() {
            p.parent().unwrap_or(p)
        } else {
            p
        };
        if dir.exists() {
            dialog.set_initial_folder(Some(&gio::File::for_path(dir)));
        }
    }
    dialog.open(parent, gio::Cancellable::NONE, move |res| {
        if let Ok(file) = res {
            if let Some(path) = file.path() {
                on_selected(path.to_string_lossy().to_string());
            }
        }
    });
}

pub fn pick_image_file<F>(
    parent: Option<&gtk::Window>,
    title: &str,
    initial: Option<&str>,
    on_selected: F,
) where
    F: FnOnce(String) + 'static,
{
    let img_filter = gtk::FileFilter::new();
    img_filter.set_name(Some("Images (PNG, JPG, WebP, SVG, ICO)"));
    img_filter.add_mime_type("image/*");
    for pat in ["*.png", "*.jpg", "*.jpeg", "*.webp", "*.ico", "*.svg", "*.gif"] {
        img_filter.add_pattern(pat);
    }
    let all_filter = gtk::FileFilter::new();
    all_filter.set_name(Some("All files"));
    all_filter.add_pattern("*");

    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&img_filter);
    filters.append(&all_filter);

    let dialog = gtk::FileDialog::builder()
        .title(title)
        .modal(true)
        .filters(&filters)
        .default_filter(&img_filter)
        .build();
    if let Some(init) = initial {
        let p = Path::new(init);
        let dir = if p.is_file() {
            p.parent().unwrap_or(p)
        } else {
            p
        };
        if dir.exists() {
            dialog.set_initial_folder(Some(&gio::File::for_path(dir)));
        }
    }
    dialog.open(parent, gio::Cancellable::NONE, move |res| {
        if let Ok(file) = res {
            if let Some(path) = file.path() {
                on_selected(path.to_string_lossy().to_string());
            }
        }
    });
}

pub fn persist_custom_asset(
    data_dir: &Path,
    install_id: &str,
    kind: &str,
    src_path: &str,
) -> String {
    let trimmed = src_path.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return trimmed.to_string();
    }
    let src = Path::new(trimmed);
    if !src.is_file() {
        return trimmed.to_string();
    }
    let assets_dir = data_dir.join("custom_assets");
    if std::fs::create_dir_all(&assets_dir).is_err() {
        return trimmed.to_string();
    }
    let prefix = format!("{install_id}_{kind}.");
    if let Ok(rd) = std::fs::read_dir(&assets_dir) {
        for entry in rd.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with(&prefix) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| !e.is_empty())
        .unwrap_or("img");
    let dest = assets_dir.join(format!("{install_id}_{kind}.{ext}"));
    if std::fs::copy(src, &dest).is_ok() {
        dest.to_string_lossy().to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn remove_custom_assets(data_dir: &Path, install_id: &str) {
    let assets_dir = data_dir.join("custom_assets");
    let prefix = format!("{install_id}_");
    if let Ok(rd) = std::fs::read_dir(&assets_dir) {
        for entry in rd.flatten() {
            if entry.file_name().to_string_lossy().starts_with(&prefix) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

pub fn show_alert(parent: &impl IsA<gtk::Widget>, title: &str, body: &str, ok_label: &str) {
    let dlg = adw::AlertDialog::builder()
        .heading(title)
        .body(body)
        .build();
    dlg.add_response("ok", ok_label);
    dlg.set_default_response(Some("ok"));
    dlg.set_close_response("ok");
    dlg.present(Some(parent));
}

pub fn show_confirm<F>(
    parent: &impl IsA<gtk::Widget>,
    title: &str,
    body: &str,
    cancel_label: &str,
    confirm_label: &str,
    destructive: bool,
    on_confirm: F,
) where
    F: FnOnce() + 'static,
{
    let dlg = adw::AlertDialog::builder()
        .heading(title)
        .body(body)
        .build();
    dlg.add_response("cancel", cancel_label);
    dlg.add_response("confirm", confirm_label);
    if destructive {
        dlg.set_response_appearance("confirm", adw::ResponseAppearance::Destructive);
    } else {
        dlg.set_response_appearance("confirm", adw::ResponseAppearance::Suggested);
    }
    dlg.set_default_response(Some("cancel"));
    dlg.set_close_response("cancel");

    let cb = std::cell::Cell::new(Some(on_confirm));
    dlg.connect_response(None, move |_, resp| {
        if resp == "confirm" {
            if let Some(f) = cb.take() {
                f();
            }
        }
    });
    dlg.present(Some(parent));
}

pub fn load_picture_from_url(app: &Arc<AppCore>, picture: &gtk::Picture, url: String) {
    if url.is_empty() {
        picture.set_paintable(Option::<&gdk::Paintable>::None);
        return;
    }
    let weak = picture.downgrade();
    app.images
        .load_texture_sized(app.rt.handle(), url, Some((1920, 1080)), move |tex_opt| {
            if let Some(pic) = weak.upgrade() {
                pic.set_paintable(tex_opt.as_ref());
            }
        });
}

pub fn load_cover_from_url(
    app: &Arc<AppCore>,
    cover: &cover_picture::CoverPicture,
    url: String,
) {
    load_cover_from_url_sized(app, cover, url, (640, 360));
}

pub fn load_cover_from_url_sized(
    app: &Arc<AppCore>,
    cover: &cover_picture::CoverPicture,
    url: String,
    max_size: (u32, u32),
) {
    if url.is_empty() {
        cover.set_texture(None);
        return;
    }
    let weak = cover.downgrade();
    app.images.load_texture_sized(
        app.rt.handle(),
        url,
        Some(max_size),
        move |tex_opt| {
            if let Some(c) = weak.upgrade() {
                c.set_texture(tex_opt);
            }
        },
    );
}

pub fn load_image_from_url(app: &Arc<AppCore>, image: &gtk::Image, url: String) {
    if url.is_empty() {
        image.set_icon_name(Some("applications-games-symbolic"));
        return;
    }
    let weak = image.downgrade();
    app.images
        .load_texture_sized(app.rt.handle(), url, Some((128, 128)), move |tex_opt| {
            if let Some(img) = weak.upgrade() {
                if let Some(tex) = tex_opt {
                    img.set_paintable(Some(&tex));
                } else {
                    img.set_icon_name(Some("applications-games-symbolic"));
                }
            }
        });
}

pub fn format_playtime(total_seconds: i64) -> String {
    let secs = total_seconds.max(0);
    let m_unit = crate::i18n::tr("play_stats.minutes");
    let h_unit = crate::i18n::tr("play_stats.hours");
    if secs < 60 {
        return format!("0 {m_unit}");
    }
    let mins = (secs / 60) % 60;
    let hours = secs / 3600;
    if hours > 0 {
        format!("{hours} {h_unit} {mins} {m_unit}")
    } else {
        format!("{mins} {m_unit}")
    }
}

pub fn format_last_played(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return crate::i18n::tr("play_stats.never");
    }
    if let Ok(ts) = trimmed.parse::<i64>() {
        if let Ok(dt) = glib::DateTime::from_unix_local(ts) {
            if let Ok(s) = dt.format("%Y-%m-%d %H:%M") {
                return s.to_string();
            }
        }
    }
    trimmed.to_string()
}

/// Smoothed throughput measured from reported progress.
///
/// fischl's own net/disk counters can spike when a partially downloaded file
/// is resumed, so they are only used to split the measured total, never as the
/// total itself.
#[derive(Default)]
pub struct ProgressMetrics {
    job: String,
    phase: u8,
    at: Option<std::time::Instant>,
    progress: u64,
    ema: f64,
}

impl ProgressMetrics {
    /// Feed one progress update and return the smoothed bytes/second.
    pub fn update(
        &mut self,
        info: &crate::app::DownloadProgressInfo,
        current: u64,
    ) -> f64 {
        let now = std::time::Instant::now();
        if self.job != info.job_id || self.phase != info.phase {
            self.job = info.job_id.clone();
            self.phase = info.phase;
            self.at = Some(now);
            self.progress = current;
            self.ema = 0.0;
        } else if let Some(at) = self.at {
            let dt = now.duration_since(at).as_secs_f64();
            if dt >= 0.2 {
                let delta = current.saturating_sub(self.progress) as f64;
                let instant = delta / dt;
                self.ema = if self.ema <= 0.0 {
                    instant
                } else {
                    0.25 * instant + 0.75 * self.ema
                };
                self.at = Some(now);
                self.progress = current;
            }
        }
        self.ema
    }

    /// Network/disk split and ETA derived from the measured total rate.
    pub fn display(&self, info: &crate::app::DownloadProgressInfo, current: u64, total: u64) -> (u64, u64, String) {
        let rate = self.ema;
        let net = if rate > 0.0 {
            info.speed.min(rate.ceil() as u64)
        } else {
            info.speed
        };
        let disk = if rate > 0.0 {
            info.disk.min((rate * 2.5).ceil() as u64)
        } else {
            info.disk
        };
        let eta = if rate > 1.0 && total > current {
            format_eta(current, total, rate.ceil() as u64)
        } else {
            "—".to_string()
        };
        (net, disk, eta)
    }
}

pub fn format_speed(bytes_per_sec: u64) -> String {
    format!("{}/s", fischl::utils::prettify_bytes(bytes_per_sec))
}

pub fn format_eta(progress: u64, total: u64, speed: u64) -> String {
    if speed == 0 || total <= progress {
        return "—".to_string();
    }
    let rem = total - progress;
    let secs = rem / speed;
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}h {m:02}m {s:02}s")
    } else if m > 0 {
        format!("{m}m {s:02}s")
    } else {
        format!("{s}s")
    }
}

pub fn widget_window(widget: &impl IsA<gtk::Widget>) -> Option<gtk::Window> {
    widget.root().and_then(|r| r.downcast::<gtk::Window>().ok())
}
