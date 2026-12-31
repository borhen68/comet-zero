//! What the browser asks of the operating system: to be the default browser,
//! and to be careful with files that came from the web.

use std::path::Path;

use url::Url;

/// Whether links in other programs open here.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DefaultBrowser {
    Yes,
    No,
    /// The system does not know this program, for example because it was started
    /// from a build folder.
    NotInstalled,
}

/// Whether an address from another program may be opened.
pub fn may_open(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https" | "file")
}

#[cfg(target_os = "macos")]
mod platform {
    use std::path::Path;
    use std::sync::OnceLock;

    use block2::RcBlock;
    use objc2::rc::{Retained, autoreleasepool};
    use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
    use objc2::{MainThreadMarker, ffi, sel};
    use objc2_app_kit::{NSApplication, NSWorkspace};
    use objc2_foundation::{
        NSArray, NSBundle, NSDictionary, NSError, NSString, NSURL, NSURLQuarantinePropertiesKey,
        ns_string,
    };
    use url::Url;

    use super::DefaultBrowser;

    /// The app that this program is part of, if it is in one.
    fn bundle() -> Option<Retained<NSURL>> {
        let bundle = NSBundle::mainBundle();
        bundle.bundleIdentifier()?;
        Some(bundle.bundleURL())
    }

    pub fn default_browser() -> DefaultBrowser {
        autoreleasepool(|_| {
            let Some(own) = bundle() else {
                return DefaultBrowser::NotInstalled;
            };
            let current = NSURL::URLWithString(ns_string!("https://example.com/"))
                .and_then(|url| NSWorkspace::sharedWorkspace().URLForApplicationToOpenURL(&url))
                .and_then(|app| app.to_file_path());
            if current.is_some() && current == own.to_file_path() {
                DefaultBrowser::Yes
            } else {
                DefaultBrowser::No
            }
        })
    }

    /// The system asks the person whether they agree, and calls `done` from
    /// another thread once they have answered.
    pub fn become_default(done: impl Fn() + Send + Sync + 'static) {
        let Some(own) = bundle() else { return };
        let answered = RcBlock::new(move |_: *mut NSError| done());
        // This covers https and web pages on disk as well.
        NSWorkspace::sharedWorkspace()
            .setDefaultApplicationAtURL_toOpenURLsWithScheme_completionHandler(
                &own,
                ns_string!("http"),
                Some(&answered),
            );
    }

    type Deliver = Box<dyn Fn(Url) + Send + Sync>;
    static DELIVER: OnceLock<Deliver> = OnceLock::new();

    extern "C-unwind" fn open_urls(
        _: &AnyObject,
        _: Sel,
        _: &NSApplication,
        urls: &NSArray<NSURL>,
    ) {
        let Some(deliver) = DELIVER.get() else { return };
        for url in urls {
            if let Some(text) = url.absoluteString()
                && let Ok(url) = Url::parse(&text.to_string())
                && super::may_open(&url)
            {
                deliver(url);
            }
        }
    }

    /// Passes on the addresses that other programs open with this one. macOS
    /// hands them to the application's delegate, which belongs to winit and does
    /// not know about them, so this teaches it. Call it before the event loop
    /// runs, or the address that started the program is missed.
    pub fn receive_addresses(deliver: impl Fn(Url) + Send + Sync + 'static) {
        let Some(main) = MainThreadMarker::new() else {
            return;
        };
        let app = NSApplication::sharedApplication(main);
        let Some(delegate) = app.delegate() else {
            log::warn!("links from other programs will not open: there is no delegate");
            return;
        };
        if DELIVER.set(Box::new(deliver)).is_err() {
            return;
        }
        // SAFETY: every Objective-C object can be used as an `AnyObject`, and
        // `delegate` keeps this one alive.
        let object = unsafe { &*Retained::as_ptr(&delegate).cast::<AnyObject>() };
        let class: *const AnyClass = object.class();
        // SAFETY: `open_urls` has the signature of `application:openURLs:`, which
        // takes two objects and returns nothing ("v@:@@"). The class is winit's
        // own and does not have the method yet.
        let added = unsafe {
            let method: Imp = std::mem::transmute(
                open_urls as extern "C-unwind" fn(&AnyObject, Sel, &NSApplication, &NSArray<NSURL>),
            );
            ffi::class_addMethod(
                class.cast_mut(),
                sel!(application:openURLs:),
                method,
                c"v@:@@".as_ptr(),
            )
        };
        if !added.as_bool() {
            log::warn!("links from other programs will not open: winit handles them");
        }
        // AppKit looks up what a delegate can do when it is set.
        app.setDelegate(None);
        app.setDelegate(Some(&delegate));
    }

