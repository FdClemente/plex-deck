use std::{
    path::Path,
    time::{Duration, Instant},
};

use plex::Item;

pub struct PostPlay {
    pub request: Instant,
    pub next: Option<Item>,
    pub autoplay_at: Option<Instant>,
    pub selected: usize,
}

#[derive(Clone, Copy)]
pub enum Command {
    Play,
    Toggle,
    Close,
}

impl PostPlay {
    pub fn loading(request: Instant) -> Self {
        Self {
            request,
            next: None,
            autoplay_at: None,
            selected: 0,
        }
    }

    pub fn set_next(&mut self, next: Item, autoplay: bool) {
        self.next = Some(next);
        self.set_autoplay(autoplay);
    }

    pub fn set_autoplay(&mut self, enabled: bool) {
        self.autoplay_at = enabled.then(|| Instant::now() + Duration::from_secs(8));
    }

    pub fn draw(&self, ctx: &egui::Context, autoplay: bool) -> Option<Command> {
        let mut command = None;
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() * 0.25);
                if let Some(item) = &self.next {
                    ui.heading("Next episode");
                    ui.label(item.display_title());
                    ui.add_space(18.0);
                    let play_label = match self.autoplay_at {
                        Some(at) => {
                            ctx.request_repaint_after(Duration::from_millis(200));
                            let remaining = at.saturating_duration_since(Instant::now());
                            format!("Play now ({})", remaining.as_secs() + 1)
                        }
                        None => "Play now".into(),
                    };
                    if ui
                        .selectable_label(self.selected == 0, play_label)
                        .clicked()
                    {
                        command = Some(Command::Play);
                    }
                    if ui
                        .selectable_label(
                            self.selected == 1,
                            if autoplay {
                                "Autoplay: on"
                            } else {
                                "Autoplay: off"
                            },
                        )
                        .clicked()
                    {
                        command = Some(Command::Toggle);
                    }
                    ui.label("Up/Down to choose • A to confirm • B to go back");
                } else {
                    ui.heading("Checking for the next episode…");
                    ui.label("B to go back");
                }
            });
        });
        command
    }
}

pub fn autoplay(config: &Path) -> bool {
    std::fs::read_to_string(config.join("autoplay")).is_ok_and(|value| value.trim() == "true")
}

pub fn save_autoplay(config: &Path, enabled: bool) {
    if let Err(error) = std::fs::create_dir_all(config)
        .and_then(|_| std::fs::write(config.join("autoplay"), enabled.to_string()))
    {
        tracing::warn!("could not save autoplay setting: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn countdown_is_opt_in_and_cancellable() {
        let start = Instant::now();
        let mut post = PostPlay::loading(start);
        assert!(post.autoplay_at.is_none());
        post.set_autoplay(true);
        assert!(post.autoplay_at.unwrap() >= start + Duration::from_secs(8));
        post.set_autoplay(false);
        assert!(post.autoplay_at.is_none());
    }
}
