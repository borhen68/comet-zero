//! Saves files. The engine hands over what it cannot show as it arrives. What a
//! person picks from a menu is fetched here, with the page's cookies.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

use comet_engine::Download;
use url::Url;

const MOST_REDIRECTS: usize = 10;

pub struct Transfer {
    pub id: u64,
    pub url: Url,
    pub path: PathBuf,
    progress: Arc<Progress>,
    pub outcome: Option<Result<u64, String>>,
}

#[derive(Default)]
struct Progress {
    received: AtomicU64,
    /// Zero until known.
    total: AtomicU64,
    cancelled: AtomicBool,
}

/// Where what goes into a file comes from.
pub enum Contents {
    /// A server, which gets these cookies.
    Web(Option<String>),
    /// The engine, which knows how much there will be if the server said so.
    Arriving(Box<dyn Read + Send>, Option<u64>),
    /// What has arrived already.
    Bytes(Arc<Vec<u8>>),
    /// Another file.
    File(PathBuf),
}

impl Transfer {
    pub fn received(&self) -> u64 {
        self.progress.received.load(Ordering::Relaxed)
    }

    /// How much is done, from 0 to 1, if the server said how much there is.
    pub fn fraction(&self) -> Option<f32> {
        let total = self.progress.total.load(Ordering::Relaxed);
        (total > 0).then(|| (self.received() as f32 / total as f32).min(1.0))
    }

    pub fn cancel(&self) {
        self.progress.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

pub struct Downloads {
    pub transfers: Vec<Transfer>,
    directory: PathBuf,
    finished: (Sender<Finished>, Receiver<Finished>),
    next_id: u64,
    wake: Arc<dyn Fn() + Send + Sync>,
}

type Finished = (u64, Result<u64, String>);

impl Downloads {
    pub fn new(wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            transfers: Vec::new(),
            directory: dirs::download_dir()
                .or_else(dirs::home_dir)
                .unwrap_or_else(std::env::temp_dir),
            finished: channel(),
            next_id: 1,
            wake,
        }
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn active(&self) -> impl Iterator<Item = &Transfer> {
        self.transfers.iter().filter(|t| t.outcome.is_none())
    }

    /// Starts saving a file and returns the name it will have.
    pub fn start(
        &mut self,
        download: &Download,
        cookies: Option<String>,
    ) -> Result<String, String> {
        let name = file_name(
            download.disposition.as_deref(),
            download.name.as_deref(),
            &download.url,
        );
        self.start_named(&name, download.url.clone(), Contents::Web(cookies))
    }

    /// Starts saving to the download directory, under this name if it is free.
    pub fn start_named(
        &mut self,
        name: &str,
        url: Url,
        contents: Contents,
    ) -> Result<String, String> {
        std::fs::create_dir_all(&self.directory)
            .map_err(|e| format!("could not use {}: {e}", self.directory.display()))?;
        let (path, partial) = reserve(&self.directory, name)
            .map_err(|e| format!("could not write to {}: {e}", self.directory.display()))?;
        self.save(url, path, partial, contents)
    }

    /// Starts saving to a place that a person chose. What is there already is
    /// replaced once everything has arrived.
    pub fn start_at(
        &mut self,
        path: PathBuf,
        url: Url,
        contents: Contents,
    ) -> Result<String, String> {
        let part = partial_path(&path);
        let partial = File::create_new(&part)
            .map_err(|e| format!("could not write to {}: {e}", part.display()))?;
        self.save(url, path, partial, contents)
    }

    fn save(
        &mut self,
        url: Url,
        path: PathBuf,
        mut partial: File,
        contents: Contents,
    ) -> Result<String, String> {
        // What the browser did not make itself gets the system's mark for that.
        let is_foreign = !matches!(contents, Contents::File(_));
        let id = self.next_id;
        self.next_id += 1;
        let transfer = Transfer {
            id,
            url: url.clone(),
            path: path.clone(),
            progress: Arc::default(),
            outcome: None,
        };
        let name = transfer.name();
        let progress = transfer.progress.clone();
        let (finished, wake) = (self.finished.0.clone(), self.wake.clone());
        std::thread::Builder::new()
            .name("download".into())
            .spawn(move || {
                let part = partial_path(&path);
                let result = match contents {
                    Contents::Web(cookies) => {
                        fetch(&url, cookies.as_deref(), &mut partial, &progress, &*wake)
                    }
                    Contents::Arriving(body, length) => {
                        let total = length.unwrap_or(0);
                        progress.total.store(total, Ordering::Relaxed);
                        copy(body, &mut partial, total, &progress, &*wake)
                    }
                    Contents::Bytes(bytes) => {
                        let total = bytes.len() as u64;
                        copy(&bytes[..], &mut partial, total, &progress, &*wake)
                    }
                    Contents::File(from) => File::open(from)
                        .map_err(|e| e.to_string())
                        .and_then(|from| copy(from, &mut partial, 0, &progress, &*wake)),
                };
                drop(partial);
                let result = result.and_then(|bytes| {
                    if is_foreign {
                        crate::system::mark_downloaded(&part);
                    }
                    std::fs::rename(&part, &path).map_err(|e| e.to_string())?;
                    Ok(bytes)
                });
                if result.is_err() {
                    let _ = std::fs::remove_file(&part);
                }
                let _ = finished.send((id, result));
                wake();
            })
            .map_err(|e| e.to_string())?;
        self.transfers.insert(0, transfer);
        Ok(name)
    }

    /// Notes which transfers have ended since the last call.
    pub fn collect_finished(&mut self) -> Vec<u64> {
        let mut ended = Vec::new();
        while let Ok((id, result)) = self.finished.1.try_recv() {
            if let Some(transfer) = self.transfers.iter_mut().find(|t| t.id == id) {
                transfer.outcome = Some(result);
                ended.push(id);
            }
        }
        ended
    }

    /// Stops everything and removes what is unfinished.
    pub fn cancel_all(&mut self) {
        for transfer in self.active() {
            transfer.cancel();
            let _ = std::fs::remove_file(partial_path(&transfer.path));
        }
    }
}

type AgentConfig = ureq::config::ConfigBuilder<ureq::typestate::AgentScope>;

fn agent(change: impl FnOnce(AgentConfig) -> AgentConfig) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .user_agent(comet_engine_servo::user_agent())
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        );
    change(config).build().into()
}

