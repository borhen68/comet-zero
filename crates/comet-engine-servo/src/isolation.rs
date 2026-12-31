//! Confines the processes that run web content.
//!
//! Servo has a sandbox, but its Linux system call allowlist predates calls that
//! current C libraries make (`prlimit64`, for one), so the kernel kills every
//! page at startup. We leave it off and confine page processes with Landlock
//! instead, which needs neither root nor user namespaces.
//!
//! A page process never needs the network or the disk: the browser process
//! fetches everything and hands it over. So it gets no TCP, no file writes, and
//! read access to a short list of harmless system files.

use comet_engine::Isolation;

#[cfg(target_os = "linux")]
pub use linux::{confine_this_thread, detect, exit_with_parent};

#[cfg(not(target_os = "linux"))]
pub fn detect() -> Isolation {
    Isolation::ProcessOnly {
        reason: "Comet Zero has no sandbox for this operating system yet".into(),
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::path::PathBuf;

    use landlock::{
        ABI, Access, AccessFs, AccessNet, CompatLevel, Compatible, Ruleset, RulesetAttr,
        RulesetCreatedAttr, RulesetError, Scope, path_beneath_rules,
    };

    use super::Isolation;

    /// What a page process may read. Paths that do not exist are skipped.
    fn readable_paths() -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = [
            // Fonts, which page processes open by path.
            "/usr/share/fonts",
            "/usr/local/share/fonts",
            "/nix/store",
            // Processor details, used to size thread pools.
            "/sys/devices/system/cpu",
            "/sys/fs/cgroup",
            "/proc/self",
            "/proc/sys/vm/overcommit_memory",
            // The local time zone, for JavaScript dates.
            "/etc/localtime",
            "/usr/share/zoneinfo",
        ]
        .map(PathBuf::from)
        .to_vec();
        if let Some(home) = std::env::home_dir() {
            paths.push(home.join(".fonts"));
            paths.push(home.join(".local/share/fonts"));
        }
        paths
    }

    pub fn detect() -> Isolation {
        // Creating a ruleset restricts nothing; it only shows that the kernel could.
        let supported = Ruleset::default()
            .set_compatibility(CompatLevel::HardRequirement)
            .handle_access(AccessFs::from_all(ABI::V1))
            .and_then(|ruleset| ruleset.create());
        match supported {
            Ok(_) => Isolation::Sandboxed,
            Err(_) => Isolation::ProcessOnly {
                reason: "this Linux kernel does not have Landlock enabled".into(),
            },
        }
    }

    /// Asks the kernel to end this process when the browser process goes away.
    /// Servo closes pages on a normal exit, but not if the browser is killed.
    pub fn exit_with_parent() -> std::io::Result<()> {
        use rustix::process::{Signal, set_parent_process_death_signal};
        Ok(set_parent_process_death_signal(Some(Signal::KILL))?)
    }

    /// Permanently confines the calling thread and every thread it later starts.
    ///
    /// Older kernels enforce less: TCP blocking needs Linux 6.7, and isolation
    /// from other processes' signals and abstract sockets needs 6.12.
    pub fn confine_this_thread() -> Result<(), RulesetError> {
        const NEWEST: ABI = ABI::V6;
        Ruleset::default()
            .handle_access(AccessFs::from_all(NEWEST))?
            .handle_access(AccessNet::from_all(NEWEST))?
            .scope(Scope::from_all(NEWEST))?
            .create()?
            .add_rules(path_beneath_rules(
                readable_paths(),
                AccessFs::ReadFile | AccessFs::ReadDir,
            ))?
            .restrict_self()?;
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use std::io::ErrorKind;
        use std::net::{TcpListener, TcpStream};

        use super::*;

        /// Landlock applies per thread, so each check gets one to spend.
        fn confined<T: Send + 'static>(check: impl FnOnce() -> T + Send + 'static) -> Option<T> {
            if detect() != Isolation::Sandboxed {
                eprintln!("skipped: no Landlock on this kernel");
                return None;
            }
            let thread = std::thread::spawn(|| {
                confine_this_thread().unwrap();
                check()
            });
            Some(thread.join().unwrap())
        }

        #[test]
        fn files_cannot_be_read_or_written() {
            let own_source = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
            assert!(std::fs::read(own_source).is_ok());
            let target = std::env::temp_dir().join("comet-zero-must-not-exist");
            let written = target.clone();
            let Some((read, write)) =
                confined(move || (std::fs::read(own_source), std::fs::write(written, "x")))
            else {
                return;
            };
            assert_eq!(read.unwrap_err().kind(), ErrorKind::PermissionDenied);
            assert_eq!(write.unwrap_err().kind(), ErrorKind::PermissionDenied);
            assert!(!target.exists());
        }

        #[test]
        fn tcp_connections_are_refused() {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            assert!(TcpStream::connect(address).is_ok());
            let Some(result) = confined(move || TcpStream::connect(address).map(drop)) else {
                return;
            };
            assert_eq!(result.unwrap_err().kind(), ErrorKind::PermissionDenied);
        }

        #[test]
        fn processor_information_stays_readable() {
            let Some(result) =
                confined(|| std::fs::read_to_string("/sys/devices/system/cpu/possible"))
            else {
                return;
            };
            assert!(result.is_ok());
        }
    }
}
