//! Bounded poster pipeline: memory → disk → network. All I/O and decoding
//! stay off the frame loop; completed images are uploaded a few at a time.

use std::collections::{hash_map::DefaultHasher, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

const MAX_TEXTURES: usize = 160;
const MAX_IN_FLIGHT: usize = 6;
const MAX_UPLOADS_PER_FRAME: usize = 2;
const MAX_BYTES: usize = 6 * 1024 * 1024;
const MAX_DIMENSION: u32 = 4096;
const RETRY_AFTER: Duration = Duration::from_secs(20);

type Raster = (Vec<u8>, [usize; 2]);
type Completed = (u64, String, Option<Raster>);

pub struct Posters {
    textures: HashMap<String, egui::TextureHandle>,
    used: HashMap<String, u64>,
    frame: u64,
    pending: HashSet<String>,
    in_flight: usize,
    failed: HashMap<String, Instant>,
    scope: Option<String>,
    generation: u64,
    tx: Sender<Completed>,
    rx: Receiver<Completed>,
    cache_dir: PathBuf,
    http: reqwest::Client,
    rt: tokio::runtime::Handle,
}

impl Posters {
    pub fn new(rt: tokio::runtime::Handle) -> Self {
        let cache_dir = directories::ProjectDirs::from("", "", "plex-deck")
            .map(|d| d.cache_dir().join("posters"))
            .unwrap_or_else(|| std::env::temp_dir().join("plex-deck-posters"));
        Self::with_cache_dir(rt, cache_dir)
    }

    fn with_cache_dir(rt: tokio::runtime::Handle, cache_dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&cache_dir);
        let (tx, rx) = std::sync::mpsc::channel();
        Self {
            textures: HashMap::new(),
            used: HashMap::new(),
            frame: 0,
            pending: HashSet::new(),
            in_flight: 0,
            failed: HashMap::new(),
            scope: None,
            generation: 0,
            tx,
            rx,
            cache_dir,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(12))
                .build()
                .expect("build poster HTTP client"),
            rt,
        }
    }

    /// Keep artwork isolated between Plex profiles and servers. When the
    /// profile is unknown, keep it in memory only. Tokens are never cache keys.
    pub fn set_scope(&mut self, profile: Option<&str>, server: Option<&str>) {
        self.scope = profile
            .filter(|id| !id.is_empty())
            .zip(server.and_then(|uri| reqwest::Url::parse(uri).ok()))
            .map(|(id, uri)| format!("{id}:{}{}", uri.origin().ascii_serialization(), uri.path()));
        self.generation = self.generation.wrapping_add(1);
        self.textures.clear();
        self.used.clear();
        self.pending.clear();
        self.failed.clear();
    }

    /// Collect completed jobs and apply a small cap on texture uploads.
    pub fn poll(&mut self, ctx: &egui::Context) -> bool {
        self.frame += 1;
        let now = Instant::now();
        self.failed.retain(|_, retry| *retry > now);
        let mut uploaded = 0;
        while uploaded < MAX_UPLOADS_PER_FRAME {
            let Ok((generation, key, raster)) = self.rx.try_recv() else {
                break;
            };
            self.in_flight = self.in_flight.saturating_sub(1);
            if generation != self.generation {
                continue;
            }
            self.pending.remove(&key);
            if let Some((rgba, size)) = raster {
                let img = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
                let tex = ctx.load_texture(&key, img, egui::TextureOptions::LINEAR);
                self.used.insert(key.clone(), self.frame);
                self.textures.insert(key, tex);
                uploaded += 1;
            } else {
                self.failed.insert(key, now + RETRY_AFTER);
            }
        }
        while self.textures.len() > MAX_TEXTURES {
            let Some(oldest) = self
                .used
                .iter()
                .min_by_key(|(_, f)| **f)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.used.remove(&oldest);
            self.textures.remove(&oldest);
        }
        uploaded != 0
    }

    /// `None` means the frame draws a placeholder. Call only for visible art.
    pub fn get(&mut self, key: &str, url: &str) -> Option<&egui::TextureHandle> {
        self.get_with(key, || url.to_owned())
    }

    pub fn get_with(
        &mut self,
        key: &str,
        url: impl FnOnce() -> String,
    ) -> Option<&egui::TextureHandle> {
        if self.textures.contains_key(key) {
            if let Some(used) = self.used.get_mut(key) {
                *used = self.frame;
            }
            return self.textures.get(key);
        }
        if self.in_flight < MAX_IN_FLIGHT
            && !self.failed.contains_key(key)
            && self.pending.insert(key.to_owned())
        {
            self.in_flight += 1;
            self.spawn_fetch(key.to_owned(), url());
        }
        None
    }

    fn spawn_fetch(&self, key: String, url: String) {
        let tx = self.tx.clone();
        let http = self.http.clone();
        let generation = self.generation;
        let file = self
            .scope
            .as_ref()
            .map(|scope| self.cache_dir.join(cache_name(scope, &key)));
        self.rt.spawn(async move {
            let raster = fetch_image(http, &url, file).await;
            let _ = tx.send((generation, key, raster));
        });
    }
}

