pub mod catalog_view;
pub mod cover_picture;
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
    if url.is_empty() {
        cover.set_texture(None);
        return;
    }
    let weak = cover.downgrade();
    app.images
        .load_texture_sized(app.rt.handle(), url, Some((640, 360)), move |tex_opt| {
            if let Some(c) = weak.upgrade() {
                c.set_texture(tex_opt);
            }
        });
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