/// Fetches a text of at most `most` bytes over HTTPS, without cookies.
pub fn fetch_text(address: &str, most: u64) -> Result<String, String> {
    let agent = agent(|config| {
        config
            .https_only(true)
            .timeout_global(Some(std::time::Duration::from_secs(90)))
    });
    let mut response = agent.get(address).call().map_err(|e| e.to_string())?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("the server answered with an error ({status})"));
    }
    let total = response.body().content_length();
    let body = response.body_mut().with_config().limit(most);
    let text = body.read_to_string().map_err(|e| e.to_string())?;
    if total.is_some_and(|total| (text.len() as u64) < total) {
        return Err("the connection was lost before the end".to_owned());
    }
    Ok(text)
}

fn fetch(
    url: &Url,
    cookies: Option<&str>,
    file: &mut File,
    progress: &Progress,
    wake: &dyn Fn(),
) -> Result<u64, String> {
    let mut response = get(url, cookies)?;
    let total = response.body().content_length().unwrap_or(0);
    progress.total.store(total, Ordering::Relaxed);
    copy(response.body_mut().as_reader(), file, total, progress, wake)
}

/// Asks for a file, wherever the server sends us for it.
pub fn get(url: &Url, cookies: Option<&str>) -> Result<ureq::http::Response<ureq::Body>, String> {
    let agent = agent(|config| config.max_redirects(0));
    let mut target = url.clone();
    for _ in 0..=MOST_REDIRECTS {
        let mut request = agent.get(target.as_str());
        // Cookies belong to the site they came from, so a redirect to another
        // one must not carry them along.
        if let Some(cookies) = cookies.filter(|_| target.origin() == url.origin()) {
            request = request.header("cookie", cookies);
        }
        let response = request.call().map_err(|e| e.to_string())?;
        let status = response.status();
        if status.is_redirection() {
            let location = response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
                .ok_or("the server sent a redirect that leads nowhere")?;
            let next = target.join(location).map_err(|e| e.to_string())?;
            if next.scheme() != "https" && (target.scheme() == "https" || next.scheme() != "http") {
                return Err("the server redirected to an insecure address".to_owned());
            }
            target = next;
            continue;
        }
        if !status.is_success() {
            return Err(format!("the server answered with an error ({status})"));
        }
        return Ok(response);
    }
    Err("the server redirected too many times".to_owned())
}

