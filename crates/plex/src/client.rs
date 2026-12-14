//! Client bound to one server: libraries, metadata, playback URL, timeline.
use crate::{headers, model::*};
use anyhow::Result;
use std::time::Duration;

/// Deck profile. The screen is 1280x800 — asking the transcoder for more burns
/// battery and server CPU for pixels nobody sees.
pub const DECK_WIDTH: i32 = 1280;
pub const DECK_HEIGHT: i32 = 800;

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    base: String,
    token: String,
    client_id: String,
    /// Playback session — PMS correlates transcode and timeline by this id.
    session: String,
    /// Full records already fetched this session, keyed by rating key.
    meta_cache: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, Item>>>,
}

impl Client {
    pub fn new(base: String, token: String, client_id: String) -> Result<Self> {
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(45))
                // PMS serves plex.direct and LAN certs rustls does not trust.
                .danger_accept_invalid_certs(true)
                .build()?,
            base,
            token,
            client_id,
            session: uuid::Uuid::new_v4().to_string(),
            meta_cache: Default::default(),
        })
    }

    /// The server this client talks to, for the settings screen.
    pub fn base(&self) -> &str {
        &self.base
    }

    /// Opaque correlation key for results from this connection, not a token.
    pub fn session_id(&self) -> &str {
        &self.session
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    fn playable_url(&self, part: &str) -> String {
        let sep = if part.contains('?') { '&' } else { '?' };
        self.url(&format!("{part}{sep}X-Plex-Token={}", self.token))
    }

    /// Live TV does not serve the Part.key playlist until the universal
    /// transcoder is started. Same path the web client uses after tune.
    fn live_play_url(&self, rating_key: &str) -> String {
        let path: String = url::form_urlencoded::byte_serialize(
            format!("/library/metadata/{rating_key}").as_bytes(),
        )
        .collect();
        self.url(&format!(
            "/video/:/transcode/universal/start.m3u8\
             ?hasMDE=1&path={path}&mediaIndex=0&partIndex=0\
             &protocol=hls&fastSeek=1&copyts=1\
             &directPlay=1&directStream=1&directStreamAudio=1\
             &location=lan&session={}&videoQuality=100\
             &maxVideoBitrate=20000&X-Plex-Token={}",
            self.client_id, self.token
        ))
    }

    async fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T> {
        let body = self
            .http
            .get(self.url(path))
            .headers(headers::plex_headers(&self.client_id, Some(&self.token)))
            .send()
            .await?
            .error_for_status()?
            .json::<MediaContainer<T>>()
            .await?;
        Ok(body.container)
    }

    pub async fn sections(&self) -> Result<Vec<Section>> {
        Ok(self.get::<Sections>("/library/sections").await?.directories)
    }

    pub async fn section_items(&self, key: &str) -> Result<Vec<Item>> {
        Ok(self
            .get::<Items>(&format!("/library/sections/{key}/all"))
            .await?
            .metadata)
    }

    /// Newest arrivals in one library, for the home rails. Capped: a rail is
    /// scanned, not read, and every extra poster is a download.
    ///
    /// `kind` is the library's own type. On a TV library `recentlyAdded`
    /// returns individual episodes, and "Bad Medicine S2 E8" tells you nothing
    /// about which show it belongs to — so shows are requested instead, with
    /// their own posters.
    pub async fn recently_added(&self, key: &str, kind: &str, limit: usize) -> Result<Vec<Item>> {
        // `includeGuids` and the extras flags make the list carry the fields
        // the hero panel shows (cast, rating, summary). Without them the hero
        // renders half-empty, and fetching each item separately would be one
        // request per card.
        let page = format!(
            "X-Plex-Container-Start=0&X-Plex-Container-Size={limit}\
             &includeGuids=1&checkFiles=0&includeExtras=0"
        );
        let path = match kind {
            // type=2 is "show"; sorted by when the show was added.
            "show" => format!("/library/sections/{key}/all?type=2&sort=addedAt:desc&{page}"),
            _ => format!("/library/sections/{key}/recentlyAdded?{page}"),
        };
        Ok(self.get::<Items>(&path).await?.metadata)
    }

    /// Global search across every library on the server.
    ///
    /// Uses the hub endpoint, which groups results by type and is what the
    /// Plex apps themselves query; the flat `/search` only covers titles.
    pub async fn search(&self, query: &str, limit: usize) -> Result<Vec<Item>> {
        let q: String = url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
        let hubs = self
            .get::<Hubs>(&format!("/hubs/search?query={q}&limit={limit}"))
            .await?;
        Ok(hubs
            .hubs
            .into_iter()
            .flat_map(|h| h.metadata)
            // Only things that can be opened: the hubs also carry actors,
            // directors and tags, which have no screen in this app.
            .filter(|i| matches!(i.kind.as_str(), "movie" | "show" | "episode" | "season"))
            .take(limit)
            .collect())
    }

    /// Everything in the user's libraries featuring this person.
    ///
    /// Searched across every section because a person's work is rarely in one
    /// library, and the caller only has the person, not the library.
    pub async fn by_person(&self, person_id: i64, limit: usize) -> Result<Vec<Item>> {
        let sections = self.sections().await?;
        let mut out: Vec<Item> = Vec::new();
        for s in sections
            .iter()
            .filter(|s| s.kind == "movie" || s.kind == "show")
        {
            // `actor=` matches the crew tags too, which is what we want: a
            // director's own films should appear alongside their acting roles.
            let path = format!(
                "/library/sections/{}/all?actor={person_id}&X-Plex-Container-Size={limit}",
                s.key
            );
            if let Ok(items) = self.get::<Items>(&path).await {
                out.extend(items.metadata);
            }
            if out.len() >= limit {
                break;
            }
        }
        out.truncate(limit);
        Ok(out)
    }

    /// The guide provider id for this server's DVR, when it has one.
    ///
    /// It is not a fixed string: an XMLTV guide and Plex's own cloud guide use
    /// different identifiers, and the number on the end is the DVR's. Guessing
    /// it was why Live TV failed outright.
    /// The guide provider id and the DVR key, both needed for Live TV: the
    /// first to list channels, the second to tune one.
    pub async fn dvr_info(&self) -> Option<(String, String)> {
        self.get::<Dvrs>("/livetv/dvrs")
            .await
            .ok()?
            .dvrs
            .into_iter()
            .find_map(|d| Some((d.epg_identifier?, d.key?)))
    }

    /// The channel lineup: what is on now, and the following programme.
    pub async fn channels(&self, epg: &str) -> Result<Vec<(Item, Option<Item>)>> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let later = now + 4 * 3600;
        let path = format!(
            "/{epg}/grid?type=1&beginsAt<={later}&endsAt>={now}\
             &X-Plex-Container-Start=0&X-Plex-Container-Size=800"
        );
        let mut items = self.get::<Items>(&path).await?.metadata;
        items.sort_by(|a, b| {
            let n = |i: &Item| {
                i.channel_number()
                    .and_then(|s| s.split('.').next())
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(u32::MAX)
            };
            let t = |i: &Item| i.airing().map(|(s, _)| s).unwrap_or(0);
            n(a).cmp(&n(b)).then(t(a).cmp(&t(b)))
        });
        let mut out: Vec<(Item, Option<Item>)> = Vec::new();
        for item in items {
            let id = item.channel_id();
            if out
                .last()
                .is_some_and(|(prev, _)| prev.channel_id() == id && id.is_some())
            {
                if let Some((_, next)) = out.last_mut() {
                    if next.is_none() {
                        *next = Some(item);
                    }
                }
            } else {
                out.push((item, None));
            }
        }
        Ok(out)
    }

    /// Ask the DVR to record this guide item.
    pub async fn record(&self, dvr_key: &str, item: &Item) -> Result<()> {
        let path = format!("{}/record", item.key.trim_end_matches('/'));
        self.http
            .post(self.url(&path))
            .headers(headers::plex_headers(&self.client_id, Some(&self.token)))
            .query(&[("dvrID", dvr_key)])
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }

    /// Scheduled and finished recordings, when the DVR has any.
    pub async fn recordings(&self) -> Result<Vec<Item>> {
        let subs = self.get::<Subscriptions>("/media/subscriptions").await?;
        Ok(subs
            .subscriptions
            .into_iter()
            .flat_map(|s| s.operations)
            .filter_map(|o| o.metadata)
            .collect())
    }

    /// Tunes a channel and returns the stream URL to play.
    ///
    /// A channel has no file: its `Part` list is empty and the protocol is
    /// `livetv`. Tuning asks the DVR to start grabbing, and the grab operation
    /// reports back the HLS playlist the tuner is writing.
    pub async fn tune(&self, dvr_key: &str, channel_id: i64) -> Result<String> {
        // Session and X-Plex-Client-Identifier must match. Official apps use
        // the stable client id; a random uuid here made the server accept the
        // POST but omit the playable Part.
        let session = self.client_id.as_str();
        let body = self
            .http
            .post(self.url(&format!(
                "/livetv/dvrs/{dvr_key}/channels/{channel_id}/tune"
            )))
            .headers(headers::plex_headers(session, Some(&self.token)))
            .query(&[("session", session)])
            .timeout(Duration::from_secs(45))
            .send()
            .await?
            .error_for_status()?
            .text()
            .await?;

        if let Ok(parsed) = serde_json::from_str::<MediaContainer<Subscriptions>>(&body) {
            let c = parsed.container;
            if let Some(msg) = c.message.clone() {
                if c.subscriptions.is_empty() {
                    return Err(anyhow::anyhow!("{msg}"));
                }
            }
            if let Some(rk) = tune_rating_key(&c) {
                return Ok(self.live_play_url(&rk));
            }
        } else {
            tracing::warn!(
                "tune body did not parse; first 400 bytes: {}",
                &body[..body.len().min(400)]
            );
        }

        Err(anyhow::anyhow!("the tuner returned no stream"))
    }

    /// Children: seasons of a show, episodes of a season.
    pub async fn children(&self, rating_key: &str) -> Result<Vec<Item>> {
        Ok(self
            .get::<Items>(&format!("/library/metadata/{rating_key}/children"))
            .await?
            .metadata)
    }

    /// Look up the next regular episode within the same show (including the next season).
    pub async fn next_episode(&self, current: &Item) -> Result<Option<Item>> {
        if current.kind != "episode" || current.rating_key.is_empty() {
            return Ok(None);
        }
        #[derive(serde::Deserialize)]
        struct EpisodeParent {
            #[serde(rename = "grandparentRatingKey")]
            show: Option<String>,
        }
        #[derive(serde::Deserialize)]
        struct EpisodeParents {
            #[serde(rename = "Metadata", default)]
            rows: Vec<EpisodeParent>,
        }
        let key: String = url::form_urlencoded::byte_serialize(current.rating_key.as_bytes()).collect();
        let ancestors = self
            .get::<EpisodeParents>(&format!("/library/metadata/{key}"))
            .await?;
        let Some(show) = ancestors.rows.into_iter().next().and_then(|row| row.show) else {
            return Ok(None);
        };
        let show: String = url::form_urlencoded::byte_serialize(show.as_bytes()).collect();
        let episodes = self
            .get::<Items>(&format!("/library/metadata/{show}/allLeaves"))
            .await?;
        Ok(next_in_order(current, episodes.metadata))
    }

    pub async fn metadata(&self, rating_key: &str) -> Result<Option<Item>> {
        if let Some(hit) = self
            .meta_cache
            .lock()
            .ok()
            .and_then(|c| c.get(rating_key).cloned())
        {
            return Ok(Some(hit));
        }
        let item = self
            .get::<Items>(&format!("/library/metadata/{rating_key}"))
            .await?
            .metadata
            .into_iter()
            .next();
        // Full records are the same every time within a session, and the hero
        // panel asks for them on every focus change.
        if let (Some(it), Ok(mut c)) = (item.clone(), self.meta_cache.lock()) {
            if c.len() > 200 {
                c.clear();
            }
            c.insert(rating_key.to_string(), it);
        }
        Ok(item)
    }

    /// Drops a cached record, so a change made here is seen on the next read.
    fn invalidate(&self, rating_key: &str) {
        if let Ok(mut c) = self.meta_cache.lock() {
            c.remove(rating_key);
        }
    }

    /// "Continue Watching" — part-watched items and the next episode up.
    ///
    /// The hub endpoint nests its items inside a `Hub`, not directly under the
    /// container, so parsing it as a flat item list silently yields nothing.
    /// Older servers lack the hub entirely, hence the on-deck fallback.
    pub async fn continue_watching(&self) -> Result<Vec<Item>> {
        let hubs = self.get::<Hubs>("/hubs/continueWatching").await;
        if let Ok(h) = hubs {
            let items: Vec<Item> = h.hubs.into_iter().flat_map(|h| h.metadata).collect();
            if !items.is_empty() {
                return Ok(items);
            }
        }
        self.on_deck().await
    }

    /// Next unwatched episode per show, plus anything part-watched.
    pub async fn on_deck(&self) -> Result<Vec<Item>> {
        Ok(self.get::<Items>("/library/onDeck").await?.metadata)
    }

    /// URL of an image resized by the server. Fetching the original poster
    /// and shrinking it locally wastes network and CPU.
    pub fn image_url(&self, thumb: &str, width: u32, height: u32) -> String {
        let enc: String = url::form_urlencoded::byte_serialize(thumb.as_bytes()).collect();
        self.url(&format!(
            // minSize=1 makes the server cover the box and crop the overflow,
            // rather than fitting the image inside it and leaving bars. The
            // caller asks for the exact aspect it will draw.
            "/photo/:/transcode?width={width}&height={height}&minSize=1&upscale=1&url={enc}&X-Plex-Token={}",
            self.token
        ))
    }

    /// Direct play: the file as-is. mpv handles practically everything
    /// locally, so this is the normal path and the cheapest on battery —
    /// zero transcode on the server, hw decode on the Deck.
    pub fn direct_play_url(&self, part_key: &str) -> String {
        self.url(&format!("{part_key}?X-Plex-Token={}", self.token))
    }

    /// Fallback: transcoded HLS. Only when direct play will not do
    /// (exotic codec, remote file on low bandwidth).
    pub fn transcode_url(&self, item: &Item, offset_ms: i64, max_bitrate_kbps: i32) -> String {
        let path: String = url::form_urlencoded::byte_serialize(
            format!("/library/metadata/{}", item.rating_key).as_bytes(),
        )
        .collect();
        self.url(&format!(
            "/video/:/transcode/universal/start.m3u8\
             ?path={path}\
             &mediaIndex=0&partIndex=0&protocol=hls&fastSeek=1\
             &offset={}\
             &videoResolution={DECK_WIDTH}x{DECK_HEIGHT}\
             &maxVideoBitrate={max_bitrate_kbps}\
             &videoQuality=100&directPlay=0&directStream=1\
             &subtitles=burn&audioBoost=100\
             &session={}&X-Plex-Token={}",
            offset_ms / 1000,
            self.session,
            self.token
        ))
    }

    /// Reports position. Call every ~10s and on every state transition:
    /// this is what makes resume work here and in the other Plex clients.
    pub async fn timeline(&self, item: &Item, state: PlayState, position_ms: i64) -> Result<()> {
        // Progress just moved, so the cached record is stale.
        self.invalidate(&item.rating_key);
        let duration = item.duration.unwrap_or(0);
        let req = self
            .http
            .get(self.url("/:/timeline"))
            .headers(headers::plex_headers(&self.client_id, Some(&self.token)))
            .query(&[
                ("ratingKey", item.rating_key.as_str()),
                ("key", item.key.as_str()),
                ("state", state.as_str()),
                ("time", &position_ms.to_string()),
                ("duration", &duration.to_string()),
                ("playbackTime", &position_ms.to_string()),
                ("playQueueItemID", ""),
            ]);
        req.send().await?.error_for_status()?;
        Ok(())
    }

    /// Marks watched explicitly (a timeline with state=stopped near the end
    /// usually suffices, but this is deterministic).
    /// OpenSubtitles hits for this item, via PMS (Plex Pass). `language` is ISO 639-1.
    pub async fn search_subtitles(&self, rating_key: &str, language: &str) -> Result<Vec<Stream>> {
        let path = format!(
            "/library/metadata/{rating_key}/subtitles?language={language}&hearingImpaired=0&forced=0"
        );
        let resp = self
            .http
            .get(self.url(&path))
            .headers(headers::plex_headers(&self.client_id, Some(&self.token)))
            .send()
            .await?
            .error_for_status()?;
        let text = resp.text().await?;
        match serde_json::from_str::<MediaContainer<SubtitleHits>>(&text) {
            Ok(body) => Ok(body.container.streams),
            Err(e) => {
                tracing::warn!(
                    "subtitle JSON: {e}; body starts {:?}",
                    text.chars().take(240).collect::<String>()
                );
                Err(e.into())
            }
        }
    }

    /// Fetch one OpenSubtitles file onto the media, same as the Plex apps.
    pub async fn download_subtitle(&self, rating_key: &str, key: &str) -> Result<()> {
        self.http
            .put(self.url(&format!("/library/metadata/{rating_key}/subtitles")))
            .headers(headers::plex_headers(&self.client_id, Some(&self.token)))
            .query(&[("key", key), ("mediaIndex", "0"), ("partIndex", "0")])
            .send()
            .await?
            .error_for_status()?;
        self.invalidate(rating_key);
        Ok(())
    }

    /// Selects an audio or subtitle stream on a media part.
    ///
    /// Done server-side rather than only in mpv so the choice persists: it is
    /// what the Plex apps do, and the same track is then picked next time and
    /// on other clients.
    pub async fn select_stream(
        &self,
        part_id: i64,
        kind: StreamKind,
        stream_id: Option<i64>,
    ) -> Result<()> {
        // 0 turns the track off; Plex treats an empty id as "no change".
        let value = stream_id.unwrap_or(0).to_string();
        let param = match kind {
            StreamKind::Audio => "audioStreamID",
            StreamKind::Subtitle => "subtitleStreamID",
        };
        self.http
            .put(self.url(&format!("/library/parts/{part_id}")))
            .headers(headers::plex_headers(&self.client_id, Some(&self.token)))
            .query(&[(param, value.as_str()), ("allParts", "1")])
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }

    /// Clears the watched flag. The counterpart of `mark_watched`, so the
    /// control on the preplay screen can toggle rather than being one-way.
    pub async fn mark_unwatched(&self, rating_key: &str) -> Result<()> {
        self.invalidate(rating_key);
        self.http
            .get(self.url("/:/unscrobble"))
            .headers(headers::plex_headers(&self.client_id, Some(&self.token)))
            .query(&[
                ("key", rating_key),
                ("identifier", "com.plexapp.plugins.library"),
            ])
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }

    /// Adds to the account's watchlist. This lives on plex.tv, not the media
    /// server, so it takes the account token rather than the server one.
    pub async fn add_to_watchlist(&self, rating_key: &str) -> Result<()> {
        // The server knows the item by rating key; the watchlist is keyed on
        // the global GUID, which we read back from the item's metadata.
        let guid = self
            .metadata(rating_key)
            .await?
            .and_then(|i| i.guid)
            .ok_or_else(|| anyhow::anyhow!("item has no global id"))?;
        self.http
            .put("https://discover.provider.plex.tv/actions/addToWatchlist")
            .headers(headers::plex_headers(&self.client_id, Some(&self.token)))
            .query(&[("ratingKey", guid.as_str())])
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }

    pub async fn mark_watched(&self, rating_key: &str) -> Result<()> {
        self.invalidate(rating_key);
        self.http
            .get(self.url("/:/scrobble"))
            .headers(headers::plex_headers(&self.client_id, Some(&self.token)))
            .query(&[
                ("key", rating_key),
                ("identifier", "com.plexapp.plugins.library"),
            ])
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayState {
    Playing,
    Paused,
    Stopped,
}

impl PlayState {
    pub fn as_str(self) -> &'static str {
        match self {
            PlayState::Playing => "playing",
            PlayState::Paused => "paused",
            PlayState::Stopped => "stopped",
        }
    }
}