fn cache_name(scope: &str, key: &str) -> String {
    let mut hash = DefaultHasher::new();
    (scope, key).hash(&mut hash);
    format!("v2-{:016x}", hash.finish())
}

fn decode(bytes: &[u8]) -> Option<Raster> {
    if bytes.is_empty() || bytes.len() > MAX_BYTES {
        return None;
    }
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let rgba = reader.decode().ok()?.into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Some((rgba.into_raw(), size))
}

fn read_cache(file: &Path) -> Option<Raster> {
    let mut data = Vec::new();
    std::fs::File::open(file)
        .ok()?
        .take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut data)
        .ok()?;
    decode(&data)
}

async fn fetch_image(http: reqwest::Client, url: &str, file: Option<PathBuf>) -> Option<Raster> {
    if let Some(path) = file.clone() {
        if let Ok(Some(raster)) = tokio::task::spawn_blocking(move || read_cache(&path)).await {
            return Some(raster);
        }
    }
    let mut response = http.get(url).send().await.ok()?.error_for_status().ok()?;
    if response
        .content_length()
        .is_some_and(|len| len > MAX_BYTES as u64)
    {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > MAX_BYTES.saturating_sub(bytes.len()) {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    tokio::task::spawn_blocking(move || {
        let raster = decode(&bytes)?;
        if let Some(path) = file {
            let temp = path.with_extension(format!("{}.tmp", std::process::id()));
            if std::fs::write(&temp, &bytes)
                .and_then(|_| std::fs::rename(&temp, path))
                .is_err()
            {
                let _ = std::fs::remove_file(temp);
            }
        }
        Some(raster)
    })
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageEncoder;

    #[test]
    fn disk_keys_distinguish_profiles_sizes_and_similar_paths() {
        assert_ne!(cache_name("a", "/poster@2x"), cache_name("b", "/poster@2x"));
        assert_ne!(cache_name("a", "/poster@2x"), cache_name("a", "/poster@3x"));
        assert_ne!(cache_name("a", "a/b"), cache_name("a", "a_b"));
    }

    #[test]
    fn pipeline_caps_work_and_discards_old_profile_results() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("deck-poster-test-{}", std::process::id()));
        let mut posters = Posters::with_cache_dir(runtime.handle().clone(), dir.clone());
        let ctx = egui::Context::default();
        posters.in_flight = MAX_IN_FLIGHT;
        assert!(posters
            .get_with("unscheduled", || panic!("queue is full"))
            .is_none());
        let old_scope = posters.generation;
        posters.set_scope(Some("new-profile"), Some("https://127.0.0.1:32400"));
        let image = (vec![0, 0, 0, 255], [1, 1]);
        posters
            .tx
            .send((old_scope, "old".into(), Some(image.clone())))
            .unwrap();
        for i in 0..3 {
            posters
                .tx
                .send((posters.generation, format!("new-{i}"), Some(image.clone())))
                .unwrap();
        }
        assert!(posters.poll(&ctx));
        assert_eq!(posters.textures.len(), MAX_UPLOADS_PER_FRAME);
        assert!(!posters.textures.contains_key("old"));
        assert!(posters.poll(&ctx));
        assert_eq!(posters.textures.len(), 3);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn decode_rejects_bad_or_large_responses_and_keeps_real_images() {
        assert!(decode(b"not an image").is_none());
        assert!(decode(&vec![0; MAX_BYTES + 1]).is_none());
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(&[0, 0, 0, 255], 1, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
        assert_eq!(decode(&bytes).unwrap(), (vec![0, 0, 0, 255], [1, 1]));
    }
}
