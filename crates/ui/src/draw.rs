//! Drawing of the screens. Only reads state — every decision lives in `nav`.

use crate::tokens::{color, radius, space, text, FOCUS_RING, HIT_MIN};
use crate::{
    nav::{Nav, Screen},
    posters::Posters,
};
use plex::{Client, Stream};

/// Artwork comes in two shapes and they must not share one box. A film or show
/// poster is 2:3; an episode still is the 16:9 frame it was grabbed from.
/// Forcing a still into a poster box letterboxes it into dead space.
pub const POSTER_W: f32 = 180.0;
pub const POSTER_H: f32 = 270.0;
/// Episode stills: wider, and shorter than a poster so a rail of them is not
/// taller than it needs to be.
/// How many poster columns fit a given content width. The focus model and the
/// wrapping layout must agree on this: a fixed count meant the grid wrapped at
/// four while the focus stepped by six, so the last items were unreachable.
pub fn columns_for(width: f32) -> usize {
    let per = POSTER_W + 12.0;
    (((width + 12.0) / per).floor() as usize).max(1)
}

pub const STILL_W: f32 = 272.0;
pub const STILL_H: f32 = 153.0;

/// One rail, one shape. Mixing 16:9 stills and 2:3 posters in a row is what
/// makes captions and progress bars fall off a shared baseline.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CardShape {
    /// Films and shows: 2:3 poster.
    Poster,
    /// Continue Watching: 16:9 still. Every card in that rail, including films
    /// — they use the backdrop, not the poster, so the row is one height.
    Landscape,
}

fn art_size(shape: CardShape) -> egui::Vec2 {
    match shape {
        CardShape::Landscape => egui::vec2(STILL_W, STILL_H),
        CardShape::Poster => egui::vec2(POSTER_W, POSTER_H),
    }
}

/// Which image fills the card. Landscape films need the backdrop (already 16:9);
/// a poster cropped into 16:9 loses the title treatment the artwork was made for.
fn art_key(item: &plex::Item, shape: CardShape) -> Option<&str> {
    match shape {
        CardShape::Landscape if item.kind == "episode" || item.kind == "clip" => {
            item.thumb.as_deref().or(item.art.as_deref())
        }
        CardShape::Landscape => item.art.as_deref().or(item.thumb.as_deref()),
        CardShape::Poster => item.thumb.as_deref().or(item.art.as_deref()),
    }
}

/// Second line under a card. A grandparent title with almost no letters
/// ("12 12 12") is dropped: a missing line is cleaner than garbage metadata.
fn caption_line(item: &plex::Item) -> Option<String> {
    let show = item
        .grandparent_title
        .as_deref()
        .filter(|s| s.chars().filter(|c| c.is_alphabetic()).count() >= 2);
    match item.kind.as_str() {
        "episode" => match (item.parent_index, item.index) {
            (Some(sn), Some(en)) => Some(match show {
                Some(name) => format!("{name}  ·  S{sn} E{en}"),
                None => format!("S{sn}  E{en}"),
            }),
            _ => show.map(|s| s.to_string()),
        },
        "show" => match (item.child_count, item.leaf_count) {
            (Some(n), _) if n > 1 => Some(format!("{n} seasons")),
            (_, Some(n)) if n > 0 => Some(format!("{n} episodes")),
            _ => item.year.map(|y| y.to_string()),
        },
        _ => item.year.map(|y| y.to_string()),
    }
}

// The palette now lives in `tokens`; these aliases keep call sites short.
pub const ACCENT: egui::Color32 = color::ACCENT;
const BG: egui::Color32 = color::SURFACE;
const PANEL: egui::Color32 = color::SURFACE_RAISED;
const DIM: egui::Color32 = color::TEXT_DIM;

/// Dark theme, large text: the Deck is viewed at arm's length.
pub fn style(ctx: &egui::Context) {
    let mut s = (*ctx.style()).clone();
    for (_, f) in s.text_styles.iter_mut() {
        f.size *= 1.35;
    }
    s.spacing.item_spacing = egui::vec2(12.0, 12.0);
    ctx.set_style(s);
    let mut v = egui::Visuals::dark();
    // One near-black background everywhere, so video and posters are the only
    // bright things on screen.
    v.panel_fill = BG;
    v.window_fill = PANEL;
    v.extreme_bg_color = BG;
    v.selection.bg_fill = ACCENT.gamma_multiply(0.35);
    ctx.set_visuals(v);
    install_wide_font(ctx);
}

