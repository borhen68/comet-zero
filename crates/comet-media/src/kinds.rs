//! Which kinds of media can be played.

use servo_media::SupportsMediaType;

const VIDEO: &[&str] = &["avc1", "avc3", "vp8", "vp08", "vp9", "vp09"];
const SOUND: &[&str] = &["mp4a", "mp3", "opus", "vorbis", "flac", "alac", "1"];

/// Answers `canPlayType` and picks between the sources that a page offers.
pub fn support(kind: &str) -> SupportsMediaType {
    let mut parts = kind.split(';');
    let container = parts.next().unwrap_or_default().trim().to_ascii_lowercase();
    let known: &[&[&str]] = match container.as_str() {
        "video/mp4" | "video/x-m4v" | "video/quicktime" | "video/webm" | "video/x-matroska" => {
            &[VIDEO, SOUND]
        }
        "audio/mp4" | "audio/x-m4a" | "audio/m4a" | "audio/webm" | "audio/mpeg" | "audio/mp3"
        | "audio/aac" | "audio/aacp" | "audio/ogg" | "audio/opus" | "application/ogg"
        | "audio/wav" | "audio/wave" | "audio/x-wav" | "audio/vnd.wave" | "audio/flac"
        | "audio/x-flac" => &[SOUND],
        _ => return SupportsMediaType::No,
    };
    let codecs = parts.find_map(|part| {
        let (name, value) = part.split_once('=')?;
        let value = value.trim().trim_matches(['"', '\'']);
        name.trim()
            .eq_ignore_ascii_case("codecs")
            .then(|| value.to_ascii_lowercase())
    });
    let Some(codecs) = codecs.filter(|codecs| !codecs.is_empty()) else {
        return SupportsMediaType::Maybe;
    };
    let plays = |codec: &str| {
        let name = codec.trim().split('.').next().unwrap_or_default();
        known.iter().any(|names| names.contains(&name))
    };
    if codecs.split(',').all(plays) {
        SupportsMediaType::Probably
    } else {
        SupportsMediaType::No
    }
}

/// Answers `MediaSource.isTypeSupported`. Pages believe a yes, so be strict.
pub fn plays_in_pieces(kind: &str) -> bool {
    let mut parts = kind.split(';').map(|part| part.trim().to_ascii_lowercase());
    let container = parts.next().unwrap_or_default();
    if !matches!(
        container.as_str(),
        "video/mp4" | "audio/mp4" | "video/webm" | "audio/webm"
    ) || support(kind) == SupportsMediaType::No
    {
        return false;
    }
    parts
        .filter_map(|part| {
            let (name, value) = part.split_once('=')?;
            let value = value.trim().trim_matches(['"', '\'']).to_owned();
            Some((name.trim().to_owned(), value))
        })
        .all(|(name, value)| match name.as_str() {
            // Ten bits and more would play, but in the wrong colours.
            "codecs" => value.split(',').all(|codec| {
                let codec = codec.trim();
                ![
                    "vp09.02", "vp09.03", "vp9.2", "vp9.3", "avc1.6e", "avc1.7a", "avc1.f4",
                ]
                .iter()
                .any(|deep| codec.starts_with(deep))
            }),
            "eotf" => value == "bt709",
            "width" | "height" => value.parse().is_ok_and(|size: u32| size <= 8192),
            "framerate" => value.parse().is_ok_and(|rate: f64| rate <= 120.0),
            "channels" => value.parse().is_ok_and(|count: u32| count <= 8),
            "cryptoblockformat" => false,
            _ => true,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn promises_to_play_pieces_only_of_what_can_be_cut() {
        for (kind, expected) in [
            ("video/mp4; codecs=\"avc1.64001F\"", true),
            (
                "video/webm; codecs=\"vp09.00.51.08\"; width=1920; eotf=bt709",
                true,
            ),
            ("audio/webm; codecs=opus", true),
            ("video/webm; codecs=vp9; eotf=catavision", false),
            ("video/webm; codecs=\"vp09.02.51.10\"", false),
            ("video/mp4; codecs=\"av01.0.04M.08\"", false),
            ("video/webm; codecs=vp9; width=99999", false),
            ("audio/mpeg", false),
            ("video/mp2t; codecs=\"avc1.64001F\"", false),
            ("", false),
        ] {
            assert_eq!(plays_in_pieces(kind), expected, "{kind}");
        }
    }

    #[test]
    fn promises_only_what_there_is_a_decoder_for() {
        use SupportsMediaType::{Maybe, No, Probably};
        for (kind, expected) in [
            ("video/mp4", Maybe),
            ("video/mp4; codecs=\"avc1.42E01E, mp4a.40.2\"", Probably),
            ("video/webm;codecs=vp9", Probably),
            ("VIDEO/WebM; codecs='vp8, vorbis'", Probably),
            ("video/mp4; codecs=\"av01.0.04M.08\"", No),
            ("video/mp4; codecs=\"hvc1.1.6.L93.B0, mp4a.40.2\"", No),
            ("audio/mpeg", Maybe),
            ("audio/ogg; codecs=opus", Probably),
            ("audio/webm; codecs=\"vp9\"", No),
            ("application/vnd.apple.mpegurl", No),
            ("text/html", No),
            ("", No),
        ] {
            assert_eq!(support(kind), expected, "{kind}");
        }
    }
}
