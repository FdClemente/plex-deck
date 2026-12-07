//! Navigation state machine. Pure: takes an `Action`, returns an `Intent`.
//! No HTTP, no egui — that is what allows testing it with actions alone.

use crate::focus::Grid;
use input::Action;
use plex::{Item, Section};

/// What the app should do next. The nav does not know *how*.
#[derive(Debug, Clone, PartialEq)]
pub enum Intent {
    None,
    /// Request the items of this library.
    LoadSection(String),
    /// Request the children (seasons/episodes) of this item.
    LoadChildren(String),
    /// Play, resuming from `offset_ms`.
    Play {
        rating_key: String,
        offset_ms: i64,
    },
    /// Open the decision screen for this item before committing to playback.
    OpenPreplay(String),
    /// Open the channel lineup.
    OpenLiveTv,
    /// Scheduled DVR recordings.
    OpenRecordings,
    /// Record the focused live programme.
    Record,
    /// Cycle Direct / transcode bitrate.
    CycleQuality,
    /// Open the settings screen.
    OpenSettings,
    /// Sign out: forget the token and the cached server.
    SignOut,
    /// Put a Gaming Mode tile in the Steam library.
    AddToSteam,
    /// Show the profile picker.
    OpenProfiles,
    /// Open global search.
    OpenSearch,
    /// Use this profile. `pin` is set only for a protected one.
    UseProfile {
        uuid: String,
        title: String,
        pin: Option<String>,
        remember: bool,
    },
    /// Stop opening straight into a remembered profile.
    ForgetDefaultProfile,
    /// Open a person's filmography.
    OpenPerson {
        /// Plex's person id. Without one there is nothing to look up.
        id: Option<i64>,
        name: String,
        role: Option<String>,
        thumb: Option<String>,
    },
    /// Run a search for this query.
    Search(String),
    /// Choose a track. `stream_id` of `None` turns subtitles off.
    SelectStream {
        part_id: i64,
        kind: plex::StreamKind,
        stream_id: Option<i64>,
    },
    /// Ask PMS to search OpenSubtitles for this item.
    SearchSubtitles { rating_key: String },
    /// Fetch one OpenSubtitles file onto the media.
    DownloadSubtitle { rating_key: String, key: String },
    /// Flip the watched flag. `watched` is the state being moved to.
    SetWatched {
        rating_key: String,
        watched: bool,
    },
    /// Add to the account's watchlist.
    Watchlist(String),
    OpenCity,
    SaveCity(String),
    Geocode(String),
    /// Go back to the previous screen; at the root, quit.
    Quit,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Screen {
    /// Linking at plex.tv/link.
    Login {
        code: Option<String>,
        /// Seconds left before the code stops working. Plex expires a PIN after
        /// 15 minutes, and a code that silently stopped working is the worst
        /// first-run failure there is: nothing on screen changes, so the user
        /// keeps typing a dead code.
        expires_in: Option<u32>,
    },
    Servers {
        grid: Grid,
    },
    Home {
        grid: Grid,
    },
    Browse {
        title: String,
        grid: Grid,
    },
    Detail {
        grid: Grid,
        /// The opened item and its children live in the screen, not in a shared
        /// field: a show and one of its seasons are both Detail screens, and a
        /// single shared list meant going back showed the deeper level's data.
        parent: Box<Item>,
        children: Vec<Item>,
    },
    /// Global search. The query lives here so leaving and coming back keeps
    /// what was typed.
    Search {
        grid: Grid,
        query: String,
        results: Vec<Item>,
        /// True while a request for the current query is in flight.
        searching: bool,
    },
    /// Live TV: the channel lineup and the DVR's recordings, as two tabs of
    /// one screen. They are the same subject and splitting them across two
    /// nav entries meant leaving the guide to check what was taping.
    LiveTv {
        grid: Grid,
        channels: Vec<Item>,
        /// Programme after `channels[i]`, when the guide has one.
        up_next: Vec<Option<Item>>,
        /// Scheduled and finished recordings. Empty until the tab is opened.
        recordings: Vec<Item>,
        /// False = Channels, true = Recordings.
        on_recordings: bool,
        /// D-pad focus on the Back pill, above the first channel.
        on_back: bool,
    },
    /// One person's work in these libraries.
    Person {
        grid: Grid,
        name: String,
        role: Option<String>,
        thumb: Option<String>,
        items: Vec<Item>,
    },
    /// The decision screen for one playable item: artwork, synopsis, stream
    /// facts, and the actions. Selecting a film used to start it instantly,
    /// with nowhere to check what it is or which subtitles it has.
    Preplay {
        /// Which action is focused: 0 Play, 1 Resume-from-start, 2 Subtitles…
        grid: Grid,
    },
    /// Who is watching. Shown after linking, and from Settings.
    Profiles {
        grid: Grid,
        users: Vec<plex::HomeUser>,
        /// True when the chosen profile should be remembered.
        remember: bool,
    },
    /// The 4-digit PIN of a protected profile.
    ProfilePin {
        user: Box<plex::HomeUser>,
        /// Digits typed so far.
        entered: String,
        remember: bool,
        /// Set when plex.tv rejected the last attempt.
        wrong: bool,
        /// Focused key of the pad: 0-8 are 1-9, 9 is backspace, 10 is 0,
        /// 11 is OK.
        key_focus: usize,
    },
    /// Account, server, playback and app settings.
    Settings {
        grid: Grid,
    },
    /// Weather city. Typed like search, with geocode hits under the field.
    City {
        query: String,
        hits: Vec<String>,
        grid: Grid,
    },
    Playing,
    Error {
        message: String,
    },
}

/// Stack of screens + the data of each one. The stack gives the B behavior
/// for free, without each screen knowing who called it.
pub struct Nav {
    pub stack: Vec<Screen>,
    pub sections: Vec<Section>,
    pub home: Vec<Item>,
    /// Recently added per library, in `sections` order. A home screen that only
    /// names your libraries shows you nothing; the whole point of the screen is
    /// the artwork.
    pub rails: Vec<(String, Vec<Item>)>,
    pub items: Vec<Item>,
    /// The item the preplay screen is describing.
    pub preplay: Option<Item>,
    /// Full metadata for the item under the hero, keyed by rating key so a
    /// stale response for a card you have already moved off is ignored.
    pub hero_detail: Option<Item>,
    /// Whether this server has a tuner, which decides if Live TV is offered.
    pub has_live_tv: bool,
    /// 0 = direct play. Used only to label the sidebar entry.
    pub quality_kbps: i32,
    /// The profile in use, when one was chosen.
    pub profile: Option<String>,
    /// The profile the app opens with, when one is remembered.
    pub default_profile: Option<String>,
    /// An open track picker: which kind, and which entry is focused. Changing
    /// audio or subtitles before pressing play is the main reason to stop on
    /// the preplay screen at all, so the rows must be reachable, not captions.
    pub picker: Option<(plex::StreamKind, usize)>,
    /// OpenSubtitles hits sitting under the embedded tracks.
    pub extra_subs: Vec<plex::Stream>,
    pub searching_subs: bool,
    /// Which sidebar entry is focused, when the sidebar holds the focus.
    /// It is not a screen: it sits beside the content rather than replacing it,
    /// and B from the content must still leave the app, not close a menu.
    pub sidebar: Option<usize>,
    /// Row of the profile dropdown: 0 Settings, 1 Sign out. Set when the
    /// avatar holds the bar focus.
    pub profile_menu: Option<usize>,
    pub cols: usize,
    /// City used for the player weather overlay.
    pub city: String,
    /// Last result of adding the Steam library tile, shown on the Settings row.
    pub steam_tile: String,
}

impl Nav {
    pub fn new(cols: usize) -> Self {
        Self {
            stack: vec![Screen::Login {
                code: None,
                expires_in: None,
            }],
            sections: Vec::new(),
            home: Vec::new(),
            rails: Vec::new(),
            items: Vec::new(),
            preplay: None,
            hero_detail: None,
            sidebar: None,
            profile_menu: None,
            picker: None,
            extra_subs: Vec::new(),
            searching_subs: false,
            has_live_tv: false,
            quality_kbps: 0,
            profile: None,
            default_profile: None,
            cols: cols.max(1),
            city: String::new(),
            steam_tile: String::new(),
        }
    }

    pub fn current(&self) -> &Screen {
        self.stack.last().expect("stack never empty")
    }

    fn current_mut(&mut self) -> &mut Screen {
        self.stack.last_mut().expect("stack never empty")
    }

    pub fn push(&mut self, screen: Screen) {
        self.stack.push(screen);
    }

    pub fn replace_root(&mut self, screen: Screen) {
        self.stack.clear();
        self.stack.push(screen);
    }

    /// An error is a screen, not a panic — the user sees it and presses B to go back.
    pub fn fail(&mut self, message: impl Into<String>) {
        self.stack.push(Screen::Error {
            message: message.into(),
        });
    }

