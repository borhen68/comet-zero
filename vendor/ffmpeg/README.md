# FFmpeg

`ffmpeg-9.1.tar.xz` is the unchanged source from
<https://ffmpeg.org/releases/ffmpeg-9.1.tar.xz>.

    SHA-256  1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433

`crates/comet-media/build.rs` builds it and lists the formats that are switched
on. Nothing under the GPL is among them, so it falls under the LGPL 2.1 or later
(`COPYING.LGPLv2.1`). To use another version, replace the archive and change
`VERSION` there.

H.264 and AAC are covered by patents in some countries. That is no problem for
building Comet Zero yourself, but look into it before you sell copies.