/// egui's bundled face is a Latin subset. Subtitle language names need
/// Vietnamese, CJK, Arabic — without a fallback they draw as tofu boxes.
fn install_wide_font(ctx: &egui::Context) {
    const PATHS: &[&str] = &[
        "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
        "/Library/Fonts/Arial Unicode.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ];
    let Some(bytes) = PATHS.iter().find_map(|p| std::fs::read(p).ok()) else {
        return;
    };
    let mut fonts = egui::FontDefinitions::default();
    fonts
        .font_data
        .insert("wide".into(), egui::FontData::from_owned(bytes));
    for family in [
        egui::FontFamily::Proportional,
        egui::FontFamily::Monospace,
    ] {
        if let Some(list) = fonts.families.get_mut(&family) {
            list.push("wide".into());
        }
    }
    ctx.set_fonts(fonts);
}

/// Draws the current screen and returns the index of an item the user tapped
/// or clicked, if any. The caller turns that into `Nav::activate`.
///
/// `follow_focus` asks the view to bring the focused item into sight. The caller
/// sets it only on the frame the focus actually moved: doing it every frame
/// would fight anyone scrolling with a finger or a wheel.
pub fn draw(
    ctx: &egui::Context,
    nav: &Nav,
    posters: &mut Posters,
    client: Option<&Client>,
    status: &str,
    follow_focus: bool,
    enter: &crate::motion::ScreenEnter,
    weather: Option<(i32, u8)>,
) -> DrawResult {
    // During playback there is no panel: the video is the screen. The OSD is drawn
    // separately by the app when the user asks for Info.
    if matches!(nav.current(), Screen::Playing) {
        let mut dismiss = false;
        if let Some((kind, sel)) = nav.picker {
            if let Some(item) = nav.preplay.as_ref() {
                dismiss = track_picker(ctx, item, kind, sel, &nav.extra_subs, nav.searching_subs);
            }
        }
        return DrawResult {
            dismiss,
            ..DrawResult::default()
        };
    }

    let mut tapped = None;
    let mut focus_rect = None;
    let mut field_tapped = false;

    // The sidebar lives on the content screens only: login and errors have
    // nothing to navigate to.
    let mut sidebar_click = None;
    let shows_sidebar = matches!(
        nav.current(),
        Screen::Home { .. }
            | Screen::Browse { .. }
            | Screen::Detail { .. }
            | Screen::Search { .. }
            | Screen::Person { .. }
    );

    if shows_sidebar {
        // A top bar of pills, not a side rail: on a 1280x800 screen held in
        // the hands the horizontal band costs less of the artwork, and it is
        // the shape every TV app uses.
        sidebar_click = top_bar(ctx, nav, nav.sidebar);
    }
    if !status.is_empty() {
        toast(ctx, status);
    }

    egui::CentralPanel::default()
        .frame(egui::Frame::none().fill(BG))
        .show(ctx, |ui| {
        // The entrance: content fades up and settles into place. One treatment
        // for every screen, so navigation has a consistent rhythm rather than
        // a different effect per destination.
        ui.multiply_opacity(enter.alpha());
        let shift = enter.offset_y();
        if shift > 0.0 {
            // Translating the layout rect moves the content without changing
            // how it is laid out, so nothing reflows mid-animation.
            let r = ui.max_rect().translate(egui::vec2(0.0, shift));
            ui.set_clip_rect(ui.clip_rect());
            *ui = ui.new_child(egui::UiBuilder::new().max_rect(r));
        }
        match nav.current() {
            Screen::Login { code, expires_in } => login(ui, code.as_deref(), *expires_in),

            Screen::Servers { grid } => {
                // Auto-connect picks the first reachable server, preferring a local
                // one. The screen reports that rather than offering a choice it does
                // not actually make.
                ui.vertical_centered(|ui| {
                    ui.add_space(space::XXL * 4.5);
                    ui.spinner();
                    ui.add_space(space::LG);
                    ui.label(
                        egui::RichText::new("Finding your server")
                            .size(text::XL)
                            .strong()
                            .color(color::TEXT),
                    );
                    ui.add_space(space::SM);
                    ui.label(
                        egui::RichText::new(if status.is_empty() {
                            "Checking your Plex account"
                        } else {
                            status
                        })
                        .size(text::SM)
                        .color(DIM),
                    );
                });
                let _ = grid;
            }

            Screen::Home { grid } => {
                if nav.rails.is_empty() && nav.home.is_empty() {
                    empty_state(
                        ui,
                        "Nothing here yet",
                        "Add a movie or TV library in Plex, then press A to reload.",
                    );
                    return;
                }
                // The backdrop sits behind the page at full strength and
                // tracks the focused item, so a rail is a preview strip for
                // the panel above it. It is drawn plainly, with the rails
                // scrolling over it: pinning a plate to the screen and
                // clipping them to it broke the scroll it was meant to tidy.
                // Taken before the hero draws: it paints over the whole panel,
                // so afterwards `max_rect` is whatever is left and the gap
                // came out a fraction of the wrong number.
                let gap = ui.max_rect().height() * 0.54;
                if let Some(it) = nav.home_item(grid.index) {
                    let full = nav
                        .hero_detail
                        .as_ref()
                        .filter(|d| d.rating_key == it.rating_key);
                    // The full record arrives a moment later and carries the
                    // genres. Merging rather than switching wholesale means
                    // the line does not pop in a beat after everything else.
                    let mut shown = full.unwrap_or(it).clone();
                    if shown.genres.is_empty() {
                        shown.genres = it.genres.clone();
                    }
                    hero(ui, posters, client, &shown);
                }
                // Which rail holds the focus. Rows above it are dropped
                // rather than scrolled past: the screen then shows the hero
                // and the row being browsed, and nothing else competing.
                let rows = nav.home_rows();
                let focused_row = rows
                    .iter()
                    .position(|&(start, len)| {
                        grid.index >= start && grid.index < start + len
                    })
                    .unwrap_or(0);

                // Rows above the focus are dropped outright, so without this
                // the next rail simply appears in place. Easing a value that
                // steps with the row gives it somewhere to come from: the
                // rails rise and settle, the way a scroll would have read.
                let slide = {
                    let id = egui::Id::new("home-row");
                    let shown: f32 = ctx
                        .animate_value_with_time(id, focused_row as f32, 0.22);
                    (focused_row as f32 - shown) * 90.0
                };

                egui::ScrollArea::vertical().show(ui, |ui| {
                    // Fade with the slide: a row that moves but stays solid
                    // reads as a jump, not a change of place.
                    let settling = (slide.abs() / 90.0).clamp(0.0, 1.0);
                    ui.multiply_opacity(1.0 - settling * 0.75);
                    ui.add_space(gap + slide.max(0.0));
                    let mut base = 0usize;
                    let mut row = 0usize;

                    if !nav.home.is_empty() {
                        // The thing you were watching is the single most likely
                        // reason the app was opened, so it leads.
                        if row >= focused_row {
                            let (t, r) = rail(
                                ui,
                                posters,
                                client,
                                "Continue Watching",
                                &nav.home,
                                grid.index,
                                base,
                                CardShape::Landscape,
                                follow_focus,
                            );
                            tapped = tapped.or(t);
                            focus_rect = focus_rect.or(r);
                        }
                        base += nav.home.len();
                        row += 1;
                    }

                    for (title, items) in &nav.rails {
                        if row >= focused_row {
                            let (t, r) = rail(
                                ui,
                                posters,
                                client,
                                title,
                                items,
                                grid.index,
                                base,
                                CardShape::Poster,
                                follow_focus,
                            );
                            tapped = tapped.or(t);
                            focus_rect = focus_rect.or(r);
                        }
                        base += items.len();
                        row += 1;
                    }

                    // No scroll_to_rect here: rows above the focus are not
                    // drawn at all, so the focused rail is already the first
                    // one. Asking the view to centre it pulled it up over the
                    // gap and the hero, which is why the spacing never took.
                });
            }

            Screen::Browse { title, grid } => {
                ui.add_space(space::LG);
                // Title and count share a baseline: the count is an attribute
                // of the heading, not a separate line under it.
                ui.horizontal(|ui| {
                    ui.add_space(space::LG);
                    let (r, _) =
                        ui.allocate_exact_size(egui::vec2(4.0, 26.0), egui::Sense::hover());
                    ui.painter().rect_filled(r, 2.0, ACCENT);
                    ui.add_space(space::SM);
                    ui.label(
                        egui::RichText::new(title)
                            .size(text::XL)
                            .strong()
                            .color(color::TEXT),
                    );
                    ui.add_space(space::MD);
                    ui.label(
                        egui::RichText::new(format!("{} items", nav.items.len()))
                            .size(text::XS)
                            .color(DIM),
                    );
                });
                ui.add_space(space::LG);
                if nav.items.is_empty() {
                    empty_state(
                        ui,
                        "This library is empty",
                        "Plex has not indexed anything here yet. Press B to go back.",
                    );
                    return;
                }
                egui::ScrollArea::vertical().show(ui, |ui| {
                    // Inset both sides: a card flush against the window edge
                    // reads as clipped, and the focus ring needs room to draw.
                    let inset = ui
                        .available_rect_before_wrap()
                        .shrink2(egui::vec2(space::MD, 0.0));
                    let (t, r) = {
                        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inset));
                        let out = grid_of_items(
                            &mut child, posters, client, &nav.items, grid.index, 0, nav.cols,
                        );
                        // Claim the space the child drew into, or the scroll
                        // area thinks its content is empty and never scrolls.
                        ui.allocate_rect(child.min_rect(), egui::Sense::hover());
                        out
                    };
                    tapped = t;
                    focus_rect = r;
                    // Scroll on the scroll area's own Ui: asking the inset
                    // child instead sends the request to a Ui that does not
                    // scroll, so the focus walks off the bottom of the screen.
                    if let (true, Some(r)) = (follow_focus, r) {
                        ui.scroll_to_rect(r, Some(egui::Align::Center));
                    }
                });
            }

            Screen::Detail {
                grid,
                parent,
                children,
            } => {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    if let Some(it) = Some((**parent).clone()) {
                        detail_header(ui, posters, client, &it);
                    }

                    if children.is_empty() {
                        empty_state(
                            ui,
                            "Nothing to play here",
                            "This entry has no episodes. Press B to go back.",
                        );
                        return;
                    }

                    ui.add_space(space::LG);
                    // The list is whatever is actually inside: seasons for a
                    // show, episodes for a season. Labelling seasons
                    // "Episodes" was simply wrong.
                    section_heading(
                        ui,
                        match children.first().map(|c| c.kind.as_str()) {
                            Some("season") => "Seasons",
                            _ => "Episodes",
                        },
                    );
                    for (i, it) in children.iter().enumerate() {
                        let is_focused = grid.index == i;
                        let (clicked, rect) = episode_row(ui, posters, client, it, is_focused);
                        if clicked {
                            tapped = Some(i);
                        }
                        if is_focused {
                            focus_rect = Some(rect);
                        }
                    }
                    if let (true, Some(r)) = (follow_focus, focus_rect) {
                        ui.scroll_to_rect(r, Some(egui::Align::Center));
                    }
                });
            }

            Screen::Preplay { grid } => {
                if let Some(it) = nav.preplay.clone() {
                    if let Some(i) = preplay(ui, posters, client, &it, grid.index, follow_focus) {
                        tapped = Some(i);
                    }
                }
            }

            Screen::Search {
                grid,
                query,
                results,
                searching,
            } => {
                ui.add_space(space::LG);
                // The query is shown as a field, not an input widget: egui's
                // own text edit wants a focused caret and a pointer, and the
                // keys arrive through the gamepad mapper instead.
                ui.horizontal(|ui| {
                    ui.add_space(space::LG);
                    let field = egui::Rect::from_min_size(
                        ui.cursor().min,
                        egui::vec2((ui.available_width() - space::XL).min(560.0), HIT_MIN),
                    );
                    // A tap on the field means "I want to type".
                    if ui.allocate_rect(field, egui::Sense::click()).clicked() {
                        field_tapped = true;
                    }
                    ui.painter()
                        .rect_filled(field, radius::SM, color::SURFACE_RAISED);
                    ui.painter()
                        .rect_stroke(field, radius::SM, egui::Stroke::new(1.5, ACCENT));
                    draw_icon(
                        ui,
                        egui::Rect::from_center_size(
                            egui::pos2(field.left() + space::LG, field.center().y),
                            egui::Vec2::splat(16.0),
                        ),
                        Icon::Search,
                        DIM,
                    );
                    let shown = if query.is_empty() {
                        "Search your libraries".to_string()
                    } else {
                        // A caret, so an empty-looking field still reads as
                        // ready for input.
                        format!("{query}|")
                    };
                    ui.painter().text(
                        egui::pos2(field.left() + space::XXL + space::SM, field.center().y),
                        egui::Align2::LEFT_CENTER,
                        shown,
                        egui::FontId::proportional(text::MD),
                        if query.is_empty() { DIM } else { color::TEXT },
                    );
                });
                ui.add_space(space::LG);

                if *searching {
                    ui.horizontal(|ui| {
                        ui.add_space(space::LG);
                        ui.spinner();
                        ui.add_space(space::SM);
                        ui.label(egui::RichText::new("Searching…").size(text::SM).color(DIM));
                    });
                } else if query.is_empty() {
                    empty_state(
                        ui,
                        "Type to search",
                        "Press Y or tap the field for the Steam keyboard, or use a connected keyboard.",
                    );
                } else if results.is_empty() {
                    empty_state(
                        ui,
                        "Nothing found",
                        "No title in your libraries matches that.",
                    );
                } else {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        let inset = ui
                            .available_rect_before_wrap()
                            .shrink2(egui::vec2(space::LG, 0.0));
                        let (t, r) = {
                            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inset));
                            let out = grid_of_items(
                                &mut child, posters, client, results, grid.index, 0, nav.cols,
                            );
                            ui.allocate_rect(child.min_rect(), egui::Sense::hover());
                            out
                        };
                        tapped = t;
                        focus_rect = r;
                        if let (true, Some(r)) = (follow_focus, r) {
                            ui.scroll_to_rect(r, Some(egui::Align::Center));
                        }
                    });
                }
            }

            Screen::Person {
                grid,
                name,
                role,
                thumb,
                items,
            } => {
                ui.add_space(space::LG);
                ui.horizontal(|ui| {
                    ui.add_space(space::LG);
                    // The portrait, so the screen is clearly about a person.
                    let d = 72.0;
                    let (pr, _) =
                        ui.allocate_exact_size(egui::Vec2::splat(d), egui::Sense::hover());
                    match (thumb.as_deref(), client) {
                        (Some(th), Some(c)) => {
                            let key = format!("{th}@person");
                            let url = c.image_url(th, d as u32 * 2, d as u32 * 2);
                            match posters.get(&key, &url) {
                                Some(t) => {
                                    let mesh = circle_mesh(t.id(), pr.center(), d / 2.0);
                                    ui.painter().add(egui::Shape::mesh(mesh));
                                }
                                None => {
                                    ui.painter().circle_filled(
                                        pr.center(),
                                        d / 2.0,
                                        color::SURFACE_RAISED,
                                    );
                                }
                            }
                        }
                        _ => {
                            ui.painter()
                                .circle_filled(pr.center(), d / 2.0, color::SURFACE_RAISED);
                        }
                    }
                    ui.add_space(space::LG);
                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new(name)
                                .size(text::XL)
                                .strong()
                                .color(color::TEXT),
                        );
                        if let Some(r) = role {
                            ui.label(egui::RichText::new(r).size(text::SM).color(ACCENT));
                        }
                        ui.label(
                            egui::RichText::new(match items.len() {
                                1 => "1 title in your libraries".to_string(),
                                n => format!("{n} titles in your libraries"),
                            })
                            .size(text::XS)
                            .color(DIM),
                        );
                    });
                });
                ui.add_space(space::LG);

                if items.is_empty() {
                    empty_state(
                        ui,
                        "Nothing else here",
                        "No other title in your libraries credits this person.",
                    );
                } else {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        let inset = ui
                            .available_rect_before_wrap()
                            .shrink2(egui::vec2(space::LG, 0.0));
                        let (t, r) = {
                            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inset));
                            let out = grid_of_items(
                                &mut child, posters, client, items, grid.index, 0, nav.cols,
                            );
                            ui.allocate_rect(child.min_rect(), egui::Sense::hover());
                            out
                        };
                        tapped = t;
                        focus_rect = r;
                        if let (true, Some(r)) = (follow_focus, r) {
                            ui.scroll_to_rect(r, Some(egui::Align::Center));
                        }
                    });
                }
            }

            Screen::LiveTv {
                grid,
                channels,
                up_next,
                recordings,
                on_recordings,
                on_back,
            } => {
                let tab = *on_recordings;
                let chrome = *on_back;
                ui.add_space(space::LG);
                ui.horizontal(|ui| {
                    ui.add_space(space::LG);
                    if menu_back(ui, "Live TV", chrome) {
                        tapped = Some(usize::MAX);
                    }
                    ui.add_space(space::XL);
                    // Two tabs, one screen: the guide and what it is taping.
                    for (i, (name, count)) in [
                        ("Channels", channels.len()),
                        ("Recordings", recordings.len()),
                    ]
                    .iter()
                    .enumerate()
                    {
                        let on = tab == (i == 1);
                        let g = ui.painter().layout_no_wrap(
                            format!("{name}  {count}"),
                            egui::FontId::proportional(text::SM),
                            if on { color::SURFACE } else { color::TEXT_MUTED },
                        );
                        let (r, _) = ui.allocate_exact_size(
                            g.size() + egui::vec2(2.0 * space::LG, space::MD),
                            egui::Sense::hover(),
                        );
                        if on {
                            ui.painter().rect_filled(r, radius::PILL, ACCENT);
                        }
                        ui.painter().galley(
                            r.min + egui::vec2(space::LG, space::SM / 2.0),
                            g,
                            color::TEXT,
                        );
                        ui.add_space(space::SM);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(space::LG);
                        ui.label(
                            egui::RichText::new(wall_hhmm())
                                .size(text::MD)
                                .strong()
                                .color(color::TEXT),
                        );
                        if let Some((temp, code)) = weather {
                            ui.add_space(space::SM);
                            ui.label(
                                egui::RichText::new(format!("{temp}°"))
                                    .size(text::MD)
                                    .color(color::TEXT),
                            );
                            let (ir, _) = ui.allocate_exact_size(
                                egui::Vec2::splat(22.0),
                                egui::Sense::hover(),
                            );
                            draw_icon(ui, ir, weather_icon(code), color::TEXT);
                        }
                    });
                });
                ui.add_space(space::LG);

                let rows: &[plex::Item] = if tab { recordings } else { channels };
                if rows.is_empty() {
                    let (t, h) = if tab {
                        (
                            "Nothing recorded",
                            "Press Y on a channel to record what is on.",
                        )
                    } else {
                        (
                            "No channels",
                            "Set up a tuner in Plex, then press A to reload.",
                        )
                    };
                    empty_state(ui, t, h);
                } else if tab {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        let inset = ui
                            .available_rect_before_wrap()
                            .shrink2(egui::vec2(space::LG, 0.0));
                        let mut rect_of_focus = None;
                        {
                            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inset));
                            for (i, ch) in rows.iter().enumerate() {
                                let is_focused = !chrome && grid.index == i;
                                let (clicked, r) = channel_row(
                                    &mut child,
                                    posters,
                                    client,
                                    ch,
                                    None,
                                    is_focused,
                                );
                                if clicked {
                                    tapped = Some(i);
                                }
                                if is_focused {
                                    rect_of_focus = Some(r);
                                }
                            }
                            ui.allocate_rect(child.min_rect(), egui::Sense::hover());
                        }
                        focus_rect = rect_of_focus;
                        if let (true, Some(r)) = (follow_focus, rect_of_focus) {
                            ui.scroll_to_rect(r, Some(egui::Align::Center));
                        }
                    });
                } else {
                    let full = ui.available_rect_before_wrap();
                    let gap = space::LG;
                    let list_w = (full.width() * 0.38).max(260.0);
                    let list = egui::Rect::from_min_size(
                        full.min + egui::vec2(space::LG, 0.0),
                        egui::vec2(list_w, full.height()),
                    );
                    let pane = egui::Rect::from_min_max(
                        egui::pos2(list.right() + gap, full.top()),
                        egui::pos2(full.right() - space::LG, full.bottom() - space::LG),
                    );
                    let mut rect_of_focus = None;
                    {
                        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(list));
                        egui::ScrollArea::vertical()
                            .id_salt("live-channels")
                            .show(&mut child, |ui| {
                                for (i, ch) in rows.iter().enumerate() {
                                    let is_focused = !chrome && grid.index == i;
                                    let nxt = up_next.get(i).and_then(|n| n.as_ref());
                                    let (clicked, r) =
                                        channel_row(ui, posters, client, ch, nxt, is_focused);
                                    if clicked {
                                        tapped = Some(i);
                                    }
                                    if is_focused {
                                        rect_of_focus = Some(r);
                                    }
                                }
                            });
                    }
                    {
                        let mut pane_ui = ui.new_child(egui::UiBuilder::new().max_rect(pane));
                        if let Some(ch) = rows.get(grid.index) {
                            live_now_panel(&mut pane_ui, posters, client, ch);
                        }
                    }
                    focus_rect = rect_of_focus;
                    if let (true, Some(r)) = (follow_focus, rect_of_focus) {
                        ui.scroll_to_rect(r, Some(egui::Align::Center));
                    }
                }
            }

            Screen::Error { message } => {
                ui.vertical_centered(|ui| {
                    ui.add_space(space::XXL * 4.5);
                    egui::Frame::none()
                        .fill(PANEL)
                        .rounding(radius::XL)
                        .stroke(egui::Stroke::new(1.0, color::BORDER))
                        .inner_margin(egui::Margin::symmetric(44.0, 32.0))
                        .show(ui, |ui| {
                            ui.vertical_centered(|ui| {
                                let heading = if message.contains("tuner") || message.contains("antenna")
                                {
                                    "Can't tune this channel"
                                } else {
                                    "Something went wrong"
                                };
                                ui.label(
                                    egui::RichText::new(heading)
                                        .size(text::LG)
                                        .strong()
                                        .color(color::TEXT),
                                );
                                ui.add_space(space::MD);
                                ui.label(egui::RichText::new(message).size(text::SM).color(DIM));
                                ui.add_space(space::XL);
                                ui.label(
                                    egui::RichText::new("A retry   ·   B go back")
                                        .size(text::XS)
                                        .color(ACCENT),
                                );
                            });
                        });
                });
            }

            Screen::Profiles {
                grid,
                users,
                remember,
            } => {
                let avail = ui.available_size();
                ui.add_space((avail.y * 0.12).max(24.0));
                ui.vertical_centered(|ui| {
                    ui.label(
                        egui::RichText::new("Who's watching?")
                            .size(text::XXL)
                            .strong()
                            .color(color::TEXT),
                    );
                });
                ui.add_space(space::XXL);

                // One centred row of faces, the way every TV app does it. The
                // avatar is the target; the name sits under it.
                const TILE: f32 = 150.0;
                let total = users.len() as f32 * TILE;
                ui.horizontal(|ui| {
                    ui.add_space(((ui.available_width() - total) / 2.0).max(space::LG));
                    for (i, u) in users.iter().enumerate() {
                        let focused = grid.index == i;
                        let (clicked, r) =
                            profile_tile(ui, posters, u, focused, TILE);
                        if clicked {
                            tapped = Some(i);
                        }
                        if focused {
                            focus_rect = Some(r);
                        }
                    }
                });

                ui.add_space(space::XXL);
                ui.vertical_centered(|ui| {
                    // The remember switch is a quiet pill under the faces, not
                    // a sixth row competing with them.
                    let i = users.len();
                    let focused = grid.index == i;
                    let label = format!(
                        "Open with this profile next time   ·   {}",
                        if *remember { "On" } else { "Off" }
                    );
                    let g = ui.painter().layout_no_wrap(
                        label,
                        egui::FontId::proportional(text::SM),
                        if focused { color::TEXT } else { color::TEXT_MUTED },
                    );
                    let size = g.size() + egui::vec2(2.0 * space::LG, 2.0 * space::SM);
                    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
                    ui.painter().rect_filled(
                        rect,
                        radius::XL,
                        if focused {
                            ACCENT.gamma_multiply(0.18)
                        } else {
                            PANEL
                        },
                    );
                    ui.painter().rect_stroke(
                        rect,
                        radius::XL,
                        egui::Stroke::new(
                            1.0,
                            if focused { ACCENT } else { color::BORDER },
                        ),
                    );
                    ui.painter().galley(
                        rect.min + egui::vec2(space::LG, space::SM),
                        g,
                        color::TEXT,
                    );
                    if resp.clicked() {
                        tapped = Some(i);
                    }
                    if focused {
                        focus_rect = Some(rect);
                    }
                });
            }

            Screen::ProfilePin {
                user,
                entered,
                wrong,
                key_focus,
                ..
            } => {
                ui.add_space(space::XXL * 2.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        egui::RichText::new(&user.title)
                            .size(text::XL)
                            .strong()
                            .color(color::TEXT),
                    );
                    ui.add_space(space::SM);
                    ui.label(
                        egui::RichText::new(if *wrong {
                            "That PIN is not right. Try again."
                        } else {
                            "Enter the 4-digit PIN"
                        })
                        .size(text::SM)
                        .color(if *wrong { ACCENT } else { DIM }),
                    );
                    ui.add_space(space::XL);

                    // Four boxes: typed digits are masked, so a PIN is not
                    // readable over a shoulder on a handheld.
                    ui.horizontal(|ui| {
                        let total = 4.0 * 52.0 + 3.0 * space::MD;
                        ui.add_space((ui.available_width() - total).max(0.0) / 2.0);
                        for k in 0..4 {
                            let (r, _) = ui.allocate_exact_size(
                                egui::vec2(52.0, 64.0),
                                egui::Sense::hover(),
                            );
                            let filled = entered.chars().count() > k;
                            ui.painter().rect_filled(r, radius::SM, PANEL);
                            ui.painter().rect_stroke(
                                r,
                                radius::SM,
                                egui::Stroke::new(
                                    1.5,
                                    if entered.chars().count() == k {
                                        ACCENT
                                    } else {
                                        color::BORDER_STRONG
                                    },
                                ),
                            );
                            if filled {
                                ui.painter().circle_filled(r.center(), 7.0, color::TEXT);
                            }
                            ui.add_space(space::MD);
                        }
                    });
                    ui.add_space(space::XL);

                    // A keypad, because the Deck has no number row: the
                    // D-pad walks it and A presses a key.
                    const KEY: f32 = 72.0;
                    for row in 0..4 {
                        ui.horizontal(|ui| {
                            let cols = if row == 3 { 3 } else { 3 };
                            let total = cols as f32 * KEY + (cols - 1) as f32 * space::SM;
                            ui.add_space((ui.available_width() - total).max(0.0) / 2.0);
                            for col in 0..cols {
                                let i = row * 3 + col;
                                let label = match i {
                                    // The backspace glyph is not in the
                                    // bundled font: it drew as a tofu box, so
                                    // it is painted as an icon instead.
                                    9 => String::new(),
                                    10 => "0".to_string(),
                                    11 => "OK".to_string(),
                                    n => (n + 1).to_string(),
                                };
                                let focused = *key_focus == i;
                                if keypad_key(ui, &label, focused, KEY) {
                                    tapped = Some(i);
                                }
                                ui.add_space(space::SM);
                            }
                        });
                        ui.add_space(space::SM);
                    }
                });
            }

            Screen::Settings { grid } => {
                ui.add_space(space::LG);
                ui.horizontal(|ui| {
                    ui.add_space(space::LG);
                    section_heading(ui, "Settings");
                });
                ui.add_space(space::SM);

                let rows: [(&str, String, &str); 6] = [
                    (
                        "Playback quality",
                        nav.quality_label(),
                        "Direct Play sends the file untouched — best picture, longest battery. \
                         Transcoding makes the server re-encode for a slower network.",
                    ),
                    (
                        "Weather city",
                        if nav.city.is_empty() {
                            "Not set".into()
                        } else {
                            nav.city.clone()
                        },
                        "Used on the player overlay. Open-Meteo, no account needed.",
                    ),
                    (
                        "Switch profile",
                        nav.profile_label(),
                        "Pick who is watching. Each profile keeps its own progress and library.",
                    ),
                    (
                        "Ask on every start",
                        if nav.default_profile.is_some() { "Off".into() } else { "On".into() },
                        "On, the app asks which profile to use each time it opens.",
                    ),
                    (
                        "Steam library",
                        if nav.steam_tile.is_empty() {
                            "Add tile".into()
                        } else {
                            nav.steam_tile.clone()
                        },
                        "Puts Plex Deck in Gaming Mode. Native binary — leave Proton off.",
                    ),
                    (
                        "Sign out",
                        "This Deck".to_string(),
                        "Forgets the Plex token and the cached server. You link again with a code.",
                    ),
                ];

                let inset = ui
                    .available_rect_before_wrap()
                    .shrink2(egui::vec2(space::LG, 0.0));
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inset));
                for (i, (title, value, hint)) in rows.iter().enumerate() {
                    let focused = grid.index == i;
                    let (clicked, r) = setting_row(&mut child, title, value, hint, focused);
                    if clicked {
                        tapped = Some(i);
                    }
                    if focused {
                        focus_rect = Some(r);
                    }
                }
                ui.allocate_rect(child.min_rect(), egui::Sense::hover());

                ui.add_space(space::XL);
                ui.horizontal(|ui| {
                    ui.add_space(space::LG);
                    let server = client
                        .map(|c| c.base().to_string())
                        .unwrap_or_else(|| "not connected".into());
                    ui.label(
                        egui::RichText::new(format!(
                            "Server  {server}\nPlex Deck {}",
                            env!("CARGO_PKG_VERSION")
                        ))
                        .size(text::XS)
                        .color(DIM),
                    );
                });
            }

            Screen::City {
                query,
                hits,
                grid,
            } => {
                ui.horizontal(|ui| {
                    ui.add_space(space::LG);
                    if menu_back(ui, "Weather city", false) {
                        tapped = Some(usize::MAX);
                    }
                });
                ui.add_space(space::LG);
                ui.horizontal(|ui| {
                    ui.add_space(space::LG);
                    let field = egui::Rect::from_min_size(
                        ui.cursor().min,
                        egui::vec2((ui.available_width() - space::XL).min(560.0), HIT_MIN),
                    );
                    // A tap on the field means "I want to type".
                    if ui.allocate_rect(field, egui::Sense::click()).clicked() {
                        field_tapped = true;
                    }
                    ui.painter()
                        .rect_filled(field, radius::SM, color::SURFACE_RAISED);
                    ui.painter()
                        .rect_stroke(field, radius::SM, egui::Stroke::new(1.5, ACCENT));
                    let shown = if query.is_empty() {
                        "Start typing a city (Y for the keyboard)".to_string()
                    } else {
                        format!("{query}|")
                    };
                    ui.painter().text(
                        egui::pos2(field.left() + space::LG, field.center().y),
                        egui::Align2::LEFT_CENTER,
                        shown,
                        egui::FontId::proportional(text::MD),
                        if query.is_empty() { DIM } else { color::TEXT },
                    );
                });
                ui.add_space(space::MD);
                for (i, name) in hits.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.add_space(space::LG);
                        let on = grid.index == i;
                        let (rect, resp) = ui.allocate_exact_size(
                            egui::vec2((ui.available_width() - space::XL).min(560.0), HIT_MIN),
                            egui::Sense::click(),
                        );
                        if on {
                            ui.painter()
                                .rect_filled(rect, radius::SM, ACCENT.gamma_multiply(0.22));
                        }
                        ui.painter().text(
                            egui::pos2(rect.left() + space::LG, rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            name,
                            egui::FontId::proportional(text::MD),
                            if on { color::TEXT } else { color::TEXT_MUTED },
                        );
                        if resp.clicked() {
                            tapped = Some(i);
                        }
                    });
                }
            }

            Screen::Playing => {}
        }
    });
    // The picker floats above the screen it belongs to: it is a short, focused
    // choice, so it does not deserve a screen of its own on the stack.
    let mut dismiss = false;
    if let Some((kind, sel)) = nav.picker {
        if let Some(item) = nav.preplay.as_ref() {
            dismiss = track_picker(ctx, item, kind, sel, &nav.extra_subs, nav.searching_subs);
        }
    }

    DrawResult {
        tapped,
        sidebar: sidebar_click,
        dismiss,
        field_tapped,
    }
}

