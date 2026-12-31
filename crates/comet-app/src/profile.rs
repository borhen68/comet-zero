//! Where the browser keeps its files, and how a second launch finds the first.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

pub struct Profile {
    pub directory: PathBuf,
    /// For things that can be rebuilt.
    pub cache: PathBuf,
    // Held for as long as the program runs.
    _lock: File,
}

pub enum Opened {
    Ready(Profile),
    /// Another Comet Zero is using this profile.
    InUse(PathBuf),
}

impl Profile {
    pub fn open(chosen: Option<PathBuf>) -> Result<Opened, String> {
        let (directory, cache) = match chosen {
            Some(directory) => (directory.clone(), directory.join("cache")),
            None => {
                let data = dirs::data_dir().ok_or("could not find a place to store data")?;
                let cache = dirs::cache_dir().unwrap_or_else(|| data.clone());
                (data.join("comet-zero"), cache.join("comet-zero"))
            }
        };
        let explain = |e: io::Error| format!("could not use {}: {e}", directory.display());
        create_private(&directory).map_err(explain)?;
        let lock = File::create(directory.join("lock")).map_err(explain)?;
        match lock.try_lock() {
            Ok(()) => Ok(Opened::Ready(Self {
                directory,
                cache,
                _lock: lock,
            })),
            Err(std::fs::TryLockError::WouldBlock) => Ok(Opened::InUse(directory)),
            Err(std::fs::TryLockError::Error(error)) => Err(explain(error)),
        }
    }

    pub fn database(&self) -> PathBuf {
        self.directory.join("comet.db")
    }

    pub fn storage(&self, workspace: &str) -> PathBuf {
        self.directory.join("sites").join(workspace)
    }
}

/// Creates a directory that other people on this computer cannot look into.
fn create_private(directory: &Path) -> io::Result<()> {
    std::fs::create_dir_all(directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Hands addresses to the browser that is already running.
#[cfg(unix)]
pub fn hand_over(directory: &Path, addresses: &[url::Url]) -> io::Result<()> {
    use std::io::Write;
    let mut stream = std::os::unix::net::UnixStream::connect(directory.join("socket"))?;
    if addresses.is_empty() {
        writeln!(stream)?;
    }
    for address in addresses {
        writeln!(stream, "{address}")?;
    }
    Ok(())
}

#[cfg(not(unix))]
pub fn hand_over(_: &Path, _: &[url::Url]) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "not available on this system",
    ))
}

/// Listens for addresses from later launches. `None` asks for a new tab.
#[cfg(unix)]
pub fn listen(
    directory: &Path,
    deliver: impl Fn(Option<url::Url>) + Send + 'static,
) -> io::Result<()> {
    use std::io::{BufRead, BufReader, Read};
    let path = directory.join("socket");
    // The lock proves that whoever made this has gone.
    match std::fs::remove_file(&path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let listener = std::os::unix::net::UnixListener::bind(path)?;
    std::thread::Builder::new()
        .name("launch-listener".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(1)));
                for line in BufReader::new(stream.take(64 * 1024)).lines() {
                    let Ok(line) = line else { break };
                    if line.is_empty() {
                        deliver(None);
                    } else if let Ok(url) = url::Url::parse(&line)
                        && crate::system::may_open(&url)
                    {
                        deliver(Some(url));
                    }
                }
            }
        })?;
    Ok(())
}

#[cfg(not(unix))]
pub fn listen(_: &Path, _: impl Fn(Option<url::Url>) + Send + 'static) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_browser_can_use_a_profile() {
        let directory = std::env::temp_dir().join(format!("comet-profile-{}", std::process::id()));
        let Ok(Opened::Ready(profile)) = Profile::open(Some(directory.clone())) else {
            panic!("a new profile should open");
        };
        assert!(matches!(
            Profile::open(Some(directory.clone())),
            Ok(Opened::InUse(_))
        ));
        drop(profile);
        assert!(matches!(
            Profile::open(Some(directory.clone())),
            Ok(Opened::Ready(_))
        ));
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_second_launch_passes_its_addresses_on() {
        let directory = std::env::temp_dir().join(format!("comet-socket-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        listen(&directory, move |url| sender.send(url).unwrap()).unwrap();
        let url = url::Url::parse("https://a.example/").unwrap();
        hand_over(&directory, std::slice::from_ref(&url)).unwrap();
        hand_over(&directory, &[]).unwrap();
        let wait = std::time::Duration::from_secs(5);
        assert_eq!(receiver.recv_timeout(wait).unwrap(), Some(url));
        assert_eq!(receiver.recv_timeout(wait).unwrap(), None);
        std::fs::remove_dir_all(directory).unwrap();
    }
}
