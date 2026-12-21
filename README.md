# ruxguitar

[![Build status](https://github.com/agourlay/ruxguitar/actions/workflows/ci.yml/badge.svg)](https://github.com/agourlay/ruxguitar/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/ruxguitar.svg)](https://crates.io/crates/ruxguitar)

A guitar pro tablature player.

The design of the application is described in details in the blog article "[Playing guitar tablatures in Rust](https://agourlay.github.io/ruxguitar-tablature-player/)".

![Ruxguitar playing a two-measure loop from Pull Me Under at 80% tempo, with the guitar part soloed and the playhead moving through the track overview.](ruxguitar.gif)

## Features

- Guitar Pro file support: GP1 and GP2 (`.gtp`), GP3, GP4, GP5, GP6 (`.gpx`) and GP7 (`.gp`)
- MIDI playback with embedded soundfont (or custom soundfont)
- Repeat sections with alternative endings, and the D.C., D.S., Coda and Fine signs
- Tempo control (25% to 200%)
- Track overview: every track's measures at a glance, click one to jump there
- Solo and mute per track, from the track overview
- Keyboard shortcuts:
    - `Space` play/pause
    - `Ctrl+Up` / `Ctrl+Down` tempo up/down
    - `Left` / `Right` previous/next measure
    - `Up` / `Down` previous/next track
    - `1` to `9` jump to a track
    - `S` / `M` toggle solo/mute
    - `Ctrl+W` close the tab
    - `Ctrl+=` / `Ctrl+-` / `Ctrl+0` zoom in/out/reset
    - `F11` toggle fullscreen
- Open files via the picker or drag-and-drop

## Limitations

- no editing capabilities (read-only player)
- no score notation (tablature only)

## Usage

```bash
./ruxguitar --help
Guitar pro tablature player

Usage: ruxguitar [OPTIONS]

Options:
      --sound-font-file <SOUND_FONT_FILE>  Optional path to a sound font file
      --tab-file-path <TAB_FILE_PATH>      Optional path to a tab file, to skip the file picker
      --track <TRACK>                      Track to open, numbered from 1 as in the track overview
      --no-antialiasing                    Disable antialiasing
      --theme <THEME>                      Force the color theme [possible values: light, dark]
  -h, --help                               Print help
  -V, --version                            Print version
```

A basic soundfont is embedded in the binary for a plug and play experience, however it is possible to provide a larger soundfont file to get better sound quality.

For instance I like to use `FluidR3_GM.sf2` which is present on most systems and easy to find online ([here](https://musical-artifacts.com/artifacts/738) or [there](https://member.keymusician.com/Member/FluidR3_GM/index.html)).

```bash
./ruxguitar --sound-font-file /usr/share/sounds/sf2/FluidR3_GM.sf2
```

## FAQ

- **Where can I find guitar pro files?**
  - You can find a lot of guitar pro files on the internet. For instance on [Ultimate Guitar](https://www.ultimate-guitar.com/).

- **Why is the sound quality so bad?**
  - The default soundfont is very basic. You can provide a better soundfont file using the `--sound-font-file` option.

- **Which dependencies are needed to run the application?**
  - Check the necessary dependencies for your system from the [CI configuration](https://github.com/agourlay/ruxguitar/blob/master/.github/workflows/ci.yml).

- **Why is the file picker not opening on Linux?**
  - Install the `XDG Desktop Portal` package for your [desktop environment](https://wiki.archlinux.org/title/XDG_Desktop_Portal#List_of_backends_and_interfaces).

- **Why are the strings not rendered on the tablature?**
  - You might need to disable antialiasing using the `--no-antialiasing` option.

- **Why does the application not follow my desktop's light or dark theme?**
  - On macOS and Windows it does. On Linux the windowing layer reports no theme preference, so the application keeps its dark theme. Use `--theme light` or `--theme dark` to pick one.

- **Does it run on Windows 7 or Windows 8?**
  - The last compatible release with those versions of Windows is [v0.6.3](https://github.com/agourlay/ruxguitar/releases/tag/v0.6.3).

- **Why is the sound not working on Linux?**
  - Getting the error `The requested device is no longer available. For example, it has been unplugged`.
  - The application plays through ALSA, which needs a compatibility package to reach a `PipeWire` or `PulseAudio` sound server.
  - Install `pipewire-alsa`, or `pulseaudio-alsa` on `PulseAudio`, then restart the audio service.

## Installation

### Releases

Using the provided binaries in https://github.com/agourlay/ruxguitar/releases

Or with the install script, which fetches the latest release for your machine:

```bash
# macOS / Linux
curl -fsSL https://agourlay.github.io/ruxguitar/install.sh | sh
```

```powershell
# Windows
irm https://raw.githubusercontent.com/agourlay/ruxguitar/master/site/install.ps1 | iex
```

### Crates.io

Using Cargo via [crates.io](https://crates.io/crates/ruxguitar).

```bash
cargo install ruxguitar
```

### Build

Make sure to check the necessary dependencies for your system from the [CI configuration](https://github.com/agourlay/ruxguitar/blob/master/.github/workflows/ci.yml).

## Acknowledgements

This project is heavily inspired by the great [TuxGuitar](https://github.com/helge17/tuxguitar) project.