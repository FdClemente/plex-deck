//! Only the fields we use. PMS returns hundreds; deserializing all is dead weight.
use serde::{Deserialize, Deserializer};

/// Accepts a JSON number or a numeric string. Plex is inconsistent about which
/// it sends for the same field depending on the endpoint.
fn lenient_i64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum NumOrStr {
        Num(i64),
        Str(String),
    }
    Ok(match Option::<NumOrStr>::deserialize(d)? {
        Some(NumOrStr::Num(n)) => Some(n),
        // A non-numeric string is treated as absent rather than as an error:
        // the id is only ever used for track selection.
        Some(NumOrStr::Str(s)) => s.parse().ok(),
        None => None,
    })
}

fn lenient_bool<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Flag {
        B(bool),
        N(i64),
        S(String),
    }
    Ok(match Option::<Flag>::deserialize(d)? {
        Some(Flag::B(b)) => b,
        Some(Flag::N(n)) => n != 0,
        Some(Flag::S(s)) => s == "1" || s.eq_ignore_ascii_case("true"),
        None => false,
    })
}

fn lenient_i32<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i32>, D::Error> {
    Ok(lenient_i64(d)?.map(|n| n as i32))
}

/// Plex sends a single object or a list for the same field depending on count.
fn one_or_many<'de, D, T>(d: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    use serde::de::{self, MapAccess, SeqAccess, Visitor};
    use std::fmt;
    struct OneOrManyVisitor<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for OneOrManyVisitor<T> {
        type Value = Vec<T>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            write!(f, "an object or a list")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
            let mut v = Vec::new();
            while let Some(item) = seq.next_element()? {
                v.push(item);
            }
            Ok(v)
        }
        fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Vec<T>, A::Error> {
            let item = T::deserialize(de::value::MapAccessDeserializer::new(map))?;
            Ok(vec![item])
        }
        fn visit_unit<E: de::Error>(self) -> Result<Vec<T>, E> {
            Ok(Vec::new())
        }
        fn visit_none<E: de::Error>(self) -> Result<Vec<T>, E> {
            Ok(Vec::new())
        }
    }
    d.deserialize_any(OneOrManyVisitor(std::marker::PhantomData))
}

#[derive(Debug, Deserialize)]
pub struct MediaContainer<T> {
    #[serde(rename = "MediaContainer")]
    pub container: T,
}

#[derive(Debug, Deserialize, Default)]
pub struct Sections {
    #[serde(rename = "Directory", default)]
    pub directories: Vec<Section>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct Section {
    pub key: String,
    pub title: String,
    /// "movie", "show", "artist", "photo"
    #[serde(rename = "type")]
    pub kind: String,
}

/// The response to tuning a channel: a grab operation whose metadata carries
/// the stream to play.
#[derive(Debug, Deserialize, Default)]
pub struct Subscriptions {
    #[serde(rename = "MediaSubscription", default, deserialize_with = "one_or_many")]
    pub subscriptions: Vec<Subscription>,
    /// On failure the server answers 200 with no subscription and an
    /// explanation here, such as "Could not tune channel. Please check your
    /// tuner or antenna." Surfacing it beats inventing our own wording.
    pub message: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct Subscription {
    #[serde(rename = "MediaGrabOperation", default, deserialize_with = "one_or_many")]
    pub operations: Vec<GrabOperation>,
}

#[derive(Debug, Deserialize, Default)]
pub struct GrabOperation {
    /// Singular, not a list: one airing per tune.
    #[serde(rename = "Metadata")]
    pub metadata: Option<Item>,
}

/// The DVRs configured on this server. Live TV needs one; without a tuner
/// there are no channels to list.
#[derive(Debug, Deserialize, Default)]
pub struct Dvrs {
    #[serde(rename = "Dvr", default)]
    pub dvrs: Vec<Dvr>,
}

#[derive(Debug, Deserialize, Clone, Default)]
pub struct Dvr {
    pub key: Option<String>,
    #[serde(rename = "lineupTitle")]
    pub lineup_title: Option<String>,
    /// The guide provider, e.g. `tv.plex.providers.epg.xmltv:12`. It differs
    /// per server and per guide source, so it must be read, never assumed.
    #[serde(rename = "epgIdentifier")]
    pub epg_identifier: Option<String>,
}

/// A hub response: the items sit one level deeper, inside each `Hub`.
#[derive(Debug, Deserialize, Default)]
pub struct Hubs {
    #[serde(rename = "Hub", default)]
    pub hubs: Vec<Hub>,
}

#[derive(Debug, Deserialize, Default)]
pub struct Hub {
    #[serde(rename = "Metadata", default)]
    pub metadata: Vec<Item>,
}

#[derive(Debug, Deserialize, Default)]
pub struct Items {
    #[serde(rename = "Metadata", default)]
    pub metadata: Vec<Item>,
}

#[derive(Debug, Deserialize, Clone, Default, PartialEq)]
pub struct Item {
    #[serde(rename = "ratingKey", default)]
    pub rating_key: String,
    /// Global identifier, e.g. `plex://movie/5d776...`. The watchlist is keyed
    /// on this rather than the per-server rating key.
    pub guid: Option<String>,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub title: String,
    /// "movie", "show", "season", "episode"
    #[serde(rename = "type", default)]
    pub kind: String,
    pub thumb: Option<String>,
    pub art: Option<String>,
    pub summary: Option<String>,
    pub year: Option<i32>,
    /// ms
    pub duration: Option<i64>,
    /// ms already watched; presence means "in progress"
    #[serde(rename = "viewOffset")]
    pub view_offset: Option<i64>,
    #[serde(rename = "viewCount")]
    pub view_count: Option<i32>,
    #[serde(rename = "index")]
    pub index: Option<i32>,
    #[serde(rename = "parentIndex")]
    pub parent_index: Option<i32>,
    #[serde(rename = "grandparentTitle")]
    pub grandparent_title: Option<String>,
    #[serde(rename = "Media", default, deserialize_with = "one_or_many")]
    pub media: Vec<Media>,

