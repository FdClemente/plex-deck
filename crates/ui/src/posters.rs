//! Poster cache: memory → disk → network. Never blocks the frame.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};

/// How many decoded images stay on the GPU. A poster is ~0.5MB of VRAM, and
/// a long browse through several libraries used to keep every one of them
/// alive for the whole session.
const MAX_TEXTURES: usize = 160;

pub struct Posters {
    textures: HashMap<String, egui::TextureHandle>,
    /// Frame number each key was last asked for, for eviction.
    used: HashMap<String, u64>,
    frame: u64,
    pending: HashMap<String, ()>,
    tx: Sender<(String, Vec<u8>, [usize; 2])>,
    rx: Receiver<(String, Vec<u8>, [usize; 2])>,
    cache_dir: PathBuf,
    http: reqwest::Client,
    rt: tokio::runtime::Handle,
}

impl Posters {
    pub fn new(rt: tokio::runtime::Handle) -> Self {
        let cache_dir = directories::ProjectDirs::from("", "", "plex-deck")
            .map(|d| d.cache_dir().join("posters"))
            .unwrap_or_else(|| PathBuf::from("/tmp/plex-deck-posters"));
        let _ = std::fs::create_dir_all(&cache_dir);
        let (tx, rx) = std::sync::mpsc::channel();
        Self {
            textures: HashMap::new(),
            used: HashMap::new(),
            frame: 0,
            pending: HashMap::new(),
            tx,
            rx,
            cache_dir,
            http: reqwest::Client::new(),
            rt,
        }
    }

    /// Collects what the downloads finished. Call once per frame.
    /// Returns true if something arrived (the app uses that to request a repaint).
    pub fn poll(&mut self, ctx: &egui::Context) -> bool {
        let mut any = false;
        self.frame += 1;
        // Evict what has not been drawn for longest. The disk cache keeps it,
        // so coming back costs a decode, not a download.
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
        while let Ok((key, rgba, size)) = self.rx.try_recv() {
            self.pending.remove(&key);
            let img = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
            let tex = ctx.load_texture(&key, img, egui::TextureOptions::LINEAR);
            self.textures.insert(key, tex);
            any = true;
        }
        any
    }

    /// `None` = still loading; the caller draws a placeholder.
    /// `key` identifies the image in the cache (use the Plex thumb).
    pub fn get(&mut self, key: &str, url: &str) -> Option<&egui::TextureHandle> {
        if self.textures.contains_key(key) {
            self.used.insert(key.to_string(), self.frame);
            return self.textures.get(key);
        }
        if !self.pending.contains_key(key) {
            self.pending.insert(key.to_string(), ());
            self.spawn_fetch(key.to_string(), url.to_string());
        }
        None
    }

    fn spawn_fetch(&self, key: String, url: String) {
        let tx = self.tx.clone();
        let http = self.http.clone();
        // Safe file name from an arbitrary Plex key.
        let file = self.cache_dir.join(
            key.chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect::<String>(),
        );

        self.rt.spawn(async move {
            let bytes = match tokio::fs::read(&file).await {
                Ok(b) if !b.is_empty() => b,
                _ => {
                    let Ok(resp) = http.get(&url).send().await else {
                        return;
                    };
                    let Ok(b) = resp.bytes().await else { return };
                    let b = b.to_vec();
                    // A cache write failure is not fatal — it serves the image anyway.
                    if let Err(e) = tokio::fs::write(&file, &b).await {
                        tracing::debug!("cache write {file:?}: {e}");
                    }
                    b
                }
            };

            match image::load_from_memory(&bytes) {
                Ok(img) => {
                    let rgba = img.to_rgba8();
                    let size = [rgba.width() as usize, rgba.height() as usize];
                    let _ = tx.send((key, rgba.into_raw(), size));
                }
                Err(e) => {
                    tracing::debug!("unreadable poster: {e}");
                    // Corrupted file in the cache: delete it to try the network next time.
                    let _ = tokio::fs::remove_file(&file).await;
                }
            }
        });
    }
}
