<div align="center">

<img src="packaging/icon-256.png" width="112" alt="">

# Comet Zero

**A fast, private web browser written in Rust.**<br>
Not another Chromium. No telemetry. No account.

[![License: MPL-2.0](https://img.shields.io/badge/license-MPL--2.0-5ad1c0)](LICENSE)
[![Written in Rust](https://img.shields.io/badge/written%20in-Rust-e8825a)](Cargo.toml)
[![Engine: Servo](https://img.shields.io/badge/engine-Servo%20%2B%20our%20patches-7aa2f7)](vendor/README.md)
[![Platforms](https://img.shields.io/badge/runs%20on-macOS%20%7C%20Linux-9aa5b1)](#install)

[Website](https://borhen68.github.io/comet-zero/) · [What it does](#what-it-does) · [Build it](#build) · [How it works](ARCHITECTURE.md) · [What does not work yet](#what-does-not-work-yet)

<img src="docs/images/hero.png" alt="Comet Zero with a page open: tabs on top, the address bar under them" width="100%">

</div>

Almost every browser today is Chrome's engine in different clothes. Comet Zero is
not. It runs on [Servo](https://servo.org), the independent engine written in
Rust, and brings its own video player, PDF viewer, icon renderer, privacy layer
and interface.

It is young. Many sites look right, some do not, and
[we say which](#what-does-not-work-yet).

## In numbers

| | |
| --- | --- |
| Start to a finished window | **0.23 s** |
| Start to the first page on screen | **0.25 s** |
| A 1080p film, from click to picture | **0.23 s** |
| Jump five minutes ahead in it | **0.08 s** |
| Picture and sound apart by at most | **0.023 s**, less than one frame |

Measured on an Apple M4 Pro with 24 GB. The start is the median of seven, with the
program already in the file cache and a small local page. Try yours:
`comet-zero --timings`. More, and how it was measured, is in
[ARCHITECTURE.md](ARCHITECTURE.md#measurements).

## What it does

<table>
<tr>
<td width="50%" valign="top">
<img src="docs/images/time-travel.png" alt="Searching the text of pages read before">
<h3>Time travel</h3>
Search the <b>full text</b> of every page you have read, not just its title. It
stays on your computer, has an off switch, and leaves out the sites you tell it to.
</td>
<td width="50%" valign="top">
<img src="docs/images/split.png" alt="Two pages side by side">
<h3>Split view</h3>
Two to four pages side by side in one tab. Drag the dividers.
</td>
</tr>
<tr>
<td valign="top">
<img src="docs/images/palette.png" alt="The command palette">
<h3>Command palette</h3>
One box for tabs, history, bookmarks, actions and web search. Everything in the
browser is a few keys away.
</td>
<td valign="top">
<img src="docs/images/video.png" alt="A video playing">
<h3>Its own video player</h3>
MP4, WebM and the streams that sites like YouTube send, decoded by open code and
not by the system. Tabs stay silent until you click in them.
</td>
</tr>
<tr>
<td valign="top">
<img src="docs/images/pdf.png" alt="A PDF open in a tab">
<h3>Its own PDF viewer</h3>
Written in Rust, with search, selection and zoom, in a process of its own, so a
bad file cannot take the browser down.
</td>
<td valign="top">
<img src="docs/images/privacy.png" alt="The privacy panel">
<h3>Privacy you can check</h3>
Ads and trackers are blocked from the first start. The panel shows each request
that was stopped, and the rule that stopped it.
</td>
</tr>
</table>

**And the rest of a browser:** tab groups, pinned tabs, tabs at the side as a tree,
workspaces with their own cookies and sign-ins, private windows, reader mode,
bookmarks, downloads, find in page, page source, saving pages, tab muting, light
and dark themes, session restore after a crash, and sleeping tabs that give their
memory back.

<details>
<summary><b>Shortcuts</b></summary>

On a Mac, `Ctrl` is `Cmd`. `Ctrl+/` shows all of them in the browser.

| | |
| --- | --- |
| Address bar | `Ctrl+L` |
| Command palette | `Ctrl+K` |
| Time travel | `Ctrl+Shift+F` |
| Split view | `Ctrl+\` |
| Search tabs | `Ctrl+Shift+A` |
| Reader mode | `Ctrl+Shift+R` |
| Privacy panel | `Ctrl+Shift+E` |
| Private window | `Ctrl+Shift+N` |
| Focus mode | `Ctrl+B` |

In the palette, start with `>` for commands, `@` for tabs, or `?` for the text of
pages you have read.

</details>

## What is ours and what is not

We would rather be exact than sound bigger than we are.

| Part | Where it comes from |
| --- | --- |
| Interface, tabs, workspaces, search, storage | Ours: `crates/comet-app`, `crates/comet-store` |
| Video and sound player, streaming | Ours: `crates/comet-media`. The decoders in it are [FFmpeg](https://ffmpeg.org)'s, built from source |
| PDF viewer | Ours: `crates/comet-pdf`, on the [hayro](https://github.com/LaurenzV/hayro) renderer |
| Page engine: HTML, CSS, JavaScript | [Servo](https://servo.org) 0.9, with our changes to 88 files |
| Ad and tracker lists | [EasyList and EasyPrivacy](https://easylist.to), run by the [adblock](https://crates.io/crates/adblock) crate |

Some of what we changed in the engine: cookies follow `SameSite` rules, icons keep
their CSS colours, workspaces have separate storage, a new address replaces one
that is stuck, and files that pages create can be saved. The full list is in
[vendor/README.md](vendor/README.md).

## Install

There are no ready-made downloads yet. Building it takes one command, and some
patience: the first time compiles the whole engine.

### Build

**On a Mac with Apple silicon**

    git clone https://github.com/borhen68/comet-zero
    cd comet-zero
    packaging/macos/build.sh

The script says what is missing, builds the app and opens it. It has not been
tried on an Intel Mac.

**On Debian or Ubuntu**

    sudo apt install build-essential cmake clang libclang-dev python3 pkg-config \
        libfontconfig-dev libfreetype-dev libegl1-mesa-dev libx11-dev \
        libxkbcommon-dev libwayland-dev libasound2-dev nasm
    cargo run --release -p comet-zero

Earlier versions were built and tested there. This one, with the new player and PDF
viewer, has only been run on a Mac so far. Windows is written for but has never been
tried.

## What does not work yet

- **Some video.** AV1, HEVC and copy-protected films, such as Netflix, do not play. MP4 (H.264), WebM (VP8, VP9) and streams made of them do.
- **Extensions.** There are none.
- **Video calls, camera, microphone and location.** Pages cannot use them.
- **Passkeys and service workers.** Sites that depend on them fail.
- **Some sites.** Servo does not know all of CSS yet, so parts of a page can look wrong.
- **PDF links and forms.** Files open, but links and form fields in them do nothing.
- **A sandbox on the Mac.** Pages run in processes of their own, but only Linux confines them so far.
- **Automatic updates.** You build a new version yourself. Only the filter lists update.

The [security notes](ARCHITECTURE.md#security) list what is protected and what is not.
Please read them before you use Comet Zero for anything sensitive.

## Contributing

Bug reports are very welcome, above all "this site looks wrong", with the address
and a screenshot. [ARCHITECTURE.md](ARCHITECTURE.md) explains how the parts fit
together, and [SITES.md](SITES.md) has the results for real sites.

    cargo test --workspace
    cargo clippy --workspace --all-targets --no-deps -- -D warnings

Changes under `vendor/` are marked `[Comet Zero patch]`. Most are bug fixes that
could go to Servo itself, and help with that would be great.

## License

[MPL-2.0](LICENSE). `vendor/` holds patched copies of Servo crates under the same
licence, and FFmpeg under LGPL-2.1 or later. The filter lists are by the EasyList
authors, under GPL-3.0 or CC BY-SA 3.0.