    // Preplay facts. All optional: a sparse library still has to render.
    #[serde(rename = "contentRating")]
    pub content_rating: Option<String>,
    pub studio: Option<String>,
    pub tagline: Option<String>,
    /// Critic rating, 0-10 as Plex stores it.
    pub rating: Option<f32>,
    /// Audience rating, 0-10. Plex surfaces both where it has them.
    #[serde(rename = "audienceRating")]
    pub audience_rating: Option<f32>,
    /// Which source the critic score came from, e.g.
    /// `rottentomatoes://image.rating.ripe` or `imdb://image.rating`.
    #[serde(rename = "ratingImage")]
    pub rating_image: Option<String>,
    #[serde(rename = "audienceRatingImage")]
    pub audience_rating_image: Option<String>,
    /// Per-source ratings on newer servers, when `Rating` is returned.
    #[serde(rename = "Rating", default)]
    pub ratings: Vec<RatingEntry>,
    #[serde(rename = "Genre", default)]
    pub genres: Vec<Tag>,
    #[serde(rename = "Director", default)]
    pub directors: Vec<Tag>,
    #[serde(rename = "Role", default)]
    pub cast: Vec<Tag>,
    #[serde(rename = "Writer", default)]
    pub writers: Vec<Tag>,

    /// Episode count on a show, seasons on a series.
    #[serde(rename = "leafCount")]
    pub leaf_count: Option<i32>,
    #[serde(rename = "childCount")]
    pub child_count: Option<i32>,
}

/// A rating prepared for the screen.
#[derive(Debug, Clone, PartialEq)]
pub struct DisplayRating {
    pub source: RatingSource,
    /// Already formatted: "8.4" or "92%".
    pub text: String,
    /// Rotten Tomatoes' ripe/fresh state, where the source reports it.
    pub fresh: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RatingSource {
    Imdb,
    RottenTomatoes,
    /// Rotten Tomatoes audience score (the popcorn one).
    RottenTomatoesAudience,
    Tmdb,
    Other,
}

impl RatingSource {
    /// Plex names the source only in the image URL.
    pub fn from_image(image: &str) -> Self {
        if image.contains("rottentomatoes") {
            if image.contains("upright") || image.contains("spilled") {
                Self::RottenTomatoesAudience
            } else {
                Self::RottenTomatoes
            }
        } else if image.contains("imdb") {
            Self::Imdb
        } else if image.contains("themoviedb") || image.contains("tmdb") {
            Self::Tmdb
        } else {
            Self::Other
        }
    }