/// The list of audio or subtitle tracks, over the preplay screen.
fn track_picker(
    ctx: &egui::Context,
    item: &plex::Item,
    kind: plex::StreamKind,
    selected: usize,
    extra_subs: &[plex::Stream],
    searching: bool,
) -> bool {
    let mut back = false;
    let (_, tracks) = item.tracks(kind);
    let off = matches!(kind, plex::StreamKind::Subtitle);

    // Full screen: a long lineup (every language in the file plus OpenSubtitles)
    // does not fit a floating card, and the preplay behind it is noise.
    egui::CentralPanel::default()
        .frame(
            egui::Frame::none()
                .fill(color::SURFACE)
                .inner_margin(egui::Margin::symmetric(space::XXL, space::XL)),
        )
        .show(ctx, |ui| {
            let title = match kind {
                plex::StreamKind::Audio => "Audio",
                plex::StreamKind::Subtitle => "Subtitles",
            };
            if menu_back(ui, title, false) {
                back = true;
            }
            ui.add_space(space::LG);

            // "Off" first for subtitles; audio always plays something.
            let mut rows: Vec<(String, bool)> = Vec::new();
            if off {
                rows.push(("Off".into(), !tracks.iter().any(|t| t.selected)));
            }
            for t in &tracks {
                rows.push((
                    t.display_title
                        .clone()
                        .or_else(|| t.language.clone())
                        .unwrap_or_else(|| "Unknown".into()),
                    t.selected,
                ));
            }
            if off {
                for t in extra_subs {
                    rows.push((t.subtitle_label(), false));
                }
                rows.push((
                    if searching {
                        "Searching OpenSubtitles…".into()
                    } else {
                        "Find more on OpenSubtitles".into()
                    },
                    false,
                ));
            }

            if rows.is_empty() {
                ui.label(
                    egui::RichText::new("No tracks in this file")
                        .size(text::SM)
                        .color(DIM),
                );
                return;
            }

            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for (i, (name, is_current)) in rows.iter().enumerate() {
                        let is_focused = selected == i;
                        let (rect, _) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), HIT_MIN),
                            egui::Sense::hover(),
                        );
                        if is_focused {
                            ui.painter()
                                .rect_filled(rect, radius::SM, ACCENT.gamma_multiply(0.22));
                            ui.scroll_to_rect(rect, Some(egui::Align::Center));
                        }
                        if *is_current {
                            draw_icon(
                                ui,
                                egui::Rect::from_center_size(
                                    egui::pos2(rect.left() + space::MD + 7.0, rect.center().y),
                                    egui::Vec2::splat(14.0),
                                ),
                                Icon::Check,
                                ACCENT,
                            );
                        }
                        ui.painter().text(
                            egui::pos2(rect.left() + space::XXL + space::SM, rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            name,
                            egui::FontId::proportional(text::MD),
                            if is_focused {
                                color::TEXT
                            } else {
                                color::TEXT_MUTED
                            },
                        );
                    }
                });
        });
    back
}

fn menu_back(ui: &mut egui::Ui, title: &str, focused: bool) -> bool {
    let mut hit = false;
    ui.horizontal(|ui| {
        hit = icon_pill(ui, Icon::Back, "Back", focused);
        ui.add_space(space::LG);
        ui.label(
            egui::RichText::new(title)
                .size(text::XL)
                .strong()
                .color(color::TEXT),
        );
    });
    hit
}

/// What a frame of drawing produced: an item the user activated, and/or a
/// sidebar entry they clicked. Both are resolved by the caller on the next
/// frame, so drawing stays free of navigation decisions.
#[derive(Default)]
pub struct DrawResult {
    pub tapped: Option<usize>,
    pub sidebar: Option<usize>,
    pub dismiss: bool,
    /// The search or city field was tapped: the player wants to type.
    pub field_tapped: bool,
}

fn grid_of_items(
    ui: &mut egui::Ui,
    posters: &mut Posters,
    client: Option<&Client>,
    items: &[plex::Item],
    focused: usize,
    offset: usize,
    cols: usize,
) -> (Option<usize>, Option<egui::Rect>) {
    let mut tapped = None;
    let mut focus_rect = None;
    // Break rows explicitly at `cols` rather than letting the layout wrap where
    // it likes: the focus model counts in columns, and the two must agree or
    // moving down lands on the wrong card.
    let gutter = 12.0;
    let cols = cols.max(1);
    let card_w = ((ui.available_width() - gutter * (cols - 1) as f32) / cols as f32).max(1.0);
    let size = egui::vec2(card_w, card_w * (POSTER_H / POSTER_W));
    egui::Grid::new(ui.id().with("item-grid"))
        .num_columns(cols)
        .spacing([gutter, gutter])
        .min_col_width(card_w)
        .max_col_width(card_w)
        .show(ui, |ui| {
            for (i, it) in items.iter().enumerate() {
                if i > 0 && i % cols == 0 {
                    ui.end_row();
                }
                let is_focused = focused == offset + i;
                let (clicked, rect) =
                    poster(ui, posters, client, it, is_focused, CardShape::Poster, size);
                if clicked {
                    tapped = Some(offset + i);
                }
                if is_focused {
                    focus_rect = Some(rect);
                }
            }
        });
    (tapped, focus_rect)
}

/// Returns true when tapped or clicked.
fn poster(
    ui: &mut egui::Ui,
    posters: &mut Posters,
    client: Option<&Client>,
    item: &plex::Item,
    focused: bool,
    shape: CardShape,
    size: egui::Vec2,
) -> (bool, egui::Rect) {
    let mut clicked = false;
    let mut hit = egui::Rect::NOTHING;
    ui.vertical(|ui| {
        // Reserve the caption height up front so posters in a row share one
        // baseline whether or not their titles wrap.
        let (slot, resp) = ui.allocate_exact_size(size, egui::Sense::click());
        clicked = resp.clicked();
        hit = slot;

        // Keep the widget geometry for controller scrolling without fetching
        // or painting artwork that is outside the viewport.
        if ui.is_rect_visible(slot.expand(space::XS)) {
            // The lift has to be decided before anything is painted: growing the
            // rect afterwards left the artwork at its old size inside a larger
            // border.
            let lit = ui
                .ctx()
                .animate_bool_with_time(resp.id.with("lit"), focused, 0.12);
            // No scaling: growing the rect moved the border but the image inside
            // kept its own size, which left art adrift in a bigger frame. Depth
            // comes from the shadow alone.
            let rect = slot;
            if lit > 0.01 {
                let shadow = egui::epaint::Shadow {
                    offset: egui::vec2(0.0, 6.0),
                    blur: 22.0,
                    spread: 0.0,
                    color: egui::Color32::from_black_alpha((150.0 * lit) as u8),
                };
                ui.painter().add(shadow.as_shape(rect, radius::XS));
            }

            let tex = match (art_key(item, shape), client) {
                (Some(src), Some(c)) => {
                    let key = format!("{src}@{}x{}", size.x as u32, size.y as u32);
                    posters
                        .get_with(&key, || c.image_url(src, size.x as u32 * 2, size.y as u32 * 2))
                        .cloned()
                }
                _ => None,
            };

            // Artwork sits flush in a near-square corner: heavy rounding turns a
            // film poster into an app icon.
            match tex {
                Some(t) => {
                    paint_cover(ui, rect, &t, radius::XS);
                }
                None => {
                    ui.painter().rect_filled(rect, radius::XS, PANEL);
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        &item.title,
                        egui::FontId::proportional(text::XS),
                        DIM,
                    );
                }
            }

            // Unfocused art is dimmed, so the focused poster is the brightest thing
            // on a black screen. This is the focus signal doing most of the work;
            // the ring only confirms it. egui animates the value for us and asks
            // for another frame only while it is changing.
            let dim = ((1.0 - lit) * 82.0) as u8;
            if dim > 0 {
                ui.painter()
                    .rect_filled(rect, radius::XS, egui::Color32::from_black_alpha(dim));
            }

            // The focused card carries a play button: it says what A does without
            // a legend, which is how the reference reads at a glance.
            if lit > 0.4 {
                let a = ((lit - 0.4) / 0.6).clamp(0.0, 1.0);
                let d = 46.0;
                ui.painter().circle_filled(
                    rect.center(),
                    d / 2.0,
                    ACCENT.gamma_multiply(a),
                );
                draw_icon(
                    ui,
                    egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(d * 0.44)),
                    Icon::Play,
                    color::SURFACE.gamma_multiply(a),
                );
            }

            // Watched badge in the corner: scanning a library, "have I seen this"
            // is the question the artwork cannot answer.
            if item.view_count.unwrap_or(0) > 0 {
                let d = 22.0;
                let badge = egui::Rect::from_min_size(
                    egui::pos2(rect.right() - d - 6.0, rect.top() + 6.0),
                    egui::vec2(d, d),
                );
                ui.painter().rect_filled(badge, radius::XS, color::SURFACE);
                draw_icon(ui, badge.shrink(5.0), Icon::Check, color::TEXT);
            }

            if let Some(p) = item.progress().filter(|p| *p > 0.01) {
                let track = egui::Rect::from_min_size(
                    rect.left_bottom() - egui::vec2(0.0, 5.0),
                    egui::vec2(rect.width(), 5.0),
                );
                ui.painter()
                    .rect_filled(track, 0.0, egui::Color32::from_black_alpha(190));
                let bar =
                    egui::Rect::from_min_size(track.min, egui::vec2(track.width() * p, track.height()));
                ui.painter().rect_filled(bar, 0.0, ACCENT);
            }

            // Hover reads as focus too, so a pointer gets the same affordance as
            // the D-pad without inventing a second visual language.
            // The ring grows in rather than appearing: at 2px it is easy to miss
            // which poster just took focus when moving quickly.
            if lit > 0.01 || resp.hovered() {
                let w = if focused { FOCUS_RING * lit } else { 1.5 };
                // On the artwork's own edge: expanding again put the ring a gap
                // away from the image it is meant to frame.
                ui.painter().rect_stroke(
                    rect,
                    radius::XS,
                    egui::Stroke::new(
                        w.max(1.0),
                        if focused {
                            ACCENT.gamma_multiply(lit.max(0.4))
                        } else {
                            color::TEXT
                        },
                    ),
                );
            }

        }

        ui.add_space(space::SM);
        ui.set_max_width(size.x);
        // One line, clipped. A wrapping title pushes its neighbours' captions
        // out of alignment and makes a tidy row look broken.
        ui.add(
            egui::Label::new(
                egui::RichText::new(&item.title)
                    .size(text::XS)
                    .color(if focused { color::TEXT } else { DIM }),
            )
            .truncate(),
        );
        // Episodes say which one; films say the year. Without this a rail of
        // episode stills is unidentifiable.
        // Hold the line even when there is no caption, so mixed rails keep
        // one baseline.
        ui.label(
            egui::RichText::new(caption_line(item).unwrap_or_else(|| " ".into()))
                .size(text::XS)
                .color(color::TEXT_DIM),
        );
    });
    (clicked, hit)
}

/// The decision screen for one item: artwork, synopsis, stream facts, actions.
/// Returns the index of an action that was clicked.
fn preplay(
    ui: &mut egui::Ui,
    posters: &mut Posters,
    client: Option<&Client>,
    item: &plex::Item,
    focused: usize,
    follow_focus: bool,
) -> Option<usize> {
    let mut tapped = None;
    let full = ui.available_size();

    // Backdrop across the whole screen, heavily darkened: it sets the mood and
    // must never compete with the text laid over it.
    let (bg, _) = ui.allocate_exact_size(full, egui::Sense::hover());
    if let (Some(art), Some(c)) = (item.art.as_deref().or(item.thumb.as_deref()), client) {
        let key = format!("{art}@preplay");
        let url = c.image_url(art, full.x as u32, full.y as u32);
        if let Some(t) = posters.get(&key, &url) {
            let t = t.clone();
            paint_cover(ui, bg, &t, 0.0);
        }
    }
    ui.painter()
        .rect_filled(bg, 0.0, egui::Color32::from_black_alpha(216));

    let pad = space::XXL;
    let content = bg.shrink2(egui::vec2(pad, space::XL));

    // Poster on the left, everything else to its right: the artwork identifies
    // the item at a glance, the column explains it.
    let poster_size = egui::vec2(200.0, 300.0);
    let poster_rect = egui::Rect::from_min_size(content.left_top(), poster_size);
    if let (Some(thumb), Some(c)) = (item.thumb.as_deref(), client) {
        let key = format!("{thumb}@preplay-poster");
        let url = c.image_url(thumb, poster_size.x as u32 * 2, poster_size.y as u32 * 2);
        match posters.get(&key, &url) {
            Some(t) => {
                let t = t.clone();
                paint_cover(ui, poster_rect, &t, radius::XS);
            }
            None => {
                ui.painter()
                    .rect_filled(poster_rect, radius::XS, color::SURFACE_RAISED);
            }
        }
    }

    let col = poster_rect.right() + space::XL;
    let col_w = content.right() - col;
    let mut y = content.top();
    let p = ui.painter();

    if let Some(show) = item.grandparent_title.as_deref() {
        p.text(
            egui::pos2(col, y),
            egui::Align2::LEFT_TOP,
            show,
            egui::FontId::proportional(text::SM),
            ACCENT,
        );
        y += text::SM + space::XS;
    }

    let title = p.layout(
        item.title.clone(),
        egui::FontId::proportional(text::XXL),
        color::TEXT,
        col_w,
    );
    p.galley(egui::pos2(col, y), title.clone(), color::TEXT);
    y += title.size().y + space::SM;

    // Episode number belongs under the title, not buried in the facts.
    if let (Some(sn), Some(en)) = (item.parent_index, item.index) {
        p.text(
            egui::pos2(col, y),
            egui::Align2::LEFT_TOP,
            format!("Season {sn}, Episode {en}"),
            egui::FontId::proportional(text::SM),
            color::TEXT_MUTED,
        );
        y += text::SM + space::SM;
    }

    // Age rating gets a box; the rest is one quiet line.
    let mut x = col;
    if let Some(cr) = item.content_rating.as_deref() {
        x = label_box(ui, egui::pos2(x, y), cr, color::TEXT_MUTED).right() + space::MD;
    }
    let facts = item.facts().join("   ·   ");
    if !facts.is_empty() {
        p.text(
            egui::pos2(x, y + space::XS),
            egui::Align2::LEFT_TOP,
            facts,
            egui::FontId::proportional(text::XS),
            color::TEXT_MUTED,
        );
    }
    y += text::XS + space::SM;

    // Ratings from whatever sources the server has. Drawn as a label and a
    // score rather than borrowed logos: those are other companies' marks.
    let ratings = item.display_ratings();
    if !ratings.is_empty() {
        y += space::SM;
        let mut rx = col;
        for r in &ratings {
            let score = ui.painter().layout_no_wrap(
                r.text.clone(),
                egui::FontId::proportional(text::SM),
                color::TEXT,
            );
            let label = ui.painter().layout_no_wrap(
                r.source.label().to_string(),
                egui::FontId::proportional(text::XS),
                DIM,
            );
            // Rotten Tomatoes' fresh/rotten state is the one case where the
            // colour carries meaning, so it is doubled by the label.
            let tint = if r.source.is_rotten_tomatoes() && !r.fresh {
                color::TEXT_MUTED
            } else {
                color::TEXT
            };
            ui.painter().galley(egui::pos2(rx, y), score.clone(), tint);
            ui.painter()
                .galley(egui::pos2(rx, y + score.size().y), label.clone(), DIM);
            rx += score.size().x.max(label.size().x) + space::XL;
        }
        y += text::SM + text::XS + space::SM;
    }
    y += space::LG;

    // Actions. Resume leads when there is progress, because that is almost
    // always what the user came back for.
    let resumable = item.view_offset.filter(|o| *o > 0);
    let labels: Vec<String> = match resumable {
        Some(off) => vec![
            format!("Resume from {}", hms(off)),
            "Play from start".into(),
        ],
        None => vec!["Play".into()],
    };
    let mut bx = col;
    for (i, label) in labels.iter().enumerate() {
        let is_primary = i == 0;
        let g = ui.painter().layout_no_wrap(
            label.clone(),
            egui::FontId::proportional(text::SM),
            color::TEXT,
        );
        // Width from the parts, not a guess: padding, icon, gap, text, padding.
        // Guessing is what pushed "Play from start" out past its own edge.
        const ICON: f32 = 16.0;
        let pad_x = space::LG;
        let w = pad_x + ICON + space::MD + g.size().x + pad_x;
        let rect = egui::Rect::from_min_size(egui::pos2(bx, y), egui::vec2(w, HIT_MIN + 6.0));
        let resp = ui.interact(
            rect,
            egui::Id::new(("preplay-action", i)),
            egui::Sense::click(),
        );
        let is_focused = focused == i;

        let fill = if is_focused {
            ACCENT
        } else if is_primary {
            ACCENT.gamma_multiply(0.22)
        } else {
            egui::Color32::from_white_alpha(26)
        };
        ui.painter().rect_filled(rect, radius::SM, fill);
        if is_focused {
            ui.painter().rect_stroke(
                rect.expand(2.0),
                radius::SM,
                egui::Stroke::new(FOCUS_RING, ACCENT),
            );
        }
        // On the filled accent the label must flip dark, or it drops to ~2:1.
        let fg = if is_focused {
            color::SURFACE
        } else {
            color::TEXT
        };
        let icon_r = egui::Rect::from_center_size(
            egui::pos2(rect.left() + pad_x + ICON / 2.0, rect.center().y),
            egui::Vec2::splat(ICON),
        );
        draw_icon(ui, icon_r, Icon::Play, fg);
        ui.painter().text(
            egui::pos2(icon_r.right() + space::MD, rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(text::SM),
            fg,
        );
        if resp.clicked() {
            tapped = Some(i);
        }
        bx = rect.right() + space::MD;
    }

    // Secondary actions as icons: they are recognisable, and spelling them out
    // would crowd the row that matters.
    let watched = item.view_count.unwrap_or(0) > 0;
    let secondary = [
        (
            Icon::Check,
            if watched {
                "Mark unwatched"
            } else {
                "Mark watched"
            },
        ),
        (Icon::Bookmark, "Watchlist"),
    ];
    for (i, (icon, tip)) in secondary.iter().enumerate() {
        let idx = labels.len() + i;
        let d = HIT_MIN + 6.0;
        let rect = egui::Rect::from_min_size(egui::pos2(bx, y), egui::vec2(d, d));
        let resp = ui
            .interact(
                rect,
                egui::Id::new(("preplay-secondary", i)),
                egui::Sense::click(),
            )
            .on_hover_text(*tip);
        let is_focused = focused == idx;
        ui.painter().rect_filled(
            rect,
            radius::SM,
            if is_focused {
                ACCENT
            } else {
                egui::Color32::from_white_alpha(26)
            },
        );
        if is_focused {
            ui.painter().rect_stroke(
                rect.expand(2.0),
                radius::SM,
                egui::Stroke::new(FOCUS_RING, ACCENT),
            );
        }
        let fg = if is_focused {
            color::SURFACE
        } else if *icon == Icon::Check && watched {
            // Already watched: the state is visible without opening anything.
            ACCENT
        } else {
            color::TEXT
        };
        draw_icon(
            ui,
            egui::Rect::from_center_size(rect.center(), egui::vec2(20.0, 20.0)),
            *icon,
            fg,
        );
        if resp.clicked() {
            tapped = Some(idx);
        }
        bx = rect.right() + space::MD;
    }
    y += HIT_MIN + 6.0 + space::LG;

    if let Some(sum) = item.summary.as_deref().filter(|s| !s.is_empty()) {
        let g = ui.painter().layout(
            sum.to_string(),
            egui::FontId::proportional(text::SM),
            color::TEXT_MUTED,
            col_w.min(760.0),
        );
        if y + g.size().y < content.bottom() {
            ui.painter()
                .galley(egui::pos2(col, y), g.clone(), color::TEXT_MUTED);
            y += g.size().y + space::LG;
        }
    }

    // Stream facts: what will actually play, and the two that can be changed
    // are rows you can select rather than captions you can only read.
    let plays = if resumable.is_some() { 2 } else { 1 };
    for (label, value) in stream_facts(item) {
        if y + HIT_MIN > content.bottom() {
            break;
        }
        // Video is fixed; audio and subtitles are selectable.
        let action_idx = match label {
            "Audio" => Some(plays + 2),
            "Subtitles" => Some(plays + 3),
            _ => None,
        };
        let row_h = if action_idx.is_some() {
            HIT_MIN
        } else {
            text::XS + space::MD
        };
        let row = egui::Rect::from_min_size(
            egui::pos2(col, y),
            egui::vec2((content.right() - col).min(460.0), row_h),
        );

        if let Some(idx) = action_idx {
            let is_focused = focused == idx;
            let resp = ui.interact(
                row,
                egui::Id::new(("preplay-track", idx)),
                egui::Sense::click(),
            );
            if is_focused || resp.hovered() {
                ui.painter().rect_filled(
                    row,
                    radius::SM,
                    if is_focused {
                        ACCENT.gamma_multiply(0.2)
                    } else {
                        egui::Color32::from_white_alpha(16)
                    },
                );
            }
            if is_focused {
                ui.painter()
                    .rect_stroke(row, radius::SM, egui::Stroke::new(1.5, ACCENT));
            }
            if resp.clicked() {
                tapped = Some(idx);
            }
            // A chevron marks the rows that open something.
            draw_icon(
                ui,
                egui::Rect::from_center_size(
                    egui::pos2(row.right() - space::LG, row.center().y),
                    egui::Vec2::splat(14.0),
                ),
                Icon::Chevron,
                if is_focused { ACCENT } else { DIM },
            );
        }

        ui.painter().text(
            egui::pos2(col + space::SM, row.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(text::XS),
            DIM,
        );
        ui.painter().text(
            egui::pos2(col + 110.0, row.center().y),
            egui::Align2::LEFT_CENTER,
            value,
            egui::FontId::proportional(text::XS),
            color::TEXT_MUTED,
        );
        y += row_h + space::XS;
    }

    // Cast below the fold. The painter wrote into absolute positions above, so
    // claim the space those writes used before adding flowed content under it.
    let used = (y - bg.top()).max(poster_rect.height() + space::XL);
    // Credits start after the play buttons and the two track rows.
    let cast0 = plays + 2 + 2;
    if !item.credits().is_empty() {
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(egui::Rect::from_min_max(
            egui::pos2(content.left(), bg.top() + used + space::LG),
            egui::pos2(content.right(), bg.bottom()),
        )));
        cast_rail(
            &mut child,
            posters,
            client,
            &item.credits(),
            focused,
            cast0,
            follow_focus,
        );
    }

    tapped
}

/// Builds the circular image mesh for a portrait.
///
/// Split out from drawing so it can be checked without a GL context: the first
/// version called `Mesh::colored_vertex`, which asserts the mesh is untextured,
/// and crashed the app the moment a cast member rendered.
fn circle_mesh(texture: egui::TextureId, centre: egui::Pos2, r: f32) -> egui::Mesh {
    let mut mesh = egui::Mesh::with_texture(texture);
    let steps = 36u32;
    mesh.vertices.push(egui::epaint::Vertex {
        pos: centre,
        uv: egui::pos2(0.5, 0.5),
        color: egui::Color32::WHITE,
    });
    for i in 0..=steps {
        let a = i as f32 / steps as f32 * std::f32::consts::TAU;
        let (sn, cs) = a.sin_cos();
        mesh.vertices.push(egui::epaint::Vertex {
            pos: centre + egui::vec2(cs * r, sn * r),
            uv: egui::pos2(0.5 + cs * 0.5, 0.5 + sn * 0.5),
            color: egui::Color32::WHITE,
        });
        if i > 0 {
            let n = mesh.vertices.len() as u32 - 1;
            mesh.add_triangle(0, n - 1, n);
        }
    }
    mesh
}

/// Faces, names and the characters they play. A circular crop is the one place
/// a round mask is right: it is a portrait, not artwork, and the shape says so.
fn cast_rail(
    ui: &mut egui::Ui,
    posters: &mut Posters,
    client: Option<&Client>,
    cast: &[plex::Tag],
    focused: usize,
    offset: usize,
    follow: bool,
) {
    section_heading(ui, "Cast & Crew");
    egui::ScrollArea::horizontal()
        .id_salt("cast")
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(ui, |ui| {
            let mut focus_rect = None;
            ui.horizontal(|ui| {
                for (i, person) in cast.iter().enumerate() {
                    let is_focused = focused == offset + i;
                    ui.vertical(|ui| {
                        let d = 96.0;
                        ui.set_max_width(d + space::SM);
                        let (rect, _) =
                            ui.allocate_exact_size(egui::vec2(d, d), egui::Sense::hover());
                        let centre = rect.center();
                        let r = d / 2.0;

                        match (person.thumb.as_deref(), client) {
                            (Some(th), Some(c)) => {
                                let key = format!("{th}@cast");
                                let url = c.image_url(th, d as u32 * 2, d as u32 * 2);
                                match posters.get(&key, &url) {
                                    Some(t) => {
                                        let t = t.clone();
                                        // egui has no circular image clip,
                                        // and a rounded rect still shows its
                                        // corners at this size.
                                        let mesh = circle_mesh(t.id(), centre, r);
                                        ui.painter().add(egui::Shape::mesh(mesh));
                                    }
                                    None => {
                                        ui.painter().circle_filled(
                                            centre,
                                            r,
                                            color::SURFACE_RAISED,
                                        );
                                    }
                                }
                            }
                            _ => {
                                // No portrait: initials beat an empty disc.
                                ui.painter().circle_filled(centre, r, color::SURFACE_RAISED);
                                let initials: String = person
                                    .tag
                                    .split_whitespace()
                                    .filter_map(|w| w.chars().next())
                                    .take(2)
                                    .collect();
                                ui.painter().text(
                                    centre,
                                    egui::Align2::CENTER_CENTER,
                                    initials,
                                    egui::FontId::proportional(text::MD),
                                    color::TEXT_DIM,
                                );
                            }
                        }

                        // A ring, like every other focusable thing in the app.
                        if is_focused {
                            ui.painter().circle_stroke(
                                centre,
                                r + 3.0,
                                egui::Stroke::new(FOCUS_RING, ACCENT),
                            );
                            focus_rect = Some(rect);
                        }

                        ui.add_space(space::SM);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&person.tag).size(text::XS).color(
                                    if is_focused {
                                        color::TEXT
                                    } else {
                                        color::TEXT_MUTED
                                    },
                                ),
                            )
                            .truncate(),
                        );
                        if let Some(role) = person.role.as_deref() {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(role).size(text::XS).color(DIM),
                                )
                                .truncate(),
                            );
                        }
                    });
                    ui.add_space(space::MD);
                }
            });
            // Keep the focused face on screen. Without this the rail never
            // follows the focus and the selection walks off the right edge.
            if let (true, Some(r)) = (follow, focus_rect) {
                ui.scroll_to_rect(r, Some(egui::Align::Center));
            }
        });
}

