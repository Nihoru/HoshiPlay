use crate::app::{AppCore, UiEvent};
use crate::config::{APP_NAME, ICON_TRAY};
use ksni::menu::StandardItem;
use ksni::{Icon, MenuItem, Tray, TrayMethods};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub struct LauncherTray {
    pub app: Arc<AppCore>,
    pub window_visible: Arc<AtomicBool>,
    pub icon_pixmap: Vec<Icon>,
}

impl LauncherTray {
    pub fn build_icon() -> Vec<Icon> {
        if let Ok(dyn_img) = image::load_from_memory(ICON_TRAY) {
            let rgba = dyn_img.to_rgba8();
            let (w, h) = rgba.dimensions();
            let mut argb = Vec::with_capacity((w * h * 4) as usize);
            for pixel in rgba.pixels() {
                let [r, g, b, a] = pixel.0;
                argb.push(a);
                argb.push(r);
                argb.push(g);
                argb.push(b);
            }
            return vec![Icon {
                width: w as i32,
                height: h as i32,
                data: argb,
            }];
        }
        vec![]
    }
}

impl Tray for LauncherTray {
    fn id(&self) -> String {
        "hoshiplay".to_string()
    }

    fn title(&self) -> String {
        APP_NAME.to_string()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        self.icon_pixmap.clone()
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.app.emit(UiEvent::TrayShowWindow);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let visible = self.window_visible.load(Ordering::Relaxed);
        let toggle_label = if visible {
            crate::i18n::tr("gtk_ui.tray_hide")
        } else {
            crate::i18n::tr("gtk_ui.tray_show")
        };
        vec![
            StandardItem {
                label: toggle_label,
                activate: Box::new(|this: &mut Self| {
                    this.app.emit(UiEvent::TrayToggleWindow);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: crate::i18n::tr("gtk_ui.tray_quit"),
                activate: Box::new(|this: &mut Self| {
                    this.app.emit(UiEvent::TrayQuit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

pub fn init_tray(app: Arc<AppCore>, window_visible: Arc<AtomicBool>) {
    let rt = app.rt.handle().clone();
    let tray = LauncherTray {
        app: Arc::clone(&app),
        window_visible,
        icon_pixmap: LauncherTray::build_icon(),
    };
    rt.spawn(async move {
        match tray.disable_dbus_name(false).spawn().await {
            Ok(handle) => {
                if let Ok(mut guard) = app.tray_handle.lock() {
                    *guard = Some(handle);
                }
                log::info!("System tray initialized");
            }
            Err(e) => {
                log::warn!("System tray unavailable: {}", e);
            }
        }
    });
}