    /// Fresh/rotten only means something for Rotten Tomatoes.
    pub fn is_rotten_tomatoes(self) -> bool {
        matches!(self, Self::RottenTomatoes | Self::RottenTomatoesAudience)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Imdb => "IMDb",
            Self::RottenTomatoes => "Critics",
            Self::RottenTomatoesAudience => "Audience",
            Self::Tmdb => "TMDB",
            Self::Other => "Rating",
        }
    }

    /// Rotten Tomatoes is a percentage everywhere but in Plex's storage.
    fn format(self, value: f32) -> String {
        match self {
            Self::RottenTomatoes | Self::RottenTomatoesAudience => {
                format!("{}%", (value * 10.0).round() as i32)
            }
            _ => format!("{value:.1}"),
        }
    }
}

/// Which track list a stream belongs to. Plex encodes these as numbers in the
/// API; naming them keeps the magic values in one place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamKind {
    Audio,
    Subtitle,
}

impl StreamKind {
    /// Plex's `streamType`: 1 video, 2 audio, 3 subtitle.
    pub fn code(self) -> i32 {
        match self {
            Self::Audio => 2,
            Self::Subtitle => 3,
        }
    }
}

/// One scored rating from a named source.
#[derive(Debug, Deserialize, Clone, Default, PartialEq)]
pub struct RatingEntry {
    /// e.g. `imdb://image.rating`, `rottentomatoes://image.rating.ripe`
    pub image: Option<String>,
    /// 0-10, whatever the source's own scale was rescaled to.
    pub value: Option<f32>,
    /// "critic" or "audience"
    #[serde(rename = "type")]
    pub kind: Option<String>,
}

/// Genre, director, actor: Plex returns them all in this shape.
#[derive(Debug, Deserialize, Clone, Default, PartialEq)]
pub struct Tag {
    pub tag: String,
    /// Plex's own id for this person, used to list their other work.
    pub id: Option<i64>,
    /// Portrait for a cast member, when one exists.
    pub thumb: Option<String>,
    /// The character played, for cast entries.
    pub role: Option<String>,
}

impl Item {
    pub fn is_playable(&self) -> bool {
        matches!(self.kind.as_str(), "movie" | "episode" | "clip") || self.is_channel()
    }

    /// A live channel rather than a file. It has no duration to resume into and
    /// no progress to report, so playback treats it differently.
    pub fn is_channel(&self) -> bool {
        self.media
            .first()
            .is_some_and(|m| m.channel_identifier.is_some() || m.channel_call_sign.is_some())
    }

    /// Label for the UI: episodes get "S01E02 — Title".
    pub fn display_title(&self) -> String {
        match (self.parent_index, self.index, self.kind.as_str()) {
            (Some(s), Some(e), "episode") => format!("S{s:02}E{e:02} — {}", self.title),
            _ => self.title.clone(),
        }
    }

    /// One line of facts: rating, year, runtime, genres.
    pub fn facts(&self) -> Vec<String> {
        let mut f = Vec::new();
        if let Some(y) = self.year {
            f.push(y.to_string());
        }
        if let Some(d) = self.duration.filter(|d| *d > 0) {
            let mins = d / 60_000;
            f.push(if mins >= 60 {
                format!("{}h {:02}m", mins / 60, mins % 60)
            } else {
                format!("{mins}m")
            });
        }
        let genres: Vec<&str> = self.genres.iter().take(2).map(|g| g.tag.as_str()).collect();
        if !genres.is_empty() {
            f.push(genres.join(", "));
        }
        f
    }

    /// The handle used to tune this channel.
    /// The handle used to tune this channel.
    ///
    /// `channelIdentifier` is what matches the DVR's own channel mapping; the
    /// guide's `channelID` is a different number on many channels and is not
    /// accepted for tuning. Checked against a real lineup: every identifier
    /// appears in the mapping, while roughly a third of the IDs do not.
    pub fn channel_id(&self) -> Option<i64> {
        let m = self.media.first()?;
        m.channel_identifier
            .as_deref()
            .and_then(|s| s.parse().ok())
            .or(m.channel_id)
    }