fn copy(
    mut body: impl Read,
    file: &mut File,
    total: u64,
    progress: &Progress,
    wake: &dyn Fn(),
) -> Result<u64, String> {
    let mut buffer = vec![0; 64 * 1024];
    let mut received = 0;
    let mut announced = std::time::Instant::now();
    loop {
        if progress.cancelled.load(Ordering::Relaxed) {
            return Err("Cancelled".to_owned());
        }
        let count = body.read(&mut buffer).map_err(|e| e.to_string())?;
        if count == 0 {
            break;
        }
        file.write_all(&buffer[..count])
            .map_err(|e| e.to_string())?;
        received += count as u64;
        progress.received.store(received, Ordering::Relaxed);
        if announced.elapsed().as_millis() > 100 {
            announced = std::time::Instant::now();
            wake();
        }
    }
    if total > 0 && received < total {
        return Err("the connection was lost before the end".to_owned());
    }
    file.sync_all().map_err(|e| e.to_string())?;
    Ok(received)
}

fn partial_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".part");
    name.into()
}

/// Finds a name that is not taken and creates the file to write into.
fn reserve(directory: &Path, name: &str) -> std::io::Result<(PathBuf, File)> {
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, format!(".{extension}")),
        _ => (name, String::new()),
    };
    for number in 0.. {
        let path = directory.join(match number {
            0 => name.to_owned(),
            n => format!("{stem} ({n}){extension}"),
        });
        if path.exists() {
            continue;
        }
        match File::create_new(partial_path(&path)) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    unreachable!("there is always another number")
}

/// Picks a file name. It may come from a hostile server, so it can never lead
/// out of the download directory or hide the file.
pub fn file_name(disposition: Option<&str>, wanted: Option<&str>, url: &Url) -> String {
    let suggested = disposition
        .and_then(from_disposition)
        .or_else(|| wanted.map(str::to_owned))
        .or_else(|| {
            let last = url.path_segments()?.next_back()?;
            Some(percent_decode(last))
        });
    clean(&suggested.unwrap_or_default())
}

/// Names a file after the title of the page in it.
pub fn page_name(title: &str, url: &Url) -> String {
    let title = title.trim().replace(['/', '\\'], "-");
    let name = if title.is_empty() {
        crate::address::site(url)
    } else {
        title
    };
    let name = clean(&name);
    let name = name.strip_suffix(".html").unwrap_or(&name);
    format!("{name}.html")
}

fn clean(name: &str) -> String {
    let clean: String = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control() && !"<>:\"|?*".contains(*c))
        // Marks that make a name read backwards can disguise its extension.
        .filter(|c| !matches!(c, '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .collect();
    let clean = clean
        .trim()
        .trim_start_matches('.')
        .trim_end_matches(['.', ' ']);
    if clean.is_empty() {
        return "download".to_owned();
    }
    // Leave room for " (1).part" within the usual limit of 255 bytes.
    let mut end = clean.len();
    if end > 200 {
        end = 200;
        while !clean.is_char_boundary(end) {
            end -= 1;
        }
    }
    clean[..end].to_owned()
}

fn from_disposition(header: &str) -> Option<String> {
    let mut plain = None;
    for part in split_parameters(header) {
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim().to_ascii_lowercase().as_str() {
            // The extended form wins because it can hold any character.
            "filename*" => {
                let encoded = value.splitn(3, '\'').nth(2)?;
                return Some(percent_decode(encoded));
            }
            "filename" => {
                plain = Some(
                    match value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
                        Some(quoted) => quoted.replace("\\\"", "\""),
                        None => value.to_owned(),
                    },
                );
            }
            _ => {}
        }
    }
    plain
}