    pub fn handle(&mut self, action: Action) -> Intent {
        if action == Action::Quit {
            return Intent::Quit;
        }

        // A PIN screen owns the keys: digits fill it, backspace corrects, and
        // a fourth digit submits without needing a separate confirm.
        if let Screen::ProfilePin {
            entered,
            wrong,
            key_focus,
            ..
        } = self.current_mut()
        {
            match action {
                Action::Text(c) if c.is_ascii_digit() && entered.len() < 4 => {
                    entered.push(c);
                    *wrong = false;
                    if entered.len() == 4 {
                        return self.confirm();
                    }
                    return Intent::None;
                }
                Action::Backspace => {
                    entered.pop();
                    *wrong = false;
                    return Intent::None;
                }
                // The pad is 3 wide and 4 tall; movement stops at the edges
                // rather than wrapping, so a held direction never cycles.
                Action::Left => {
                    if *key_focus % 3 > 0 {
                        *key_focus -= 1;
                    }
                    return Intent::None;
                }
                Action::Right => {
                    if *key_focus % 3 < 2 {
                        *key_focus += 1;
                    }
                    return Intent::None;
                }
                Action::Up => {
                    if *key_focus >= 3 {
                        *key_focus -= 3;
                    }
                    return Intent::None;
                }
                Action::Down => {
                    if *key_focus < 9 {
                        *key_focus += 3;
                    }
                    return Intent::None;
                }
                Action::Confirm => {
                    let k = *key_focus;
                    return self.press_key(k);
                }
                Action::Back => {
                    self.stack.pop();
                    return Intent::None;
                }
                _ => return Intent::None,
            }
        }

        // Typing goes to the query, whatever else is on screen.
        if let Screen::City { query, hits, grid } = self.current_mut() {
            match action {
                Action::Text(c) => {
                    query.push(c);
                    hits.clear();
                    return Intent::Geocode(query.clone());
                }
                Action::Backspace => {
                    query.pop();
                    hits.clear();
                    return Intent::Geocode(query.clone());
                }
                Action::Confirm => {
                    let name = hits
                        .get(grid.index)
                        .cloned()
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| query.trim().to_string());
                    if name.is_empty() {
                        return Intent::None;
                    }
                    return Intent::SaveCity(name);
                }
                _ => {}
            }
        }

        if let Screen::Search { query, .. } = self.current_mut() {
            match action {
                Action::Text(c) => {
                    query.push(c);
                    return Intent::Search(query.clone());
                }
                Action::Backspace => {
                    query.pop();
                    let q = query.clone();
                    return if q.is_empty() {
                        Intent::None
                    } else {
                        Intent::Search(q)
                    };
                }
                _ => {}
            }
        }

        // An open picker owns every direction, like the sidebar does.
        if let Some((kind, sel)) = self.picker {
            let item = self.preplay.clone();
            let (part_id, tracks) = item
                .as_ref()
                .map(|i| i.tracks(kind))
                .unwrap_or((None, Vec::new()));
            // Subtitles: Off, embedded, OpenSubtitles hits, then "Find more".
            let off = matches!(kind, plex::StreamKind::Subtitle);
            let extra = if off { self.extra_subs.len() } else { 0 };
            let search = usize::from(off);
            let count = tracks.len() + usize::from(off) + extra + search;

            return match action {
                Action::Up => {
                    self.picker = Some((kind, sel.saturating_sub(1)));
                    Intent::None
                }
                Action::Down => {
                    self.picker = Some((kind, (sel + 1).min(count.saturating_sub(1))));
                    Intent::None
                }
                Action::Back | Action::Left => {
                    self.picker = None;
                    Intent::None
                }
                Action::Confirm => {
                    if off {
                        let n_tracks = tracks.len();
                        if sel == 0 {
                            self.picker = None;
                            let Some(part_id) = part_id else {
                                return Intent::None;
                            };
                            return Intent::SelectStream {
                                part_id,
                                kind,
                                stream_id: None,
                            };
                        }
                        let i = sel - 1;
                        if i < n_tracks {
                            self.picker = None;
                            let Some(part_id) = part_id else {
                                return Intent::None;
                            };
                            return match tracks.get(i).and_then(|t| t.id) {
                                Some(id) => Intent::SelectStream {
                                    part_id,
                                    kind,
                                    stream_id: Some(id),
                                },
                                None => Intent::None,
                            };
                        }
                        let j = i - n_tracks;
                        if j < extra {
                            let Some(key) = self.extra_subs.get(j).and_then(|t| t.subtitle_key().map(|s| s.to_string())) else {
                                return Intent::None;
                            };
                            let rating_key = item.map(|i| i.rating_key).unwrap_or_default();
                            return Intent::DownloadSubtitle { rating_key, key };
                        }
                        let rating_key = item.map(|i| i.rating_key).unwrap_or_default();
                        self.searching_subs = true;
                        return Intent::SearchSubtitles { rating_key };
                    }
                    self.picker = None;
                    let Some(part_id) = part_id else {
                        return Intent::None;
                    };
                    let stream_id = match tracks.get(sel).and_then(|t| t.id) {
                        Some(id) => Some(id),
                        None => return Intent::None,
                    };
                    Intent::SelectStream {
                        part_id,
                        kind,
                        stream_id,
                    }
                }
                _ => Intent::None,
            };
        }

        // Preplay is a row of buttons with two rows under it, so it is not a
        // uniform grid: Up and Down step between those bands, Left and Right
        // walk within the button row. Treating it as one flat row made the
        // track rows reachable only by walking right past every button.
        if let Screen::Preplay { grid } = self.current() {
            let plays = self
                .preplay
                .as_ref()
                .and_then(|i| i.view_offset)
                .filter(|o| *o > 0)
                .map_or(1, |_| 2);
            let buttons = plays + 2; // plays, watched, watchlist
            let credits = self
                .preplay
                .as_ref()
                .map(|i| i.credits().len())
                .unwrap_or(0);
            // Bands: buttons, audio, subtitles, then one index per credit.
            let cast0 = buttons + 2;
            let i = grid.index;
            let moved = match action {
                Action::Down if i < buttons => Some(buttons),
                Action::Down if i == buttons => Some(buttons + 1),
                // Into the cast rail, if there is one.
                Action::Down if i == buttons + 1 && credits > 0 => Some(cast0),
                Action::Up if i >= cast0 => Some(buttons + 1),
                Action::Up if i == buttons + 1 => Some(buttons),
                Action::Up if i == buttons => Some(0),
                // Left and Right walk whichever band holds the focus.
                Action::Left if i >= cast0 => Some(i.saturating_sub(1).max(cast0)),
                Action::Right if i >= cast0 && i + 1 < cast0 + credits => Some(i + 1),
                Action::Left if i < buttons => Some(i.saturating_sub(1)),
                Action::Right if i + 1 < buttons => Some(i + 1),
                _ => None,
            };
            if let Some(next) = moved {
                if let Some(g) = self.grid_mut() {
                    g.index = next;
                }
                return Intent::None;
            }
            if matches!(
                action,
                Action::Up | Action::Down | Action::Left | Action::Right
            ) {
                return Intent::None;
            }
        }

        // While the sidebar holds the focus it owns every direction, so the
        // content underneath does not move at the same time.
        if let Some(sel) = self.sidebar {
            let search = self.search_slot();
            let profile = self.profile_slot();
            return match action {
                Action::Left => {
                    self.sidebar = Some(sel.saturating_sub(1));
                    self.profile_menu = (self.sidebar == Some(profile)).then_some(0);
                    Intent::None
                }
                Action::Right => {
                    self.sidebar = Some((sel + 1).min(profile));
                    self.profile_menu = (self.sidebar == Some(profile)).then_some(0);
                    Intent::None
                }
                Action::Up if sel == profile => {
                    self.profile_menu = Some(0);
                    Intent::None
                }
                Action::Down if sel == profile => {
                    match self.profile_menu {
                        Some(0) => self.profile_menu = Some(1),
                        _ => {
                            self.sidebar = None;
                            self.profile_menu = None;
                        }
                    }
                    Intent::None
                }
                Action::Down | Action::Back => {
                    self.sidebar = None;
                    self.profile_menu = None;
                    Intent::None
                }
                Action::Confirm => {
                    let nsec = self.sections.len();
                    let live = self.has_live_tv;
                    match sel {
                        0 => {
                            self.sidebar = None;
                            self.profile_menu = None;
                            while self.stack.len() > 1 {
                                self.stack.pop();
                            }
                            self.sync_grid();
                            Intent::None
                        }
                        i if i <= nsec => {
                            self.sidebar = None;
                            self.profile_menu = None;
                            match self.sections.get(i - 1) {
                                Some(s) => Intent::LoadSection(s.key.clone()),
                                None => Intent::None,
                            }
                        }
                        i if live && i == nsec + 1 => {
                            self.sidebar = None;
                            self.profile_menu = None;
                            Intent::OpenLiveTv
                        }
                        i if i == search => {
                            self.sidebar = None;
                            self.profile_menu = None;
                            Intent::OpenSearch
                        }
                        i if i == profile => {
                            let row = self.profile_menu.unwrap_or(0);
                            self.sidebar = None;
                            self.profile_menu = None;
                            if row == 0 {
                                Intent::OpenSettings
                            } else {
                                Intent::SignOut
                            }
                        }
                        _ => Intent::None,
                    }
                }
                _ => Intent::None,
            };
        }

