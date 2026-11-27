use gtk4::gdk;
use gtk4::glib;
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

static CB_ID_SEQ: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static MAIN_CBS: RefCell<HashMap<u64, Box<dyn FnOnce(Option<gdk::Texture>)>>> = RefCell::new(HashMap::new());
}

#[derive(Clone)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl DecodedImage {
    pub fn to_texture(&self) -> gdk::Texture {
        let stride = (self.width as usize) * 4;
        let glib_bytes = glib::Bytes::from(&self.rgba);
        gdk::MemoryTexture::new(
            self.width as i32,
            self.height as i32,
            gdk::MemoryFormat::R8g8b8a8,
            &glib_bytes,
            stride,
        )
        .into()
    }
}

/// Cached, low-memory image loader with disk persistence.
/// Decodes images off the main thread and creates `gdk::Texture` on the GTK main thread.
pub struct ImageCache {
    cache_dir: PathBuf,
    client: reqwest::Client,
    decoded_cache: Mutex<HashMap<String, DecodedImage>>,
    in_flight: Mutex<HashMap<String, Vec<u64>>>,
    failed: Mutex<HashSet<String>>,
}

impl ImageCache {
    pub fn new(cache_root: PathBuf) -> Arc<Self> {
        let images_dir = cache_root.join("images");
        let _ = fs::create_dir_all(&images_dir);
        let client = reqwest::Client::builder()
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/142.0.0.0 Safari/537.36")
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Arc::new(Self {
            cache_dir: images_dir,
            client,
            decoded_cache: Mutex::new(HashMap::new()),
            in_flight: Mutex::new(HashMap::new()),
            failed: Mutex::new(HashSet::new()),
        })
    }

    fn url_cache_path(&self, url: &str) -> PathBuf {
        let mut hasher = Sha256::new();
        hasher.update(url.as_bytes());
        let hex = format!("{:x}", hasher.finalize());
        self.cache_dir.join(format!("{hex}.img"))
    }

    pub fn clear_failed(&self) {
        if let Ok(mut f) = self.failed.lock() {
            f.clear();
        }
    }

    pub fn decode_bytes(bytes: &[u8]) -> Option<DecodedImage> {
        let dyn_img = image::load_from_memory(bytes).ok()?;
        let rgba = dyn_img.to_rgba8();
        let (width, height) = rgba.dimensions();
        if width == 0 || height == 0 {
            return None;
        }
        Some(DecodedImage {
            width,
            height,
            rgba: rgba.into_raw(),
        })
    }

    pub fn decode_bytes_to_texture(bytes: &[u8]) -> Option<gdk::Texture> {
        Self::decode_bytes(bytes).map(|d| d.to_texture())
    }

    /// Must be called from the GTK main thread.
    pub fn load_texture<F>(self: &Arc<Self>, rt: &tokio::runtime::Handle, url: String, cb: F)
    where
        F: FnOnce(Option<gdk::Texture>) + 'static,
    {
        if url.is_empty() {
            cb(None);
            return;
        }

        // Fast path: in-memory cache
        if let Ok(guard) = self.decoded_cache.lock() {
            if let Some(img) = guard.get(&url) {
                cb(Some(img.to_texture()));
                return;
            }
        }

        // Local file path support
        if !url.starts_with("http://") && !url.starts_with("https://") {
            let p = PathBuf::from(&url);
            if p.exists() {
                if let Ok(bytes) = fs::read(&p) {
                    if let Some(decoded) = Self::decode_bytes(&bytes) {
                        let tex = decoded.to_texture();
                        self.insert_decoded(&url, decoded);
                        cb(Some(tex));
                        return;
                    }
                }
            }
            cb(None);
            return;
        }

        let cb_id = CB_ID_SEQ.fetch_add(1, Ordering::Relaxed);
        MAIN_CBS.with(|cbs| {
            cbs.borrow_mut().insert(cb_id, Box::new(cb));
        });

        let should_spawn = {
            let mut inflight = self.in_flight.lock().unwrap();
            if let Some(waiters) = inflight.get_mut(&url) {
                waiters.push(cb_id);
                false
            } else {
                inflight.insert(url.clone(), vec![cb_id]);
                true
            }
        };

        if !should_spawn {
            return;
        }

        let this = Arc::clone(self);
        rt.spawn(async move {
            let disk_path = this.url_cache_path(&url);
            let bytes_opt = if disk_path.exists() {
                tokio::fs::read(&disk_path).await.ok()
            } else {
                None
            };

            let raw_bytes = if let Some(b) = bytes_opt {
                Some(b)
            } else {
                match this.client.get(&url).send().await {
                    Ok(resp) if resp.status().is_success() => match resp.bytes().await {
                        Ok(b) => {
                            let vec = b.to_vec();
                            let _ = tokio::fs::write(&disk_path, &vec).await;
                            Some(vec)
                        }
                        Err(_) => None,
                    },
                    _ => None,
                }
            };

            let decoded_opt = if let Some(raw) = raw_bytes {
                let decoded = tokio::task::spawn_blocking(move || Self::decode_bytes(&raw))
                    .await
                    .ok()
                    .flatten();
                if decoded.is_none() {
                    let _ = tokio::fs::remove_file(&disk_path).await;
                }
                decoded
            } else {
                None
            };

            if let Some(ref img) = decoded_opt {
                this.insert_decoded(&url, img.clone());
                if let Ok(mut f) = this.failed.lock() {
                    f.remove(&url);
                }
            } else if let Ok(mut f) = this.failed.lock() {
                f.insert(url.clone());
            }

            let waiters = {
                let mut inflight = this.in_flight.lock().unwrap();
                inflight.remove(&url).unwrap_or_default()
            };

            glib::MainContext::default().invoke(move || {
                let tex = decoded_opt.as_ref().map(|d| d.to_texture());
                for id in waiters {
                    let cb_opt = MAIN_CBS.with(|cbs| cbs.borrow_mut().remove(&id));
                    if let Some(cb) = cb_opt {
                        cb(tex.clone());
                    }
                }
            });
        });
    }

    fn insert_decoded(&self, url: &str, img: DecodedImage) {
        if let Ok(mut map) = self.decoded_cache.lock() {
            // Keep memory bounded (~32 decoded images max)
            if map.len() >= 32 {
                if let Some(first_key) = map.keys().next().cloned() {
                    map.remove(&first_key);
                }
            }
            map.insert(url.to_string(), img);
        }
    }
}
