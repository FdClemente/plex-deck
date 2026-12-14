//! Single-title offline storage. Only complete files with a committed manifest
//! can be played. A profile's token fingerprints its local folder; tokens and
//! Plex URLs are never stored alongside media.
use anyhow::{bail, ensure, Result};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize)]
pub struct Entry {
    pub title: String,
    pub bytes: u64,
    pub duration: Option<i64>,
}

pub struct Saved {
    pub entry: Entry,
    pub path: PathBuf,
}

pub enum Click {
    Action(input::Action),
    Select(usize),
}

pub enum Panel {
    Library(usize),
    Confirm(plex::Item),
    Remove(usize),
}

pub fn scope(root: &Path, token: &str) -> PathBuf {
    let digest = ring::digest::digest(&ring::digest::SHA256, token.as_bytes());
    root.join("downloads").join(
        digest
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>(),
    )
}

fn private_dir(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)?;
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(path)?;
    Ok(())
}

pub fn available(path: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let existing = path.ancestors().find(|p| p.exists())?;
        let path = std::ffi::CString::new(existing.as_os_str().as_bytes()).ok()?;
        let mut info = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        // SAFETY: path contains a trailing NUL; statvfs initializes info on success.
        if unsafe { libc::statvfs(path.as_ptr(), info.as_mut_ptr()) } != 0 {
            return None;
        }
        let info = unsafe { info.assume_init() };
        return (info.f_bavail as u64).checked_mul(info.f_frsize as u64);
    }
    #[cfg(not(unix))]
    None
}

pub fn estimate(item: &plex::Item) -> Option<u64> {
    let media = item.media.first()?;
    media.parts.iter().try_fold(0_u64, |sum, part| {
        sum.checked_add(u64::try_from(part.size?).ok()?)
    })
}

pub fn units(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / 1_073_741_824.0)
}

pub fn entries(root: &Path) -> Vec<Saved> {
    let mut result = Vec::new();
    if let Ok(files) = std::fs::read_dir(root) {
        for file in files.flatten() {
            let path = file.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let media = path.with_extension("media");
            if let (Ok(raw), Ok(stat)) = (std::fs::read(&path), std::fs::symlink_metadata(&media)) {
                if let Ok(entry) = serde_json::from_slice::<Entry>(&raw) {
                    if stat.is_file() && entry.bytes > 0 && stat.len() == entry.bytes {
                        result.push(Saved { entry, path: media });
                    }
                }
            }
        }
    }
    result.sort_by(|a, b| {
        a.entry
            .title
            .cmp(&b.entry.title)
            .then_with(|| a.path.cmp(&b.path))
    });
    result
}

pub fn remove(saved: &Saved) -> Result<()> {
    std::fs::remove_file(&saved.path)?;
    std::fs::remove_file(saved.path.with_extension("json"))?;
    Ok(())
}

pub async fn download(root: &Path, client: &plex::Client, item: plex::Item) -> Result<()> {
    ensure!(
        matches!(item.kind.as_str(), "movie" | "episode"),
        "Only individual films and episodes can be downloaded"
    );
    private_dir(root)?;
    let server = ring::digest::digest(&ring::digest::SHA256, client.base().as_bytes());
    let prefix = server.as_ref()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    ensure!(
        item.rating_key.bytes().all(|b| b.is_ascii_digit()) && !item.rating_key.is_empty(),
        "Invalid media key"
    );
    let file = root.join(format!("{prefix}-{}", item.rating_key));
    let media = file.with_extension("media");
    ensure!(!media.exists(), "Already downloaded");
    let reserve = 32 * 1024 * 1024;
    let limit = available(root).unwrap_or(0).saturating_sub(reserve);
    ensure!(
        limit > 0 && estimate(&item).is_none_or(|bytes| bytes <= limit),
        "Not enough disk space"
    );
    let mut response = client.offline_media(&item.rating_key).await?;
    if let Some(content_type) = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
    {
        let content_type = content_type.to_ascii_lowercase();
        ensure!(
            !content_type.starts_with("text/")
                && !content_type.contains("json")
                && !content_type.contains("xml")
                && !content_type.contains("mpegurl"),
            "Plex did not return a media file"
        );
    }
    let expected = response.content_length();
    ensure!(expected.is_none_or(|n| n <= limit), "Not enough disk space");
    // A previous crash may leave an incomplete file. A fresh, uniquely named
    // partial can retry without deleting a file used by another process.
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let partial = file.with_extension(format!("{}-{nonce}.part", std::process::id()));
    let manifest = file.with_extension("json");
    let manifest_partial = partial.with_extension("manifest-part");
    let mut output = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&partial)?;
    let guard = Partial {
        paths: vec![partial.clone(), manifest_partial.clone()],
    };
    let mut bytes = 0_u64;
    while let Some(chunk) = response.chunk().await? {
        bytes = bytes
            .checked_add(chunk.len() as u64)
            .ok_or_else(|| anyhow::anyhow!("Download too large"))?;
        if bytes > limit {
            bail!("Not enough disk space");
        }
        output.write_all(&chunk)?;
    }
    ensure!(
        bytes != 0 && expected.is_none_or(|n| n == bytes),
        "Incomplete download"
    );
    output.sync_all()?;
    drop(output);
    let entry = Entry {
        title: item.display_title(),
        bytes,
        duration: item.duration,
    };
    std::fs::write(&manifest_partial, serde_json::to_vec(&entry)?)?;
    std::fs::hard_link(&partial, &media)?;
    if let Err(error) = std::fs::rename(&manifest_partial, &manifest) {
        let _ = std::fs::remove_file(media);
        return Err(error.into());
    }
    drop(guard);
    Ok(())
}