        // Left at the start of a row opens the sidebar: the standard TV
        // gesture, and it needs no button of its own.
        // Left at the left edge of a row opens the sidebar: the standard TV
        // gesture, and it needs no button of its own. This applies on every
        // browsing screen — without it a library is a dead end, since B is the
        // only way out and the sidebar could never be reached from there.
        // On Live TV: Y records what is on, the shoulders flip between the
        // guide and the recordings.
        let mut live_leave = false;
        if let Screen::LiveTv {
            on_recordings,
            channels,
            recordings,
            grid,
            on_back,
            ..
        } = self.current_mut()
        {
            match action {
                Action::Info if !*on_recordings => return Intent::Record,
                Action::SeekBack | Action::SeekForward => {
                    *on_recordings = !*on_recordings;
                    let len = if *on_recordings {
                        recordings.len()
                    } else {
                        channels.len()
                    };
                    grid.resize(len, 1);
                    return if *on_recordings && recordings.is_empty() {
                        Intent::OpenRecordings
                    } else {
                        Intent::None
                    };
                }
                Action::Up if *on_back => return Intent::None,
                Action::Up if grid.index == 0 || grid.len == 0 => {
                    *on_back = true;
                    return Intent::None;
                }
                Action::Down if *on_back => {
                    *on_back = false;
                    return Intent::None;
                }
                Action::Confirm if *on_back => live_leave = true,
                _ => {}
            }
        }
        if live_leave {
            self.stack.pop();
            return if self.stack.is_empty() {
                Intent::Quit
            } else {
                Intent::None
            };
        }
        if matches!(self.current(), Screen::LiveTv { on_back: true, .. }) {
            return Intent::None;
        }

        // Up from the first row reaches the bar, the way a top nav is entered.
        if action == Action::Up && self.at_first_row() {
            self.sidebar = Some(self.sidebar_index_for_current());
            return Intent::None;
        }

        // Home is rails of differing lengths, not a uniform grid, so vertical
        // movement is row-to-row rather than by a fixed column count.
        if matches!(self.current(), Screen::Home { .. })
            && matches!(action, Action::Up | Action::Down)
        {
            self.home_vertical(action == Action::Down);
            return Intent::None;
        }

        // Focus navigation first: if the grid consumes it, we are done.
        let cols = self.cols;
        if let Some(grid) = self.grid_mut() {
            if grid.handle(action) {
                return Intent::None;
            }
        }
        let _ = cols;

        match action {
            Action::Back => {
                self.stack.pop();
                if self.stack.is_empty() {
                    // Pop at the root = quit.
                    Intent::Quit
                } else {
                    Intent::None
                }
            }
            Action::Confirm => self.confirm(),
            _ => Intent::None,
        }
    }

