//! The files Servo needs at runtime, compiled in.
//!
//! Most are Servo's own. The error pages are ours: Servo's certificate page
//! offers an "allow temporarily" button, and TLS verification must never be
//! that easy to switch off. Ours never contain the `${secret}` or `${bytes}`
//! placeholders, so a page cannot obtain what it would need to add an exception.

use std::path::PathBuf;

use servo::resources::{Resource, ResourceBytes, ResourceReaderMethods};

struct EmbeddedResources;

impl ResourceReaderMethods for EmbeddedResources {
    fn read(&self, resource: Resource) -> ResourceBytes {
        ResourceBytes::from_static(match resource {
            Resource::BluetoothBlocklist => include_bytes!("../resources/gatt_blocklist.txt"),
            Resource::DomainList => include_bytes!("../resources/public_domains.txt"),
            Resource::HstsPreloadList => include_bytes!("../resources/hsts_preload.fstmap"),
            Resource::BadCertHTML => include_bytes!("../resources/bad-certificate.html"),
            Resource::NetErrorHTML => include_bytes!("../resources/network-error.html"),
            Resource::BrokenImageIcon => include_bytes!("../resources/rippy.png"),
            Resource::CrashHTML => include_bytes!("../resources/crash.html"),
            Resource::DirectoryListingHTML => {
                include_bytes!("../resources/directory-listing.html")
            }
            Resource::AboutMemoryHTML => include_bytes!("../resources/about-memory.html"),
            Resource::DebuggerJS => include_bytes!("../resources/debugger.js"),
            Resource::JsonViewerHTML => include_bytes!("../resources/json-viewer.html"),
        })
    }

    fn sandbox_access_files(&self) -> Vec<PathBuf> {
        Vec::new()
    }

    fn sandbox_access_files_dirs(&self) -> Vec<PathBuf> {
        Vec::new()
    }
}

servo::submit_resource_reader!(&EmbeddedResources);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn certificate_page_offers_no_bypass() {
        let page = EmbeddedResources.read(Resource::BadCertHTML).into_vec();
        let page = String::from_utf8(page).unwrap();
        assert!(page.contains("${reason}"));
        for forbidden in ["${secret}", "${bytes}", "allowcert", "<script", "<button"] {
            assert!(!page.contains(forbidden), "page contains {forbidden}");
        }
    }

    #[test]
    fn error_pages_forbid_scripts() {
        // Error text can quote the server, so markup hidden in it must be inert.
        for resource in [
            Resource::BadCertHTML,
            Resource::NetErrorHTML,
            Resource::CrashHTML,
        ] {
            let page = String::from_utf8(EmbeddedResources.read(resource).into_vec()).unwrap();
            let policy = page.find("default-src 'none'").expect("no policy");
            let first_placeholder = page.find("${").expect("no placeholder");
            assert!(policy < first_placeholder);
        }
    }
}
