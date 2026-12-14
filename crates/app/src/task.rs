//! Network work off the render thread. The loop never `await`s:
//! a frame blocked on HTTP is a dropped frame.

use plex::{Client, Item, Section};
use tokio::sync::mpsc::UnboundedSender;

/// Results travelling back to the render loop.
pub enum Msg {
    PinCode(String),
    /// The current code stopped working; the screen must stop showing it.
    PinExpired,
    Authed(String),
    Servers(Vec<(String, String)>), // (name, base uri)
    /// Currently attempting this server by name.
    Connecting(String),
    Connected(Client),
    Home {
        sections: Vec<Section>,
        continue_watching: Vec<Item>,
        /// The guide provider id and DVR key, when this server has a tuner.
        /// `None` means no Live TV to offer.
        dvr: Option<(String, String)>,
        /// One rail per library: (title, newest items).
        rails: Vec<(String, Vec<Item>)>,
    },
    Items(String, Vec<Item>),
    NextEpisode(std::time::Instant, Option<Box<Item>>),
    /// Full metadata for the decision screen.
    Preplay(Box<Item>),
    /// The channel lineup: now, and optionally what follows.
    Channels(Vec<(Item, Option<Item>)>),
    /// One person's titles, with who they are.
    Person {
        name: String,
        role: Option<String>,
        thumb: Option<String>,
        items: Vec<Item>,
    },
    /// Search results, carrying the query they answer so a slow response for
    /// an older query can be discarded.
    SearchResults(String, Vec<Item>),
    /// Full metadata for the item under the hero panel.
    HeroDetail(Box<Item>),
    /// The opened item itself, plus what is inside it.
    Children(Box<Item>, Vec<Item>),
    PlayUrl {
        url: String,
        item: Box<Item>,
        offset_ms: i64,
    },
    /// A line of feedback that is not an error and needs no screen.
    Status(String),
    /// The token was cleared; the app returns to linking.
    SignedOut,
    /// The DVR's recordings, for the Live TV screen's second tab.
    Recordings(Vec<Item>),
    /// The profiles on this Plex Home.
    Profiles(Vec<plex::HomeUser>),
    /// A profile was switched into: its token, and who it is.
    ProfileToken {
        token: String,
        title: String,
        uuid: String,
        remember: bool,
    },
    /// The PIN was refused; the screen says so instead of erroring out.
    WrongPin,
    SubtitleHits(Vec<plex::Stream>),
    Weather { temp_c: i32, code: u8 },
    CityHits(String, Vec<String>),
    OfflineFinished { scope: std::path::PathBuf, result: Result<(), String> },
    Failed(String),
}

pub type Tx = UnboundedSender<Msg>;

/// Items per home rail. Enough to fill the width and hint at more.
const RAIL_LEN: usize = 12;

/// PIN login: request the code, show it, then poll until the user links.
pub async fn login(tx: Tx, http: reqwest::Client, client_id: String) {
    let pin = match plex::auth::request_pin(&http, &client_id).await {
        Ok(p) => p,
        Err(e) => {
            let _ = tx.send(Msg::Failed({
                tracing::warn!("pin request failed: {e}");
                "Can't reach plex.tv. Check this Deck's internet connection, then press A to try again.".to_string()
            }));
            return;
        }
    };
    let _ = tx.send(Msg::PinCode(pin.code.clone()));

    // Plex PINs expire after 15 min; 450 tries at 2s covers that with margin.
    for _ in 0..450 {
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        match plex::auth::check_pin(&http, &client_id, pin.id).await {
            Ok(Some(token)) => {
                if let Err(e) = plex::auth::store_token(&token) {
                    // An unavailable keyring does not stop using the app this session.
                    tracing::warn!("token not stored: {e}");
                }
                let _ = tx.send(Msg::Authed(token));
                return;
            }
            Ok(None) => {}
            Err(e) => {
                let _ = tx.send(Msg::Failed({
                    tracing::warn!("pin check failed: {e}");
                    "Lost contact with plex.tv while linking. Press A for a new code.".to_string()
                }));
                return;
            }
        }
    }
    // Not a failure: an expired code is an expected step, and the screen
    // offers a new one rather than dropping the user into an error.
    let _ = tx.send(Msg::PinExpired);
}