/// Video, audio and subtitle summary from the first media part.
fn stream_facts(item: &plex::Item) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    let Some(media) = item.media.first() else {
        return out;
    };

    let mut video = Vec::new();
    if let Some(h) = media.height {
        // Name the resolution the way people say it.
        video.push(match h {
            h if h >= 2000 => "4K".to_string(),
            h if h >= 1000 => "1080p".to_string(),
            h if h >= 700 => "720p".to_string(),
            h => format!("{h}p"),
        });
    }
    if let Some(c) = media.video_codec.as_deref() {
        video.push(c.to_uppercase());
    }
    if !video.is_empty() {
        out.push(("Video", video.join("  ")));
    }

    let part = media.parts.first();
    let audio = part
        .map(|p| {
            p.streams
                .iter()
                .filter(|s| s.stream_type == Some(2))
                .find(|s| s.selected)
                .or_else(|| p.streams.iter().find(|s| s.stream_type == Some(2)))
        })
        .unwrap_or(None);
    if let Some(a) = audio {
        out.push((
            "Audio",
            a.display_title
                .clone()
                .or_else(|| a.language.clone())
                .unwrap_or_else(|| media.audio_codec.clone().unwrap_or_default()),
        ));
    } else if let Some(c) = media.audio_codec.as_deref() {
        out.push(("Audio", c.to_uppercase()));
    }

    if let Some(p) = part {
        let subs: Vec<&Stream> = p
            .streams
            .iter()
            .filter(|s| s.stream_type == Some(3))
            .collect();
        let value = match subs.iter().find(|s| s.selected) {
            Some(s) => s
                .display_title
                .clone()
                .or_else(|| s.language.clone())
                .unwrap_or_else(|| "On".into()),
            // Say how many are available rather than just "None": it tells the
            // user whether it is worth opening the track menu during playback.
            None if !subs.is_empty() => format!("Off  ({} available)", subs.len()),
            None => "None".into(),
        };
        out.push(("Subtitles", value));
    }

    out
}

/// Detail header: the artwork carries the screen, the text explains it.
/// Describes the opened item, never the focused child — a title that changes
/// as you move down the episode list is disorienting.
fn detail_header(
    ui: &mut egui::Ui,
    posters: &mut Posters,
    client: Option<&Client>,
    item: &plex::Item,
) {
    let full = ui.available_width();

    // Backdrop behind the header, faded into the page so it reads as
    // atmosphere rather than a picture sitting in a box.
    let band = egui::vec2(full, 260.0);
    let (band_rect, _) = ui.allocate_exact_size(band, egui::Sense::hover());
    if let (Some(art), Some(c)) = (item.art.as_deref().or(item.thumb.as_deref()), client) {
        let key = format!("{art}@backdrop");
        let url = c.image_url(art, band.x as u32, band.y as u32);
        if let Some(t) = posters.get(&key, &url) {
            let t = t.clone();
            paint_cover(ui, band_rect, &t, 0.0);
        }
    }
    // Two scrims: one flat for legibility, one vertical so the image dissolves
    // into the page instead of ending on a hard edge.
    ui.painter()
        .rect_filled(band_rect, 0.0, egui::Color32::from_black_alpha(140));
    let steps = 14;
    for i in 0..steps {
        let t = i as f32 / steps as f32;
        let slice = egui::Rect::from_min_size(
            band_rect.min + egui::vec2(0.0, band.y * t),
            egui::vec2(band.x, band.y / steps as f32 + 1.0),
        );
        ui.painter().rect_filled(
            slice,
            0.0,
            egui::Color32::from_black_alpha((t * t * 255.0) as u8),
        );
    }

    // Text over the backdrop rather than below it: the band is the header.
    let pad = space::XL;
    let text_rect = band_rect.shrink2(egui::vec2(pad, pad));
    let mut cursor = text_rect.left_top() + egui::vec2(0.0, space::XL);

    if let Some(kicker) = item.grandparent_title.as_deref() {
        ui.painter().text(
            cursor,
            egui::Align2::LEFT_TOP,
            kicker,
            egui::FontId::proportional(text::SM),
            ACCENT,
        );
        cursor.y += text::SM + space::SM;
    }
    let title = ui.painter().layout(
        item.title.clone(),
        egui::FontId::proportional(text::XXL),
        color::TEXT,
        text_rect.width() * 0.65,
    );
    ui.painter().galley(cursor, title.clone(), color::TEXT);
    cursor.y += title.size().y + space::MD;

    // Facts on one line: year, runtime, episode count.
    let mut facts: Vec<String> = Vec::new();
    if let Some(y) = item.year {
        facts.push(y.to_string());
    }
    if let Some(d) = item.duration.filter(|d| *d > 0) {
        facts.push(format!("{} min", d / 60_000));
    }
    if let Some(p) = item.progress().filter(|p| *p > 0.01) {
        facts.push(format!("{}% watched", (p * 100.0) as i32));
    }
    if !facts.is_empty() {
        ui.painter().text(
            cursor,
            egui::Align2::LEFT_TOP,
            facts.join("   ·   "),
            egui::FontId::proportional(text::XS),
            color::TEXT_MUTED,
        );
        cursor.y += text::XS + space::MD;
    }

    if let Some(sum) = item.summary.as_deref().filter(|s| !s.is_empty()) {
        // Clamped to the band: an overlong synopsis would run past the
        // backdrop and onto the episode list.
        let room = (text_rect.bottom() - cursor.y).max(0.0);
        if room > text::XS {
            let g = ui.painter().layout(
                sum.to_string(),
                egui::FontId::proportional(text::XS),
                color::TEXT_MUTED,
                text_rect.width() * 0.6,
            );
            if g.size().y <= room {
                ui.painter().galley(cursor, g, color::TEXT_MUTED);
            }
        }
    }
}

fn clock(ts: i64) -> String {
    // Portugal is UTC in winter; a tz crate is not worth it for one row.
    let s = ts.rem_euclid(86_400);
    format!("{:02}:{:02}", s / 3600, (s % 3600) / 60)
}

fn live_now_panel(
    ui: &mut egui::Ui,
    posters: &mut Posters,
    client: Option<&Client>,
    ch: &plex::Item,
) {
    let rect = ui.max_rect();
    ui.painter()
        .rect_filled(rect, radius::LG, color::SURFACE_RAISED);
    let art_h = (rect.height() * 0.52).min(280.0);
    let art = egui::Rect::from_min_size(rect.min, egui::vec2(rect.width(), art_h));
    match (ch.art.as_deref().or(ch.thumb.as_deref()), client) {
        (Some(src), Some(c)) => {
            let url = c.image_url(src, art.width() as u32 * 2, art.height() as u32 * 2);
            if let Some(t) = posters.get(&format!("{src}@live"), &url) {
                let t = t.clone();
                paint_cover(ui, art, &t, radius::LG);
            }
        }
        _ => {}
    };
    gradient(
        ui,
        egui::Rect::from_min_max(
            egui::pos2(art.left(), art.bottom() - 80.0),
            art.max,
        ),
        Axis::Vertical,
        [egui::Color32::TRANSPARENT, color::SURFACE_RAISED],
    );
    let mut y = art.bottom() + space::LG;
    let x = rect.left() + space::LG;
    ui.painter().text(
        egui::pos2(x, y),
        egui::Align2::LEFT_TOP,
        "Now Playing",
        egui::FontId::proportional(text::XS),
        color::TEXT_MUTED,
    );
    y += text::XS + space::SM;
    ui.painter().text(
        egui::pos2(x, y),
        egui::Align2::LEFT_TOP,
        &ch.title,
        egui::FontId::proportional(text::LG),
        color::TEXT,
    );
    y += text::LG + space::MD;
    if let Some(sum) = ch.summary.as_deref().filter(|s| !s.is_empty()) {
        let w = rect.width() - 2.0 * space::LG;
        let g = ui.painter().layout(
            sum.to_string(),
            egui::FontId::proportional(text::XS),
            color::TEXT_MUTED,
            w,
        );
        let text = clamp_lines(sum, &g, 4);
        let g = ui.painter().layout(
            text,
            egui::FontId::proportional(text::XS),
            color::TEXT_MUTED,
            w,
        );
        ui.painter()
            .galley(egui::pos2(x, y), g, color::TEXT_MUTED);
        y += text::XS * 5.0;
    }
    if let Some((start, end)) = ch.airing() {
        ui.painter().text(
            egui::pos2(x, rect.bottom() - space::LG - text::SM),
            egui::Align2::LEFT_BOTTOM,
            format!("{}   ·   {}", clock(start), clock(end)),
            egui::FontId::proportional(text::SM),
            color::TEXT,
        );
        let _ = y;
    }
}

