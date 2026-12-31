//! Works out what someone meant by the text they typed.

use std::net::IpAddr;
use std::path::{Path, PathBuf};

use url::{Host, Url};

use crate::source;

pub const START: &str = "comet:start";

/// The address of a tab that has not been anywhere yet.
pub fn start() -> Url {
    Url::parse(START).expect("a constant that a test covers")
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SearchEngine {
    #[default]
    DuckDuckGo,
    Brave,
    Startpage,
    Google,
    Wikipedia,
}

impl SearchEngine {
    pub const ALL: [Self; 5] = [
        Self::DuckDuckGo,
        Self::Brave,
        Self::Startpage,
        Self::Google,
        Self::Wikipedia,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::DuckDuckGo => "DuckDuckGo",
            Self::Brave => "Brave Search",
            Self::Startpage => "Startpage",
            Self::Google => "Google",
            Self::Wikipedia => "Wikipedia",
        }
    }

    pub fn search(self, words: &str) -> Url {
        let (base, parameter) = match self {
            Self::DuckDuckGo => ("https://duckduckgo.com/", "q"),
            Self::Brave => ("https://search.brave.com/search", "q"),
            Self::Startpage => ("https://www.startpage.com/sp/search", "query"),
            Self::Google => ("https://www.google.com/search", "q"),
            Self::Wikipedia => ("https://en.wikipedia.org/w/index.php", "search"),
        };
        let mut url = Url::parse(base).expect("constants that a test covers");
        url.query_pairs_mut().append_pair(parameter, words);
        url
    }
}

/// Reads `text` as an address, or returns `None` if it looks like a search.
pub fn parse(text: &str) -> Option<Url> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if let Some(path) = local_path(text) {
        return Url::from_file_path(path).ok();
    }
    if text.contains(char::is_whitespace) {
        return None;
    }
    if let Some((scheme, _)) = text.split_once(':')
        && let Ok(url) = Url::parse(text)
    {
        match scheme.to_ascii_lowercase().as_str() {
            "http" | "https" => return url.has_host().then_some(url),
            "file" | "data" => return Some(url),
            source::SCHEME => return source::page(&url).map(|_| url),
            "about" => return (url.path() == "blank").then_some(url),
            // Never run code that was pasted in, and never guess at the rest:
            // `localhost:8000` also has something that looks like a scheme.
            _ => {}
        }
    }
    let url = Url::parse(&format!("https://{text}")).ok()?;
    let plausible = match url.host()? {
        Host::Domain("localhost") => true,
        Host::Domain(name) => {
            let written_like_an_address = text.contains('/') || url.port().is_some();
            match name.trim_end_matches('.').rsplit_once('.') {
                Some((rest, last)) => {
                    !rest.is_empty() && last.len() >= 2 && !last.bytes().all(|b| b.is_ascii_digit())
                }
                None => written_like_an_address && url.port().is_some(),
            }
        }
        // `Url` reads bare numbers such as 1234 as IP addresses. People do not.
        Host::Ipv4(_) => text.split(['/', ':']).next()?.split('.').count() == 4,
        Host::Ipv6(_) => true,
    };
    if !plausible || !url.username().is_empty() {
        return None;
    }
    if is_this_network(&url) {
        // Machines at home rarely have certificates.
        return Url::parse(&format!("http://{text}")).ok();
    }
    Some(url)
}

fn local_path(text: &str) -> Option<PathBuf> {
    let path = match text.strip_prefix("~/") {
        Some(rest) => dirs::home_dir()?.join(rest),
        None => PathBuf::from(text),
    };
    (path.is_absolute() && path.exists()).then_some(path)
}

fn is_this_network(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => name == "localhost" || name.ends_with(".localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Some(Host::Ipv6(ip)) => IpAddr::V6(ip).is_loopback(),
        None => false,
    }
}

/// Turns something named on the command line into an address.
pub fn from_argument(text: &str) -> Result<Url, String> {
    let path = Path::new(text);
    if path.exists() {
        let path = path
            .canonicalize()
            .map_err(|e| format!("could not read {text}: {e}"))?;
        return Url::from_file_path(path).map_err(|()| format!("could not open {text}"));
    }
    parse(text).ok_or_else(|| format!("\"{text}\" is not an address or a file"))
}

/// The part of an address people recognise a site by.
pub fn site(url: &Url) -> String {
    match url.scheme() {
        "file" => "Local file".to_owned(),
        "data" => "Embedded page".to_owned(),
        _ => match url.host_str() {
            Some(host) => host.strip_prefix("www.").unwrap_or(host).to_owned(),
            None => url.as_str().to_owned(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Option<String> {
        parse(text).map(String::from)
    }

    #[test]
    fn constants_are_valid() {
        assert_eq!(start().as_str(), START);
        for engine in SearchEngine::ALL {
            let url = engine.search("cats & dogs");
            assert!(url.as_str().ends_with("=cats+%26+dogs"), "{url}");
        }
    }

    #[test]
    fn reads_addresses() {
        for (typed, meant) in [
            ("example.com", "https://example.com/"),
            ("  example.com/a?b=c#d ", "https://example.com/a?b=c#d"),
            ("http://example.com", "http://example.com/"),
            ("HTTPS://Example.COM", "https://example.com/"),
            ("example.com:8443", "https://example.com:8443/"),
            ("localhost", "http://localhost/"),
            (
                "view-source:https://a.example/",
                "view-source:https://a.example/",
            ),
            ("localhost:8000/x", "http://localhost:8000/x"),
            ("devbox:3000", "https://devbox:3000/"),
            ("192.168.1.1", "http://192.168.1.1/"),
            ("9.9.9.9", "https://9.9.9.9/"),
            ("[::1]:80", "http://[::1]/"),
            ("bücher.example", "https://xn--bcher-kva.example/"),
            ("about:blank", "about:blank"),
        ] {
            assert_eq!(read(typed).as_deref(), Some(meant), "{typed}");
        }
    }

    #[test]
    fn leaves_searches_alone() {
        for typed in [
            "",
            "cats",
            "cats and dogs",
            "what is example.com",
            "3.14",
            "1234",
            "and/or",
            "note: this",
            "javascript:alert(1)",
            "someone@example.com",
            "https://",
            "about:config",
            "...",
        ] {
            assert_eq!(read(typed), None, "{typed}");
        }
    }

    #[test]
    fn names_sites() {
        let site = |url: &str| site(&Url::parse(url).unwrap());
        assert_eq!(site("https://www.example.com/a"), "example.com");
        assert_eq!(site("file:///tmp/a.html"), "Local file");
    }
}
