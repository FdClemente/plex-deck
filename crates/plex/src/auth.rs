//! PIN login at plex.tv/link — the Deck has no decent keyboard.
use crate::headers;
use anyhow::{anyhow, Result};
use serde::Deserialize;

const PLEX_TV: &str = "https://plex.tv/api/v2";
const KEYRING_SERVICE: &str = "plex-deck";
const KEYRING_USER: &str = "plex-token";

#[derive(Debug, Deserialize)]
pub struct Pin {
    pub id: i64,
    /// The 4 characters the user types at plex.tv/link
    pub code: String,
    #[serde(rename = "authToken")]
    pub auth_token: Option<String>,
}

/// Requests a new PIN. Show `pin.code` on screen and poll `check_pin`.
pub async fn request_pin(http: &reqwest::Client, client_id: &str) -> Result<Pin> {
    let pin = http
        // strong=false gives the short 4-character code a person can actually
        // type at plex.tv/link; strong=true returns a long API token instead.
        .post(format!("{PLEX_TV}/pins?strong=false"))
        .headers(headers::plex_headers(client_id, None))
        .send()
        .await?
        .error_for_status()?
        .json::<Pin>()
        .await?;
    Ok(pin)
}

/// `Ok(None)` = not linked yet, keep polling (every ~2s).
pub async fn check_pin(
    http: &reqwest::Client,
    client_id: &str,
    pin_id: i64,
) -> Result<Option<String>> {
    let pin = http
        .get(format!("{PLEX_TV}/pins/{pin_id}"))
        .headers(headers::plex_headers(client_id, None))
        .send()
        .await?
        .error_for_status()?
        .json::<Pin>()
        .await?;
    Ok(pin.auth_token.filter(|t| !t.is_empty()))
}

/// One Plex Home profile.
#[derive(Debug, Deserialize, Clone, Default, PartialEq)]
pub struct HomeUser {
    pub uuid: String,
    pub title: String,
    pub thumb: Option<String>,
    #[serde(default)]
    pub admin: bool,
    /// True when switching to it needs a 4-digit PIN.
    #[serde(default)]
    pub protected: bool,
}

#[derive(Debug, Deserialize)]
struct HomeUsers {
    #[serde(default)]
    users: Vec<HomeUser>,
}

#[derive(Debug, Deserialize)]
struct Switched {
    #[serde(rename = "authToken")]
    auth_token: Option<String>,
}

/// The profiles on this Plex Home. A single-user account returns just itself.
pub async fn home_users(
    http: &reqwest::Client,
    client_id: &str,
    token: &str,
) -> Result<Vec<HomeUser>> {
    Ok(http
        .get(format!("{PLEX_TV}/home/users"))
        .headers(headers::plex_headers(client_id, Some(token)))
        .send()
        .await?
        .error_for_status()?
        .json::<HomeUsers>()
        .await?
        .users)
}

/// Switches to a profile and returns that profile's own token. A protected
/// profile needs its PIN; a wrong one is rejected by plex.tv, not here.
pub async fn switch_user(
    http: &reqwest::Client,
    client_id: &str,
    token: &str,
    uuid: &str,
    pin: Option<&str>,
) -> Result<String> {
    let mut req = http
        .post(format!("{PLEX_TV}/home/users/{uuid}/switch"))
        .headers(headers::plex_headers(client_id, Some(token)))
        .timeout(std::time::Duration::from_secs(20));
    // plex.tv accepts the PIN as a form field; a query string is ignored on
    // some versions and the request then hangs waiting for a body.
    if let Some(p) = pin {
        req = req.form(&[("pin", p)]);
    }
    let res = req.send().await?;
    let status = res.status();
    let body = res.text().await.unwrap_or_default();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(anyhow!("That PIN is not right."));
    }
    if !status.is_success() {
        return Err(anyhow!("plex.tv refused the switch ({status})"));
    }
    serde_json::from_str::<Switched>(&body)?
        .auth_token
        .filter(|t| !t.is_empty())
        .ok_or_else(|| anyhow!("Plex did not return a token for that profile."))
}

/// The profile to open with, when one was chosen as the default.
pub fn default_profile(config_dir: &std::path::Path) -> Option<(String, String)> {
    let raw = std::fs::read_to_string(config_dir.join("profile")).ok()?;
    let (uuid, title) = raw.trim_end_matches('\n').split_once('\n')?;
    (!uuid.is_empty()).then(|| (uuid.to_string(), title.to_string()))
}

pub fn set_default_profile(config_dir: &std::path::Path, uuid: &str, title: &str) {
    let _ = std::fs::create_dir_all(config_dir);
    let _ = std::fs::write(config_dir.join("profile"), format!("{uuid}\n{title}"));
}

pub fn clear_default_profile(config_dir: &std::path::Path) {
    let _ = std::fs::remove_file(config_dir.join("profile"));
}

/// Stores in the system keyring (kwallet/secret-service on SteamOS).
pub fn store_token(token: &str) -> Result<()> {
    keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER)?.set_password(token)?;
    Ok(())
}

pub fn load_token() -> Option<String> {
    keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER)
        .ok()?
        .get_password()
        .ok()
}

pub fn clear_token() -> Result<()> {
    keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER)?
        .delete_credential()
        .map_err(|e| anyhow!(e))?;
    Ok(())
}

/// Stable per-install identifier — Plex uses it to recognize the device.
/// Stored next to the config, not in the keyring (it is not a secret).
pub fn client_identifier(config_dir: &std::path::Path) -> Result<String> {
    let path = config_dir.join("client-id");
    if let Ok(s) = std::fs::read_to_string(&path) {
        let s = s.trim().to_string();
        if !s.is_empty() {
            return Ok(s);
        }
    }
    let id = uuid::Uuid::new_v4().to_string();
    std::fs::create_dir_all(config_dir)?;
    std::fs::write(&path, &id)?;
    Ok(id)
}

/// Last server we reached, cached next to the config. Trying it first turns a
/// restart into one request instead of a full plex.tv round trip plus probing
/// every connection — the difference is visible on a handheld.
pub fn remembered_server(config_dir: &std::path::Path) -> Option<(String, String)> {
    let raw = std::fs::read_to_string(config_dir.join("server")).ok()?;
    let (uri, token) = raw.trim().split_once('\n')?;
    if uri.is_empty() || token.is_empty() {
        return None;
    }
    Some((uri.to_string(), token.to_string()))
}

pub fn remember_server(config_dir: &std::path::Path, uri: &str, token: &str) -> Result<()> {
    std::fs::create_dir_all(config_dir)?;
    std::fs::write(config_dir.join("server"), format!("{uri}\n{token}"))?;
    Ok(())
}

/// Called when the cached server stops answering, so we do not keep retrying a
/// machine that moved or changed address.
pub fn forget_server(config_dir: &std::path::Path) {
    let _ = std::fs::remove_file(config_dir.join("server"));
}

/// 0 = direct play. Any other value is a transcode bitrate cap in kbps.
pub fn quality_kbps(config_dir: &std::path::Path) -> i32 {
    std::fs::read_to_string(config_dir.join("quality"))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

pub fn save_quality(config_dir: &std::path::Path, kbps: i32) {
    let _ = std::fs::create_dir_all(config_dir);
    let _ = std::fs::write(config_dir.join("quality"), kbps.to_string());
}

pub fn city(config_dir: &std::path::Path) -> String {
    std::fs::read_to_string(config_dir.join("city"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_default()
}

pub fn save_city(config_dir: &std::path::Path, city: &str) {
    let _ = std::fs::create_dir_all(config_dir);
    let _ = std::fs::write(config_dir.join("city"), city.trim());
}
