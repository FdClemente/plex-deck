//! Last-good playback position and conservative retries for interrupted streams.
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const STALL: Duration = Duration::from_secs(8);
const SAVE_EVERY: Duration = Duration::from_secs(3);
const MAX_AGE: u64 = 7 * 24 * 60 * 60;

#[derive(Debug)]
pub struct Recovery {
    remote: bool,
    position: i64,
    saved_position: i64,
    next_save: Instant,
    retry_at: Instant,
    attempts: u32,
}

impl Recovery {
    pub fn new(remote: bool, position: i64, now: Instant) -> Self {
        Self {
            remote,
            position: position.max(0),
            saved_position: 0,
            next_save: now,
            retry_at: now + STALL,
            attempts: 0,
        }
    }

    pub fn remote(&self) -> bool {
        self.remote
    }
    pub fn position(&self) -> i64 {
        self.position
    }

    pub fn sample(&mut self, now: Instant, position: i64, healthy: bool) {
        if healthy && (position > 0 || self.position == 0) {
            if position != self.position {
                self.attempts = 0;
            }
            self.position = position;
            self.retry_at = now + STALL;
        }
    }

    pub fn interrupted(&self, eof: bool, duration: i64) -> bool {
        self.remote && eof && duration > 0 && self.position.saturating_add(5_000) < duration
    }

    pub fn retry(&mut self, now: Instant, stalled: bool) -> bool {
        if !self.remote || !stalled || now < self.retry_at {
            return false;
        }
        self.attempts = self.attempts.saturating_add(1);
        self.retry_at = now + Duration::from_secs((8 + u64::from(self.attempts) * 4).min(30));
        true
    }

    pub fn checkpoint_due(&self, now: Instant) -> bool {
        self.remote
            && self.position > 0
            && self.position != self.saved_position
            && now >= self.next_save
    }

    pub fn saved(&mut self, now: Instant, success: bool) {
        if success {
            self.saved_position = self.position;
        }
        self.next_save = now + SAVE_EVERY;
    }
}

#[derive(Serialize, Deserialize)]
struct Record {
    // Separate profile and server namespaces. Store no Plex token or stream URL.
    profile: String,
    server: String,
    item: String,
    position: i64,
    saved_at: u64,
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn read(dir: &Path) -> Option<Record> {
    serde_json::from_slice(&std::fs::read(dir.join("playback-checkpoint.json")).ok()?).ok()
}

pub fn restore(dir: &Path, profile: &str, server: &str, item: &str) -> Option<i64> {
    let record = read(dir)?;
    (record.profile == profile
        && record.server == server
        && record.item == item
        && record.position > 0
        && unix_seconds().saturating_sub(record.saved_at) <= MAX_AGE)
        .then_some(record.position)
}

pub fn save(
    dir: &Path,
    profile: &str,
    server: &str,
    item: &str,
    position: i64,
) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let temp = dir.join(format!("playback-checkpoint.{}.tmp", std::process::id()));
    let payload = serde_json::to_vec(&Record {
        profile: profile.to_owned(),
        server: server.to_owned(),
        item: item.to_owned(),
        position,
        saved_at: unix_seconds(),
    })?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp)?;
    let result = file
        .write_all(&payload)
        .and_then(|_| std::fs::rename(&temp, dir.join("playback-checkpoint.json")));
    if result.is_err() {
        let _ = std::fs::remove_file(temp);
    }
    result
}

pub fn clear(dir: &Path, profile: &str, server: &str, item: &str) {
    if restore(dir, profile, server, item).is_some() {
        let _ = std::fs::remove_file(dir.join("playback-checkpoint.json"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stalls_retry_from_last_good_position_without_scrobbling() {
        let start = Instant::now();
        let mut state = Recovery::new(true, 0, start);
        state.sample(start, 42_000, true);
        state.sample(start + STALL, 0, false);
        assert!(state.interrupted(true, 100_000));
        assert!(state.retry(start + STALL, true));
        assert_eq!(state.position(), 42_000);
        assert!(!state.retry(start + STALL, true));
        assert!(!state.interrupted(true, 42_500));
        assert!(!Recovery::new(false, 0, start).retry(start + STALL, true));
    }

    #[test]
    fn checkpoint_is_scoped_and_can_be_cleared() {
        let tmp =
            std::env::temp_dir().join(format!("plex-deck-resume-test-{}", std::process::id()));
        save(&tmp, "profile-a", "server-a", "item", 42_000).unwrap();
        assert_eq!(restore(&tmp, "profile-a", "server-a", "item"), Some(42_000));
        assert_eq!(restore(&tmp, "profile-b", "server-a", "item"), None);
        assert_eq!(restore(&tmp, "profile-a", "server-b", "item"), None);
        assert_eq!(restore(&tmp, "profile-a", "server-a", "other"), None);
        clear(&tmp, "profile-a", "server-a", "item");
        assert_eq!(restore(&tmp, "profile-a", "server-a", "item"), None);
        let _ = std::fs::remove_dir_all(tmp);
    }
}
