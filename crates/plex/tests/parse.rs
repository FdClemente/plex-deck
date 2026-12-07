//! Parsing against real PMS responses. The only runnable check of `plex`
//! without a server: if the models stop matching the JSON, this breaks.
use plex::model::*;

fn load<T: serde::de::DeserializeOwned>(name: &str) -> T {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    let raw = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    serde_json::from_str::<MediaContainer<T>>(&raw)
        .unwrap_or_else(|e| panic!("{name}: {e}"))
        .container
}

#[test]
fn parse_sections() {
    let s: Sections = load("sections.json");
    assert_eq!(s.directories.len(), 2);
    assert_eq!(s.directories[0].title, "Movies");
    assert_eq!(s.directories[1].kind, "show");
}

#[test]
fn parse_movies_with_media() {
    let items: Items = load("movies.json");
    let m = &items.metadata[0];
    assert_eq!(m.kind, "movie");
    assert!(m.is_playable());
    let part = &m.media[0].parts[0];
    assert_eq!(
        part.key.as_deref(),
        Some("/library/parts/101/1700000000/file.mkv")
    );
    // 3 streams: video, audio, subtitle
    assert_eq!(part.streams.len(), 3);
    assert_eq!(part.streams[2].stream_type, Some(3));
}

#[test]
fn parse_episode_display_and_progress() {
    let items: Items = load("continue_watching.json");
    let ep = &items.metadata[0];
    assert_eq!(ep.display_title(), "S02E05 — The Episode");
    // 600000 of 1800000 ms
    let p = ep.progress().expect("has duration and offset");
    assert!((p - 1.0 / 3.0).abs() < 0.001, "progress = {p}");
}

#[test]
fn item_without_duration_has_no_progress() {
    let bare = Item {
        view_offset: Some(5000),
        ..Default::default()
    };
    assert_eq!(bare.progress(), None);
    assert!(!bare.is_playable());
}

#[test]
fn parse_opensubtitles_hits() {
    let hits: SubtitleHits = serde_json::from_str::<MediaContainer<SubtitleHits>>(
        r#"{"MediaContainer":{"Stream":[
            {"id":1,"key":"/library/streams/os/1","displayTitle":"Portuguese","source":"opensubtitles","languageCode":"pt","score":9,"hearingImpaired":0,"selected":0},
            {"key":"/library/streams/os/2","title":"movie.en.srt","language":"English"}
        ]}}"#,
    )
    .unwrap()
    .container;
    assert_eq!(hits.streams.len(), 2);
    assert_eq!(hits.streams[0].key.as_deref(), Some("/library/streams/os/1"));
    assert_eq!(hits.streams[0].source.as_deref(), Some("opensubtitles"));
    assert!(
        hits.streams[0].subtitle_label().contains("Portuguese"),
        "{}",
        hits.streams[0].subtitle_label()
    );
}