struct Partial {
    paths: Vec<PathBuf>,
}
impl Drop for Partial {
    fn drop(&mut self) {
        for p in &self.paths {
            let _ = std::fs::remove_file(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn completed_entries_are_isolated_by_profile_and_require_matching_file() {
        let root = std::env::temp_dir().join(format!("plex-offline-test-{}", std::process::id()));
        let alice = scope(&root, "alice");
        let bob = scope(&root, "bob");
        assert_ne!(alice, bob);
        private_dir(&alice).unwrap();
        let data = Entry {
            title: "Test".into(),
            bytes: 3,
            duration: None,
        };
        std::fs::write(alice.join("one.json"), serde_json::to_vec(&data).unwrap()).unwrap();
        assert!(entries(&alice).is_empty());
        std::fs::write(alice.join("one.media"), b"ab").unwrap();
        assert!(entries(&alice).is_empty());
        std::fs::write(alice.join("one.media"), b"abc").unwrap();
        assert_eq!(entries(&alice).len(), 1);
        assert!(entries(&bob).is_empty());
        remove(&entries(&alice)[0]).unwrap();
        assert!(entries(&alice).is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
}

pub fn draw(
    ctx: &egui::Context,
    panel: Option<&Panel>,
    eligible: bool,
    busy: bool,
    saved: &[Saved],
    root: &Path,
) -> Option<Click> {
    use input::Action;
    let mut action = None;
    if let Some(panel) = panel {
        egui::Window::new("Downloads")
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.set_min_width(360.0);
                match panel {
                    Panel::Library(index) => {
                        if saved.is_empty() {
                            ui.label("Nothing downloaded yet.");
                        }
                        egui::ScrollArea::vertical()
                            .max_height(280.0)
                            .show(ui, |ui| {
                                for (i, file) in saved.iter().enumerate() {
                                    let row = ui.selectable_label(
                                        i == *index,
                                        format!(
                                            "{} · {}",
                                            file.entry.title,
                                            units(file.entry.bytes)
                                        ),
                                    );
                                    if row.clicked() {
                                        action = Some(Click::Select(i));
                                    }
                                    if i == *index {
                                        row.scroll_to_me(None);
                                    }
                                }
                            });
                        ui.label("A Play   Y Remove   B Back");
                        if !saved.is_empty() {
                            if ui.button("Play").clicked() {
                                action = Some(Click::Action(Action::Confirm));
                            }
                            if ui.button("Remove…").clicked() {
                                action = Some(Click::Action(Action::Info));
                            }
                        }
                    }
                    Panel::Confirm(item) => {
                        ui.heading(item.display_title());
                        ui.label(format!(
                            "Original: {} · Available: {}",
                            estimate(item)
                                .map(units)
                                .unwrap_or_else(|| "size unknown".into()),
                            available(root)
                                .map(units)
                                .unwrap_or_else(|| "unknown".into())
                        ));
                        ui.label("Plex may prepare a smaller copy. A Download   B Cancel");
                        if ui
                            .add_enabled(!busy, egui::Button::new("Download"))
                            .clicked()
                        {
                            action = Some(Click::Action(Action::Confirm));
                        }
                    }
                    Panel::Remove(index) => {
                        if let Some(file) = saved.get(*index) {
                            ui.label(format!(
                                "Remove the downloaded copy of {}?",
                                file.entry.title
                            ));
                            ui.label("A Remove   B Cancel");
                            if ui.button("Remove").clicked() {
                                action = Some(Click::Action(Action::Confirm));
                            }
                        }
                    }
                }
                if busy {
                    ui.spinner();
                    ui.label("Downloading…");
                }
                if ui.button("Back").clicked() {
                    action = Some(Click::Action(Action::Back));
                }
            });
    } else {
        egui::Area::new(egui::Id::new("offline_button"))
            .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-18.0, -18.0))
            .show(ctx, |ui| {
                let label = if eligible {
                    "Y Download…"
                } else {
                    "Y Downloads"
                };
                if ui.button(label).clicked() {
                    action = Some(Click::Action(Action::Info));
                }
            });
    }
    action
}