    /// The channel this airing is on, for display.
    pub fn channel_name(&self) -> Option<&str> {
        let m = self.media.first()?;
        m.channel_title
            .as_deref()
            .or(m.channel_call_sign.as_deref())
    }

    /// The channel number as broadcast.
    pub fn channel_number(&self) -> Option<&str> {
        let m = self.media.first()?;
        m.channel_vcn.as_deref().or(m.channel_identifier.as_deref())
    }

    pub fn channel_logo(&self) -> Option<&str> {
        self.media.first()?.channel_thumb.as_deref()
    }

    /// Start and end of this airing.
    pub fn airing(&self) -> Option<(i64, i64)> {
        let m = self.media.first()?;
        Some((m.begins_at?, m.ends_at?))
    }

    /// Everyone credited, in the order people look for them: cast first, then
    /// the crew. `role` holds the character for an actor and the job for crew,
    /// so one rail can show both without a second layout.
    pub fn credits(&self) -> Vec<Tag> {
        let mut v: Vec<Tag> = self.cast.clone();
        for (people, job) in [(&self.directors, "Director"), (&self.writers, "Writer")] {
            v.extend(people.iter().cloned().map(|mut t| {
                t.role = Some(job.to_string());
                t
            }));
        }
        v
    }

    /// The item's selectable tracks of one kind, with the part they belong to.
    /// Returns the part id too, because selecting a track addresses the part.
    pub fn tracks(&self, kind: StreamKind) -> (Option<i64>, Vec<Stream>) {
        let Some(part) = self.media.first().and_then(|m| m.parts.first()) else {
            return (None, Vec::new());
        };
        let list = part
            .streams
            .iter()
            .filter(|s| s.stream_type == Some(kind.code()))
            .cloned()
            .collect();
        (part.id, list)
    }

    /// Ratings ready for display: source label, formatted score, and whether
    /// the source is "fresh" (Rotten Tomatoes' ripe/rotten distinction).
    ///
    /// Plex encodes the source in an image URL rather than a field, and scales
    /// everything to 0-10 even when the source is a percentage. Rotten
    /// Tomatoes scores are therefore shown back as percentages, which is how
    /// people recognise them.
    pub fn display_ratings(&self) -> Vec<DisplayRating> {
        let mut out: Vec<DisplayRating> = Vec::new();

        let mut add = |image: Option<&str>, value: Option<f32>| {
            let (Some(image), Some(value)) = (image, value) else {
                return;
            };
            let source = RatingSource::from_image(image);
            // One entry per source: the top-level fields and the `Rating` list
            // overlap on servers that return both.
            if out.iter().any(|r| r.source == source) {
                return;
            }
            out.push(DisplayRating {
                text: source.format(value),
                fresh: image.contains("ripe") || image.contains("upright"),
                source,
            });
        };

        for r in &self.ratings {
            add(r.image.as_deref(), r.value);
        }
        add(self.rating_image.as_deref(), self.rating);
        add(self.audience_rating_image.as_deref(), self.audience_rating);
        out
    }

    pub fn progress(&self) -> Option<f32> {
        let d = self.duration.filter(|d| *d > 0)?;
        Some((self.view_offset.unwrap_or(0) as f32 / d as f32).clamp(0.0, 1.0))
    }
}

#[derive(Debug, Deserialize, Clone, Default, PartialEq)]
pub struct Media {
    #[serde(default, deserialize_with = "lenient_i64")]
    pub id: Option<i64>,
    pub container: Option<String>,
    #[serde(rename = "videoCodec")]
    pub video_codec: Option<String>,
    #[serde(rename = "audioCodec")]
    pub audio_codec: Option<String>,
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub bitrate: Option<i32>,
    #[serde(rename = "Part", default, deserialize_with = "one_or_many")]
    pub parts: Vec<Part>,