/// One channel card: logo + name. The programme lives in the now-playing pane.
fn channel_row(
    ui: &mut egui::Ui,
    posters: &mut Posters,
    client: Option<&Client>,
    ch: &plex::Item,
    next: Option<&plex::Item>,
    focused: bool,
) -> (bool, egui::Rect) {
    let h = 112.0;
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), h), egui::Sense::click());

    let pressed = resp.is_pointer_button_down_on();
    let (fill, stroke) = if pressed {
        (ACCENT.gamma_multiply(0.4), ACCENT)
    } else if focused {
        (ACCENT.gamma_multiply(0.15), ACCENT)
    } else if resp.hovered() {
        (color::SURFACE_HOVER, color::BORDER_STRONG)
    } else {
        (PANEL, color::BORDER)
    };
    ui.painter().rect_filled(rect, radius::SM, fill);
    ui.painter()
        .rect_stroke(rect, radius::SM, egui::Stroke::new(1.0, stroke));

    // Square box, image contained (not stretched). Channel marks are wide
    // or tall; forcing one size squashed them.
    let box_sz = 80.0;
    let logo = egui::Rect::from_center_size(
        egui::pos2(rect.left() + space::MD + box_sz / 2.0, rect.center().y),
        egui::vec2(box_sz, box_sz),
    );
    match (ch.channel_logo().or(ch.thumb.as_deref()), client) {
        (Some(src), Some(c)) => {
            let key = format!("{src}@channel");
            let url = c.image_url(src, 160, 160);
            match posters.get(&key, &url) {
                Some(t) => {
                    let t = t.clone();
                    let tex = t.size_vec2();
                    let scale = (box_sz / tex.x.max(1.0)).min(box_sz / tex.y.max(1.0));
                    let dest = egui::Rect::from_center_size(logo.center(), tex * scale);
                    ui.painter().rect_filled(logo, radius::XS, color::SURFACE);
                    egui::Image::new(&t)
                        .fit_to_exact_size(dest.size())
                        .paint_at(ui, dest);
                }
                None => {
                    ui.painter().rect_filled(logo, radius::XS, color::SURFACE);
                }
            }
        }
        _ => {
            ui.painter().rect_filled(logo, radius::XS, color::SURFACE);
        }
    }

    let mut x = logo.right() + space::MD;
    if let Some(num) = ch.channel_number() {
        ui.painter().text(
            egui::pos2(x, rect.min.y + 18.0),
            egui::Align2::LEFT_CENTER,
            num,
            egui::FontId::monospace(text::SM),
            if focused { ACCENT } else { color::TEXT_MUTED },
        );
        x += 44.0;
    }

    let ch_name = ch.channel_name().unwrap_or("");
    let show = ch
        .grandparent_title
        .as_deref()
        .filter(|s| !s.is_empty() && *s != ch.title);
    let programme = match show {
        Some(s) => format!("{s} — {}", ch.title),
        None => ch.title.clone(),
    };

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let airing = ch.airing();
    let time_line = airing.map(|(start, end)| {
        let left = ((end - now).max(0) / 60) as i64;
        let left = if left >= 60 {
            format!("{}h {:02}m left", left / 60, left % 60)
        } else {
            format!("{left}m left")
        };
        format!("{}–{}  ·  {left}", clock(start), clock(end))
    });

    let time_font = egui::FontId::proportional(text::XS);
    let time_g = time_line.as_ref().map(|t| {
        ui.painter()
            .layout_no_wrap(t.clone(), time_font.clone(), color::TEXT_MUTED)
    });
    let next_s = next.map(|n| {
        let when = n.airing().map(|(s, _)| clock(s)).unwrap_or_default();
        format!("Next {when}  {}", n.title)
    });
    let next_g = next_s.as_ref().map(|s| {
        ui.painter()
            .layout_no_wrap(s.clone(), time_font.clone(), DIM)
    });
    let bar_w = 120.0;
    let right_w = time_g
        .as_ref()
        .map(|g| g.size().x)
        .unwrap_or(0.0)
        .max(next_g.as_ref().map(|g| g.size().x).unwrap_or(0.0))
        .max(bar_w)
        .min((rect.right() - x - space::LG * 2.0).max(80.0));
    let right_x = rect.right() - space::MD;
    let text_w = (right_x - right_w - space::MD - x).max(40.0);

    ui.painter().text(
        egui::pos2(x, rect.min.y + 16.0),
        egui::Align2::LEFT_CENTER,
        ch_name,
        egui::FontId::proportional(text::XS),
        DIM,
    );
    {
        let font = egui::FontId::proportional(text::SM);
        let mut job = egui::text::LayoutJob::simple_singleline(
            programme,
            font,
            if focused {
                color::TEXT
            } else {
                color::TEXT_MUTED
            },
        );
        job.wrap.max_width = text_w;
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = false;
        let g = ui.painter().layout_job(job);
        ui.painter().galley(egui::pos2(x, rect.min.y + 26.0), g, color::TEXT);
    }
    if let Some(sum) = ch.summary.as_deref().filter(|s| !s.is_empty()) {
        let one = sum.replace('\n', " ");
        let font = egui::FontId::proportional(text::XS);
        let mut job = egui::text::LayoutJob::simple_singleline(one, font, DIM);
        job.wrap.max_width = text_w;
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = false;
        let g = ui.painter().layout_job(job);
        ui.painter()
            .galley(egui::pos2(x, rect.min.y + 52.0), g, DIM);
    }

    if let Some(g) = time_g {
        ui.painter().galley(
            egui::pos2(right_x - g.size().x, rect.min.y + 12.0),
            g,
            color::TEXT_MUTED,
        );
    }
    if let Some((start, end)) = airing {
        if end > start {
            let frac = ((now - start) as f32 / (end - start) as f32).clamp(0.0, 1.0);
            let track = egui::Rect::from_min_max(
                egui::pos2(right_x - bar_w, rect.min.y + 34.0),
                egui::pos2(right_x, rect.min.y + 38.0),
            );
            ui.painter()
                .rect_filled(track, 2.0, egui::Color32::from_white_alpha(40));
            let fill_w = (track.width() * frac).max(if frac > 0.0 { 2.0 } else { 0.0 });
            ui.painter().rect_filled(
                egui::Rect::from_min_size(track.min, egui::vec2(fill_w, track.height())),
                2.0,
                ACCENT,
            );
        }
    }
    if let Some(g) = next_g {
        ui.painter().galley(
            egui::pos2(right_x - g.size().x.min(right_w), rect.min.y + 48.0),
            g,
            DIM,
        );
    }

    ui.add_space(space::SM);
    (resp.clicked(), rect)
}

/// Episode row: still, number, title, synopsis. A bare text row tells you
/// nothing about an episode you have not seen.
fn episode_row(
    ui: &mut egui::Ui,
    posters: &mut Posters,
    client: Option<&Client>,
    item: &plex::Item,
    focused: bool,
) -> (bool, egui::Rect) {
    let still = egui::vec2(160.0, 90.0);
    let h = still.y + space::LG;
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), h), egui::Sense::click());

    let (fill, stroke) = if focused {
        (ACCENT.gamma_multiply(0.15), ACCENT)
    } else if resp.hovered() {
        (color::SURFACE_HOVER, color::BORDER_STRONG)
    } else {
        (PANEL, color::BORDER)
    };
    ui.painter().rect_filled(rect, radius::SM, fill);
    ui.painter()
        .rect_stroke(rect, radius::SM, egui::Stroke::new(1.0, stroke));

    let art = egui::Rect::from_min_size(rect.min + egui::vec2(space::SM, space::SM), still);
    match (item.thumb.as_deref(), client) {
        (Some(thumb), Some(c)) => {
            let key = format!("{thumb}@{}x{}", still.x as u32, still.y as u32);
            let url = c.image_url(thumb, still.x as u32 * 2, still.y as u32 * 2);
            match posters.get(&key, &url) {
                Some(t) => {
                    let t = t.clone();
                    paint_cover(ui, art, &t, radius::XS);
                }
                None => {
                    ui.painter().rect_filled(art, radius::XS, color::SURFACE);
                }
            }
        }
        _ => {
            ui.painter().rect_filled(art, radius::XS, color::SURFACE);
        }
    }

    // Watched progress on the still itself, where the eye already is.
    if let Some(p) = item.progress().filter(|p| *p > 0.01) {
        let track = egui::Rect::from_min_size(
            art.left_bottom() - egui::vec2(0.0, 4.0),
            egui::vec2(art.width(), 4.0),
        );
        ui.painter()
            .rect_filled(track, 0.0, egui::Color32::from_black_alpha(190));
        ui.painter().rect_filled(
            egui::Rect::from_min_size(track.min, egui::vec2(track.width() * p, 4.0)),
            0.0,
            ACCENT,
        );
    }

    let tx = art.right_top() + egui::vec2(space::LG, 0.0);
    let num = item.index.map(|n| format!("{n}.  ")).unwrap_or_default();
    ui.painter().text(
        tx,
        egui::Align2::LEFT_TOP,
        format!("{num}{}", item.title),
        egui::FontId::proportional(text::SM),
        if focused {
            color::TEXT
        } else {
            color::TEXT_MUTED
        },
    );
    if let Some(sum) = item.summary.as_deref().filter(|s| !s.is_empty()) {
        let g = ui.painter().layout(
            sum.to_string(),
            egui::FontId::proportional(text::XS),
            DIM,
            (rect.right() - tx.x - space::LG).max(50.0),
        );
        // Only what fits beside the still; no overflow onto the next row.
        let room = art.bottom() - (tx.y + text::SM + space::SM);
        if g.size().y <= room {
            ui.painter()
                .galley(tx + egui::vec2(0.0, text::SM + space::SM), g, DIM);
        }
    }

    ui.add_space(space::SM);
    (resp.clicked(), rect)
}

/// Shortens `text` to at most `max` laid-out lines, cutting on a word boundary
/// and adding an ellipsis.
///
/// Clipping the galley by height instead slices the last line through the
/// middle of its letters, which reads as broken rather than shortened.
fn clamp_lines(text: &str, galley: &egui::Galley, max: usize) -> String {
    if galley.rows.len() <= max {
        return text.to_string();
    }
    // Count the characters the kept rows hold, then cut there. Row glyphs carry
    // no byte offsets, so the character count is the reliable bridge back.
    let kept: usize = galley.rows.iter().take(max).map(|r| r.glyphs.len()).sum();
    let mut at = text
        .char_indices()
        .nth(kept.saturating_sub(1))
        .map(|(i, c)| i + c.len_utf8())
        .unwrap_or(text.len());
    // Back up to the last space so a word is never split.
    if let Some(space) = text[..at].rfind(char::is_whitespace) {
        if space > at / 2 {
            at = space;
        }
    }
    let cut = text[..at]
        .trim_end()
        .trim_end_matches([',', '.', ';', ':', '-']);
    format!("{cut}…")
}

/// The UV window that crops `texture` to fill `target` without distorting it.
///
/// `fit_to_exact_size` stretches the image to the box, so artwork whose aspect
/// differs from the box comes out squashed. This picks the centre crop instead,
/// which is what every card and backdrop in the app wants.
fn cover_uv(texture: egui::Vec2, target: egui::Vec2) -> egui::Rect {
    if texture.x <= 0.0 || texture.y <= 0.0 || target.x <= 0.0 || target.y <= 0.0 {
        return egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0));
    }
    let scale = (target.x / texture.x).max(target.y / texture.y);
    let shown = egui::vec2(
        (target.x / (texture.x * scale)).min(1.0),
        (target.y / (texture.y * scale)).min(1.0),
    );
    egui::Rect::from_center_size(egui::pos2(0.5, 0.5), shown)
}

/// Paints `texture` filling `rect`, cropped rather than stretched.
fn paint_cover(ui: &egui::Ui, rect: egui::Rect, texture: &egui::TextureHandle, rounding: f32) {
    egui::Image::new(texture)
        .uv(cover_uv(texture.size_vec2(), rect.size()))
        .fit_to_exact_size(rect.size())
        .rounding(rounding)
        .paint_at(ui, rect);
}

/// The navigation bar: brand mark, then one pill per destination. The pill
/// holding the focus is filled; the current screen's is outlined.
fn top_bar(ctx: &egui::Context, nav: &Nav, selected: Option<usize>) -> Option<usize> {
    let entries = nav.sidebar_entries();
    let current = nav.current_entry();
    let mut clicked = None;
    let mut av_rect = None;
    let search = entries.len();
    let profile = search + 1;

    egui::TopBottomPanel::top("topbar")
        .frame(
            egui::Frame::none()
                .fill(egui::Color32::TRANSPARENT)
                .inner_margin(egui::Margin::symmetric(space::XL, space::MD)),
        )
        .show(ctx, |ui| {
            const BAR: f32 = 48.0;
            ui.horizontal(|ui| {
                // The whole left group rides in one floating capsule. Measuring
                // it first means the pill backgrounds sit inside the capsule
                // instead of floating loose on the artwork.
                let start = ui.cursor().min;
                // Entry 0 is Home: it becomes the disc at the head. The rest
                // of the list are the pills. Settings lives under the avatar.
                let pills: Vec<(usize, &String)> = entries
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| *i != 0)
                    .collect();
                let mut widths: Vec<f32> = Vec::with_capacity(pills.len());
                for (_, name) in pills.iter() {
                    let g = ui.painter().layout_no_wrap(
                        (*name).clone(),
                        egui::FontId::proportional(text::SM),
                        color::TEXT,
                    );
                    widths.push(g.size().x + 2.0 * space::LG);
                }
                let mark_w = BAR + space::SM;
                let capsule_w = space::SM
                    + mark_w
                    + widths.iter().sum::<f32>()
                    + space::SM * pills.len() as f32;
                let capsule = egui::Rect::from_min_size(start, egui::vec2(capsule_w, BAR));
                ui.painter().rect_filled(
                    capsule,
                    radius::PILL,
                    egui::Color32::from_black_alpha(150),
                );
                ui.painter().rect_stroke(
                    capsule,
                    radius::PILL,
                    egui::Stroke::new(1.0, egui::Color32::from_white_alpha(20)),
                );

                // Home is the disc at the head, with the wordmark beside it.
                let mark = egui::Rect::from_center_size(
                    egui::pos2(capsule.left() + space::SM + BAR / 2.0, capsule.center().y),
                    egui::Vec2::splat(BAR - space::SM),
                );
                let home_focused = selected == Some(0);
                let home_resp =
                    ui.interact(mark, egui::Id::new("navhome"), egui::Sense::click());
                ui.painter().circle_filled(
                    mark.center(),
                    mark.width() / 2.0,
                    if home_focused || current == Some(0) {
                        ACCENT
                    } else {
                        color::SURFACE_RAISED
                    },
                );
                if home_focused {
                    ui.painter().circle_stroke(
                        mark.center(),
                        mark.width() / 2.0 + 3.0,
                        egui::Stroke::new(2.0, ACCENT),
                    );
                }
                draw_icon(
                    ui,
                    mark.shrink(mark.width() * 0.3),
                    Icon::Home,
                    if home_focused || current == Some(0) {
                        color::SURFACE
                    } else {
                        color::TEXT
                    },
                );
                if home_resp.clicked() {
                    clicked = Some(0);
                }
                // No mark beside the home disc: the logo belongs on the login
                // screen, and the bar reads cleaner without it.

                let mut x = capsule.left() + space::SM + mark_w;
                for (n, (i, name)) in pills.iter().enumerate() {
                    let (i, name) = (*i, *name);
                    let w = widths[n];
                    let focused = selected == Some(i);
                    let here = current == Some(i);
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(x, capsule.top() + 6.0),
                        egui::vec2(w, BAR - 12.0),
                    );
                    let resp = ui.interact(
                        rect,
                        egui::Id::new(("navpill", i)),
                        egui::Sense::click(),
                    );
                    if focused {
                        ui.painter().rect_filled(rect, radius::PILL, ACCENT);
                    } else if here || resp.hovered() {
                        ui.painter().rect_filled(
                            rect,
                            radius::PILL,
                            egui::Color32::from_white_alpha(26),
                        );
                    }
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        name,
                        egui::FontId::proportional(text::SM),
                        if focused { color::SURFACE } else { color::TEXT },
                    );
                    if resp.clicked() {
                        clicked = Some(i);
                    }
                    x = rect.right() + space::SM;
                }
                ui.allocate_rect(capsule, egui::Sense::hover());

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let name = nav.profile.clone().unwrap_or_default();
                    let (av, av_resp) =
                        ui.allocate_exact_size(egui::Vec2::splat(BAR), egui::Sense::click());
                    av_rect = Some(av);
                    let av_on = selected == Some(profile);
                    ui.painter().circle_filled(
                        av.center(),
                        BAR / 2.0,
                        if av_on {
                            ACCENT
                        } else {
                            color::SURFACE_RAISED
                        },
                    );
                    if av_on {
                        ui.painter().circle_stroke(
                            av.center(),
                            BAR / 2.0 + 3.0,
                            egui::Stroke::new(2.0, ACCENT),
                        );
                    }
                    ui.painter().text(
                        av.center(),
                        egui::Align2::CENTER_CENTER,
                        name.chars()
                            .next()
                            .map(|c| c.to_uppercase().to_string())
                            .unwrap_or_default(),
                        egui::FontId::proportional(text::MD),
                        if av_on { color::SURFACE } else { color::TEXT },
                    );
                    if av_resp.clicked() {
                        clicked = Some(profile);
                    }
                    ui.add_space(space::SM);
                    if bar_button(ui, Icon::Search, BAR, selected == Some(search)) {
                        clicked = Some(search);
                    }
                });
            });
        });
    if let (Some(av), Some(row)) = (av_rect, nav.profile_menu) {
        let w = 200.0;
        let pos = egui::pos2(av.right() - w, av.bottom() + space::SM);
        egui::Area::new("profile-menu".into())
            .fixed_pos(pos)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                let menu = egui::Rect::from_min_size(pos, egui::vec2(w, HIT_MIN * 2.0));
                ui.allocate_rect(menu, egui::Sense::hover());
                ui.painter()
                    .rect_filled(menu, radius::SM, color::SURFACE_RAISED);
                ui.painter().rect_stroke(
                    menu,
                    radius::SM,
                    egui::Stroke::new(1.0, color::BORDER_STRONG),
                );
                for (i, label) in ["Settings", "Sign out"].iter().enumerate() {
                    let r = egui::Rect::from_min_size(
                        egui::pos2(menu.left(), menu.top() + HIT_MIN * i as f32),
                        egui::vec2(w, HIT_MIN),
                    );
                    let resp = ui.interact(
                        r,
                        egui::Id::new(("profile-menu-row", i)),
                        egui::Sense::click(),
                    );
                    if row == i {
                        ui.painter()
                            .rect_filled(r, radius::SM, ACCENT.gamma_multiply(0.35));
                    }
                    ui.painter().text(
                        egui::pos2(r.left() + space::LG, r.center().y),
                        egui::Align2::LEFT_CENTER,
                        *label,
                        egui::FontId::proportional(text::SM),
                        if row == i {
                            color::TEXT
                        } else {
                            color::TEXT_MUTED
                        },
                    );
                    if resp.clicked() {
                        clicked = Some(profile + 1 + i);
                    }
                }
            });
    }
    clicked
}

/// The app icon, decoded once and kept in egui's own texture cache. It is
/// baked into the binary, so there is nothing to fetch and nothing to fail.
fn app_logo(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    use std::sync::OnceLock;
    static LOGO: OnceLock<Option<egui::TextureHandle>> = OnceLock::new();
    LOGO.get_or_init(|| {
        const PNG: &[u8] = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/icon.png"
        ));
        let img = image::load_from_memory(PNG).ok()?;
        // The source is 1240px square; the bar draws it at 36.
        let img = img.resize_exact(128, 128, image::imageops::FilterType::Lanczos3);
        let mut rgba = img.to_rgba8();
        // The source is a square app tile with its own black plate. Cutting it
        // to a disc drops the backdrop so it sits on the bar, not in a box.
        let (w, h) = rgba.dimensions();
        let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
        let r = cx.min(cy);
        for (x, y, px) in rgba.enumerate_pixels_mut() {
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            // One pixel of feather, or the rim reads as jagged at this size.
            let a = ((r - d) / 1.5).clamp(0.0, 1.0);
            px.0[3] = (px.0[3] as f32 * a) as u8;
        }
        let size = [w as usize, h as usize];
        Some(ctx.load_texture(
            "app-logo",
            egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()),
            egui::TextureOptions::LINEAR,
        ))
    })
    .clone()
}

/// A round action in the nav bar, outside the capsule.
fn bar_button(ui: &mut egui::Ui, icon: Icon, d: f32, focused: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(egui::Vec2::splat(d), egui::Sense::click());
    ui.painter().circle_filled(
        rect.center(),
        d / 2.0,
        if focused {
            ACCENT
        } else if resp.hovered() {
            egui::Color32::from_white_alpha(40)
        } else {
            egui::Color32::from_black_alpha(150)
        },
    );
    draw_icon(
        ui,
        egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(d * 0.42)),
        icon,
        if focused { color::SURFACE } else { color::TEXT },
    );
    resp.clicked()
}