/// Discover servers and connect to the first that answers, preferring local.
/// `ponytail:` auto-connects to the first one; the ceiling is owning several servers.
/// Upgrade: emit `Msg::Servers` and show a picker (`Screen::Servers` already exists).
pub async fn connect(
    tx: Tx,
    http: reqwest::Client,
    client_id: String,
    token: String,
    config_dir: std::path::PathBuf,
) {
    // Cached server first: one request instead of a plex.tv round trip plus
    // probing every connection. On a handheld that is the whole startup wait.
    if let Some((uri, server_token)) = plex::auth::remembered_server(&config_dir) {
        let reachable = http
            .get(format!("{uri}/identity"))
            .timeout(std::time::Duration::from_secs(3))
            .send()
            .await
            .map(|r| r.status().is_success())
            .unwrap_or(false);
        if reachable {
            if let Ok(c) = Client::new(uri, server_token, client_id.clone()) {
                let _ = tx.send(Msg::Connected(c));
                return;
            }
        }
        // Moved or off the network: stop retrying it and rediscover.
        plex::auth::forget_server(&config_dir);
    }

    let resources = match plex::server::resources(&http, &client_id, &token).await {
        Ok(r) if !r.is_empty() => r,
        Ok(_) => {
            let _ = tx.send(Msg::Failed("This Plex account has no media server. Set one up at plex.tv, then press A to retry.".into()));
            return;
        }
        Err(e) => {
            let _ = tx.send(Msg::Failed({
                tracing::warn!("plex.tv resources failed: {e}");
                "Can't reach plex.tv to find your servers. Check the internet connection, then press A to retry.".to_string()
            }));
            return;
        }
    };

    let _ = tx.send(Msg::Servers(
        resources
            .iter()
            .map(|r| (r.name.clone(), String::new()))
            .collect(),
    ));

    let mut last_err = String::new();
    // Owned servers first: those are the ones on the local network.
    let mut ordered = resources;
    ordered.sort_by_key(|r| !r.owned);

    for res in &ordered {
        // Name the machine being tried: on a slow or remote connection this is
        // the only sign the app is doing anything.
        let _ = tx.send(Msg::Connecting(res.name.clone()));
        match plex::server::pick_connection(&http, &client_id, res).await {
            Ok(base) => {
                let server_token = res.access_token.clone().unwrap_or_else(|| token.clone());
                match Client::new(base.clone(), server_token.clone(), client_id.clone()) {
                    Ok(c) => {
                        if let Err(e) =
                            plex::auth::remember_server(&config_dir, &base, &server_token)
                        {
                            tracing::debug!("could not cache the server: {e}");
                        }
                        let _ = tx.send(Msg::Connected(c));
                        return;
                    }
                    Err(e) => last_err = e.to_string(),
                }
            }
            Err(e) => last_err = e.to_string(),
        }
    }
    let _ = tx.send(Msg::Failed({
        tracing::warn!("no server reachable: {last_err}");
        "Can't reach your Plex server. Check that it is switched on and awake, then press A to retry.".to_string()
    }));
}

pub async fn load_home(tx: Tx, client: Client) {
    // The two do not depend on each other, so they go out together: on a
    // remote server that is one round trip saved before anything is drawn.
    let (sections, cw) = futures::join!(client.sections(), client.continue_watching());
    let sections = match sections {
        Ok(s) => s,
        Err(e) => {
            let _ = tx.send(Msg::Failed({
                tracing::warn!("sections failed: {e}");
                "Connected, but couldn't load your libraries. Press A to retry.".to_string()
            }));
            return;
        }
    };
    // Continue-watching is a bonus: if it fails, the home screen still works.
    let continue_watching = cw.unwrap_or_else(|e| {
        tracing::debug!("continueWatching: {e}");
        Vec::new()
    });
    // One rail per library, fetched together rather than in series: on a remote
    // server the round trips dominate.
    let rails = futures::future::join_all(sections.iter().map(|s| {
        let client = client.clone();
        let (key, title, kind) = (s.key.clone(), s.title.clone(), s.kind.clone());
        async move {
            match client.recently_added(&key, &kind, RAIL_LEN).await {
                Ok(items) => (title, items),
                Err(e) => {
                    // A rail that fails is omitted, not fatal: the rest of the
                    // home screen is still useful.
                    tracing::debug!("rail {title} failed: {e}");
                    (title, Vec::new())
                }
            }
        }
    }))
    .await
    .into_iter()
    .filter(|(_, items)| !items.is_empty())
    .collect();

    let _ = tx.send(Msg::Home {
        sections,
        continue_watching,
        rails,
        dvr: client.dvr_info().await,
    });
}