    fn confirm(&mut self) -> Intent {
        match self.current().clone() {
            Screen::Home { grid } => match self.home_item(grid.index) {
                // Playable items get the decision screen, not instant playback:
                // the user may want the synopsis or a subtitle track first.
                Some(it) if it.is_playable() => Intent::OpenPreplay(it.rating_key.clone()),
                // A show or season on a rail opens rather than plays.
                Some(it) => Intent::LoadChildren(it.rating_key.clone()),
                None => Intent::None,
            },
            Screen::Browse { .. } | Screen::Detail { .. } => {
                let Some(item) = self.focused_item().cloned() else {
                    return Intent::None;
                };
                if item.is_playable() {
                    Intent::OpenPreplay(item.rating_key.clone())
                } else {
                    Intent::LoadChildren(item.rating_key.clone())
                }
            }
            Screen::Preplay { grid } => {
                let Some(item) = self.preplay.clone() else {
                    return Intent::None;
                };
                let resumable = item.view_offset.filter(|o| *o > 0);
                // Play actions come first; the secondary icons follow them, so
                // their index depends on whether Resume is present.
                let plays = if resumable.is_some() { 2 } else { 1 };
                match (grid.index, resumable) {
                    // With progress, Resume leads and Play restarts from zero.
                    (0, Some(off)) => Intent::Play {
                        rating_key: item.rating_key,
                        offset_ms: off,
                    },
                    (1, Some(_)) | (0, None) => Intent::Play {
                        rating_key: item.rating_key,
                        offset_ms: 0,
                    },
                    (i, _) if i == plays => Intent::SetWatched {
                        rating_key: item.rating_key,
                        watched: item.view_count.unwrap_or(0) == 0,
                    },
                    (i, _) if i == plays + 1 => Intent::Watchlist(item.rating_key),
                    // The two track rows sit after the icons: selecting one
                    // opens its picker rather than acting straight away.
                    (i, _) if i == plays + 2 => {
                        self.picker = Some((plex::StreamKind::Audio, 0));
                        Intent::None
                    }
                    (i, _) if i == plays + 3 => {
                        self.picker = Some((plex::StreamKind::Subtitle, 0));
                        Intent::None
                    }
                    // Anything past the track rows is a credit.
                    (i, _) if i >= plays + 4 => match item.credits().get(i - (plays + 4)) {
                        Some(p) => Intent::OpenPerson {
                            id: p.id,
                            name: p.tag.clone(),
                            role: p.role.clone(),
                            thumb: p.thumb.clone(),
                        },
                        None => Intent::None,
                    },
                    _ => Intent::None,
                }
            }
            // A channel tunes straight away: there is nothing to decide about
            // a live stream, no resume point and no track choice to make first.
            Screen::LiveTv {
                grid,
                channels,
                recordings,
                on_recordings,
                ..
            } => match if on_recordings {
                recordings.get(grid.index)
            } else {
                channels.get(grid.index)
            } {
                Some(ch) => Intent::Play {
                    rating_key: ch.rating_key.clone(),
                    offset_ms: 0,
                },
                None => Intent::None,
            },
            Screen::Person { grid, items, .. } => match items.get(grid.index) {
                Some(it) if it.is_playable() => Intent::OpenPreplay(it.rating_key.clone()),
                Some(it) => Intent::LoadChildren(it.rating_key.clone()),
                None => Intent::None,
            },
            Screen::Search { grid, results, .. } => match results.get(grid.index) {
                Some(it) if it.is_playable() => Intent::OpenPreplay(it.rating_key.clone()),
                Some(it) => Intent::LoadChildren(it.rating_key.clone()),
                None => Intent::None,
            },
            // "A retry" is what the error screen promises: drop it and redo
            // whatever the screen underneath was showing.
            // The last row of the picker is the "remember me" toggle, so the
            // choice is made on the same screen rather than in a prompt after.
            Screen::Profiles {
                grid,
                users,
                remember,
            } => {
                if grid.index == users.len() {
                    if let Screen::Profiles { remember, .. } = self.current_mut() {
                        *remember = !*remember;
                    }
                    return Intent::None;
                }
                match users.get(grid.index) {
                    Some(u) if u.protected => {
                        self.push(Screen::ProfilePin {
                            user: Box::new(u.clone()),
                            entered: String::new(),
                            remember,
                            wrong: false,
                            key_focus: 0,
                        });
                        Intent::None
                    }
                    Some(u) => Intent::UseProfile {
                        uuid: u.uuid.clone(),
                        title: u.title.clone(),
                        pin: None,
                        remember,
                    },
                    None => Intent::None,
                }
            }
            Screen::ProfilePin {
                user,
                entered,
                remember,
                ..
            } => {
                if entered.len() < 4 {
                    return Intent::None;
                }
                Intent::UseProfile {
                    uuid: user.uuid.clone(),
                    title: user.title.clone(),
                    pin: Some(entered),
                    remember,
                }
            }
            Screen::City { query, hits, grid } => {
                let name = hits
                    .get(grid.index)
                    .cloned()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| query.trim().to_string());
                if name.is_empty() {
                    Intent::None
                } else {
                    Intent::SaveCity(name)
                }
            }
            Screen::Settings { grid } => match grid.index {
                0 => Intent::CycleQuality,
                1 => Intent::OpenCity,
                2 => Intent::OpenProfiles,
                3 => Intent::ForgetDefaultProfile,
                4 => Intent::AddToSteam,
                5 => Intent::SignOut,
                _ => Intent::None,
            },
            // "A retry" asks the screen underneath for its data again. The
            // error stays up until the reply arrives, so a failed retry does
            // not drop the user somewhere unexplained.
            Screen::Error { .. } => self.retry_intent(),
            Screen::Servers { .. } | Screen::Login { .. } | Screen::Playing => Intent::None,
        }
    }

    /// A key of the PIN pad: 0-8 are the digits 1-9, 9 is backspace, 10 is
    /// zero, 11 is OK. Shared by the D-pad and by a tap.
    pub fn press_key(&mut self, key: usize) -> Intent {
        let full = {
            let Screen::ProfilePin { entered, wrong, .. } = self.current_mut() else {
                return Intent::None;
            };
            match key {
                9 => {
                    entered.pop();
                    *wrong = false;
                    false
                }
                11 => entered.len() == 4,
                k => {
                    if entered.len() < 4 {
                        let digit = if k == 10 { '0' } else { (b'1' + k as u8) as char };
                        entered.push(digit);
                        *wrong = false;
                    }
                    entered.len() == 4
                }
            }
        };
        if full {
            self.confirm()
        } else {
            Intent::None
        }
    }

    /// What the screen under the error should ask for again.
    fn retry_intent(&mut self) -> Intent {
        let under = match self.stack.len().checked_sub(2).and_then(|i| self.stack.get(i)) {
            Some(s) => s.clone(),
            None => return Intent::None,
        };
        match under {
            Screen::LiveTv { .. } => Intent::OpenLiveTv,
            Screen::Browse { title, .. } => match
                self.sections.iter().find(|s| s.title == title)
            {
                Some(s) => Intent::LoadSection(s.key.clone()),
                None => Intent::None,
            },
            Screen::Detail { parent, .. } => Intent::LoadChildren(parent.rating_key.clone()),
            Screen::Preplay { .. } => match &self.preplay {
                Some(it) => Intent::OpenPreplay(it.rating_key.clone()),
                None => Intent::None,
            },
            _ => Intent::None,
        }
    }

    /// Identifies the current focus position: screen depth plus index. The app
    /// compares it between frames to tell when focus moved, which is the only
    /// moment it should drag the scroll view along.
    pub fn focus_key(&self) -> (usize, usize) {
        let i = match self.current() {
            Screen::Servers { grid }
            | Screen::Home { grid }
            | Screen::Browse { grid, .. }
            | Screen::Detail { grid, .. }
            | Screen::Search { grid, .. }
            | Screen::Person { grid, .. }
            | Screen::LiveTv { grid, .. }
            | Screen::Settings { grid }
            | Screen::Profiles { grid, .. }
            | Screen::Preplay { grid } => grid.index,
            _ => 0,
        };
        (self.stack.len(), i)
    }

    /// True when the focus sits on the leftmost item of its row, which is
    /// where Left has nowhere further to go inside the content.
    fn at_row_start(&self) -> bool {
        match self.current() {
            // Rails of differing lengths: the edge is each rail's first card.
            Screen::Home { .. } => {
                let i = self.focus_key().1;
                self.home_rows()
                    .iter()
                    .any(|&(start, len)| i == start && len > 0)
            }
            // A uniform grid: the edge is the first column.
            Screen::Browse { grid, .. } => grid.len > 0 && grid.index % grid.cols == 0,
            // A single column, so every row is its own start.
            Screen::Detail { .. } => true,
            _ => false,
        }
    }

    /// True when the focus sits in the top row, which is where Up leaves the
    /// content and reaches the navigation bar.
    fn at_first_row(&self) -> bool {
        match self.current() {
            Screen::Home { .. } => {
                let i = self.focus_key().1;
                self.home_rows().first().is_some_and(|&(start, len)| {
                    len > 0 && i >= start && i < start + len
                })
            }
            Screen::Browse { grid, .. } | Screen::Search { grid, .. } => {
                grid.len > 0 && grid.index < grid.cols
            }
            Screen::Person { grid, .. } => grid.len > 0 && grid.index < grid.cols,
            _ => false,
        }
    }

    /// Which bar entry the current screen belongs to, so the right pill is
    /// marked even when the bar does not hold the focus.
    pub fn current_entry(&self) -> Option<usize> {
        match self.current() {
            Screen::Home { .. } => Some(0),
            Screen::Browse { title, .. } => self
                .sections
                .iter()
                .position(|s| &s.title == title)
                .map(|i| i + 1),
            Screen::LiveTv { .. } if self.has_live_tv => Some(self.sections.len() + 1),
            _ => None,
        }
    }

    /// Which sidebar entry matches the screen being shown, so opening the menu
    /// highlights where you actually are rather than always landing on Home.
    fn sidebar_index_for_current(&self) -> usize {
        if let Screen::Browse { title, .. } = self.current() {
            if let Some(i) = self.sections.iter().position(|s| &s.title == title) {
                return i + 1;
            }
        }
        0
    }

    /// Sidebar entries: Home, then one per library the account can see.
    pub fn sidebar_entries(&self) -> Vec<String> {
        let mut v = vec!["Home".to_string()];
        v.extend(self.sections.iter().map(|s| s.title.clone()));
        // Only when a tuner exists: an entry that always leads to an empty
        // screen is worse than no entry.
        // Recordings is a tab of Live TV, not a destination of its own.
        if self.has_live_tv {
            v.push("Live TV".to_string());
        }
        v
    }

    fn search_slot(&self) -> usize {
        self.sidebar_entries().len()
    }

    fn profile_slot(&self) -> usize {
        self.search_slot() + 1
    }

    /// Click on the bar. The profile avatar opens its menu; the menu rows
    /// fire Settings or Sign out. Everything else is Confirm on that slot.
    pub fn bar_click(&mut self, i: usize) -> Intent {
        let search = self.search_slot();
        let profile = self.profile_slot();
        if i == profile {
            self.sidebar = Some(profile);
            self.profile_menu = Some(0);
            return Intent::None;
        }
        if i == profile + 1 {
            self.sidebar = None;
            self.profile_menu = None;
            return Intent::OpenSettings;
        }
        if i == profile + 2 {
            self.sidebar = None;
            self.profile_menu = None;
            return Intent::SignOut;
        }
        self.sidebar = Some(i);
        self.profile_menu = None;
        self.handle(Action::Confirm)
    }

    /// Who is signed in, for the settings row.
    pub fn profile_label(&self) -> String {
        self.profile
            .clone()
            .unwrap_or_else(|| "Account owner".to_string())
    }

    /// How the current quality reads on screen.
    pub fn quality_label(&self) -> String {
        match self.quality_kbps {
            0 => "Direct Play".to_string(),
            n => format!("Transcode · {} Mbps", n / 1000),
        }
    }

    /// Row boundaries on Home: the start index and length of each rail,
    /// including continue-watching. Rails have different lengths, so Up and
    /// Down cannot move by a fixed column count the way a grid does.
    pub fn home_rows(&self) -> Vec<(usize, usize)> {
        let mut rows = Vec::new();
        let mut at = 0;
        if !self.home.is_empty() {
            rows.push((0, self.home.len()));
            at = self.home.len();
        }
        for (_, items) in &self.rails {
            rows.push((at, items.len()));
            at += items.len();
        }
        rows
    }

    /// Moves focus between rails, keeping roughly the same position along the
    /// row so the eye does not jump to the start on every vertical move.
    fn home_vertical(&mut self, down: bool) {
        let rows = self.home_rows();
        if rows.is_empty() {
            return;
        }
        let Some(grid) = self.grid_mut() else { return };
        let i = grid.index;
        let cur = rows
            .iter()
            .position(|&(start, len)| i >= start && i < start + len)
            .unwrap_or(0);
        let next = if down {
            if cur + 1 >= rows.len() {
                return;
            }
            cur + 1
        } else {
            if cur == 0 {
                return;
            }
            cur - 1
        };
        let within = i - rows[cur].0;
        let (start, len) = rows[next];
        grid.index = start + within.min(len.saturating_sub(1));
    }

    /// Total focusable items on Home: continue-watching, then each rail's
    /// items in order. Library tiles are gone; a rail's heading is the label.
    pub fn home_len(&self) -> usize {
        self.home.len() + self.rails.iter().map(|(_, v)| v.len()).sum::<usize>()
    }

    /// Resolves a flat Home index to the item it points at.
    pub fn home_item(&self, index: usize) -> Option<&Item> {
        if index < self.home.len() {
            return self.home.get(index);
        }
        let mut i = index - self.home.len();
        for (_, items) in &self.rails {
            if i < items.len() {
                return items.get(i);
            }
            i -= items.len();
        }
        None
    }

    /// Item under the focus on the current screen.
    pub fn focused_item(&self) -> Option<&Item> {
        match self.current() {
            Screen::Browse { grid, .. } => self.items.get(grid.index),
            Screen::Detail { grid, children, .. } => children.get(grid.index),
            Screen::Search { grid, results, .. } => results.get(grid.index),
            Screen::Person { grid, items, .. } => items.get(grid.index),
            Screen::LiveTv {
                grid,
                channels,
                recordings,
                on_recordings,
                ..
            } => {
                if *on_recordings {
                    recordings.get(grid.index)
                } else {
                    channels.get(grid.index)
                }
            }
            Screen::Home { grid } => self.home_item(grid.index),
            _ => None,
        }
    }

    /// A tap or click on item `index` of the current screen. It is just "move
    /// the focus there, then confirm", so touch and gamepad share one code path
    /// and cannot drift apart.
    pub fn activate(&mut self, index: usize) -> Intent {
        // The PIN pad has no grid: a tap is the same as pressing that key.
        if let Screen::ProfilePin { key_focus, .. } = self.current_mut() {
            *key_focus = index;
            return self.press_key(index);
        }
        match self.grid_mut() {
            Some(g) if index < g.len => g.index = index,
            // Stale index from a frame drawn before the data changed: ignore it
            // rather than acting on the wrong item.
            _ => return Intent::None,
        }
        self.confirm()
    }

    fn grid_mut(&mut self) -> Option<&mut Grid> {
        match self.current_mut() {
            Screen::Servers { grid }
            | Screen::Home { grid }
            | Screen::Browse { grid, .. }
            | Screen::Detail { grid, .. }
            | Screen::Search { grid, .. }
            | Screen::Person { grid, .. }
            | Screen::LiveTv { grid, .. }
            | Screen::Settings { grid }
            | Screen::City { grid, .. }
            | Screen::Profiles { grid, .. }
            | Screen::Preplay { grid } => Some(grid),
            Screen::Login { .. }
            | Screen::Playing
            | Screen::ProfilePin { .. }
            | Screen::Error { .. } => None,
        }
    }

    /// Call when new data arrives, so the focus does not end up out of range.
    pub fn sync_grid(&mut self) {
        let (len, cols) = match self.current() {
            // One flat sequence: Left/Right walk it, Up/Down jump rails.
            Screen::Home { .. } => (self.home_len(), self.home_len().max(1)),
            Screen::Browse { .. } => (self.items.len(), self.cols),
            Screen::Detail { children, .. } => (children.len(), 1),
            Screen::Search { results, .. } => (results.len(), self.cols),
            Screen::Person { items, .. } => (items.len(), self.cols),
            // One channel per row: a lineup is a list, not a grid of artwork.
            Screen::LiveTv {
                channels,
                recordings,
                on_recordings,
                ..
            } => (
                if *on_recordings {
                    recordings.len()
                } else {
                    channels.len()
                },
                1,
            ),
            // Quality, Profiles, Forget default, Sign out.
            Screen::Settings { .. } => (6, 1),
            Screen::City { hits, .. } => (hits.len().max(1), 1),
            // The faces are a row, so Left/Right walk them; the remember
            // switch underneath is reached with Down.
            Screen::Profiles { users, .. } => (users.len() + 1, users.len().max(1)),
            Screen::Servers { .. } => (0, 1),
            _ => return,
        };
        if let Some(g) = self.grid_mut() {
            g.resize(len, cols);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(key: &str, kind: &str, offset: Option<i64>) -> Item {
        Item {
            rating_key: key.into(),
            key: format!("/library/metadata/{key}"),
            kind: kind.into(),
            title: format!("item {key}"),
            view_offset: offset,
            duration: Some(1000),
            ..Default::default()
        }
    }

    fn nav_on_home() -> Nav {
        let mut n = Nav::new(3);
        n.home = vec![item("1", "episode", Some(5000))];
        n.sections = vec![Section {
            key: "2".into(),
            title: "Movies".into(),
            kind: "movie".into(),
        }];
        // One rail with two films, after the continue-watching item.
        n.rails = vec![(
            "Movies".into(),
            vec![item("20", "movie", None), item("21", "movie", None)],
        )];
        n.replace_root(Screen::Home {
            grid: Grid::new(n.home_len(), 3),
        });
        n
    }

    #[test]
    fn home_confirm_on_continue_watching_opens_preplay() {
        let mut n = nav_on_home();
        assert_eq!(n.handle(Action::Confirm), Intent::OpenPreplay("1".into()));
    }

    #[test]
    fn home_focus_continues_from_continue_watching_into_the_rails() {
        let mut n = nav_on_home();
        // Index 0 is continue-watching; 1 and 2 are the rail's films.
        n.handle(Action::Right);
        assert_eq!(n.handle(Action::Confirm), Intent::OpenPreplay("20".into()));
    }

    #[test]
    fn a_show_on_a_rail_opens_instead_of_playing() {
        let mut n = nav_on_home();
        n.rails = vec![("Series".into(), vec![item("30", "show", None)])];
        n.home.clear();
        n.sync_grid();
        assert_eq!(n.handle(Action::Confirm), Intent::LoadChildren("30".into()));
    }

    /// The bug: Left only opened the sidebar on Home, so a library was a dead
    /// end — there was no way back to Home from inside one.
    #[test]
    fn the_sidebar_opens_from_inside_a_library() {
        let mut n = nav_on_home();
        n.items = vec![item("20", "movie", None), item("21", "movie", None)];
        n.push(Screen::Browse {
            title: "Movies".into(),
            grid: Grid::new(2, 6),
        });

        assert_eq!(n.handle(Action::Up), Intent::None);
        assert_eq!(
            n.sidebar,
            Some(1),
            "it should open on the library you are in, not on Home"
        );
    }

    #[test]
    fn choosing_home_from_a_library_returns_to_it() {
        let mut n = nav_on_home();
        n.push(Screen::Browse {
            title: "Movies".into(),
            grid: Grid::new(1, 6),
        });
        n.sidebar = Some(0);
        n.handle(Action::Confirm);
        assert!(
            matches!(n.current(), Screen::Home { .. }),
            "Home must actually go home"
        );
        assert!(n.sidebar.is_none());
    }

    #[test]
    fn left_mid_grid_moves_the_focus_not_the_menu() {
        let mut n = nav_on_home();
        n.items = vec![item("20", "movie", None), item("21", "movie", None)];
        n.push(Screen::Browse {
            title: "Movies".into(),
            grid: Grid::new(2, 6),
        });
        n.handle(Action::Right); // column 1
        n.handle(Action::Left);
        assert!(n.sidebar.is_none(), "mid-row Left belongs to the grid");
    }

    fn with_tracks() -> Item {
        use plex::{Media, Part, Stream};
        let stream = |id: i64, kind: i32, title: &str, selected: bool| Stream {
            id: Some(id),
            stream_type: Some(kind),
            display_title: Some(title.into()),
            selected,
            ..Default::default()
        };
        Item {
            rating_key: "42".into(),
            kind: "movie".into(),
            media: vec![Media {
                parts: vec![Part {
                    id: Some(900),
                    streams: vec![
                        stream(1, 2, "English", true),
                        stream(2, 2, "Português", false),
                        stream(3, 3, "Português (SRT)", false),
                    ],
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    /// The bug: the grid was sized to the play buttons only, so the watched,
    /// watchlist and track actions could not be focused at all.
    #[test]
    fn every_preplay_action_is_reachable() {
        let mut n = Nav::new(3);
        n.preplay = Some(item("42", "movie", None));
        // One play button, two icons, two track rows.
        n.push(Screen::Preplay {
            grid: Grid::new(5, 5),
        });

        // Right walks the button row: Play, watched, watchlist.
        n.handle(Action::Right);
        assert_eq!(
            n.handle(Action::Confirm),
            Intent::SetWatched {
                rating_key: "42".into(),
                watched: true
            }
        );
        n.handle(Action::Right);
        assert_eq!(n.handle(Action::Confirm), Intent::Watchlist("42".into()));
    }

    /// The track rows sit below the buttons, so Down must reach them: walking
    /// right past every button to get there is not what the layout shows.
    #[test]
    fn down_past_the_track_rows_reaches_the_cast() {
        let mut n = Nav::new(3);
        let mut it = item("42", "movie", None);
        it.cast = vec![plex::Tag {
            tag: "Andrew Koji".into(),
            id: Some(555),
            role: Some("Ryu".into()),
            ..Default::default()
        }];
        n.preplay = Some(it);
        // 1 play + 2 icons + 2 track rows + 1 credit.
        n.push(Screen::Preplay {
            grid: Grid::new(6, 6),
        });

        n.handle(Action::Down); // audio
        n.handle(Action::Down); // subtitles
        n.handle(Action::Down); // cast
        assert_eq!(
            n.handle(Action::Confirm),
            Intent::OpenPerson {
                id: Some(555),
                name: "Andrew Koji".into(),
                role: Some("Ryu".into()),
                thumb: None
            }
        );
    }

    #[test]
    fn with_no_cast_down_stops_at_the_track_rows() {
        let mut n = Nav::new(3);
        n.preplay = Some(item("42", "movie", None));
        n.push(Screen::Preplay {
            grid: Grid::new(5, 5),
        });
        n.handle(Action::Down);
        n.handle(Action::Down);
        n.handle(Action::Down);
        // Still on subtitles: there is no cast band to fall into.
        n.handle(Action::Confirm);
        assert_eq!(n.picker.map(|(k, _)| k), Some(plex::StreamKind::Subtitle));
    }

    #[test]
    fn down_reaches_the_track_rows() {
        let mut n = Nav::new(3);
        n.preplay = Some(with_tracks());
        n.push(Screen::Preplay {
            grid: Grid::new(5, 5),
        });

        n.handle(Action::Down);
        n.handle(Action::Confirm);
        assert_eq!(
            n.picker.map(|(k, _)| k),
            Some(plex::StreamKind::Audio),
            "the first row under the buttons is Audio"
        );
        n.picker = None;

        n.handle(Action::Down);
        n.handle(Action::Confirm);
        assert_eq!(
            n.picker.map(|(k, _)| k),
            Some(plex::StreamKind::Subtitle),
            "and the next is Subtitles"
        );
    }

    #[test]
    fn up_from_the_track_rows_returns_to_the_buttons() {
        let mut n = Nav::new(3);
        n.preplay = Some(with_tracks());
        n.push(Screen::Preplay {
            grid: Grid::new(5, 5),
        });
        n.handle(Action::Down);
        n.handle(Action::Down);
        n.handle(Action::Up);
        n.handle(Action::Up);
        // Back on Play.
        assert_eq!(
            n.handle(Action::Confirm),
            Intent::Play {
                rating_key: "42".into(),
                offset_ms: 0
            }
        );
    }

    #[test]
    fn choosing_an_audio_track_sends_its_id() {
        let mut n = Nav::new(3);
        n.preplay = Some(with_tracks());
        n.push(Screen::Preplay {
            grid: Grid::new(5, 5),
        });
        n.picker = Some((plex::StreamKind::Audio, 0));
        // Audio has no "Off" row, so entry 1 is the second track.
        n.handle(Action::Down);
        assert_eq!(
            n.handle(Action::Confirm),
            Intent::SelectStream {
                part_id: 900,
                kind: plex::StreamKind::Audio,
                stream_id: Some(2)
            }
        );
        assert!(n.picker.is_none(), "choosing closes the picker");
    }

    #[test]
    fn subtitles_offer_off_as_the_first_entry() {
        let mut n = Nav::new(3);
        n.preplay = Some(with_tracks());
        n.push(Screen::Preplay {
            grid: Grid::new(5, 5),
        });
        n.picker = Some((plex::StreamKind::Subtitle, 0));
        // Entry 0 is Off, so nothing is selected.
        assert_eq!(
            n.handle(Action::Confirm),
            Intent::SelectStream {
                part_id: 900,
                kind: plex::StreamKind::Subtitle,
                stream_id: None
            }
        );

        // Entry 1 is the real track: the off-by-one the "Off" row introduces.
        n.picker = Some((plex::StreamKind::Subtitle, 1));
        assert_eq!(
            n.handle(Action::Confirm),
            Intent::SelectStream {
                part_id: 900,
                kind: plex::StreamKind::Subtitle,
                stream_id: Some(3)
            }
        );

        n.picker = Some((plex::StreamKind::Subtitle, 2));
        assert_eq!(
            n.handle(Action::Confirm),
            Intent::SearchSubtitles {
                rating_key: "42".into()
            }
        );
        assert!(n.picker.is_some(), "search keeps the picker open");
    }

    #[test]
    fn the_picker_stops_at_its_ends() {
        let mut n = Nav::new(3);
        n.preplay = Some(with_tracks());
        n.push(Screen::Preplay {
            grid: Grid::new(5, 5),
        });
        // Off, one track, Find more.
        n.picker = Some((plex::StreamKind::Subtitle, 0));
        n.handle(Action::Down);
        n.handle(Action::Down);
        n.handle(Action::Down);
        assert_eq!(n.picker, Some((plex::StreamKind::Subtitle, 2)));
        n.handle(Action::Up);
        n.handle(Action::Up);
        assert_eq!(n.picker, Some((plex::StreamKind::Subtitle, 0)));
    }

    #[test]
    fn b_cancels_the_picker_without_changing_anything() {
        let mut n = Nav::new(3);
        n.preplay = Some(with_tracks());
        n.push(Screen::Preplay {
            grid: Grid::new(5, 5),
        });
        n.picker = Some((plex::StreamKind::Audio, 1));
        assert_eq!(n.handle(Action::Back), Intent::None);
        assert!(n.picker.is_none());
        assert!(
            matches!(n.current(), Screen::Preplay { .. }),
            "B must close the picker, not leave the screen"
        );
    }

    #[test]
    fn a_file_with_no_subtitles_selects_nothing() {
        let mut n = Nav::new(3);
        let mut bare = with_tracks();
        bare.media[0].parts[0]
            .streams
            .retain(|s| s.stream_type != Some(3));
        n.preplay = Some(bare);
        n.push(Screen::Preplay {
            grid: Grid::new(5, 5),
        });
        // Only the Off row exists; confirming it must not panic or index past
        // the empty track list.
        n.picker = Some((plex::StreamKind::Subtitle, 0));
        assert_eq!(
            n.handle(Action::Confirm),
            Intent::SelectStream {
                part_id: 900,
                kind: plex::StreamKind::Subtitle,
                stream_id: None
            }
        );
    }

    fn on_search() -> Nav {
        let mut n = Nav::new(4);
        n.push(Screen::Search {
            grid: Grid::new(0, 4),
            query: String::new(),
            results: Vec::new(),
            searching: false,
        });
        n
    }

    #[test]
    fn typing_builds_the_query_and_asks_for_a_search() {
        let mut n = on_search();
        assert_eq!(n.handle(Action::Text('m')), Intent::Search("m".into()));
        assert_eq!(n.handle(Action::Text('a')), Intent::Search("ma".into()));
        match n.current() {
            Screen::Search { query, .. } => assert_eq!(query, "ma"),
            other => panic!("expected Search, got {other:?}"),
        }
    }

    #[test]
    fn backspace_shortens_the_query_and_stops_at_empty() {
        let mut n = on_search();
        n.handle(Action::Text('a'));
        n.handle(Action::Text('b'));
        assert_eq!(n.handle(Action::Backspace), Intent::Search("a".into()));
        // Emptying the field asks for nothing rather than searching for "".
        assert_eq!(n.handle(Action::Backspace), Intent::None);
        assert_eq!(
            n.handle(Action::Backspace),
            Intent::None,
            "and does not panic"
        );
    }

    #[test]
    fn a_search_result_opens_like_any_other_item() {
        let mut n = Nav::new(4);
        n.push(Screen::Search {
            grid: Grid::new(2, 4),
            query: "x".into(),
            results: vec![item("7", "movie", None), item("8", "show", None)],
            searching: false,
        });
        assert_eq!(n.handle(Action::Confirm), Intent::OpenPreplay("7".into()));
        n.handle(Action::Right);
        // A show still opens its seasons rather than playing.
        assert_eq!(n.handle(Action::Confirm), Intent::LoadChildren("8".into()));
    }

    #[test]
    fn up_from_the_first_row_opens_the_nav_bar() {
        let mut n = nav_on_home();
        assert!(n.sidebar.is_none());
        // Focus starts on the first rail, which is the top row.
        assert_eq!(n.handle(Action::Up), Intent::None);
        assert_eq!(n.sidebar, Some(0), "Up from the top row reaches the bar");

        // Down returns to the content without choosing anything.
        n.handle(Action::Down);
        assert!(n.sidebar.is_none());
    }

    #[test]
    fn left_mid_row_moves_the_focus_instead() {
        let mut n = nav_on_home();
        // Index 1 is the *start* of the Movies rail, so step to index 2, which
        // is genuinely mid-row.
        n.handle(Action::Right);
        n.handle(Action::Right);
        assert_eq!(n.focused_item().unwrap().rating_key, "21");

        n.handle(Action::Left);
        assert!(
            n.sidebar.is_none(),
            "Left mid-row must move the focus, not open the menu"
        );
        assert_eq!(
            n.focused_item().unwrap().rating_key,
            "20",
            "the focus should have stepped back one card"
        );
    }

    fn channel(key: &str, num: &str) -> Item {
        Item {
            rating_key: key.into(),
            title: "Whatever is on".into(),
            media: vec![plex::Media {
                channel_identifier: Some(num.into()),
                channel_call_sign: Some("BBC1".into()),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn live_tv_is_only_offered_when_a_tuner_exists() {
        let mut n = nav_on_home();
        assert_eq!(
            n.sidebar_entries(),
            vec!["Home", "Movies"]
        );
        n.has_live_tv = true;
        assert_eq!(
            n.sidebar_entries(),
            vec!["Home", "Movies", "Live TV"]
        );
    }

    #[test]
    fn choosing_live_tv_opens_the_lineup() {
        let mut n = nav_on_home();
        n.has_live_tv = true;
        // Entry 2: Home, Movies, Live TV.
        n.sidebar = Some(2);
        assert_eq!(n.handle(Action::Confirm), Intent::OpenLiveTv);
    }

    #[test]
    fn a_channel_tunes_straight_away_without_a_preplay_screen() {
        let mut n = Nav::new(3);
        n.push(Screen::LiveTv {
            grid: Grid::list(2),
            channels: vec![channel("c1", "101"), channel("c2", "102")],
            up_next: vec![],
            recordings: vec![],
            on_recordings: false,
            on_back: false,
        });
        // Not OpenPreplay: there is no resume point or track choice to make.
        assert_eq!(
            n.handle(Action::Confirm),
            Intent::Play {
                rating_key: "c1".into(),
                offset_ms: 0
            }
        );
        n.handle(Action::Down);
        assert_eq!(
            n.handle(Action::Confirm),
            Intent::Play {
                rating_key: "c2".into(),
                offset_ms: 0
            }
        );
    }

    #[test]
    fn up_from_the_first_channel_focuses_back_and_a_leaves() {
        let mut n = Nav::new(3);
        n.push(Screen::Home { grid: Grid::list(1) });
        n.push(Screen::LiveTv {
            grid: Grid::list(2),
            channels: vec![channel("c1", "101"), channel("c2", "102")],
            up_next: vec![],
            recordings: vec![],
            on_recordings: false,
            on_back: false,
        });
        assert_eq!(n.handle(Action::Up), Intent::None);
        assert!(matches!(
            n.current(),
            Screen::LiveTv { on_back: true, .. }
        ));
        assert_eq!(n.handle(Action::Confirm), Intent::None);
        assert!(matches!(n.current(), Screen::Home { .. }));
    }

    #[test]
    fn sidebar_entries_are_home_then_the_libraries() {
        let n = nav_on_home();
        assert_eq!(
            n.sidebar_entries(),
            vec!["Home", "Movies"]
        );
    }

    #[test]
    fn choosing_a_library_loads_it_and_closes_the_sidebar() {
        let mut n = nav_on_home();
        n.sidebar = Some(1); // the first library
        assert_eq!(n.handle(Action::Confirm), Intent::LoadSection("2".into()));
        assert!(n.sidebar.is_none(), "choosing closes the menu");
    }

    #[test]
    fn the_nav_bar_owns_every_direction_while_open() {
        let mut n = nav_on_home();
        n.sidebar = Some(0);
        let before = n.focus_key();
        n.handle(Action::Right);
        assert_eq!(n.sidebar, Some(1));
        assert_eq!(n.focus_key(), before, "content must not move underneath");
        // Nor past the ends.
        n.handle(Action::Right);
        n.handle(Action::Right);
        // Home, Movies, Search, Profile.
        assert_eq!(n.sidebar, Some(3), "stops at the profile");
        assert_eq!(n.profile_menu, Some(0));
        for _ in 0..4 {
            n.handle(Action::Left);
        }
        assert_eq!(n.sidebar, Some(0), "stops at the first entry");
    }

    #[test]
    fn back_closes_the_sidebar_rather_than_leaving_home() {
        let mut n = nav_on_home();
        n.sidebar = Some(0);
        let depth = n.stack.len();
        assert_eq!(n.handle(Action::Back), Intent::None);
        assert!(n.sidebar.is_none());
        assert_eq!(n.stack.len(), depth, "B must not also pop the screen");
    }

    #[test]
    fn up_and_down_move_between_rails_keeping_position() {
        let mut n = Nav::new(3);
        n.home = vec![item("1", "episode", Some(1))];
        n.rails = vec![
            (
                "A".into(),
                vec![
                    item("10", "movie", None),
                    item("11", "movie", None),
                    item("12", "movie", None),
                ],
            ),
            ("B".into(), vec![item("20", "movie", None)]),
        ];
        n.replace_root(Screen::Home {
            grid: Grid::new(n.home_len(), n.home_len()),
        });

        // Into rail A, third position.
        n.handle(Action::Down);
        n.handle(Action::Right);
        n.handle(Action::Right);
        assert_eq!(n.focused_item().unwrap().rating_key, "12");

        // Rail B has only one item, so the position clamps instead of escaping.
        n.handle(Action::Down);
        assert_eq!(n.focused_item().unwrap().rating_key, "20");

        // Back up keeps the clamped position rather than jumping to the start.
        n.handle(Action::Up);
        assert_eq!(n.focused_item().unwrap().rating_key, "10");
    }

    #[test]
    fn vertical_stops_at_the_first_and_last_rail() {
        let mut n = nav_on_home();
        n.handle(Action::Up);
        assert_eq!(
            n.focused_item().unwrap().rating_key,
            "1",
            "no wrap past the top"
        );
        n.handle(Action::Down);
        n.handle(Action::Down);
        n.handle(Action::Down);
        assert!(n.focused_item().is_some(), "no escape past the last rail");
    }

    #[test]
    fn home_index_maps_across_rail_boundaries() {
        let n = nav_on_home();
        assert_eq!(n.home_item(0).unwrap().rating_key, "1");
        assert_eq!(n.home_item(1).unwrap().rating_key, "20");
        assert_eq!(n.home_item(2).unwrap().rating_key, "21");
        assert!(
            n.home_item(3).is_none(),
            "past the end is None, not a panic"
        );
    }

    #[test]
    fn a_playable_item_opens_the_decision_screen_first() {
        let mut n = Nav::new(3);
        n.items = vec![item("42", "movie", None)];
        n.replace_root(Screen::Browse {
            title: "Movies".into(),
            grid: Grid::new(1, 3),
        });
        // Not Play: the user gets a chance to read it and pick subtitles.
        assert_eq!(n.handle(Action::Confirm), Intent::OpenPreplay("42".into()));
    }

    #[test]
    fn preplay_resume_leads_when_there_is_progress() {
        let mut n = Nav::new(3);
        n.preplay = Some(item("42", "movie", Some(90_000)));
        n.push(Screen::Preplay {
            grid: Grid::new(2, 2),
        });
        // First action resumes...
        assert_eq!(
            n.handle(Action::Confirm),
            Intent::Play {
                rating_key: "42".into(),
                offset_ms: 90_000
            }
        );
        // ...the second restarts from zero.
        n.handle(Action::Right);
        assert_eq!(
            n.handle(Action::Confirm),
            Intent::Play {
                rating_key: "42".into(),
                offset_ms: 0
            }
        );
    }

    #[test]
    fn preplay_secondary_actions_follow_the_play_buttons() {
        let mut n = Nav::new(3);
        n.preplay = Some(item("42", "movie", Some(90_000)));
        // Resume, Play from start, Mark watched, Watchlist.
        n.push(Screen::Preplay {
            grid: Grid::new(4, 4),
        });
        n.handle(Action::Right);
        n.handle(Action::Right);
        assert_eq!(
            n.handle(Action::Confirm),
            Intent::SetWatched {
                rating_key: "42".into(),
                watched: true
            }
        );
        n.handle(Action::Right);
        assert_eq!(n.handle(Action::Confirm), Intent::Watchlist("42".into()));
    }

    #[test]
    fn marking_an_already_watched_item_clears_it() {
        let mut n = Nav::new(3);
        let mut it = item("42", "movie", None);
        it.view_count = Some(1);
        n.preplay = Some(it);
        // No resume, so the watched toggle sits at index 1.
        n.push(Screen::Preplay {
            grid: Grid::new(3, 3),
        });
        n.handle(Action::Right);
        assert_eq!(
            n.handle(Action::Confirm),
            Intent::SetWatched {
                rating_key: "42".into(),
                watched: false
            },
            "a watched item toggles back to unwatched"
        );
    }

    #[test]
    fn preplay_without_progress_has_one_action() {
        let mut n = Nav::new(3);
        n.preplay = Some(item("42", "movie", None));
        n.push(Screen::Preplay {
            grid: Grid::new(1, 1),
        });
        assert_eq!(
            n.handle(Action::Confirm),
            Intent::Play {
                rating_key: "42".into(),
                offset_ms: 0
            }
        );
    }

    #[test]
    fn show_opens_children_but_episode_opens_preplay() {
        let mut n = Nav::new(3);
        n.items = vec![item("10", "show", None)];
        n.replace_root(Screen::Browse {
            title: "Shows".into(),
            grid: Grid::new(1, 3),
        });
        assert_eq!(n.handle(Action::Confirm), Intent::LoadChildren("10".into()));

        n.push(Screen::Detail {
            grid: Grid::list(1),
            parent: Box::new(item("10", "show", None)),
            children: vec![item("11", "episode", None)],
        });
        assert_eq!(n.handle(Action::Confirm), Intent::OpenPreplay("11".into()));
    }

    /// The bug: `children` and `detail` were single shared fields, so opening
    /// a season overwrote the show's list. Going back then showed the season's
    /// episodes under the show's heading, and B appeared to skip a level.
    #[test]
    fn going_back_from_a_season_restores_the_show() {
        let mut n = nav_on_home();
        let show = item("10", "show", None);
        let seasons = vec![item("11", "season", None), item("12", "season", None)];
        n.push(Screen::Detail {
            grid: Grid::list(2),
            parent: Box::new(show.clone()),
            children: seasons.clone(),
        });

        // Into a season: a second Detail with its own data.
        n.push(Screen::Detail {
            grid: Grid::list(1),
            parent: Box::new(seasons[0].clone()),
            children: vec![item("101", "episode", None)],
        });
        assert_eq!(n.focused_item().unwrap().rating_key, "101");

        // Back must land on the show's season list, not the episode list.
        n.handle(Action::Back);
        match n.current() {
            Screen::Detail {
                parent, children, ..
            } => {
                assert_eq!(parent.rating_key, "10", "the show should be back");
                assert_eq!(children.len(), 2, "its seasons, not the episodes");
            }
            other => panic!("expected the show's Detail, got {other:?}"),
        }

        // And one more Back reaches Home, without skipping anything.
        n.handle(Action::Back);
        assert!(matches!(n.current(), Screen::Home { .. }));
    }

    #[test]
    fn back_pops_and_quits_at_root() {
        let mut n = nav_on_home();
        n.push(Screen::Detail {
            grid: Grid::list(0),
            parent: Box::new(item("10", "show", None)),
            children: Vec::new(),
        });
        assert_eq!(n.handle(Action::Back), Intent::None);
        assert!(matches!(n.current(), Screen::Home { .. }));
        assert_eq!(n.handle(Action::Back), Intent::Quit);
    }

    #[test]
    fn navigation_does_not_leak_as_intent() {
        let mut n = nav_on_home();
        assert_eq!(n.handle(Action::Down), Intent::None);
        assert_eq!(n.handle(Action::Right), Intent::None);
    }

    #[test]
    fn sync_grid_clamps_focus_when_data_shrinks() {
        let mut n = nav_on_home();
        n.handle(Action::Right);
        n.rails.clear();
        n.sync_grid();
        // Only the continue-watching item remains.
        assert_eq!(n.handle(Action::Confirm), Intent::OpenPreplay("1".into()));
    }

    #[test]
    fn tap_moves_focus_then_confirms() {
        let mut n = nav_on_home();
        // Index 1 is the first rail item, not the focused continue-watching one.
        let expected = Intent::OpenPreplay("20".into());
        assert_eq!(n.activate(1), expected);
        // And the focus actually moved, so a following gamepad press agrees.
        assert_eq!(n.handle(Action::Confirm), expected);
    }

    #[test]
    fn tap_out_of_range_is_ignored() {
        let mut n = nav_on_home();
        assert_eq!(n.activate(99), Intent::None);
        // Focus untouched: still the first item.
        assert_eq!(n.handle(Action::Confirm), Intent::OpenPreplay("1".into()));
    }

    #[test]
    fn error_screen_is_dismissable() {
        let mut n = nav_on_home();
        n.fail("server unreachable");
        assert!(matches!(n.current(), Screen::Error { .. }));
        assert_eq!(n.handle(Action::Confirm), Intent::None);
        n.handle(Action::Back);
        assert!(matches!(n.current(), Screen::Home { .. }));
    }

    #[test]
    fn settings_rows_map_to_their_actions() {
        let mut n = Nav::new(3);
        n.push(Screen::Settings {
            grid: Grid::list(6),
        });
        assert_eq!(n.handle(Action::Confirm), Intent::CycleQuality);
        n.handle(Action::Down);
        assert_eq!(n.handle(Action::Confirm), Intent::OpenCity);
        n.handle(Action::Down);
        assert_eq!(n.handle(Action::Confirm), Intent::OpenProfiles);
        n.handle(Action::Down);
        assert_eq!(n.handle(Action::Confirm), Intent::ForgetDefaultProfile);
        n.handle(Action::Down);
        assert_eq!(n.handle(Action::Confirm), Intent::AddToSteam);
        n.handle(Action::Down);
        assert_eq!(n.handle(Action::Confirm), Intent::SignOut);
    }

    #[test]
    fn the_pin_pad_types_corrects_and_submits() {
        let mut n = Nav::new(3);
        n.push(Screen::ProfilePin {
            user: Box::new(plex::HomeUser {
                uuid: "u".into(),
                title: "Filipe".into(),
                protected: true,
                ..Default::default()
            }),
            entered: String::new(),
            remember: true,
            wrong: false,
            key_focus: 0,
        });
        // Key 0 is "1"; key 10 is "0"; key 9 is backspace.
        assert_eq!(n.press_key(0), Intent::None);
        assert_eq!(n.press_key(10), Intent::None);
        assert_eq!(n.press_key(9), Intent::None, "backspace never submits");
        assert_eq!(n.press_key(1), Intent::None);
        assert_eq!(n.press_key(2), Intent::None);
        // The fourth digit submits on its own, with no OK press.
        assert_eq!(
            n.press_key(3),
            Intent::UseProfile {
                uuid: "u".into(),
                title: "Filipe".into(),
                pin: Some("1234".into()),
                remember: true,
            },
            "the 0 was backspaced away, so this is 1,2,3,4"
        );
    }

    #[test]
    fn the_shoulders_switch_between_the_guide_and_the_recordings() {
        let mut n = Nav::new(3);
        n.push(Screen::LiveTv {
            grid: Grid::list(2),
            channels: vec![channel("c1", "101"), channel("c2", "102")],
            up_next: vec![],
            recordings: vec![],
            on_recordings: false,
            on_back: false,
        });
        // The first switch has nothing to show, so it asks for the list.
        assert_eq!(n.handle(Action::SeekForward), Intent::OpenRecordings);
        assert!(matches!(
            n.current(),
            Screen::LiveTv {
                on_recordings: true,
                ..
            }
        ));
        // Y records only on the guide, never on the recordings tab.
        assert_eq!(n.handle(Action::Info), Intent::None);
        // And back, without asking again.
        assert_eq!(n.handle(Action::SeekBack), Intent::None);
        assert_eq!(n.handle(Action::Info), Intent::Record);
    }

    #[test]
    fn a_protected_profile_asks_for_its_pin_and_an_open_one_does_not() {
        let user = |title: &str, protected: bool| plex::HomeUser {
            uuid: format!("u-{title}"),
            title: title.into(),
            protected,
            ..Default::default()
        };
        let mut n = Nav::new(3);
        n.push(Screen::Profiles {
            grid: Grid::list(3),
            users: vec![user("Filipe", true), user("Duarte", false)],
            remember: true,
        });
        // Protected: a PIN screen, no switch yet.
        assert_eq!(n.handle(Action::Confirm), Intent::None);
        assert!(matches!(n.current(), Screen::ProfilePin { .. }));
        // Four digits submit on their own.
        for c in "123".chars() {
            assert_eq!(n.handle(Action::Text(c)), Intent::None);
        }
        assert_eq!(
            n.handle(Action::Text('4')),
            Intent::UseProfile {
                uuid: "u-Filipe".into(),
                title: "Filipe".into(),
                pin: Some("1234".into()),
                remember: true,
            }
        );
        n.handle(Action::Back);

        // Unprotected: straight through.
        n.handle(Action::Down);
        assert_eq!(
            n.handle(Action::Confirm),
            Intent::UseProfile {
                uuid: "u-Duarte".into(),
                title: "Duarte".into(),
                pin: None,
                remember: true,
            }
        );
        // The last row is the remember toggle, not a profile.
        n.handle(Action::Down);
        assert_eq!(n.handle(Action::Confirm), Intent::None);
        assert!(matches!(n.current(), Screen::Profiles { remember: false, .. }));
    }

    #[test]
    fn the_sidebar_ends_with_the_last_library() {
        let n = nav_on_home();
        assert_eq!(n.sidebar_entries().last().map(String::as_str), Some("Movies"));
    }

    #[test]
    fn arriving_at_the_profile_opens_settings_and_sign_out() {
        let mut n = nav_on_home();
        n.sidebar = Some(0);
        n.handle(Action::Right);
        n.handle(Action::Right);
        n.handle(Action::Right);
        assert_eq!(n.sidebar, Some(n.profile_slot()));
        assert_eq!(n.handle(Action::Confirm), Intent::OpenSettings);
        n.sidebar = Some(n.profile_slot());
        n.profile_menu = Some(1);
        assert_eq!(n.handle(Action::Confirm), Intent::SignOut);
    }

    #[test]
    fn a_on_an_error_retries_the_screen_underneath() {
        let mut n = Nav::new(3);
        n.push(Screen::LiveTv {
            grid: Grid::list(0),
            channels: vec![],
            up_next: vec![],
            recordings: vec![],
            on_recordings: false,
            on_back: false,
        });
        n.fail("the tuner returned no stream");
        // A asks for the lineup again; the error stays until the reply lands,
        // so a second failure is not a silent drop onto an empty screen.
        assert_eq!(n.handle(Action::Confirm), Intent::OpenLiveTv);
        assert!(matches!(n.current(), Screen::Error { .. }));
    }
}