    // Live TV. The guide returns an airing as ordinary Metadata whose Media
    // carries the channel it is on — not the Item, which is where this was
    // wrongly expected and why every channel looked blank.
    #[serde(rename = "channelCallSign")]
    pub channel_call_sign: Option<String>,
    #[serde(rename = "channelIdentifier")]
    pub channel_identifier: Option<String>,
    #[serde(rename = "channelTitle")]
    pub channel_title: Option<String>,
    #[serde(rename = "channelThumb")]
    pub channel_thumb: Option<String>,
    #[serde(rename = "channelVcn")]
    pub channel_vcn: Option<String>,
    /// The tunable channel handle, distinct from this Media's own id. Absent
    /// in some responses, so tuning falls back to the channel identifier.
    #[serde(rename = "channelID", default, deserialize_with = "lenient_i64")]
    pub channel_id: Option<i64>,
    /// Airing window, epoch seconds.
    #[serde(rename = "beginsAt")]
    pub begins_at: Option<i64>,
    #[serde(rename = "endsAt")]
    pub ends_at: Option<i64>,
}

#[derive(Debug, Deserialize, Clone, Default, PartialEq)]
pub struct Part {
    /// A number in library responses but a string in live-TV ones, so it is
    /// read leniently: a strict i64 made the whole Part fail to parse and the
    /// tuner appeared to return no stream at all.
    #[serde(default, deserialize_with = "lenient_i64")]
    pub id: Option<i64>,
    pub key: Option<String>,
    #[serde(default, deserialize_with = "lenient_i64")]
    pub size: Option<i64>,
    pub container: Option<String>,
    #[serde(rename = "Stream", default)]
    pub streams: Vec<Stream>,
}

#[derive(Debug, Deserialize, Clone, Default, PartialEq)]
pub struct Stream {
    #[serde(default, deserialize_with = "lenient_i64")]
    pub id: Option<i64>,
    /// 1 = video, 2 = audio, 3 = subtitle
    #[serde(rename = "streamType")]
    pub stream_type: Option<i32>,
    pub codec: Option<String>,
    pub language: Option<String>,
    #[serde(rename = "displayTitle")]
    pub display_title: Option<String>,
    #[serde(rename = "extendedDisplayTitle")]
    pub extended_display_title: Option<String>,
    #[serde(default, deserialize_with = "lenient_bool")]
    pub selected: bool,
    /// Download handle for an OpenSubtitles hit. Embedded tracks have none.
    pub key: Option<String>,
    #[serde(rename = "sourceKey")]
    pub source_key: Option<String>,
    pub title: Option<String>,
    #[serde(rename = "languageCode")]
    pub language_code: Option<String>,
    pub source: Option<String>,
    #[serde(rename = "providerTitle")]
    pub provider_title: Option<String>,
    #[serde(rename = "hearingImpaired", default, deserialize_with = "lenient_bool")]
    pub hearing_impaired: bool,
    #[serde(default, deserialize_with = "lenient_i32")]
    pub score: Option<i32>,
}

impl Stream {
    pub fn subtitle_key(&self) -> Option<&str> {
        self.key.as_deref().or(self.source_key.as_deref())
    }

    /// One line for the picker: language, file name, SDH, score — not just "English".
    pub fn subtitle_label(&self) -> String {
        if let Some(ext) = self
            .extended_display_title
            .as_deref()
            .filter(|s| s.contains(' ') || s.contains('('))
        {
            return ext.to_string();
        }
        let lang = self
            .display_title
            .as_deref()
            .or(self.language.as_deref())
            .or(self.language_code.as_deref())
            .unwrap_or("Subtitle");
        let mut bits: Vec<String> = Vec::new();
        if self.hearing_impaired {
            bits.push("SDH".into());
        }
        if let Some(c) = self.codec.as_deref() {
            bits.push(c.to_ascii_uppercase());
        }
        if let Some(t) = self.title.as_deref().filter(|t| !t.eq_ignore_ascii_case(lang)) {
            bits.push(t.to_string());
        }
        if let Some(s) = self.score {
            bits.push(format!("{s}"));
        }
        if let Some(p) = self
            .provider_title
            .as_deref()
            .or(self.source.as_deref())
        {
            bits.push(p.to_string());
        }
        if bits.is_empty() {
            lang.to_string()
        } else {
            format!("{lang}  ·  {}", bits.join("  ·  "))
        }
    }
}

#[derive(Debug, Deserialize, Default)]
pub struct SubtitleHits {
    #[serde(rename = "Stream", default, deserialize_with = "one_or_many")]
    pub streams: Vec<Stream>,
}