    pub fn mark_downloaded(path: &Path) -> Result<(), String> {
        autoreleasepool(|_| {
            let url = NSURL::from_file_path(path).ok_or("the path cannot be used")?;
            // Where the file came from is left out: the system would keep that in
            // a list of its own, which clearing the history here cannot reach.
            let properties = NSDictionary::<NSString, NSString>::from_slices(
                &[ns_string!("LSQuarantineType")],
                &[ns_string!("LSQuarantineTypeWebDownload")],
            );
            // SAFETY: a dictionary is the right type for this key.
            unsafe {
                url.setResourceValue_forKey_error(Some(&properties), NSURLQuarantinePropertiesKey)
            }
            .map_err(|error| error.localizedDescription().to_string())
        })
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::process::Command;

    use super::DefaultBrowser;

    const ENTRY: &str = "comet-zero.desktop";

    pub fn default_browser() -> DefaultBrowser {
        let answer = Command::new("xdg-settings")
            .args(["check", "default-web-browser", ENTRY])
            .output();
        match answer {
            Ok(output) if output.stdout.starts_with(b"yes") => DefaultBrowser::Yes,
            Ok(output) if output.stdout.starts_with(b"no") => DefaultBrowser::No,
            _ => DefaultBrowser::NotInstalled,
        }
    }

    pub fn become_default(done: impl Fn() + Send + Sync + 'static) {
        let asked = Command::new("xdg-settings")
            .args(["set", "default-web-browser", ENTRY])
            .status();
        if let Err(error) = asked {
            log::warn!("could not change the default browser: {error}");
        }
        done();
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod platform {
    use super::DefaultBrowser;

    pub fn default_browser() -> DefaultBrowser {
        DefaultBrowser::NotInstalled
    }

    pub fn become_default(_: impl Fn() + Send + Sync + 'static) {}
}

/// This can take a moment, so do not call it while drawing.
pub use platform::{become_default, default_browser};

#[cfg(target_os = "macos")]
pub use platform::receive_addresses;

/// Elsewhere a program is started with the addresses as its arguments.
#[cfg(not(target_os = "macos"))]
pub fn receive_addresses(_: impl Fn(Url) + Send + Sync + 'static) {}

/// Tells the system that a file came from the web, so that it checks programs
/// before it runs them for the first time.
pub fn mark_downloaded(path: &Path) {
    #[cfg(target_os = "macos")]
    if let Err(error) = platform::mark_downloaded(path) {
        log::warn!("could not mark {} as downloaded: {error}", path.display());
    }
    #[cfg(not(target_os = "macos"))]
    let _ = path;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pages_open_from_outside() {
        for (address, allowed) in [
            ("https://example.com/", true),
            ("file:///tmp/page.html", true),
            ("comet:settings", false),
            ("javascript:alert(1)", false),
        ] {
            assert_eq!(
                may_open(&Url::parse(address).unwrap()),
                allowed,
                "{address}"
            );
        }
    }

    #[test]
    fn a_program_outside_an_app_cannot_be_the_default() {
        if cfg!(target_os = "macos") {
            assert_eq!(default_browser(), DefaultBrowser::NotInstalled);
        }
    }
}