/// An outlined box holding one short label, such as an age rating.
///
/// Built from the text's real measured size with equal padding on both sides.
/// Guessing the width from the font size leaves the label touching one edge,
/// and offsetting the text by a fixed amount puts it off the vertical centre.
fn label_box(ui: &egui::Ui, at: egui::Pos2, text_: &str, color: egui::Color32) -> egui::Rect {
    let g = ui.painter().layout_no_wrap(
        text_.to_string(),
        egui::FontId::proportional(text::XS),
        color,
    );
    let rect = egui::Rect::from_min_size(
        at,
        egui::vec2(g.size().x + space::MD * 2.0, g.size().y + space::SM),
    );
    ui.painter().rect_stroke(
        rect,
        radius::XS,
        egui::Stroke::new(1.0, color::BORDER_STRONG),
    );
    ui.painter().galley(
        egui::pos2(rect.left() + space::MD, rect.center().y - g.size().y / 2.0),
        g,
        color,
    );
    rect
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Axis {
    Horizontal,
    Vertical,
}

/// A smooth gradient from `colors[0]` to `colors[1]`.
///
/// One quad with interpolated vertex colours. The obvious alternative — a run
/// of rectangles each a step more opaque — bands visibly, because the steps are
/// quantised to 8-bit alpha and the eye catches every boundary.
fn gradient(ui: &egui::Ui, rect: egui::Rect, axis: Axis, colors: [egui::Color32; 2]) {
    let [a, b] = colors;
    let (c0, c1, c2, c3) = match axis {
        // top-left, top-right, bottom-right, bottom-left
        Axis::Horizontal => (a, b, b, a),
        Axis::Vertical => (a, a, b, b),
    };
    let mut mesh = egui::Mesh::default();
    for (pos, color) in [
        (rect.left_top(), c0),
        (rect.right_top(), c1),
        (rect.right_bottom(), c2),
        (rect.left_bottom(), c3),
    ] {
        mesh.colored_vertex(pos, color);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    ui.painter().add(egui::Shape::mesh(mesh));
}

/// The focused item, filling the top of the screen: artwork on the right,
/// facts on the left, the image dissolving into the page between them.
///
/// It tracks the focus instead of sitting still, so a rail is a preview strip
/// for the panel above it rather than a list you commit to blind.
fn hero(ui: &mut egui::Ui, posters: &mut Posters, client: Option<&Client>, item: &plex::Item) {
    // Full bleed: the backdrop covers the whole content area and the rails
    // scroll over its lower half. A boxed panel is what made the screen read
    // as an app window rather than a TV app.
    let rect = ui.max_rect();
    let w = rect.width();
    let h = rect.height();
    let art = rect;

    if let (Some(src), Some(c)) = (item.art.as_deref().or(item.thumb.as_deref()), client) {
        let key = format!("{src}@hero");
        let url = c.image_url(src, w as u32, h as u32);
        if let Some(t) = posters.get(&key, &url) {
            let t = t.clone();
            paint_cover(ui, art, &t, 0.0);
        }
    }

    // Text reads on the right, rails run along the left, so the artwork is
    // darkened on the left and the page fades up from the bottom.
    gradient(
        ui,
        egui::Rect::from_min_size(art.min, egui::vec2(w * 0.72, h)),
        Axis::Horizontal,
        [color::SURFACE, egui::Color32::TRANSPARENT],
    );
    // One long ramp from the text block down to the foot: by the bottom of
    // the screen the artwork has gone to the page colour, so rail captions
    // stay legible without a hard edge anywhere.
    gradient(
        ui,
        egui::Rect::from_min_max(
            egui::pos2(rect.left(), rect.top() + h * 0.22),
            egui::pos2(rect.right(), rect.top() + h * 0.80),
        ),
        Axis::Vertical,
        [color::SURFACE.gamma_multiply(0.0), color::SURFACE],
    );
    ui.painter().rect_filled(
        egui::Rect::from_min_max(egui::pos2(rect.left(), rect.top() + h * 0.80), rect.max),
        0.0,
        color::SURFACE,
    );
    // A scrim under the text column. Artwork can be bright — white type on a
    // white poster is unreadable, and no drop shadow rescues it. It runs the
    // full height so no band is left unveiled where it ends.
    gradient(
        ui,
        egui::Rect::from_min_max(
            egui::pos2(rect.right() - w * 0.58, rect.top()),
            egui::pos2(rect.right(), rect.bottom()),
        ),
        Axis::Horizontal,
        [
            egui::Color32::TRANSPARENT,
            egui::Color32::from_black_alpha(210),
        ],
    );
    // No solid foot: the artwork runs the full height of the page and simply
    // gets darker the further down it goes, so the rails sit on a backdrop
    // rather than on a black panel pasted over one.

    let pad = space::XXL;
    let text_w = w * 0.42;
    // Right-hand column, clear of the nav bar above it. The block has to end
    // before the rails begin, or its last line is cut by their backdrop.
    let right = rect.right() - pad;
    let mut y = rect.top() + h * 0.08;
    let p = ui.painter();

    // Genres lead, as a quiet accent line above the title.
    let genres: Vec<&str> = item.genres.iter().take(2).map(|g| g.tag.as_str()).collect();
    if !genres.is_empty() {
        p.text(
            egui::pos2(right, y),
            egui::Align2::RIGHT_TOP,
            genres.join(" , "),
            egui::FontId::proportional(text::XS),
            ACCENT,
        );
        y += text::XS + space::SM;
    }

    // A long title at 48px eats the panel, so the size steps down once rather
    // than wrapping to three lines.
    let size = if item.title.chars().count() > 26 {
        text::XXL
    } else {
        text::HERO
    };
    let title = p.layout(
        item.title.clone(),
        egui::FontId::proportional(size),
        color::TEXT,
        text_w,
    );
    // A soft drop shadow under the title: artwork behind it is unpredictable,
    // and this keeps it readable without a box.
    let tx = right - title.size().x;
    p.galley(
        egui::pos2(tx + 1.0, y + 2.0),
        title.clone(),
        egui::Color32::from_black_alpha(160),
    );
    p.galley(egui::pos2(tx, y), title.clone(), color::TEXT);
    y += title.size().y + space::MD;

    // One right-aligned run of facts. Boxes and chips on a right-hand column
    // have to be measured backwards, and the information is the same.
    let mut parts: Vec<String> = Vec::new();
    if item.view_count.unwrap_or(0) > 0 {
        parts.push("Watched".into());
    }
    if let Some(cr) = item.content_rating.as_deref() {
        parts.push(cr.to_string());
    }
    parts.extend(item.facts());
    if !parts.is_empty() {
        ui.painter().text(
            egui::pos2(right, y),
            egui::Align2::RIGHT_TOP,
            parts.join("   ·   "),
            egui::FontId::proportional(text::XS),
            color::TEXT_MUTED,
        );
    }
    y += text::XS + space::LG;

    if let Some(sum) = item.summary.as_deref().filter(|s| !s.is_empty()) {
        // Truncate to whole lines. Clipping by height cuts the last line
        // through the middle of its letters, which is what makes it look
        // broken rather than shortened.
        let g = ui.painter().layout(
            sum.to_string(),
            egui::FontId::proportional(text::XS),
            color::TEXT_MUTED,
            text_w,
        );
        // Two lines: the rails start close under this block, and a third line
        // would run into them.
        const MAX_LINES: usize = 2;
        let text = clamp_lines(sum, &g, MAX_LINES);
        let mut job = egui::text::LayoutJob::simple(
            text,
            egui::FontId::proportional(text::XS),
            color::TEXT_MUTED,
            text_w,
        );
        job.halign = egui::Align::Max;
        let g = ui.painter().layout_job(job);
        ui.painter()
            .galley(egui::pos2(right, y), g, color::TEXT_MUTED);
    }
}

/// One horizontal row of artwork under a heading. Rails are how a media
/// library is actually browsed: the artwork is the interface, and a row you
/// scan sideways shows far more of a library than a wrapped grid of labels.
#[allow(clippy::too_many_arguments)]
fn rail(
    ui: &mut egui::Ui,
    posters: &mut Posters,
    client: Option<&Client>,
    title: &str,
    items: &[plex::Item],
    focused: usize,
    offset: usize,
    shape: CardShape,
    follow: bool,
) -> (Option<usize>, Option<egui::Rect>) {
    let mut tapped = None;
    let mut focus_rect = None;

    ui.horizontal(|ui| {
        ui.add_space(space::XL);
        section_heading(ui, title);
    });
    // Each rail scrolls on its own: a library is longer than the screen, and
    // the row should run off the edge rather than wrap into a block.
    // Inset the first and last card: flush against the window radius clips
    // the focus ring and the artwork.
    egui::ScrollArea::horizontal()
        .id_salt(title.to_string())
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(space::XL);
                for (i, it) in items.iter().enumerate() {
                    let is_focused = focused == offset + i;
                    let (clicked, rect) =
                        poster(ui, posters, client, it, is_focused, shape, art_size(shape));
                    if clicked {
                        tapped = Some(offset + i);
                    }
                    if is_focused {
                        focus_rect = Some(rect);
                        // Keep the focused poster inside its own rail, but only
                        // on the frame the focus moved: every frame would fight
                        // anyone scrolling the row by hand.
                        if follow {
                            ui.scroll_to_rect(rect, Some(egui::Align::Center));
                        }
                    }
                }
                ui.add_space(space::XL);
            });
        });
    ui.add_space(space::XL);
    (tapped, focus_rect)
}

/// Section title with a short accent rule. Repeating one heading treatment is
/// what makes separate screens feel like one product.
fn section_heading(ui: &mut egui::Ui, text_: &str) {
    // A rail heading is a label, not a banner: the accent bar on every one of
    // them turned the page into a column of stripes. Size and weight carry
    // the hierarchy instead.
    ui.label(
        egui::RichText::new(text_)
            .size(text::LG)
            .strong()
            .color(color::TEXT),
    );
    ui.add_space(space::MD);
}

/// One key of the PIN pad.
fn keypad_key(ui: &mut egui::Ui, label: &str, focused: bool, size: f32) -> bool {
    let (rect, resp) =
        ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::click());
    let (fill, stroke) = if resp.is_pointer_button_down_on() {
        (ACCENT.gamma_multiply(0.45), ACCENT)
    } else if focused {
        (ACCENT.gamma_multiply(0.18), ACCENT)
    } else if resp.hovered() {
        (color::SURFACE_HOVER, color::BORDER_STRONG)
    } else {
        (PANEL, color::BORDER)
    };
    ui.painter().rect_filled(rect, radius::SM, fill);
    ui.painter()
        .rect_stroke(rect, radius::SM, egui::Stroke::new(1.5, stroke));
    let fg = if focused { color::TEXT } else { color::TEXT_MUTED };
    if label.is_empty() {
        // Backspace: an arrow into a notched tag, with the x in it.
        let c = rect.center();
        let r = size * 0.22;
        let s = egui::Stroke::new(STROKE, fg);
        let p = ui.painter();
        let tip = c + egui::vec2(-r * 1.25, 0.0);
        let top = c + egui::vec2(-r * 0.35, -r * 0.75);
        let bot = c + egui::vec2(-r * 0.35, r * 0.75);
        let right = c + egui::vec2(r * 1.2, 0.0);
        p.add(egui::Shape::closed_line(
            vec![
                tip,
                top,
                egui::pos2(right.x, top.y),
                egui::pos2(right.x, bot.y),
                bot,
            ],
            s,
        ));
        let d = r * 0.3;
        p.line_segment([c + egui::vec2(-d, -d), c + egui::vec2(d * 1.6, d)], s);
        p.line_segment([c + egui::vec2(-d, d), c + egui::vec2(d * 1.6, -d)], s);
    } else {
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            label,
            egui::FontId::proportional(if label.len() > 1 { text::MD } else { text::XL }),
            fg,
        );
    }
    resp.clicked()
}

/// One profile: a round avatar, the name under it, and badges for the owner
/// and for a profile that needs a PIN.
fn profile_tile(
    ui: &mut egui::Ui,
    posters: &mut Posters,
    user: &plex::HomeUser,
    focused: bool,
    tile: f32,
) -> (bool, egui::Rect) {
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(tile, tile + 44.0), egui::Sense::click());
    let d = tile - 2.0 * space::MD;
    let centre = egui::pos2(rect.center().x, rect.min.y + space::SM + d / 2.0);
    let r = d / 2.0;

    // The focus ring is the whole affordance here: there is no row to tint.
    if focused {
        ui.painter()
            .circle_stroke(centre, r + 5.0, egui::Stroke::new(3.0, ACCENT));
    }

    let drawn = match user.thumb.as_deref() {
        Some(src) => {
            let key = format!("{src}@profile");
            match posters.get(&key, src) {
                Some(t) => {
                    let mesh = circle_mesh(t.id(), centre, r);
                    ui.painter().add(egui::Shape::mesh(mesh));
                    true
                }
                None => false,
            }
        }
        None => false,
    };
    if !drawn {
        // Until the avatar lands: the initial on a flat disc, so the row does
        // not jump when images arrive.
        ui.painter().circle_filled(centre, r, color::SURFACE_RAISED);
        let initial = user
            .title
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_default();
        ui.painter().text(
            centre,
            egui::Align2::CENTER_CENTER,
            initial,
            egui::FontId::proportional(r * 0.9),
            color::TEXT_MUTED,
        );
    }

    // Badges sit on the avatar, as they do in Plex's own picker.
    if user.admin {
        let b = egui::pos2(centre.x + r * 0.72, centre.y - r * 0.72);
        ui.painter().circle_filled(b, 11.0, color::SURFACE_RAISED);
        ui.painter().text(
            b,
            egui::Align2::CENTER_CENTER,
            "★",
            egui::FontId::proportional(13.0),
            ACCENT,
        );
    }
    ui.painter().text(
        egui::pos2(rect.center().x, centre.y + r + 22.0),
        egui::Align2::CENTER_CENTER,
        &user.title,
        egui::FontId::proportional(text::SM),
        if focused { color::TEXT } else { color::TEXT_MUTED },
    );

    (resp.clicked(), rect)
}

/// One settings row: what it is, what it is set to, and why it matters.
fn setting_row(
    ui: &mut egui::Ui,
    title: &str,
    value: &str,
    hint: &str,
    focused: bool,
) -> (bool, egui::Rect) {
    let h = 78.0;
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), h), egui::Sense::click());
    let (fill, stroke) = if resp.is_pointer_button_down_on() {
        (ACCENT.gamma_multiply(0.4), ACCENT)
    } else if focused {
        (ACCENT.gamma_multiply(0.15), ACCENT)
    } else if resp.hovered() {
        (color::SURFACE_HOVER, color::BORDER_STRONG)
    } else {
        (PANEL, color::BORDER)
    };
    ui.painter().rect_filled(rect, radius::SM, fill);
    ui.painter()
        .rect_stroke(rect, radius::SM, egui::Stroke::new(1.0, stroke));

    let x = rect.left() + space::LG;
    ui.painter().text(
        egui::pos2(x, rect.min.y + 20.0),
        egui::Align2::LEFT_CENTER,
        title,
        egui::FontId::proportional(text::SM),
        if focused { color::TEXT } else { color::TEXT_MUTED },
    );
    ui.painter().text(
        egui::pos2(rect.right() - space::LG, rect.min.y + 20.0),
        egui::Align2::RIGHT_CENTER,
        value,
        egui::FontId::proportional(text::SM),
        ACCENT,
    );
    let g = ui.painter().layout(
        hint.to_string(),
        egui::FontId::proportional(text::XS),
        DIM,
        rect.width() - 2.0 * space::LG,
    );
    ui.painter().galley(egui::pos2(x, rect.min.y + 36.0), g, DIM);

    ui.add_space(space::SM);
    (resp.clicked(), rect)
}

/// Short-lived feedback, bottom centre: what the app is doing right now.
fn toast(ctx: &egui::Context, text_: &str) {
    egui::Area::new("toast".into())
        .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -28.0))
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::none()
                .fill(color::SURFACE_RAISED)
                .rounding(radius::XL)
                .stroke(egui::Stroke::new(1.0, color::BORDER_STRONG))
                .inner_margin(egui::Margin::symmetric(20.0, 10.0))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(text_)
                            .size(text::SM)
                            .color(color::TEXT),
                    );
                });
        });
}

/// An empty screen with no explanation reads as a broken app. Say what is
/// missing and what to do about it.
fn empty_state(ui: &mut egui::Ui, title: &str, hint: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space(space::XXL * 3.0);
        ui.label(
            egui::RichText::new(title)
                .size(text::MD)
                .strong()
                .color(color::TEXT),
        );
        ui.add_space(space::SM);
        ui.label(egui::RichText::new(hint).size(text::SM).color(DIM));
    });
}

/// Where the user points their phone. Plex resolves the code on this page.
const LINK_URL: &str = "https://plex.tv/link";

/// Login screen: brand mark, the code as the hero element, and a QR so a phone
/// gets to the page without anyone typing a URL on a handheld.
fn login(ui: &mut egui::Ui, code: Option<&str>, expires_in: Option<u32>) {
    let avail = ui.available_size();
    let expired = matches!(expires_in, Some(0));

    ui.vertical_centered(|ui| {
        ui.add_space((avail.y * 0.10).max(20.0));

        // The same mark as the nav bar: one logo for the whole app.
        let (rect, _) = ui.allocate_exact_size(egui::vec2(72.0, 72.0), egui::Sense::hover());
        match app_logo(ui.ctx()) {
            Some(t) => {
                egui::Image::new(&t)
                    .fit_to_exact_size(rect.size())
                    .paint_at(ui, rect);
            }
            None => chevron(ui, rect),
        }
        ui.add_space(space::MD);
        ui.label(
            egui::RichText::new("Plex Deck")
                .size(text::XXL)
                .strong()
                .color(color::TEXT),
        );
        ui.add_space(space::XS);
        ui.label(
            egui::RichText::new(if expired {
                "That code expired before it was used"
            } else {
                "Link this Deck to your Plex account"
            })
            .size(text::SM)
            .color(if expired { ACCENT } else { DIM }),
        );
        ui.add_space(space::XXL);

        match (code, expired) {
            // Expired: the code on screen is dead, so it must not stay visible
            // as if it still worked. Name the problem and the single way out.
            (_, true) => {
                card(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.label(
                            egui::RichText::new("Codes last 15 minutes")
                                .size(text::MD)
                                .strong()
                                .color(color::TEXT),
                        );
                        ui.add_space(space::SM);
                        ui.label(
                            egui::RichText::new("Press A for a new one")
                                .size(text::SM)
                                .color(DIM),
                        );
                    });
                });
            }

            (Some(c), false) => {
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        // QR and typed route side by side: whichever one the
                        // user reaches for, the other is already in view.
                        let (qr_rect, _) =
                            ui.allocate_exact_size(egui::vec2(176.0, 176.0), egui::Sense::hover());
                        qr(ui, qr_rect, LINK_URL);
                        ui.add_space(space::XXL);
                        ui.vertical(|ui| {
                            ui.add_space(space::LG);
                            step(ui, 1, "Scan the code, or visit");
                            ui.add_space(space::XS);
                            ui.label(
                                egui::RichText::new("plex.tv/link")
                                    .size(text::LG)
                                    .strong()
                                    .color(color::TEXT),
                            );
                            ui.add_space(space::XL);
                            step(ui, 2, "Enter this code");
                            ui.add_space(space::SM);
                            code_chips(ui, c);
                        });
                    });
                });
                ui.add_space(space::LG);
                // Waiting state with the time budget made visible, so a stalled
                // link reads as "still working" rather than "frozen".
                ui.horizontal(|ui| {
                    // Centre the pair by hand: this row sits inside a
                    // vertical_centered, which centres children, not content.
                    let w = ui.available_width();
                    ui.add_space((w / 2.0 - 90.0).max(0.0));
                    ui.spinner();
                    ui.add_space(space::SM);
                    ui.label(
                        egui::RichText::new(match expires_in {
                            Some(s) => format!("Waiting to link · expires in {}", mmss(s)),
                            None => "Waiting for you to link".into(),
                        })
                        .size(text::XS)
                        .color(DIM),
                    );
                });
            }

            (None, false) => {
                card(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.spinner();
                        ui.add_space(space::MD);
                        ui.label(
                            egui::RichText::new("Getting a code from Plex")
                                .size(text::SM)
                                .color(DIM),
                        );
                    });
                });
            }
        }
    });
}