fn empty_container_is_not_an_error() {
    // An empty library returns a MediaContainer with no Metadata — must not blow up.
    let items: Items =
        serde_json::from_str::<MediaContainer<Items>>(r#"{"MediaContainer":{"size":0}}"#)
            .unwrap()
            .container;
    assert!(items.metadata.is_empty());
}

#[test]
fn remembered_server_round_trips_and_clears() {
    let dir = std::env::temp_dir().join(format!("plex-deck-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(
        plex::auth::remembered_server(&dir),
        None,
        "nothing cached yet"
    );

    plex::auth::remember_server(&dir, "http://10.0.0.5:32400", "tok123").unwrap();
    assert_eq!(
        plex::auth::remembered_server(&dir),
        Some(("http://10.0.0.5:32400".into(), "tok123".into()))
    );

    plex::auth::forget_server(&dir);
    assert_eq!(plex::auth::remembered_server(&dir), None);

    // A truncated file must read as "nothing cached", not panic.
    std::fs::write(dir.join("server"), "http://only-a-uri").unwrap();
    assert_eq!(plex::auth::remembered_server(&dir), None);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rating_sources_come_from_the_image_url() {
    use plex::model::RatingSource as R;
    assert_eq!(R::from_image("imdb://image.rating"), R::Imdb);
    assert_eq!(
        R::from_image("rottentomatoes://image.rating.ripe"),
        R::RottenTomatoes
    );
    assert_eq!(
        R::from_image("rottentomatoes://image.rating.rotten"),
        R::RottenTomatoes
    );
    // The popcorn bucket is the audience score, not the critic one.
    assert_eq!(
        R::from_image("rottentomatoes://image.rating.upright"),
        R::RottenTomatoesAudience
    );
    assert_eq!(R::from_image("themoviedb://image.rating"), R::Tmdb);
    assert_eq!(R::from_image("something-else"), R::Other);
}

#[test]
fn rotten_tomatoes_shows_a_percentage_imdb_shows_a_score() {
    let item = plex::Item {
        rating: Some(8.4),
        rating_image: Some("imdb://image.rating".into()),
        audience_rating: Some(9.2),
        audience_rating_image: Some("rottentomatoes://image.rating.upright".into()),
        ..Default::default()
    };
    let r = item.display_ratings();
    assert_eq!(r.len(), 2);
    // Plex stores everything 0-10; RT is recognised as a percentage.
    assert_eq!(r[0].text, "8.4");
    assert_eq!(r[1].text, "92%");
    assert!(r[1].fresh, "upright is the fresh state");
}

#[test]
fn a_source_is_not_listed_twice() {
    // Newer servers return both the `Rating` list and the top-level fields.
    let item = plex::Item {
        ratings: vec![plex::model::RatingEntry {
            image: Some("imdb://image.rating".into()),
            value: Some(7.5),
            kind: Some("critic".into()),
        }],
        rating: Some(7.5),
        rating_image: Some("imdb://image.rating".into()),
        ..Default::default()
    };
    assert_eq!(item.display_ratings().len(), 1);
}

#[test]
fn an_item_with_no_ratings_yields_none() {
    assert!(plex::Item::default().display_ratings().is_empty());
    // A score without its source image cannot be labelled, so it is dropped
    // rather than guessed at.
    let orphan = plex::Item {
        rating: Some(6.0),
        ..Default::default()
    };
    assert!(orphan.display_ratings().is_empty());
}

#[test]
fn continue_watching_items_live_inside_the_hub() {
    // The hub endpoint nests items one level deeper than a normal container.
    // Parsing it as a flat item list yields an empty rail and no error, which
    // is exactly how this went unnoticed.
    let hubs: Hubs = load("hub_continue.json");
    assert_eq!(hubs.hubs.len(), 1);
    let items = &hubs.hubs[0].metadata;
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].display_title(), "S02E08 — Bad Medicine");
    assert_eq!(
        items[0].grandparent_title.as_deref(),
        Some("In Plain Sight")
    );
    // Both are part-watched, which is what puts them in this hub.
    assert!(items.iter().all(|i| i.progress().is_some()));
}

#[test]
fn a_flat_parse_of_a_hub_finds_nothing() {
    // Pins the shape of the bug: the same payload read as `Items` is empty.
    let path = format!(
        "{}/tests/fixtures/hub_continue.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let raw = std::fs::read_to_string(path).unwrap();
    let flat = serde_json::from_str::<MediaContainer<Items>>(&raw)
        .unwrap()
        .container;
    assert!(
        flat.metadata.is_empty(),
        "a hub has no top-level Metadata; this is why it must be parsed as Hubs"
    );
}

#[test]
fn credits_put_cast_before_crew_and_label_the_jobs() {
    let tag = |name: &str, role: Option<&str>| plex::Tag {
        tag: name.into(),
        role: role.map(str::to_string),
        ..Default::default()
    };
    let item = plex::Item {
        cast: vec![tag("Andrew Koji", Some("Ryu"))],
        directors: vec![tag("Kitao Sakurai", None)],
        writers: vec![tag("Someone Else", None)],
        ..Default::default()
    };
    let c = item.credits();
    assert_eq!(c.len(), 3);
    // Cast keeps its character; crew gets its job, which they arrive without.
    assert_eq!(c[0].role.as_deref(), Some("Ryu"));
    assert_eq!(c[1].tag, "Kitao Sakurai");
    assert_eq!(c[1].role.as_deref(), Some("Director"));
    assert_eq!(c[2].role.as_deref(), Some("Writer"));
}

#[test]
fn credits_of_a_bare_item_are_empty() {
    assert!(plex::Item::default().credits().is_empty());
}

#[test]
fn a_channel_is_playable_but_not_a_file() {
    // The guide puts the channel on the Media, not the Item: this is the shape
    // the server actually returns.
    let channel = plex::Item {
        media: vec![plex::Media {
            channel_identifier: Some("101".into()),
            channel_title: Some("RTP1".into()),
            channel_vcn: Some("1".into()),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert_eq!(channel.channel_name(), Some("RTP1"));
    assert_eq!(channel.channel_number(), Some("1"));
    assert!(channel.is_channel());
    // Playable, so the normal confirm path works on it...
    assert!(channel.is_playable());
    // ...but it has no duration, so nothing should try to resume into it.
    assert_eq!(channel.progress(), None);

    // A plain film is the opposite on the first count.
    let film = plex::Item {
        kind: "movie".into(),
        ..Default::default()
    };
    assert!(!film.is_channel());
    assert!(film.is_playable());
}

#[test]
fn a_tune_response_yields_the_stream_url() {
    // Captured from a real server. The ids in it are JSON *strings*, which a
    // strict i64 field rejected: the Part then failed to parse and tuning
    // reported "no stream" even though the tuner had started.
    let subs: Subscriptions = load("tune.json");
    let part = subs
        .subscriptions
        .into_iter()
        .flat_map(|s| s.operations)
        .filter_map(|o| o.metadata)
        .flat_map(|m| m.media)
        .flat_map(|m| m.parts)
        .find_map(|p| p.key)
        .expect("the grab operation must carry a playable part");
    assert!(part.starts_with("/livetv/sessions/"), "got {part}");
    assert!(part.contains("index.m3u8"));
}

#[test]
fn ids_parse_whether_sent_as_numbers_or_strings() {
    // Library responses send numbers, live-TV ones send strings.
    let num: plex::Part = serde_json::from_str(r#"{"id":8003,"key":"/a"}"#).unwrap();
    let text: plex::Part = serde_json::from_str(r#"{"id":"8003","key":"/a"}"#).unwrap();
    assert_eq!(num.id, Some(8003));
    assert_eq!(text.id, Some(8003), "a string id must not be dropped");
    // Something non-numeric is treated as absent rather than failing the row.
    let odd: plex::Part = serde_json::from_str(r#"{"id":"abc","key":"/a"}"#).unwrap();
    assert_eq!(odd.id, None);
    assert_eq!(odd.key.as_deref(), Some("/a"), "the rest still parses");
}

#[test]
fn tuning_uses_the_channel_identifier() {
    // The guide sends two different numbers for the same channel. Only the
    // identifier matches the DVR's channel mapping, so that is the one the
    // tuner accepts.
    let ch = plex::Item {
        media: vec![plex::Media {
            channel_id: Some(12),
            channel_identifier: Some("19".into()),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert_eq!(ch.channel_id(), Some(19));

    // Falling back to the ID is better than refusing to tune at all when the
    // identifier is missing.
    let only_id = plex::Item {
        media: vec![plex::Media {
            channel_id: Some(12),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert_eq!(only_id.channel_id(), Some(12));
}

#[test]
fn a_single_grab_operation_object_still_yields_the_part() {
    // When there is one grab, PMS sends an object rather than a one-element
    // list. A strict Vec then fails the whole body and tuning looks empty.
    let raw = r#"{
      "MediaContainer": {
        "MediaSubscription": {
          "MediaGrabOperation": {
            "Metadata": {
              "ratingKey": "1",
              "key": "/k",
              "title": "Live",
              "type": "episode",
              "Media": [{
                "Part": [{"key": "/livetv/sessions/x/index.m3u8?offset=-1"}]
              }]
            }
          }
        }
      }
    }"#;
    let subs = serde_json::from_str::<MediaContainer<Subscriptions>>(raw)
        .unwrap()
        .container;
    let key = subs
        .subscriptions
        .into_iter()
        .flat_map(|s| s.operations)
        .filter_map(|o| o.metadata)
        .flat_map(|m| m.media)
        .flat_map(|m| m.parts)
        .find_map(|p| p.key);
    assert_eq!(
        key.as_deref(),
        Some("/livetv/sessions/x/index.m3u8?offset=-1")
    );
}

#[test]
fn media_and_part_as_single_objects_still_parse() {
    let raw = r#"{
      "ratingKey":"1","key":"/k","title":"Live","type":"episode",
      "Media":{"Part":{"key":"/livetv/sessions/z/index.m3u8"}}
    }"#;
    let item: plex::Item = serde_json::from_str(raw).unwrap();
    assert_eq!(
        item.media[0].parts[0].key.as_deref(),
        Some("/livetv/sessions/z/index.m3u8")
    );
}