pub async fn load_section(tx: Tx, client: Client, key: String, title: String) {
    match client.section_items(&key).await {
        Ok(items) => {
            let _ = tx.send(Msg::Items(title, items));
        }
        Err(e) => {
            let _ = tx.send(Msg::Failed({
                tracing::warn!("section {title} failed: {e}");
                format!("Couldn't open {title}. Press A to retry.")
            }));
        }
    }
}

pub async fn load_children(tx: Tx, client: Client, rating_key: String) {
    // Fetch the parent alongside its children: the detail header describes the
    // show, and reading it off the focused child makes the title change as the
    // user moves down the episode list.
    let (parent, children) =
        futures::join!(client.metadata(&rating_key), client.children(&rating_key));
    match children {
        Ok(items) => {
            let parent = match parent {
                Ok(Some(p)) => p,
                _ => Item {
                    rating_key: rating_key.clone(),
                    ..Default::default()
                },
            };
            let _ = tx.send(Msg::Children(Box::new(parent), items));
        }
        Err(e) => {
            let _ = tx.send(Msg::Failed({
                tracing::warn!("children failed: {e}");
                "Couldn't load what's inside this. Press A to retry.".to_string()
            }));
        }
    }
}

/// Tunes a channel and hands the stream to the player.
pub async fn tune(tx: Tx, client: Client, dvr_key: String, item: Box<Item>) {
    let Some(channel_id) = item.channel_id() else {
        let _ = tx.send(Msg::Failed(
            "That channel has no tuner id. Press B to go back.".into(),
        ));
        return;
    };
    match client.tune(&dvr_key, channel_id).await {
        Ok(url) => {
            let _ = tx.send(Msg::PlayUrl {
                url,
                item,
                offset_ms: 0,
            });
        }
        Err(e) => {
            tracing::warn!("tune failed: {e}");
            // The server explains tuner and antenna problems better than we
            // can guess at them, so its own words are shown.
            let _ = tx.send(Msg::Failed(format!(
                "{e}\n\nPress B to pick another channel."
            )));
        }
    }
}