/// The one container shape the app uses for a bounded block of content.
fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) {
    egui::Frame::none()
        .fill(PANEL)
        .rounding(radius::XXL)
        .inner_margin(egui::Margin::symmetric(40.0, 32.0))
        .stroke(egui::Stroke::new(1.0, color::BORDER))
        .show(ui, add);
}

/// Numbered step. The number is drawn in a disc rather than typed as "1." so
/// the sequence reads at arm's length.
fn step(ui: &mut egui::Ui, n: u8, text: &str) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::hover());
        ui.painter()
            .circle_filled(r.center(), 11.0, ACCENT.gamma_multiply(0.22));
        ui.painter().text(
            r.center(),
            egui::Align2::CENTER_CENTER,
            n.to_string(),
            egui::FontId::proportional(text::XS),
            ACCENT,
        );
        ui.add_space(space::SM);
        ui.label(egui::RichText::new(text).size(text::XS).color(DIM));
    });
}

/// m:ss for a countdown. Distinct from `hms`, which formats playback position.
fn mmss(secs: u32) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// Each character in its own box: far easier to read off a screen at arm's
/// length, and it makes an ambiguous glyph obvious.
fn code_chips(ui: &mut egui::Ui, code: &str) {
    ui.horizontal(|ui| {
        for ch in code.chars() {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(46.0, 58.0), egui::Sense::hover());
            ui.painter().rect_filled(rect, 8.0, BG);
            ui.painter().rect_stroke(
                rect,
                8.0,
                egui::Stroke::new(1.5, ACCENT.gamma_multiply(0.55)),
            );
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                ch.to_ascii_uppercase(),
                egui::FontId::monospace(text::XXL),
                ACCENT,
            );
        }
    });
}

/// Plex chevron, approximated with two triangles.
fn chevron(ui: &mut egui::Ui, rect: egui::Rect) {
    let p = ui.painter();
    p.circle_filled(rect.center(), rect.width() / 2.0, ACCENT);
    let c = rect.center();
    let s = rect.width() * 0.22;
    let tri =
        |pts: [egui::Pos2; 3]| egui::Shape::convex_polygon(pts.to_vec(), BG, egui::Stroke::NONE);
    p.add(tri([
        c + egui::vec2(-s, -s * 1.4),
        c + egui::vec2(0.0, -s * 1.4),
        c + egui::vec2(s * 0.6, 0.0),
    ]));
    p.add(tri([
        c + egui::vec2(-s, s * 1.4),
        c + egui::vec2(0.0, s * 1.4),
        c + egui::vec2(s * 0.6, 0.0),
    ]));
}

/// Draws a QR for `data` as plain rectangles. No image decoding, no texture
/// upload — the module grid is small enough to paint directly.
fn qr(ui: &mut egui::Ui, rect: egui::Rect, data: &str) {
    let Ok(code) = qrcode::QrCode::new(data.as_bytes()) else {
        // A QR that will not encode is not worth failing the screen over; the
        // typed URL next to it still works.
        return;
    };
    let w = code.width();
    // Quiet zone: without the margin many scanners refuse to read it.
    let quiet = 2usize;
    let cell = rect.width() / (w + quiet * 2) as f32;

    ui.painter().rect_filled(rect, 8.0, egui::Color32::WHITE);

    let colors = code.to_colors();
    for y in 0..w {
        for x in 0..w {
            if colors[y * w + x] == qrcode::Color::Dark {
                let min =
                    rect.min + egui::vec2((x + quiet) as f32 * cell, (y + quiet) as f32 * cell);
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(min, egui::vec2(cell, cell)),
                    0.0,
                    egui::Color32::BLACK,
                );
            }
        }
    }
}

/// Playback OSD: progress bar and times. Drawn on top of the video.
/// What the player overlay wants done. Returned so the app owns the actions and
/// the overlay stays pure drawing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OsdAction {
    /// Leave the video and go back to the list it was started from.
    Back,
    PlayPause,
    SeekBack,
    SeekForward,
    OpenSettings,
    OpenSubs,
    /// Jump to this fraction of the duration.
    SeekTo(f32),
}

/// Shown over a live stream until the first video frame arrives.
pub fn connecting(ctx: &egui::Context, title: &str) {
    // An Area, not a filled panel: a CentralPanel would paint over the
    // video even after frames start arriving.
    egui::Area::new("connecting".into())
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.label(
                    egui::RichText::new(title)
                        .size(text::LG)
                        .strong()
                        .color(color::TEXT),
                );
                ui.add_space(space::SM);
                ui.label(
                    egui::RichText::new("Connecting…")
                        .size(text::SM)
                        .color(DIM),
                );
            });
        });
}

/// Playback overlay over the video. No solid chrome: a bottom fade, title on
/// the left, transport in the middle, tracks on the right.
#[allow(clippy::too_many_arguments)]
pub fn osd(
    ctx: &egui::Context,
    title: &str,
    subtitle: Option<&str>,
    position_ms: i64,
    duration_ms: i64,
    paused: bool,
    live: bool,
    focused: usize,
    logo: Option<&egui::TextureHandle>,
    weather: Option<(i32, u8)>,
) -> Option<OsdAction> {
    let mut action = None;
    let screen = ctx.screen_rect();

    egui::Area::new("osd".into())
        .fixed_pos(screen.min)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            ui.set_min_size(screen.size());
            let fade = egui::Rect::from_min_max(
                egui::pos2(screen.left(), screen.bottom() - screen.height() * 0.42),
                screen.max,
            );
            gradient(
                ui,
                fade,
                Axis::Vertical,
                [
                    egui::Color32::TRANSPARENT,
                    egui::Color32::from_black_alpha(210),
                ],
            );

            let pad = 36.0;

            let back_rect = egui::Rect::from_min_size(
                egui::pos2(pad, pad),
                egui::vec2(160.0, HIT_MIN),
            );
            let mut back_ui = ui.new_child(egui::UiBuilder::new().max_rect(back_rect));
            if icon_pill(&mut back_ui, Icon::Back, "Back", false) {
                action = Some(OsdAction::Back);
            }
            let _ = logo;
            let mut wx = screen.right() - pad;
            ui.painter().text(
                egui::pos2(wx, pad + 8.0),
                egui::Align2::RIGHT_TOP,
                wall_hhmm(),
                egui::FontId::proportional(text::SM),
                color::TEXT,
            );
            if let Some((temp, code)) = weather {
                wx -= 64.0;
                ui.painter().text(
                    egui::pos2(wx, pad + 8.0),
                    egui::Align2::RIGHT_TOP,
                    format!("{temp}°"),
                    egui::FontId::proportional(text::SM),
                    color::TEXT,
                );
                let icon = weather_icon(code);
                draw_icon(
                    ui,
                    egui::Rect::from_center_size(
                        egui::pos2(wx - 36.0, pad + 16.0),
                        egui::Vec2::splat(22.0),
                    ),
                    icon,
                    color::TEXT,
                );
            }

            let pause_d = 56.0;
            let skip_d = 44.0;
            let side = HIT_MIN.max(44.0);
            let gap = 16.0;
            let btn_y = screen.bottom() - pad - 28.0 - pause_d;
            let mid = screen.center().x;

            let bar_top = btn_y - 40.0;
            if !live && duration_ms > 0 {
                let bar = egui::Rect::from_min_max(
                    egui::pos2(pad, bar_top),
                    egui::pos2(screen.right() - pad, btn_y - 12.0),
                );
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(bar));
                let frac = (position_ms as f32 / duration_ms as f32).clamp(0.0, 1.0);
                if let Some(f) = scrub_bar(&mut child, frac) {
                    action = Some(OsdAction::SeekTo(f));
                }
            }

            ui.painter().text(
                egui::pos2(pad, btn_y + pause_d - 4.0),
                egui::Align2::LEFT_BOTTOM,
                hms(position_ms),
                egui::FontId::proportional(text::SM),
                color::TEXT,
            );

            // Title sits above the scrub, not on it.
            let mut y = if !live && duration_ms > 0 {
                bar_top - 10.0
            } else {
                btn_y - 12.0
            };
            ui.painter().text(
                egui::pos2(pad, y),
                egui::Align2::LEFT_BOTTOM,
                title,
                egui::FontId::proportional(text::LG),
                color::TEXT,
            );
            y -= text::LG + 6.0;
            if let Some(sub) = subtitle.filter(|s| !s.is_empty()) {
                ui.painter().text(
                    egui::pos2(pad, y),
                    egui::Align2::LEFT_BOTTOM,
                    sub,
                    egui::FontId::proportional(text::XS),
                    color::TEXT_MUTED,
                );
                y -= text::XS + 6.0;
            }
            if live {
                let pill = egui::Rect::from_min_size(
                    egui::pos2(pad, y - 22.0),
                    egui::vec2(48.0, 20.0),
                );
                ui.painter().rect_filled(pill, 3.0, egui::Color32::from_rgb(210, 48, 58));
                ui.painter().text(
                    pill.center(),
                    egui::Align2::CENTER_CENTER,
                    "Live",
                    egui::FontId::proportional(text::XS),
                    color::TEXT,
                );
            }

            let row = [
                (mid - pause_d / 2.0 - gap - skip_d, skip_d, Icon::Back10, 0),
                (mid - pause_d / 2.0, pause_d, if paused { Icon::Play } else { Icon::Pause }, 1),
                (mid + pause_d / 2.0 + gap, skip_d, Icon::Fwd10, 2),
            ];
            for (x, d, icon, idx) in row {
                let rect = egui::Rect::from_min_size(egui::pos2(x, btn_y), egui::Vec2::splat(d));
                if round_at(ui, rect, icon, idx == 1, focused == idx) {
                    action = Some(match idx {
                        0 => OsdAction::SeekBack,
                        1 => OsdAction::PlayPause,
                        _ => OsdAction::SeekForward,
                    });
                }
            }

            let mut rx = screen.right() - pad - side;
            for (icon, idx, act) in [
                (Icon::Sliders, 4, OsdAction::OpenSettings),
                (Icon::Subtitles, 3, OsdAction::OpenSubs),
            ] {
                let rect = egui::Rect::from_min_size(
                    egui::pos2(rx, btn_y + (pause_d - side) / 2.0),
                    egui::Vec2::splat(side),
                );
                if round_at(ui, rect, icon, false, focused == idx) {
                    action = Some(act);
                }
                rx -= gap + side;
            }
        });

    action
}

/// In-playback settings: audio, subs, sync, transcode.
pub fn play_settings(
    ctx: &egui::Context,
    audio: &str,
    subs: &str,
    delay_s: f64,
    quality: &str,
    focused: usize,
) -> (Option<usize>, bool) {
    let mut tapped = None;
    let mut back = false;
    egui::CentralPanel::default()
        .frame(
            egui::Frame::none()
                .fill(color::SURFACE)
                .inner_margin(egui::Margin::symmetric(space::XXL, space::XL)),
        )
        .show(ctx, |ui| {
            if menu_back(ui, "Playback", false) {
                back = true;
            }
            ui.add_space(space::LG);
            let delay = if delay_s.abs() < 0.05 {
                "In sync".into()
            } else {
                format!("{delay_s:+.1}s")
            };
            let rows = [
                ("Audio", audio),
                ("Subtitles", subs),
                ("Subtitle sync", delay.as_str()),
                ("Quality", quality),
            ];
            for (i, (name, value)) in rows.iter().enumerate() {
                let on = focused == i;
                let (rect, resp) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), HIT_MIN),
                    egui::Sense::click(),
                );
                if on {
                    ui.painter()
                        .rect_filled(rect, radius::SM, ACCENT.gamma_multiply(0.22));
                }
                ui.painter().text(
                    egui::pos2(rect.left() + space::LG, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    *name,
                    egui::FontId::proportional(text::MD),
                    if on { color::TEXT } else { color::TEXT_MUTED },
                );
                ui.painter().text(
                    egui::pos2(rect.right() - space::LG, rect.center().y),
                    egui::Align2::RIGHT_CENTER,
                    *value,
                    egui::FontId::proportional(text::SM),
                    color::TEXT_MUTED,
                );
                if resp.clicked() {
                    tapped = Some(i);
                }
            }
            ui.add_space(space::MD);
            ui.label(
                egui::RichText::new("A open   ·   Left/Right sync   ·   B back")
                    .size(text::XS)
                    .color(DIM),
            );
        });
    (tapped, back)
}

/// One full-screen list. `current` is ticked; `focused` is the D-pad.
pub fn choice_list(
    ctx: &egui::Context,
    title: &str,
    items: &[String],
    focused: usize,
    current: usize,
) -> (Option<usize>, bool) {
    let mut tapped = None;
    let mut back = false;
    egui::CentralPanel::default()
        .frame(
            egui::Frame::none()
                .fill(color::SURFACE)
                .inner_margin(egui::Margin::symmetric(space::XXL, space::XL)),
        )
        .show(ctx, |ui| {
            if menu_back(ui, title, false) {
                back = true;
            }
            ui.add_space(space::LG);
            for (i, name) in items.iter().enumerate() {
                let on = focused == i;
                let (rect, resp) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), HIT_MIN),
                    egui::Sense::click(),
                );
                if on {
                    ui.painter()
                        .rect_filled(rect, radius::SM, ACCENT.gamma_multiply(0.22));
                }
                if i == current {
                    draw_icon(
                        ui,
                        egui::Rect::from_center_size(
                            egui::pos2(rect.left() + space::MD + 7.0, rect.center().y),
                            egui::Vec2::splat(14.0),
                        ),
                        Icon::Check,
                        ACCENT,
                    );
                }
                ui.painter().text(
                    egui::pos2(rect.left() + space::XXL + space::SM, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    name,
                    egui::FontId::proportional(text::MD),
                    if on { color::TEXT } else { color::TEXT_MUTED },
                );
                if resp.clicked() {
                    tapped = Some(i);
                }
            }
        });
    (tapped, back)
}

fn weather_icon(code: u8) -> Icon {
    match code {
        0..=1 => Icon::Sun,
        51..=67 | 80..=82 | 95..=99 => Icon::Rain,
        _ => Icon::Cloud,
    }
}

fn wall_hhmm() -> String {
    let s = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{:02}:{:02}", (s / 3600) % 24, (s / 60) % 60)
}

fn round_at(ui: &mut egui::Ui, rect: egui::Rect, icon: Icon, primary: bool, focused: bool) -> bool {
    let resp = ui.allocate_rect(rect, egui::Sense::click());
    let hot = resp.hovered() || resp.is_pointer_button_down_on() || focused;
    let d = rect.width();
    let fill = if primary {
        egui::Color32::from_white_alpha(if hot { 80 } else { 50 })
    } else if hot {
        egui::Color32::from_white_alpha(36)
    } else {
        egui::Color32::TRANSPARENT
    };
    ui.painter().circle_filled(rect.center(), d / 2.0, fill);
    if focused {
        ui.painter().circle_stroke(
            rect.center(),
            d / 2.0,
            egui::Stroke::new(FOCUS_RING, ACCENT),
        );
    }
    draw_icon(
        ui,
        egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(d * 0.42)),
        icon,
        color::TEXT,
    );
    resp.clicked()
}

/// Seekable progress track. It looks like a scrubber and carries a playhead,
/// so dragging it has to work: on a touchscreen that is the first thing anyone
/// tries. Returns the fraction to seek to when the user drags or taps it.
fn scrub_bar(ui: &mut egui::Ui, frac: f32) -> Option<f32> {
    // The visible bar is thin, but the hit area is a thumb tall.
    let (hit, resp) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 28.0),
        egui::Sense::click_and_drag(),
    );
    let rect = egui::Rect::from_center_size(hit.center(), egui::vec2(hit.width(), 6.0));

    ui.painter()
        .rect_filled(rect, 3.0, egui::Color32::from_white_alpha(60));
    let filled =
        egui::Rect::from_min_size(rect.min, egui::vec2(rect.width() * frac, rect.height()));
    ui.painter().rect_filled(filled, 3.0, ACCENT);
    // Playhead: says where you are when the filled part is tiny.
    let head = if resp.hovered() || resp.dragged() {
        9.0
    } else {
        6.0
    };
    ui.painter()
        .circle_filled(egui::pos2(filled.max.x, rect.center().y), head, ACCENT);

    if resp.dragged() || resp.clicked() {
        let x = resp.interact_pointer_pos().or_else(|| resp.hover_pos())?.x;
        return Some(((x - rect.min.x) / rect.width()).clamp(0.0, 1.0));
    }
    None
}

/// Drawn in one consistent stroke weight rather than borrowed from the font:
/// a text glyph picks up the typeface's own metrics and optical weight, which
/// is why pasted arrows and triangles always look like strays in a control row.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Icon {
    Back,
    Play,
    Pause,
    Back10,
    Fwd10,
    Audio,
    Subtitles,
    /// Watchlist / save for later.
    Bookmark,
    /// Mark as watched.
    Check,
    /// Sidebar: home.
    Home,
    /// Sidebar: a film library.
    Film,
    /// Sidebar: a TV library.
    Tv,
    /// Sidebar: anything else (music, photos).
    Library,
    /// Sidebar: Live TV — an aerial, which is what a tuner is.
    Antenna,
    /// Sidebar: recordings — the record dot.
    Record,
    /// Sidebar: settings — sliders.
    Sliders,
    /// Marks a row that opens something.
    Chevron,
    Search,
    Sun,
    Cloud,
    Rain,
}

