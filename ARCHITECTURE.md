# Architecture

Comet Zero is a desktop browser that embeds [Servo](https://servo.org). It does
not try to match Chrome on compatibility. It competes on keyboard speed, privacy
defaults, handling many tabs, and design.

Statements about Servo here come from reading and running the 0.9.0 source, not
from its documentation. Recheck them when upgrading; the version is pinned.

## Crates

| Crate | Role | Knows about Servo |
| --- | --- | --- |
| `comet-engine` | The `WebEngine`, `WebView` and `WindowSurface` traits and their types | No |
| `comet-engine-servo` | Implements those traits, confines page processes, holds the error pages | Yes |
| `comet-media` | Plays video and sound in the page process, on FFmpeg | Its media interface |
| `comet-store` | SQLite: history, bookmarks, sessions, permissions, full-text search | No |
| `comet-shield` | EasyList and EasyPrivacy through the `adblock` crate | No |
| `comet-pdf` | Reads PDFs with the `hayro` crate, in a process of its own | No |
| `comet-zero` (`crates/comet-app`) | Window, input, interface, and what ties the rest together | One constructor call |

In the app, `Core` (`core.rs`) owns all state. Commands change its model of
workspaces and tabs first; `Core::sync` then makes the engine's views match. The
interface in `ui/` draws from `Core` and calls it directly.

The engine boundary has two rules:

- **Events are pulled.** The engine queues events and the app drains them after
  `pump()`, so an engine callback can never re-enter app code half way through.
- **The engine owns the window surface.** The interface borrows its GL context.

## Processes

```
browser process: window, interface, network, storage, compositing
   │  IPC
   ├── page process   (confined, no network, no files)
   ├── page process   ...
   └── PDF process    (one per open PDF, confined in the same way)
```

Servo starts page processes by re-running our own executable, so `main` calls
`run_helper_process()` before anything else. PDF processes start the same way.

A PDF process gets the file and questions through a pipe and answers with
pictures and text. It may use 3.5 GB of memory (Windows has no such limit yet)
and 20 seconds for a question. If it exceeds either or crashes, it is started
again, and only the page that was to blame is not shown.

## Drawing a frame

1. Servo renders the page into its own offscreen framebuffer.
2. That is copied into the window's framebuffer, at any rectangle.
3. egui draws over it.
4. One buffer swap shows both.

Split view is step 2 run once per page. Overlays need no extra windows.

## Why egui

The interface has to share a window *and* an OpenGL context with Servo.

- **egui (chosen).** `egui_glow` accepts an existing `glow::Context`. Servo 0.9
  and egui 0.38 both use `glow` 0.17 and `winit` 0.30, so there is one context
  and no copying between them. Proven by the spike:
  `cargo run -p comet-engine-servo --example shared_window -- https://nodejs.org`
- **iced, Slint.** Not tested. They were not needed once the spike worked.

The cost is that egui looks like egui by default. Comet Zero draws its own
widgets and does not use the stock theme. egui also redraws everything per
frame, so long lists (200 tabs, history) must only lay out visible rows.

## Security

**TLS.** Verification is always on. Servo's stock certificate error page has an
"Allow certificate temporarily" button; ours replaces it and offers no way past.
A test checks that the page never contains what a bypass would need.

**Sandboxing.** Servo's Linux sandbox does not work on current systems: its
system call allowlist lacks `prlimit64`, among others, and the kernel kills each
page at startup. It is switched off. Page processes confine themselves with
Landlock before loading anything:

| | Page process on Linux |
| --- | --- |
| Write files | Blocked |
| Read files | Only fonts, CPU information, own `/proc` entry, time zone |
| TCP | Blocked (Linux 6.7 or later) |
| Signal other processes | Blocked (Linux 6.12 or later) |

If the kernel supports Landlock but confinement fails, the page does not run. If
the kernel lacks it, the app says so on screen and on stderr.

Known gaps:

- macOS and Windows have separate page processes but **no sandbox**.
- UDP and named Unix sockets (X11, for example) are not blocked. A system call
  filter should close this.
- No system call filter means more kernel attack surface than Chrome's sandbox.
- The browser process, including the network stack, is not confined.
- Servo does not promise a separate process for every site.

**Permissions.** A page that wants to send notifications has to ask, and the
answer is kept per site and workspace. Servo has no camera, microphone or
location support to grant. Reading the clipboard from a script is always refused,
and writing to it needs a recent click.

**Workspaces.** Each has its own cookies, HTTP cache and site storage. Upstream
Servo has one shared set per process, so we carry a patch (see
[vendor/README.md](vendor/README.md)). Deleting a workspace, or clearing its site
data, closes its pages, stops its storage and deletes its folder. If the folder
cannot go at once, it goes at the next start.

**Cookies between sites.** `SameSite` works as in the specification (RFC 6265bis):
another site's page, form or frame cannot use a sign-in here. Cookies that name
no rule count as `Lax`, and for two minutes after they are set they also go along
with a form from another site, as in Chrome. Unlike Chrome, a redirect through
another site counts as that site. Upstream Servo ignores all this, so it is a
patch; the rules are in `vendor/servo-net/same_site.rs`.

**Local files.** Only local pages may lead to `file:` addresses. An empty pop-up
counts as the page that opened it.

**Page source** is fetched again and shown as escaped text in a document that may
load and run nothing. Pages cannot open such an address.

**Private windows** are a separate process whose database is SQLite's in-memory
one and whose engine is given no directory. While a private window visited a page
that set cookies and `localStorage`, it held no open file and left none behind.
IndexedDB is off in private windows because Servo would write it to disk. The
operating system may still swap memory to disk, and downloads are kept.

**Filter lists.** They come over HTTPS, without cookies. A list only replaces the
one in use if it has the right title and a later date, and is not suddenly much
shorter. A bad list could block or hide things, but it cannot run code.

**Downloads.** On a Mac each file is marked as coming from the web, so that the
system checks a program before it first runs. The mark does not say from where,
because the system keeps those addresses in a list of its own.

**Data on disk.** Everything is in one profile folder: `comet.db` and one folder
per workspace. It is not encrypted.
Cookies are saved every 20 seconds, so a crash can lose the last few. Time travel stores the text of pages, so
exclude sites whose text should not be kept, or switch it off.

**`unsafe`.** In `crates/` it is only in `comet-media/src/ffi.rs`, which wraps the
FFmpeg decoders, and in `comet-app` where it talks to macOS (`window_buttons.rs`, `system.rs`). Each
block says why it is sound. The patches in `vendor/` add a
few blocks to Servo's layout, which only call what the code around them calls.

## How features work around Servo

| Servo has no | Comet Zero |
| --- | --- |
| Find in page | Runs a script that marks matches. It cannot see into frames or shadow trees |
| Downloads | Servo hands over what no page can show as it arrives, and the browser saves it. That goes on when the page has gone |
| Tab sleep | Saves address, history and scroll position, then drops the view. What was typed into a form is lost, so tabs with changed forms are left awake |
| PDF viewer | Servo loads an empty page at the address and hands the file over, so history and reloading work as usual. The interface draws the pages on top |
| Reader mode, text for time travel | Own scripts pick the main text of the page |

Unfinished Servo features that sites ask for often are switched on: see
`Preferences` in `crates/comet-engine-servo/src/engine.rs`. That trades some
stability and attack surface for compatibility.

## Playing media

Servo passes the bytes of a video to a backend and expects pictures and events
back. `comet-media` is that backend. For each video, one thread takes the file
apart, one decodes the sound and one decodes and shows the pictures. The sound
card sets the pace, and pictures that come too late are skipped. All sound in a
page process is mixed into one stream, where each tab can be muted. A video that
nobody plays stops downloading after a few megabytes.

FFmpeg is C code that reads files from strangers, so only the formats that the web
uses are built in. It runs in the page process, which is confined on Linux. That
confinement has not been tried with a sound card; if it blocks the card, video
plays without sound.

### Media in pieces

Most video sites hand over a video in pieces (Media Source Extensions).
`comet-media` finds the pieces in the bytes (`split.rs`), takes each apart as it
arrives, and keeps the coded frames in groups that can be decoded alone
(`pieces.rs`). The player takes the next frame from there instead of from a file.
One `SourceBuffer` holds up to 150 MB of video or 12 MB of sound; when it is full,
what was played goes first. Taking pieces apart happens on the page's own thread,
because it takes a few milliseconds. Decoding does not.

## Risks, most serious first

1. **Carrying patches to nine engine crates.** Upgrading Servo means reapplying
   them. Most are bug fixes that could go upstream.
2. **Security of a young engine.** Servo has had far less hardening than Chrome's
   engine, and the sandbox has the gaps above. Treat it accordingly.
3. **Site compatibility.** See the README and SITES.md.
4. **macOS is new and Windows is untested.** The app has been built, tested and
   used on one Mac with Apple silicon. Nothing has been built or run on Windows.
5. **SQLite version.** Servo depends on `rusqlite` 0.38, and only one version can
   link SQLite. `comet-store` must use the same one.

## Measurements

Release build, 4-core cloud VM, software OpenGL, small pages on localhost, and a
profile with 100,000 history entries. Real hardware will differ.

| | Target | Median | Worst | Samples |
| --- | --- | --- | --- | --- |
| Cold start, window drawn (file cache dropped) | 500 ms | 210 ms | 227 ms | 7 |
| Cold start, first page content | | 241 ms | 261 ms | 7 |
| Warm start, window drawn | | 99 ms | 120 ms | 5 |
| Tab switch, between awake tabs | 50 ms | 7 ms | 10 ms | 15 |
| Palette search, per key press | 30 ms | 6 ms | 13 ms | 40 |

Startup counts from the beginning of `main`. The other two count from the key
press to the finished frame, or the finished results. An earlier run had one tab
switch of 36 ms. A sleeping tab loads again, so it takes as long as its page does.

With 200 tabs open and awake, the interface stayed responsive. Each page process
showed about 75 MB, part of it shared. After a restart, tabs sleep until shown.

On an Apple M4 Pro with 24 GB, with the program in the file cache and a small local
page (median and worst of 7): window drawn after 231 and 244 ms, first page content
after 252 and 261 ms. A 1080p film from Wikimedia showed its first picture 0.23 s
after the click, jumped five minutes ahead in 75 ms, and kept picture and sound
within 0.023 s.

Repeat with `--timings`. The executable is 143 MB, most of it Servo and
SpiderMonkey.