/// The Plex Home profiles. A plain account has one, and the picker is skipped.
pub async fn load_profiles(tx: Tx, http: reqwest::Client, client_id: String, token: String) {
    match plex::auth::home_users(&http, &client_id, &token).await {
        Ok(users) => {
            let _ = tx.send(Msg::Profiles(users));
        }
        Err(e) => {
            tracing::warn!("home users failed: {e}");
            // Not fatal: without the list the app just stays on the account.
            let _ = tx.send(Msg::Profiles(Vec::new()));
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn use_profile(
    tx: Tx,
    http: reqwest::Client,
    client_id: String,
    account_token: String,
    uuid: String,
    title: String,
    pin: Option<String>,
    remember: bool,
) {
    tracing::info!("switching profile {title} (pin: {})", pin.is_some());
    match plex::auth::switch_user(&http, &client_id, &account_token, &uuid, pin.as_deref()).await {
        Ok(token) => {
            let _ = tx.send(Msg::ProfileToken {
                token,
                title,
                uuid,
                remember,
            });
        }
        Err(e) => {
            tracing::warn!("profile switch failed: {e}");
            if pin.is_some() {
                let _ = tx.send(Msg::WrongPin);
            } else {
                let _ = tx.send(Msg::Failed(format!("{e}\n\nPress B to go back.")));
            }
        }
    }
}

pub async fn load_recordings(tx: Tx, client: Client) {
    match client.recordings().await {
        Ok(items) => {
            let _ = tx.send(Msg::Recordings(items));
        }
        Err(e) => {
            tracing::warn!("recordings failed: {e}");
            let _ = tx.send(Msg::Failed(
                "Couldn't load recordings. Press A to retry.".into(),
            ));
        }
    }
}

pub async fn record(tx: Tx, client: Client, dvr_key: String, item: Item) {
    match client.record(&dvr_key, &item).await {
        Ok(()) => {
            let _ = tx.send(Msg::Status(format!("Recording “{}”", item.title)));
        }
        Err(e) => {
            tracing::warn!("record failed: {e}");
            let _ = tx.send(Msg::Failed(
                "Couldn't schedule that recording. Press B to go back.".into(),
            ));
        }
    }
}

/// The channel lineup.
pub async fn load_channels(tx: Tx, client: Client, epg: String) {
    match client.channels(&epg).await {
        Ok(items) => {
            let _ = tx.send(Msg::Channels(items));
        }
        Err(e) => {
            tracing::warn!("channel lineup failed: {e}");
            let _ = tx.send(Msg::Failed(
                "Couldn't load the channel lineup. Press A to retry.".into(),
            ));
        }
    }
}

/// A person's other work in these libraries.
pub async fn load_person(
    tx: Tx,
    client: Client,
    id: Option<i64>,
    name: String,
    role: Option<String>,
    thumb: Option<String>,
) {
    // Without an id there is nothing to query, but the screen is still worth
    // showing: it names the person and says the libraries have nothing else.
    let items = match id {
        Some(id) => client.by_person(id, 60).await.unwrap_or_else(|e| {
            tracing::warn!("person lookup failed: {e}");
            Vec::new()
        }),
        None => Vec::new(),
    };
    let _ = tx.send(Msg::Person {
        name,
        role,
        thumb,
        items,
    });
}

/// Runs a global search. The query travels back with the results because the
/// user keeps typing: an earlier request can land after a later one, and
/// showing its results would contradict what is in the field.
pub async fn search(tx: Tx, client: Client, query: String) {
    match client.search(&query, 40).await {
        Ok(items) => {
            let _ = tx.send(Msg::SearchResults(query, items));
        }
        Err(e) => {
            tracing::warn!("search failed: {e}");
            // An empty result is better than an error screen mid-typing.
            let _ = tx.send(Msg::SearchResults(query, Vec::new()));
        }
    }
}

/// Full metadata for the hero panel. List endpoints never return cast or
/// content rating, however they are queried, so the focused item is fetched
/// once and cached by the caller.
pub async fn load_hero(tx: Tx, client: Client, rating_key: String) {
    if let Ok(Some(item)) = client.metadata(&rating_key).await {
        let _ = tx.send(Msg::HeroDetail(Box::new(item)));
    }
    // A failure here is cosmetic: the hero falls back to the summary fields it
    // already has, so it is not worth an error screen.
}

/// Full metadata for the preplay screen. The list a rail came from carries
/// only summary fields; the stream facts need the full record.
pub async fn load_preplay(tx: Tx, client: Client, rating_key: String) {
    match client.metadata(&rating_key).await {
        Ok(Some(item)) => {
            let _ = tx.send(Msg::Preplay(Box::new(item)));
        }
        Ok(None) => {
            let _ = tx.send(Msg::Failed(
                "That item is no longer on the server. Press B to go back.".into(),
            ));
        }
        Err(e) => {
            let _ = tx.send(Msg::Failed({
                tracing::warn!("preplay metadata failed: {e}");
                "Couldn't load the details. Press A to retry.".to_string()
            }));
        }
    }
}

/// Resolve full metadata (we need the Part key) and decide the stream.
pub async fn resolve_play(
    tx: Tx,
    client: Client,
    rating_key: String,
    offset_ms: i64,
    bitrate: i32,
) {
    let item = match client.metadata(&rating_key).await {
        Ok(Some(i)) => i,
        Ok(None) => {
            let _ = tx.send(Msg::Failed(
                "That item is no longer on the server. Press B to go back.".into(),
            ));
            return;
        }
        Err(e) => {
            let _ = tx.send(Msg::Failed({
                tracing::warn!("metadata failed: {e}");
                "Couldn't start playback. Press A to retry.".to_string()
            }));
            return;
        }
    };
    let url = plex::choose_stream(&client, &item, offset_ms, bitrate);
    let _ = tx.send(Msg::PlayUrl {
        url,
        item: Box::new(item),
        offset_ms,
    });
}

/// Report position to the server. Fire-and-forget: a failed timeline must not
/// interrupt playback, it only costs one resume point.
pub async fn geocode(tx: Tx, http: reqwest::Client, query: String) {
    let q = urlencoding(&query);
    let url = format!("https://geocoding-api.open-meteo.com/v1/search?name={q}&count=6");
    let Ok(r) = http.get(&url).send().await else {
        return;
    };
    let Ok(v) = r.json::<serde_json::Value>().await else {
        return;
    };
    let hits = v
        .get("results")
        .and_then(|r| r.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|h| {
                    let name = h.get("name")?.as_str()?;
                    let admin = h.get("admin1").and_then(|x| x.as_str()).unwrap_or("");
                    let country = h.get("country").and_then(|x| x.as_str()).unwrap_or("");
                    let mut s = name.to_string();
                    if !admin.is_empty() {
                        s.push_str(", ");
                        s.push_str(admin);
                    }
                    if !country.is_empty() {
                        s.push_str(", ");
                        s.push_str(country);
                    }
                    Some(s)
                })
                .collect()
        })
        .unwrap_or_default();
    let _ = tx.send(Msg::CityHits(query, hits));
}

pub async fn load_weather(tx: Tx, http: reqwest::Client, city: String) {
    let q: String = urlencoding(&city);
    let geo = format!("https://geocoding-api.open-meteo.com/v1/search?name={q}&count=1");
    let Ok(g) = http.get(&geo).send().await else {
        return;
    };
    let Ok(g) = g.json::<serde_json::Value>().await else {
        return;
    };
    let Some(hit) = g.get("results").and_then(|r| r.get(0)) else {
        let _ = tx.send(Msg::Status(format!("No weather for {city}")));
        return;
    };
    let lat = hit.get("latitude").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let lon = hit.get("longitude").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let fc = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={lat}&longitude={lon}&current=temperature_2m,weather_code"
    );
    let Ok(w) = http.get(&fc).send().await else {
        return;
    };
    let Ok(w) = w.json::<serde_json::Value>().await else {
        return;
    };
    let cur = w.get("current");
    let temp = cur
        .and_then(|c| c.get("temperature_2m"))
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0) as i32;
    let code = cur
        .and_then(|c| c.get("weather_code"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u8;
    let _ = tx.send(Msg::Weather { temp_c: temp, code });
}

fn urlencoding(s: &str) -> String {
    let mut o = String::new();
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                o.push(*b as char);
            }
            b' ' => o.push_str("%20"),
            _ => o.push_str(&format!("%{b:02X}")),
        }
    }
    o
}