/// Picks how to play. Direct play whenever the file is local and has a
/// Part with a key — mpv decides the rest. `ponytail:` simple heuristic; the ceiling is
/// files with codecs the Deck's VAAPI does not support (VP9 10-bit, old AV1).
/// Upgrade: query `/video/:/transcode/universal/decision` and honor the answer.
pub fn choose_stream(
    client: &Client,
    item: &Item,
    offset_ms: i64,
    max_bitrate_kbps: i32,
) -> String {
    let part_key = item
        .media
        .first()
        .and_then(|m| m.parts.first())
        .and_then(|p| p.key.as_deref());

    if max_bitrate_kbps > 0 {
        return client.transcode_url(item, offset_ms, max_bitrate_kbps);
    }
    match part_key {
        Some(key) => client.direct_play_url(key),
        None => client.transcode_url(item, offset_ms, 12_000),
    }
}

fn tune_rating_key(body: &Subscriptions) -> Option<String> {
    body.subscriptions
        .iter()
        .flat_map(|s| &s.operations)
        .filter_map(|o| o.metadata.as_ref())
        .map(|m| m.rating_key.clone())
        .find(|k| !k.is_empty())
}

fn next_in_order(current: &Item, episodes: Vec<Item>) -> Option<Item> {
    let current_number = (current.parent_index?, current.index?);
    episodes
        .into_iter()
        .filter_map(|item| {
            let number = (item.parent_index?, item.index?);
            (item.kind == "episode" && item.rating_key != current.rating_key
                && number.0 > 0 && number.1 > 0 && number > current_number)
                .then_some((number, item))
        })
        .min_by_key(|(number, _)| *number)
        .map(|(_, item)| item)
}

