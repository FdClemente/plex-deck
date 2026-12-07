pub mod auth;
pub mod client;
pub mod model;
pub mod server;

pub use client::{choose_stream, Client, PlayState};
pub use auth::HomeUser;
pub use model::{Item, Media, Part, Section, Stream, StreamKind, Tag};

pub(crate) mod headers {
    use reqwest::header::{HeaderMap, HeaderValue, ACCEPT};

    /// PMS and plex.tv require these headers; without them they reply 401 or ignore.
    pub fn plex_headers(client_id: &str, token: Option<&str>) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(ACCEPT, HeaderValue::from_static("application/json"));
        let mut put = |k: &'static str, v: &str| {
            if let Ok(v) = HeaderValue::from_str(v) {
                h.insert(k, v);
            }
        };
        put("X-Plex-Client-Identifier", client_id);
        put("X-Plex-Product", "Plex Deck");
        put("X-Plex-Version", env!("CARGO_PKG_VERSION"));
        // MDE returns 400 for unknown platforms (Linux/Steam Deck). Chrome is
        // a profile PMS already has, so live HLS and transcode actually start.
        put("X-Plex-Platform", "Chrome");
        put("X-Plex-Device", "OSX");
        put("X-Plex-Device-Name", "Plex Deck");
        put("X-Plex-Model", "steamdeck");
        if let Some(t) = token {
            put("X-Plex-Token", t);
        }
        h
    }
}