/// Splits at semicolons that are not inside quotes.
fn split_parameters(header: &str) -> Vec<&str> {
    let (mut parts, mut start, mut quoted) = (Vec::new(), 0, false);
    for (index, character) in header.char_indices() {
        match character {
            '"' => quoted = !quoted,
            ';' if !quoted => {
                parts.push(&header[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(&header[start..]);
    parts
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let decoded = (bytes[index] == b'%')
            .then(|| {
                let hex = std::str::from_utf8(bytes.get(index + 1..index + 3)?).ok()?;
                u8::from_str_radix(hex, 16).ok()
            })
            .flatten();
        match decoded {
            Some(byte) => {
                out.push(byte);
                index += 3;
            }
            None => {
                out.push(bytes[index]);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn size(bytes: u64) -> String {
    let mut amount = bytes as f64;
    for unit in ["bytes", "KB", "MB", "GB"] {
        if amount < 1000.0 || unit == "GB" {
            return if unit == "bytes" || amount >= 100.0 {
                format!("{amount:.0} {unit}")
            } else {
                format!("{amount:.1} {unit}")
            };
        }
        amount /= 1000.0;
    }
    unreachable!("the last unit always returns")
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    use super::*;

    fn name(disposition: Option<&str>, url: &str) -> String {
        file_name(disposition, None, &Url::parse(url).unwrap())
    }

    #[test]
    fn names_files_like_the_server_does() {
        let url = "https://x.example/files/r%C3%A9sum%C3%A9.pdf?x=1";
        assert_eq!(name(None, url), "résumé.pdf");
        assert_eq!(
            name(Some("attachment; filename=\"a; b.zip\""), url),
            "a; b.zip"
        );
        assert_eq!(
            name(
                Some("attachment; filename=plain.txt; filename*=UTF-8''na%C3%AFve.txt"),
                url
            ),
            "naïve.txt"
        );
        assert_eq!(name(None, "https://x.example/"), "download");
    }

    #[test]
    fn hostile_names_stay_in_the_directory() {
        let url = "https://x.example/";
        for (given, expected) in [
            ("../../.bashrc", "bashrc"),
            ("..\\..\\evil.exe", "evil.exe"),
            ("/etc/passwd", "passwd"),
            ("..", "download"),
            ("photo\u{202e}gpj.exe", "photogpj.exe"),
            ("a\nb.txt", "ab.txt"),
        ] {
            let header = format!("attachment; filename=\"{given}\"");
            assert_eq!(name(Some(&header), url), expected, "{given:?}");
        }
        let long = format!("attachment; filename=\"{}\"", "é".repeat(400));
        assert!(name(Some(&long), url).len() <= 200);
    }

    #[test]
    fn takes_the_name_that_a_page_suggests_unless_the_server_has_one() {
        let url = Url::parse("blob:https://a.example/5a7e").unwrap();
        let name = |header, wanted| file_name(header, wanted, &url);
        assert_eq!(name(None, Some("report.csv")), "report.csv");
        assert_eq!(name(None, Some("../../.zshrc")), "zshrc");
        assert_eq!(
            name(Some("attachment; filename=a.txt"), Some("b.txt")),
            "a.txt"
        );
        assert_eq!(name(None, None), "download");
    }

    #[test]
    fn names_pages_after_their_title() {
        let url = Url::parse("https://www.x.example/a?b").unwrap();
        for (title, expected) in [
            ("Cats: a / b", "Cats a - b.html"),
            ("index.html", "index.html"),
            ("  ", "x.example.html"),
            ("../../.zshrc", "-..-.zshrc.html"),
            ("???", "download.html"),
        ] {
            assert_eq!(page_name(title, &url), expected, "{title:?}");
        }
    }

    #[test]
    fn saves_over_the_file_that_was_chosen() {
        let directory = std::env::temp_dir().join(format!("comet-save-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let (from, to) = (directory.join("from.html"), directory.join("to.html"));
        std::fs::write(&from, "new").unwrap();
        std::fs::write(&to, "old and longer").unwrap();
        let mut downloads = Downloads::new(Arc::new(|| {}));
        let url = Url::from_file_path(&from).unwrap();
        let mut save = |from: &Path| {
            let contents = Contents::File(from.to_owned());
            downloads
                .start_at(to.clone(), url.clone(), contents)
                .unwrap();
            while downloads.collect_finished().is_empty() {
                std::thread::yield_now();
            }
            downloads.transfers[0].outcome.clone().unwrap()
        };
        assert_eq!(save(&from), Ok(3));
        assert_eq!(std::fs::read(&to).unwrap(), b"new");
        // What cannot be read leaves the old file alone.
        assert!(save(&directory.join("missing")).is_err());
        assert_eq!(std::fs::read(&to).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 2);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn formats_sizes() {
        for (bytes, text) in [(0, "0 bytes"), (1_500, "1.5 KB"), (250_000_000, "250 MB")] {
            assert_eq!(size(bytes), text);
        }
    }

    /// Answers one connection for every response and returns the requests.
    fn serve(responses: Vec<String>) -> (Url, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/file.bin", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            responses
                .into_iter()
                .map(|response| {
                    let (mut stream, _) = listener.accept().unwrap();
                    let mut request = String::new();
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    while !request.ends_with("\r\n\r\n") {
                        reader.read_line(&mut request).unwrap();
                    }
                    stream.write_all(response.as_bytes()).unwrap();
                    request.to_ascii_lowercase()
                })
                .collect()
        });
        (Url::parse(&url).unwrap(), server)
    }

    fn download(responses: Vec<String>) -> (Result<u64, String>, PathBuf, Vec<String>) {
        comet_engine_servo::install_crypto_provider();
        let (url, server) = serve(responses);
        let directory = std::env::temp_dir().join(format!(
            "comet-download-{}-{}",
            std::process::id(),
            url.port().unwrap()
        ));
        let mut downloads = Downloads::new(Arc::new(|| {}));
        downloads.directory = directory.clone();
        let request = Download {
            page: None,
            name: None,
            url,
            disposition: None,
        };
        downloads.start(&request, Some("a=1".into())).unwrap();
        let requests = server.join().unwrap();
        while downloads.collect_finished().is_empty() {
            std::thread::yield_now();
        }
        let outcome = downloads.transfers[0].outcome.clone().unwrap();
        (outcome, directory, requests)
    }

    #[test]
    fn saves_a_file_with_the_pages_cookies() {
        let body = "HTTP/1.1 200 OK\r\ncontent-length: 5\r\nconnection: close\r\n\r\nhello";
        let (outcome, directory, requests) = download(vec![body.into()]);
        assert_eq!(outcome, Ok(5));
        assert!(requests[0].contains("cookie: a=1"));
        assert_eq!(std::fs::read(directory.join("file.bin")).unwrap(), b"hello");
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);
        if cfg!(target_os = "macos") {
            let mark = std::process::Command::new("/usr/bin/xattr")
                .args(["-p", "com.apple.quarantine"])
                .arg(directory.join("file.bin"))
                .output()
                .unwrap();
            // The first number says that a check is still to be made.
            assert!(mark.stdout.starts_with(b"0081;"), "{mark:?}");
        }
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_broken_download_leaves_nothing_behind() {
        let body = "HTTP/1.1 200 OK\r\ncontent-length: 50\r\nconnection: close\r\n\r\nhello";
        let (outcome, directory, _) = download(vec![body.into()]);
        assert!(outcome.is_err());
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 0);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn cookies_do_not_follow_a_redirect_to_another_site() {
        let ok = "HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok";
        let (elsewhere, other) = serve(vec![ok.into()]);
        let moved = format!(
            "HTTP/1.1 302 Found\r\nlocation: {elsewhere}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
        );
        let (outcome, directory, first) = download(vec![moved]);
        assert_eq!(outcome, Ok(2));
        assert!(first[0].contains("cookie"));
        assert!(!other.join().unwrap()[0].contains("cookie"));
        std::fs::remove_dir_all(directory).unwrap();
    }
}