#[cfg(test)]
mod next_episode_tests {
    use super::*;
    fn episode(key: &str, season: i32, index: i32) -> Item {
        serde_json::from_value(serde_json::json!({
            "ratingKey": key, "key": format!("/library/metadata/{key}"), "type": "episode",
            "title": key, "parentIndex": season, "index": index,
        })).unwrap()
    }

    #[test]
    fn next_episode_uses_season_and_episode_order() {
        let current = episode("current", 1, 10);
        let next = next_in_order(&current, vec![
            episode("later", 3, 1),
            episode("special", 0, 100),
            episode("next", 2, 1),
            episode("earlier", 1, 9),
            current.clone(),
        ]);
        assert_eq!(next.unwrap().rating_key, "next");
        assert!(next_in_order(&current, vec![current.clone()]).is_none());
    }
}

impl Client {
    pub fn uses_token(&self, token: &str) -> bool {
        self.token == token
    }

    /// Use the PMS Download Queue, not the playback or Direct Play URL. The
    /// queue decision must explicitly permit downloading for this user.
    pub async fn offline_media(&self, rating_key: &str) -> Result<reqwest::Response> {
        anyhow::ensure!(!rating_key.is_empty() && rating_key.bytes().all(|b| b.is_ascii_digit()), "Invalid media key");
        let http = reqwest::Client::builder()
            .danger_accept_invalid_certs(true)
            .redirect(reqwest::redirect::Policy::none())
            .read_timeout(Duration::from_secs(30))
            .build()?;
        let headers = headers::plex_headers(&self.client_id, Some(&self.token));
        let queue: serde_json::Value = http
            .post(self.url("/downloadQueue"))
            .headers(headers.clone()).send().await?.error_for_status()?.json().await?;
        let queue = queue["MediaContainer"]["DownloadQueue"][0]["id"]
            .as_u64().ok_or_else(|| anyhow::anyhow!("Plex did not provide a download queue"))?;
        let path = format!("/library/metadata/{rating_key}");
        let added: serde_json::Value = http
            .post(self.url(&format!("/downloadQueue/{queue}/add")))
            .query(&[("path", path.as_str()), ("mediaIndex", "0"), ("protocol", "http"),
                     ("directPlay", "1"), ("directStream", "1"), ("videoQuality", "100")])
            .headers(headers.clone()).send().await?.error_for_status()?.json().await?;
        let items = added["MediaContainer"]["AddedQueueItems"].as_array()
            .ok_or_else(|| anyhow::anyhow!("Plex did not add this title to Downloads"))?;
        anyhow::ensure!(items.len() == 1 && items[0]["key"].as_str() == Some(path.as_str()), "Unexpected download queue entry");
        let id = items[0]["id"].as_u64().ok_or_else(|| anyhow::anyhow!("Invalid queue entry"))?;
        let entry = format!("/downloadQueue/{queue}/item/{id}");
        let decision_url = self.url(&format!("{entry}/decision"));
        let media_url = self.url(&format!("{entry}/media"));
        for _ in 0..60 {
            let reply = http.get(&decision_url).headers(headers.clone()).send().await?;
            match reply.status().as_u16() {
                400 | 503 => { tokio::time::sleep(Duration::from_secs(2)).await; continue; }
                _ => {}
            }
            let decision: serde_json::Value = reply.error_for_status()?.json().await?;
            anyhow::ensure!(download_allowed(&decision["MediaContainer"]["allowSync"]), "Plex does not allow downloads for this title");
            let reply = http.get(&media_url).headers(headers.clone()).send().await?;
            if reply.status().as_u16() == 503 {
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
            anyhow::ensure!(reply.status().as_u16() == 200, "Plex refused to transfer the download");
            return Ok(reply);
        }
        anyhow::bail!("Plex did not prepare the download in time")
    }
}

fn download_allowed(value: &serde_json::Value) -> bool {
    value.as_bool() == Some(true) || value.as_u64() == Some(1) ||
        matches!(value.as_str(), Some("1" | "true"))
}

#[cfg(test)]
mod download_permission_tests {
    #[test]
    fn permission_requires_explicit_positive_decision() {
        for value in [serde_json::json!(true), serde_json::json!(1), serde_json::json!("1")] {
            assert!(super::download_allowed(&value));
        }
        for value in [serde_json::Value::Null, serde_json::json!(false), serde_json::json!("0")] {
            assert!(!super::download_allowed(&value));
        }
    }
}