const STROKE: f32 = 1.8;

fn draw_icon(ui: &egui::Ui, rect: egui::Rect, icon: Icon, color: egui::Color32) {
    let p = ui.painter();
    let c = rect.center();
    let r = rect.width() / 2.0;
    let s = egui::Stroke::new(STROKE, color);
    let line = |a: egui::Pos2, b: egui::Pos2| p.line_segment([a, b], s);

    match icon {
        Icon::Back => {
            line(c + egui::vec2(r * 0.7, 0.0), c + egui::vec2(-r * 0.7, 0.0));
            line(
                c + egui::vec2(-r * 0.7, 0.0),
                c + egui::vec2(-r * 0.1, -r * 0.55),
            );
            line(
                c + egui::vec2(-r * 0.7, 0.0),
                c + egui::vec2(-r * 0.1, r * 0.55),
            );
        }
        Icon::Play => {
            p.add(egui::Shape::convex_polygon(
                vec![
                    c + egui::vec2(-r * 0.35, -r * 0.6),
                    c + egui::vec2(r * 0.6, 0.0),
                    c + egui::vec2(-r * 0.35, r * 0.6),
                ],
                color,
                egui::Stroke::NONE,
            ));
        }
        Icon::Pause => {
            for dx in [-r * 0.3, r * 0.3] {
                p.rect_filled(
                    egui::Rect::from_center_size(
                        c + egui::vec2(dx, 0.0),
                        egui::vec2(STROKE * 1.6, r * 1.2),
                    ),
                    1.0,
                    color,
                );
            }
        }
        // A circular arrow in each direction: the shape says "jump", the label
        // next to it says how far.
        Icon::Back10 | Icon::Fwd10 => {
            let flip = if icon == Icon::Back10 { -1.0 } else { 1.0 };
            let rr = r * 0.62;
            let pts: Vec<egui::Pos2> = (0..=22)
                .map(|i| {
                    // Leave a gap at the top for the arrowhead to sit in.
                    let t = -0.72 + (i as f32 / 22.0) * (std::f32::consts::TAU - 0.9);
                    c + egui::vec2(rr * t.sin() * flip, -rr * t.cos())
                })
                .collect();
            p.add(egui::Shape::line(pts, s));
            let tip = c + egui::vec2(rr * 0.66 * flip, -rr * 0.78);
            line(tip, tip + egui::vec2(-rr * 0.5 * flip, -rr * 0.12));
            line(tip, tip + egui::vec2(-rr * 0.08 * flip, -rr * 0.5));
        }
        // Speaker cone plus one wave.
        Icon::Audio => {
            p.add(egui::Shape::convex_polygon(
                vec![
                    c + egui::vec2(-r * 0.7, -r * 0.25),
                    c + egui::vec2(-r * 0.35, -r * 0.25),
                    c + egui::vec2(0.0, -r * 0.65),
                    c + egui::vec2(0.0, r * 0.65),
                    c + egui::vec2(-r * 0.35, r * 0.25),
                    c + egui::vec2(-r * 0.7, r * 0.25),
                ],
                color,
                egui::Stroke::NONE,
            ));
            line(
                c + egui::vec2(r * 0.3, -r * 0.35),
                c + egui::vec2(r * 0.55, -r * 0.1),
            );
            line(
                c + egui::vec2(r * 0.55, -r * 0.1),
                c + egui::vec2(r * 0.3, r * 0.35),
            );
        }
        // A lens and its handle.
        Icon::Search => {
            p.circle_stroke(c - egui::vec2(r * 0.12, r * 0.12), r * 0.52, s);
            line(
                c + egui::vec2(r * 0.25, r * 0.25),
                c + egui::vec2(r * 0.7, r * 0.7),
            );
        }
        Icon::Chevron => {
            line(
                c + egui::vec2(-r * 0.3, -r * 0.6),
                c + egui::vec2(r * 0.35, 0.0),
            );
            line(
                c + egui::vec2(r * 0.35, 0.0),
                c + egui::vec2(-r * 0.3, r * 0.6),
            );
        }
        // A roof over a box, not a literal house: one stroke weight throughout.
        Icon::Home => {
            line(
                c + egui::vec2(-r * 0.75, -r * 0.05),
                c + egui::vec2(0.0, -r * 0.7),
            );
            line(
                c + egui::vec2(0.0, -r * 0.7),
                c + egui::vec2(r * 0.75, -r * 0.05),
            );
            line(
                c + egui::vec2(-r * 0.5, -r * 0.05),
                c + egui::vec2(-r * 0.5, r * 0.65),
            );
            line(
                c + egui::vec2(r * 0.5, -r * 0.05),
                c + egui::vec2(r * 0.5, r * 0.65),
            );
            line(
                c + egui::vec2(-r * 0.5, r * 0.65),
                c + egui::vec2(r * 0.5, r * 0.65),
            );
        }
        // Film strip: a frame with perforations down each side.
        Icon::Film => {
            p.rect_stroke(
                egui::Rect::from_center_size(c, egui::vec2(r * 1.5, r * 1.2)),
                2.0,
                s,
            );
            for dy in [-r * 0.35, r * 0.35] {
                line(c + egui::vec2(-r * 0.75, dy), c + egui::vec2(-r * 0.45, dy));
                line(c + egui::vec2(r * 0.45, dy), c + egui::vec2(r * 0.75, dy));
            }
        }
        // A screen on a stand.
        Icon::Tv => {
            p.rect_stroke(
                egui::Rect::from_center_size(
                    c - egui::vec2(0.0, r * 0.12),
                    egui::vec2(r * 1.5, r * 1.05),
                ),
                2.0,
                s,
            );
            line(
                c + egui::vec2(-r * 0.4, r * 0.7),
                c + egui::vec2(r * 0.4, r * 0.7),
            );
        }
        // A mast with two broadcast arcs: a tuner, not another screen.
        Icon::Antenna => {
            line(c + egui::vec2(0.0, -r * 0.25), c + egui::vec2(0.0, r * 0.8));
            line(
                c + egui::vec2(-r * 0.35, r * 0.8),
                c + egui::vec2(r * 0.35, r * 0.8),
            );
            for (i, rr) in [r * 0.42, r * 0.72].iter().enumerate() {
                let span = 1.0 + i as f32 * 0.08;
                let pts: Vec<egui::Pos2> = (0..=12)
                    .map(|k| {
                        let t = -span + (k as f32 / 12.0) * span * 2.0;
                        c + egui::vec2(rr * t.sin(), -r * 0.25 - rr * t.cos())
                    })
                    .collect();
                p.add(egui::Shape::line(pts, s));
            }
        }
        // The record dot, ringed.
        Icon::Record => {
            p.circle_stroke(c, r * 0.72, s);
            p.circle_filled(c, r * 0.3, color);
        }
        // Two sliders: settings that have values, not a generic cog.
        Icon::Sliders => {
            for (dy, knob) in [(-r * 0.4, -r * 0.2), (r * 0.4, r * 0.3)] {
                line(c + egui::vec2(-r * 0.75, dy), c + egui::vec2(r * 0.75, dy));
                p.circle_filled(c + egui::vec2(knob, dy), STROKE * 1.5, color);
            }
        }
        // Stacked shelves.
        Icon::Library => {
            for dy in [-r * 0.5, 0.0, r * 0.5] {
                line(c + egui::vec2(-r * 0.7, dy), c + egui::vec2(r * 0.7, dy));
            }
        }
        Icon::Bookmark => {
            let w = r * 0.5;
            let h = r * 0.72;
            line(c + egui::vec2(-w, -h), c + egui::vec2(w, -h));
            line(c + egui::vec2(-w, -h), c + egui::vec2(-w, h));
            line(c + egui::vec2(w, -h), c + egui::vec2(w, h));
            // The notch that makes it read as a bookmark, not a rectangle.
            line(c + egui::vec2(-w, h), c + egui::vec2(0.0, h * 0.25));
            line(c + egui::vec2(w, h), c + egui::vec2(0.0, h * 0.25));
        }
        Icon::Check => {
            line(
                c + egui::vec2(-r * 0.55, 0.0),
                c + egui::vec2(-r * 0.15, r * 0.42),
            );
            line(
                c + egui::vec2(-r * 0.15, r * 0.42),
                c + egui::vec2(r * 0.58, -r * 0.45),
            );
        }
        // A frame with two caption lines in it.
        Icon::Subtitles => {
            p.rect_stroke(
                egui::Rect::from_center_size(c, egui::vec2(r * 1.5, r * 1.15)),
                3.0,
                s,
            );
            line(
                c + egui::vec2(-r * 0.45, r * 0.18),
                c + egui::vec2(r * 0.1, r * 0.18),
            );
            line(
                c + egui::vec2(r * 0.25, r * 0.18),
                c + egui::vec2(r * 0.45, r * 0.18),
            );
        }
        Icon::Sun => {
            p.circle_stroke(c, r * 0.35, s);
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::FRAC_PI_4;
                let d = egui::vec2(a.cos(), a.sin());
                line(c + d * r * 0.5, c + d * r * 0.85);
            }
        }
        Icon::Cloud => {
            p.circle_filled(c + egui::vec2(-r * 0.25, 0.0), r * 0.32, color);
            p.circle_filled(c + egui::vec2(r * 0.2, -r * 0.05), r * 0.38, color);
            p.rect_filled(
                egui::Rect::from_center_size(c + egui::vec2(0.0, r * 0.12), egui::vec2(r * 1.1, r * 0.35)),
                4.0,
                color,
            );
        }
        Icon::Rain => {
            p.circle_filled(c + egui::vec2(-r * 0.2, -r * 0.25), r * 0.28, color);
            p.circle_filled(c + egui::vec2(r * 0.18, -r * 0.28), r * 0.32, color);
            for x in [-0.35, 0.0, 0.35] {
                line(
                    c + egui::vec2(r * x, r * 0.15),
                    c + egui::vec2(r * x - r * 0.08, r * 0.7),
                );
            }
        }
    }
}

/// Touch target for the overlay. Sized for a thumb, not a cursor.
fn icon_pill(ui: &mut egui::Ui, icon: Icon, label: &str, focused: bool) -> bool {
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        egui::FontId::proportional(text::SM),
        color::TEXT,
    );
    let w = galley.size().x + 56.0;
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, HIT_MIN), egui::Sense::click());
    let hot = focused || resp.hovered();

    ui.painter().rect_filled(
        rect,
        21.0,
        if hot {
            egui::Color32::from_white_alpha(38)
        } else {
            egui::Color32::from_white_alpha(22)
        },
    );
    if focused {
        ui.painter()
            .rect_stroke(rect, 21.0, egui::Stroke::new(FOCUS_RING, ACCENT));
    }
    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(rect.min.x + 22.0, rect.center().y),
        egui::vec2(18.0, 18.0),
    );
    draw_icon(ui, icon_rect, icon, color::TEXT);
    let text_pos = egui::pos2(rect.min.x + 38.0, rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(text_pos, galley, color::TEXT);
    resp.clicked()
}

pub fn hms(ms: i64) -> String {
    let t = ms.max(0) / 1000;
    let (h, m, s) = (t / 3600, (t % 3600) / 60, t % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    /// The first version of this crashed at runtime on a valid screen, and
    /// compiled fine. Building the mesh here catches that without a GPU.
    #[test]
    fn circle_mesh_is_valid_for_a_textured_image() {
        let id = egui::TextureId::User(1);
        let mesh = super::circle_mesh(id, egui::pos2(50.0, 50.0), 20.0);
        // `Mesh::is_valid` checks every index is in range.
        assert!(
            mesh.is_valid(),
            "indices must stay within the vertex buffer"
        );
        assert_eq!(mesh.texture_id, id, "the portrait texture must survive");
        assert!(
            !mesh.indices.is_empty(),
            "a circle with no triangles draws nothing"
        );
        // Centre plus one vertex per step, inclusive of the wrap-around.
        assert_eq!(mesh.vertices.len(), 38);
        // Every UV must sit inside the texture, or the edge samples garbage.
        for v in &mesh.vertices {
            assert!(
                (0.0..=1.0).contains(&v.uv.x) && (0.0..=1.0).contains(&v.uv.y),
                "uv {:?} is outside the texture",
                v.uv
            );
        }
    }

    /// Builds a real galley so the row/glyph plumbing is exercised, not mocked.
    fn galley_of(text: &str, width: f32) -> std::sync::Arc<egui::Galley> {
        let fonts = egui::epaint::text::Fonts::new(
            1.0,
            1024,
            egui::epaint::text::FontDefinitions::default(),
        );
        fonts.layout(
            text.to_string(),
            egui::FontId::proportional(14.0),
            egui::Color32::WHITE,
            width,
        )
    }

    #[test]
    fn clamp_lines_cuts_on_a_word_and_marks_the_cut() {
        let long = "Lieutenant Troy Kelly takes part in a top secret surveillance \
                    mission over Soviet airspace. Things take a sharp turn when he \
                    is forced to eject over Russian wilderness and must survive.";
        let g = galley_of(long, 240.0);
        assert!(g.rows.len() > 3, "needs to actually wrap to be a test");

        let out = super::clamp_lines(long, &g, 3);
        assert!(out.ends_with('…'), "a truncated line must say so: {out}");
        assert!(out.len() < long.len());
        // Never mid-word: the character before the ellipsis is not a letter cut
        // out of a longer word that continues in the original.
        let stem = out.trim_end_matches('…');
        assert!(
            long.starts_with(stem),
            "the kept text must be a prefix of the original"
        );
        let next = long[stem.len()..].chars().next();
        assert!(
            next.is_none_or(|c| c.is_whitespace() || c.is_ascii_punctuation()),
            "cut landed inside a word, before {next:?}"
        );
    }

    #[test]
    fn clamp_lines_leaves_short_text_alone() {
        let short = "A brief summary.";
        let g = galley_of(short, 400.0);
        assert_eq!(super::clamp_lines(short, &g, 3), short);
        assert!(!super::clamp_lines(short, &g, 3).ends_with('…'));
    }

    #[test]
    fn clamp_lines_handles_multibyte_text() {
        // Byte indexing into a non-ASCII string is where this would panic.
        let pt = "Um tenente participa numa missão de vigilância sobre o espaço \
                  aéreo soviético e é forçado a ejectar-se sobre a Rússia gelada, \
                  onde não há ninguém para o ajudar a sobreviver ao inverno.";
        let g = galley_of(pt, 200.0);
        let out = super::clamp_lines(pt, &g, 2);
        assert!(out.ends_with('…'));
        assert!(pt.starts_with(out.trim_end_matches('…')));
    }

    /// The bug this guards: artwork was stretched to the box instead of
    /// cropped, so a 16:9 backdrop in a wide hero came out visibly squashed.
    #[test]
    fn cover_uv_crops_instead_of_distorting() {
        // A 16:9 image into a wider box: the full width is used, height is cut.
        let uv = super::cover_uv(egui::vec2(1920.0, 1080.0), egui::vec2(800.0, 340.0));
        assert!((uv.width() - 1.0).abs() < 1e-5, "full width kept: {uv:?}");
        assert!(uv.height() < 1.0, "height must be cropped: {uv:?}");
        // Centred, so the crop takes equally from top and bottom.
        assert!((uv.center().y - 0.5).abs() < 1e-6);

        // A 16:9 image into a 2:3 poster box: width is cut instead.
        let uv = super::cover_uv(egui::vec2(1920.0, 1080.0), egui::vec2(180.0, 270.0));
        assert!(uv.width() < 1.0, "width must be cropped: {uv:?}");
        assert!((uv.height() - 1.0).abs() < 1e-5);
        assert!((uv.center().x - 0.5).abs() < 1e-6);
    }

    #[test]
    fn cover_uv_is_the_whole_image_at_a_matching_aspect() {
        let uv = super::cover_uv(egui::vec2(1600.0, 900.0), egui::vec2(800.0, 450.0));
        assert!((uv.width() - 1.0).abs() < 1e-5);
        assert!((uv.height() - 1.0).abs() < 1e-5);
    }

    #[test]
    fn cover_uv_survives_a_zero_sized_texture() {
        // A texture can be measured before it has loaded; dividing by zero here
        // would put NaN into the vertex buffer and blank the whole draw call.
        let uv = super::cover_uv(egui::Vec2::ZERO, egui::vec2(100.0, 100.0));
        assert!(uv.width().is_finite() && uv.height().is_finite(), "{uv:?}");
        let uv = super::cover_uv(egui::vec2(100.0, 100.0), egui::Vec2::ZERO);
        assert!(uv.width().is_finite() && uv.height().is_finite(), "{uv:?}");
    }

    /// The bug: columns were hardcoded to 6 while the layout wrapped at 4, so
    /// focus stepped past the end of each visual row and the trailing items
    /// could never be reached.
    #[test]
    fn columns_match_what_the_width_actually_fits() {
        // n cards occupy n*180 + (n-1)*12, since the last one needs no gutter.
        assert_eq!(super::columns_for(180.0), 1, "exactly one card");
        assert_eq!(super::columns_for(371.0), 1, "just short of two");
        assert_eq!(super::columns_for(372.0), 2, "two cards and one gutter");
        assert_eq!(super::columns_for(563.0), 2);
        assert_eq!(super::columns_for(564.0), 3);
        assert_eq!(super::columns_for(1280.0), 6);
    }

    #[test]
    fn columns_never_returns_zero() {
        // A zero or negative width happens on the first frame and while a
        // window is being resized; zero columns would divide by zero in the
        // focus model.
        assert_eq!(super::columns_for(0.0), 1);
        assert_eq!(super::columns_for(-50.0), 1);
    }

    #[test]
    fn caption_drops_a_numeric_show_name() {
        let mut ep = plex::Item {
            kind: "episode".into(),
            parent_index: Some(1),
            index: Some(1),
            grandparent_title: Some("12 12 12".into()),
            ..Default::default()
        };
        assert_eq!(super::caption_line(&ep).as_deref(), Some("S1  E1"));
        ep.grandparent_title = Some("Shameless".into());
        assert_eq!(
            super::caption_line(&ep).as_deref(),
            Some("Shameless  ·  S1 E1")
        );
    }

    #[test]
    fn hms_formats_with_and_without_hours() {
        assert_eq!(super::hms(0), "0:00");
        assert_eq!(super::hms(65_000), "1:05");
        assert_eq!(super::hms(3_725_000), "1:02:05");
        assert_eq!(
            super::hms(-500),
            "0:00",
            "a negative position does not break it"
        );
    }
}
