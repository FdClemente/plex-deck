<p align="center">
  <img src="assets/icon.png" width="96" height="96" alt="Plex Deck">
</p>

<h1 align="center">Plex Deck</h1>

<p align="center">
  Native Plex client for the Steam Deck.<br>
  Rust. Hardware decode. Gamepad first. Battery that lasts a film.
</p>

<p align="center">
  <a href="https://github.com/FdClemente/plex-deck/releases/latest"><img src="https://img.shields.io/github/v/release/FdClemente/plex-deck?label=release" alt="release"></a>
  <a href="https://github.com/FdClemente/plex-deck/actions"><img src="https://img.shields.io/github/actions/workflow/status/FdClemente/plex-deck/release.yml?label=build" alt="build"></a>
  <img src="https://img.shields.io/badge/deck-native-e5a00d" alt="native">
</p>

Unofficial. Not affiliated with Plex.

## Install

One command, on the Deck (Desktop Mode) or any Linux x86_64 with libmpv:

```bash
curl -sSfL https://github.com/FdClemente/plex-deck/releases/latest/download/install.sh | bash
```

Puts the app in `~/.local/opt/plex-deck` with **libmpv bundled** (SteamOS does not ship it). Gaming Mode tile. **Proton off.** Re-run the one-liner to upgrade.

Then: Gaming Mode → Library → Plex Deck.

## Why this exists

The official app is Electron. It burns the battery, assumes a finger, and ignores the buttons.

This is a single native binary. mpv decodes with VAAPI. The UI is egui in the same GL context and only redraws when something actually changed.

## Controls

| | |
|---|---|
| D-pad / stick | move |
| **A** | confirm / pause |
| **B** | back |
| **X** | pause |
| **Y** | OSD |
| **L / R** | ±10s |

Keyboard on a desktop: arrows, Enter, Esc, Space, I.

In the search and weather-city fields, Gaming Mode opens the Steam keyboard on its own (not when a physical keyboard was just used). **Y** or a tap on the field brings it back; **B** leaves the field. `PLEX_DECK_STEAM_KEYBOARD=always|off` overrides the detection.

## Login

A 4-letter code. Open [plex.tv/link](https://plex.tv/link) on a phone. Token lives in the system keyring.

## From source

Needs Rust, libmpv, and (for a local run) SDL2 headers.

```bash
git clone https://github.com/FdClemente/plex-deck.git
cd plex-deck
./install-deck.sh
```

```bash
cargo test --workspace
```

## Layout

| Crate | Job |
|---|---|
| `plex` | PMS HTTP. No UI. |
| `player` | libmpv. No Plex. |
| `input` | SDL → actions |
| `ui` | screens, focus, posters |
| `app` | event loop |

## License

MIT. Your server, your files, your Deck.
