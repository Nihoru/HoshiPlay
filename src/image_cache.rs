use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::{ObjectExt, TextureExt};
use image::imageops::FilterType;
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

static CB_ID_SEQ: AtomicU64 = AtomicU64::new(1);
static DECODE_SEM: OnceLock<tokio::sync::Semaphore> = OnceLock::new();

/// Decoding a single cover/background allocates tens of megabytes (full-size
/// image + resized copy). Letting many of them run at once on tokio blocking
/// threads is what used to leave hundreds of MB in per-thread malloc arenas.
fn decode_semaphore() -> &'static tokio::sync::Semaphore {
    DECODE_SEM.get_or_init(|| tokio::sync::Semaphore::new(2))
}

type CacheKey = (String, u32, u32);

/// Textures below this size are kept alive (bounded LRU) so that rebuilding the
/// catalog/sidebar does not force a full disk read + decode for every cover.
/// Larger textures (hero backgrounds) stay weak-only and are freed on drop.
const STRONG_ENTRY_LIMIT: usize = 2 * 1024 * 1024;
const STRONG_CACHE_BUDGET: usize = 32 * 1024 * 1024;

#[derive(Default)]
struct StrongTextureCache {
    map: HashMap<CacheKey, (gdk::Texture, usize)>,
    order: VecDeque<CacheKey>,
    bytes: usize,
}

impl StrongTextureCache {
    fn get(&mut self, key: &CacheKey) -> Option<gdk::Texture> {
        let tex = self.map.get(key).map(|(t, _)| t.clone())?;
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            if let Some(k) = self.order.remove(pos) {
                self.order.push_back(k);
            }
        }
        Some(tex)
    }

    fn insert(&mut self, key: CacheKey, tex: gdk::Texture, bytes: usize) {
        if let Some((_, old)) = self.map.remove(&key) {
            self.bytes = self.bytes.saturating_sub(old);
        }
        if let Some(pos) = self.order.iter().position(|k| k == &key) {
            self.order.remove(pos);
        }
        self.map.insert(key.clone(), (tex, bytes));
        self.order.push_back(key);
        self.bytes = self.bytes.saturating_add(bytes);
        while self.bytes > STRONG_CACHE_BUDGET {
            let Some(old) = self.order.pop_front() else {
                break;
            };
            if let Some((_, b)) = self.map.remove(&old) {
                self.bytes = self.bytes.saturating_sub(b);
            }
        }
    }
}

thread_local! {
    static MAIN_CBS: RefCell<HashMap<u64, Box<dyn FnOnce(Option<gdk::Texture>)>>> = RefCell::new(HashMap::new());
    static WEAK_TEXTURES: RefCell<HashMap<CacheKey, glib::WeakRef<gdk::Texture>>> = RefCell::new(HashMap::new());
    static STRONG_TEXTURES: RefCell<StrongTextureCache> = RefCell::new(StrongTextureCache::default());
}

pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl DecodedImage {
    pub fn into_texture(self) -> gdk::Texture {
        let stride = (self.width as usize) * 4;
        let glib_bytes = glib::Bytes::from_owned(self.rgba);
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

/// Disk-backed, low-memory image loader.
/// Decodes and downscales images off the main thread, avoids keeping duplicate raw RGBA buffers
/// in RAM, and shares live `gdk::Texture` instances via weak references.
pub struct ImageCache {
    cache_dir: PathBuf,
    client: reqwest::Client,
    in_flight: Mutex<HashMap<CacheKey, Vec<u64>>>,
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

    pub fn disk_stats(&self) -> (u64, usize) {
        let mut total_bytes = 0u64;
        let mut count = 0usize;
        if let Ok(rd) = fs::read_dir(&self.cache_dir) {
            for entry in rd.flatten() {
                if let Ok(meta) = entry.metadata() {
                    if meta.is_file() {
                        total_bytes += meta.len();
                        count += 1;
                    }
                }
            }
        }
        (total_bytes, count)
    }

    pub fn clear_disk_cache(&self) {
        if let Ok(rd) = fs::read_dir(&self.cache_dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.is_file() {
                    let _ = fs::remove_file(p);
                }
            }
        }
        if let Ok(mut f) = self.failed.lock() {
            f.clear();
        }
        // In-memory texture caches live on the GTK main thread.
        WEAK_TEXTURES.with(|map| map.borrow_mut().clear());
        STRONG_TEXTURES.with(|cache| {
            let mut c = cache.borrow_mut();
            c.map.clear();
            c.order.clear();
            c.bytes = 0;
        });
    }

    pub fn decode_bytes_scaled(bytes: &[u8], max_size: Option<(u32, u32)>) -> Option<DecodedImage> {
        let dyn_img = image::load_from_memory(bytes).ok()?;
        let dyn_img = if let Some((mw, mh)) = max_size {
            if mw > 0 && mh > 0 && (dyn_img.width() > mw || dyn_img.height() > mh) {
                dyn_img.resize(mw, mh, FilterType::Triangle)
            } else {
                dyn_img
            }
        } else {
            dyn_img
        };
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

    /// Must be called from the GTK main thread.
    pub fn load_texture_sized<F>(
        self: &Arc<Self>,
        rt: &tokio::runtime::Handle,
        url: String,
        max_size: Option<(u32, u32)>,
        cb: F,
    ) where
        F: FnOnce(Option<gdk::Texture>) + 'static,
    {
        if url.is_empty() {
            cb(None);
            return;
        }

        let key: CacheKey = match max_size {
            Some((w, h)) => (url.clone(), w, h),
            None => (url.clone(), 0, 0),
        };

        // Fast path: small textures are cached strongly so that rebuilding a
        // view reuses them instead of re-reading and re-decoding the image.
        let cached_tex = STRONG_TEXTURES.with(|cache| cache.borrow_mut().get(&key));
        if let Some(tex) = cached_tex {
            cb(Some(tex));
            return;
        }

        // Fallback: reuse an already-live gdk::Texture held by a visible widget
        let live_tex = WEAK_TEXTURES.with(|map| {
            map.borrow()
                .get(&key)
                .and_then(|weak| weak.upgrade())
        });
        if let Some(tex) = live_tex {
            cb(Some(tex));
            return;
        }

        // Local file path support (with GdkTexture fallback for SVG or other image formats)
        if !url.starts_with("http://") && !url.starts_with("https://") {
            let p = PathBuf::from(&url);
            if p.exists() {
                if let Ok(bytes) = fs::read(&p) {
                    if let Some(decoded) = Self::decode_bytes_scaled(&bytes, max_size) {
                        let tex = decoded.into_texture();
                        store_texture(key, &tex);
                        cb(Some(tex));
                        return;
                    }
                }
                if let Ok(tex) = gdk::Texture::from_file(&gtk4::gio::File::for_path(&p)) {
                    store_texture(key, &tex);
                    cb(Some(tex));
                    return;
                }
            }
            cb(None);
            return;
        }

        if let Ok(f) = self.failed.lock() {
            if f.contains(&url) {
                cb(None);
                return;
            }
        }

        let cb_id = CB_ID_SEQ.fetch_add(1, Ordering::Relaxed);
        MAIN_CBS.with(|cbs| {
            cbs.borrow_mut().insert(cb_id, Box::new(cb));
        });

        let should_spawn = {
            let mut inflight = self.in_flight.lock().unwrap();
            if let Some(waiters) = inflight.get_mut(&key) {
                waiters.push(cb_id);
                false
            } else {
                inflight.insert(key.clone(), vec![cb_id]);
                true
            }
        };

        if !should_spawn {
            return;
        }

        let this = Arc::clone(self);
        rt.spawn(async move {
            // Bound the number of simultaneous downloads/decodes: each full-size
            // image can transiently need tens of megabytes.
            let _permit = decode_semaphore().acquire().await.ok();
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
                let decoded = tokio::task::spawn_blocking(move || {
                    let out = Self::decode_bytes_scaled(&raw, max_size);
                    // Give the freed full-size decode buffer back to the OS.
                    crate::backend::utils::trim_allocator();
                    out
                })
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

            if decoded_opt.is_some() {
                if let Ok(mut f) = this.failed.lock() {
                    f.remove(&url);
                }
            } else if let Ok(mut f) = this.failed.lock() {
                f.insert(url.clone());
            }

            let waiters = {
                let mut inflight = this.in_flight.lock().unwrap();
                inflight.remove(&key).unwrap_or_default()
            };

            let mut payload = Some((decoded_opt, key, waiters));
            glib::idle_add(move || {
                if let Some((decoded_opt, key, waiters)) = payload.take() {
                    let tex = decoded_opt.map(DecodedImage::into_texture);
                    if let Some(ref t) = tex {
                        store_texture(key, t);
                    }
                    for id in waiters {
                        let cb_opt = MAIN_CBS.with(|cbs| cbs.borrow_mut().remove(&id));
                        if let Some(cb) = cb_opt {
                            cb(tex.clone());
                        }
                    }
                }
                glib::ControlFlow::Break
            });
        });
    }
}

fn store_texture(key: CacheKey, tex: &gdk::Texture) {
    WEAK_TEXTURES.with(|map| {
        let mut guard = map.borrow_mut();
        if guard.len() >= 64 {
            guard.retain(|_, v| v.upgrade().is_some());
        }
        guard.insert(key.clone(), tex.downgrade());
    });

    let bytes = (tex.width() as usize)
        .saturating_mul(tex.height() as usize)
        .saturating_mul(4);
    if bytes > 0 && bytes <= STRONG_ENTRY_LIMIT {
        STRONG_TEXTURES.with(|cache| {
            cache.borrow_mut().insert(key, tex.clone(), bytes);
        });
    }
}
