# Patched Servo crates

These crates come from crates.io at Servo 0.9.0 (MPL-2.0), with small changes.
Find every one with `grep -rn "Comet Zero patch" vendor`.

| Crate | Change |
| --- | --- |
| `servo`, `servo-constellation`, `servo-constellation-traits`, `servo-net` | A `WebView` can have its own `StoragePartition`, so cookies, caches and site storage are not shared between workspaces. A partition can be stopped while the browser runs, so that its directory can be deleted. Cookies are saved on request, not only on a clean exit |
| `servo`, `servo-constellation`, `servo-constellation-traits`, `servo-script-traits`, `servo-script` | A `WebView` can be muted, which holds for the pages it opens next, and says when it can be heard. Media elements and Web Audio make no sound before the page is clicked or typed on |
| `servo`, `servo-constellation`, `servo-constellation-traits`, `servo-script-traits`, `servo-script` | The browser can stop a page that is loading, not only the page itself |
| `servo-net`, `servo-net-traits`, `servo-script`, `servo-constellation`, `servo-constellation-traits`, `servo` | `SameSite` cookies: upstream stores the attribute and ignores it. The rules are in `servo-net/same_site.rs`; the other crates only tell it which pages a request comes from. `SameSite=None` needs `Secure`, `Secure` cookies work on `http://localhost`, and typed addresses send `Sec-Fetch-Site: none` |
| `servo`, `servo-net`, `servo-net-traits`, `servo-script` | What no page can show goes to the embedder as it arrives: files to save (`WebViewDelegate::save_download`) and PDFs (`show_pdf`), which leave an empty page. Links with a `download` attribute, `blob:` and `data:` addresses and forms can lead there too |
| `servo-constellation`, `servo-script` | A new address replaces one that is still loading; upstream ignores it. A load that leads to no page leaves the current one usable. HTML is parsed from the first bytes on, so slow pages do not stay blank |
| `servo-script`, `servo-layout`, `servo-net`, `servo-net-traits` | Inline `<svg>`: upstream draws a plain copy of the tree. So an icon with `xmlns` was missing, `currentColor` and colours from style sheets came out black, and later changes did not show. `dom/svg/svgpicture.rs` writes it with its computed styles instead, and `servo-net/inline_svgs.rs` lets equal icons share a picture |
| `servo-storage` | Without a directory, the storage registry stays in memory instead of a temporary file |
| `servo-script` | `<select>` opens on the first click. `Range.getClientRects` no longer hangs on a single text node. Style sheets carry their CSP nonce. The clipboard API refuses reads, and writes need a recent click. A video can be played again after it ended. Media Source Extensions: `dom/media/mediasource.rs`, `sourcebuffer.rs` and `sourcebufferlist.rs` are new, a `MediaSource` can have an object URL, and `htmlmediaelement.rs` plays one through `comet-media`. `waiting` fires when playback runs dry, a change of ready state no longer pauses what should play, and a page can load something else when it hears `error` |
| `servo-script-bindings` | The definitions of `MediaSource`, `SourceBuffer` and `SourceBufferList`, `MediaSource` in `srcObject` and `createObjectURL`, and `download` of links |
| `servo-layout` | CSS counters, without which every numbered list read "0. 0. 0.". Paints image masks over solid colours, `background-clip: text`, and a dark canvas for pages that ask for one |
| `stylo` | Pages that name no colour scheme stay light. Counter and mask properties and `background-clip: text` are parsed |

`ffmpeg/` is not a crate. It has its own README.

To upgrade Servo, copy in the new crates and reapply those edits. Most are plain
bug fixes that belong upstream.