pub async fn report(client: Client, item: Item, state: plex::PlayState, position_ms: i64) {
    if item.rating_key.is_empty() { return; } // Local/offline playback never reports to Plex.
    if let Err(e) = client.timeline(&item, state, position_ms).await {
        tracing::debug!("timeline failed: {e}");
    }
}

pub async fn search_subtitles(tx: Tx, client: Client, rating_key: String) {
    let mut hits = Vec::new();
    for lang in ["pt", "en"] {
        match client.search_subtitles(&rating_key, lang).await {
            Ok(mut v) => hits.append(&mut v),
            Err(e) => tracing::warn!("subtitle search {lang}: {e}"),
        }
    }
    hits.truncate(24);
    let _ = tx.send(Msg::SubtitleHits(hits));
}

pub async fn download_subtitle(tx: Tx, client: Client, rating_key: String, key: String) {
    match client.download_subtitle(&rating_key, &key).await {
        Ok(()) => {
            let _ = tx.send(Msg::Status("Subtitle downloaded".into()));
            load_preplay(tx, client, rating_key).await;
        }
        Err(e) => {
            tracing::warn!("subtitle download: {e}");
            let _ = tx.send(Msg::Failed(
                "Couldn't download that subtitle. Plex Pass is required for OpenSubtitles.".into(),
            ));
        }
    }
}

/// Resolve post-play asynchronously; a failed lookup must not interrupt the UI.
pub async fn next_episode(tx: Tx, client: Client, item: Item, request: std::time::Instant) {
    let next = match client.next_episode(&item).await {
        Ok(next) => next,
        Err(_) => None,
    };
    let _ = tx.send(Msg::NextEpisode(request, next.map(Box::new)));
}
