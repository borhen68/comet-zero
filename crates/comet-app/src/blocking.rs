//! Applies the filter lists to every request and keeps a tally for each page.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::Receiver;

use comet_engine::{Request, RequestKind, RequestPolicy, ViewId};
use comet_shield::{FilterList, ResourceKind, Shield};
use url::Url;

/// The most blocked requests to list for one page. The count goes on.
const MOST_LISTED: usize = 400;
/// The most bytes that one filter list may have.
const LARGEST_LIST: u64 = 20 << 20;

/// Fetches the filter lists again, and compiles them if any has changed. This
/// takes a while, so it needs a thread of its own.
pub fn fetch_lists(cache: &Path) -> Result<Option<Shield>, String> {
    let mut changed = false;
    for list in FilterList::ALL {
        let explain = |error| format!("{}: {error}", list.name());
        let text = crate::downloads::fetch_text(list.address(), LARGEST_LIST).map_err(explain)?;
        changed |= comet_shield::keep(cache, list, &text).map_err(explain)?;
    }
    Ok(changed.then(|| Shield::load(Some(cache))))
}

#[derive(Clone, Debug)]
pub struct Blocked {
    pub host: String,
    pub path: String,
    pub kind: ResourceKind,
    pub rule: String,
}

#[derive(Clone, Debug, Default)]
pub struct Tally {
    page: Option<Url>,
    pub blocked: Vec<Blocked>,
    pub blocked_count: usize,
    pub allowed_count: usize,
}

pub struct Guard {
    shield: RefCell<Loading>,
    tallies: RefCell<HashMap<ViewId, Tally>>,
    /// Sites where the person has turned blocking off.
    pub off_for: RefCell<HashSet<String>>,
}

enum Loading {
    Pending(Receiver<Shield>),
    Ready(Shield),
    Failed,
}

impl Guard {
    /// Starts loading the lists on another thread. Requests made before they
    /// are ready wait, so nothing slips through while starting up.
    pub fn new(cache: Option<PathBuf>, off_for: HashSet<String>) -> Rc<Self> {
        let (sender, receiver) = std::sync::mpsc::channel();
        let started = std::thread::Builder::new()
            .name("filter-lists".into())
            .spawn(move || {
                // Fails only if the browser closed in the meantime.
                let _ = sender.send(Shield::load(cache.as_deref()));
            });
        Rc::new(Self {
            shield: RefCell::new(match started {
                Ok(_) => Loading::Pending(receiver),
                Err(_) => Loading::Ready(Shield::load(None)),
            }),
            tallies: RefCell::default(),
            off_for: RefCell::new(off_for),
        })
    }

    fn with_shield<T>(&self, use_it: impl FnOnce(&Shield) -> T) -> Option<T> {
        let mut shield = self.shield.borrow_mut();
        if let Loading::Pending(receiver) = &*shield {
            *shield = match receiver.recv() {
                Ok(ready) => Loading::Ready(ready),
                Err(_) => {
                    eprintln!("comet-zero: the filter lists did not load; nothing is blocked");
                    Loading::Failed
                }
            };
        }
        match &*shield {
            Loading::Ready(shield) => Some(use_it(shield)),
            Loading::Pending(_) | Loading::Failed => None,
        }
    }

    /// Decides by these rules from now on.
    pub fn replace(&self, shield: Shield) {
        *self.shield.borrow_mut() = Loading::Ready(shield);
    }

    /// Finds which list a rule came from. Call it for what is on screen only.
    pub fn list_of(&self, rule: &str) -> Option<FilterList> {
        self.with_shield(|shield| shield.list_of(rule)).flatten()
    }

    pub fn is_on_for(&self, host: &str) -> bool {
        !self.off_for.borrow().contains(host)
    }

    pub fn tally(&self, view: ViewId) -> Tally {
        self.tallies
            .borrow()
            .get(&view)
            .cloned()
            .unwrap_or_default()
    }

    pub fn blocked_count(&self, view: ViewId) -> usize {
        self.tallies
            .borrow()
            .get(&view)
            .map_or(0, |tally| tally.blocked_count)
    }

    /// Starts counting again because the page is being loaded again.
    pub fn reset(&self, view: ViewId) {
        self.tallies.borrow_mut().remove(&view);
    }

    pub fn hiding_css(&self, url: &str, classes: &[String], ids: &[String]) -> String {
        self.with_shield(|shield| shield.hiding_css(url, classes, ids))
            .unwrap_or_default()
    }
}

impl RequestPolicy for Guard {
    fn allows(&self, request: &Request) -> bool {
        let page_host = request.page.host_str().unwrap_or_default();
        let kind = match request.kind {
            RequestKind::Document => ResourceKind::Document,
            RequestKind::Frame => ResourceKind::Frame,
            RequestKind::Script => ResourceKind::Script,
            RequestKind::Style => ResourceKind::Style,
            RequestKind::Image => ResourceKind::Image,
            RequestKind::Font => ResourceKind::Font,
            RequestKind::Media => ResourceKind::Media,
            RequestKind::Fetch => ResourceKind::Fetch,
            RequestKind::Other => ResourceKind::Other,
        };
        let rule = self
            .is_on_for(page_host)
            .then(|| {
                self.with_shield(|shield| {
                    shield.blocks(request.url.as_str(), request.page.as_str(), kind)
                })
            })
            .flatten()
            .flatten();
        let mut tallies = self.tallies.borrow_mut();
        let tally = tallies.entry(request.view).or_default();
        if tally.page.as_ref() != Some(&request.page) {
            *tally = Tally {
                page: Some(request.page.clone()),
                ..Tally::default()
            };
        }
        let Some(rule) = rule else {
            tally.allowed_count += 1;
            return true;
        };
        tally.blocked_count += 1;
        if tally.blocked.len() < MOST_LISTED {
            tally.blocked.push(Blocked {
                host: request.url.host_str().unwrap_or_default().to_owned(),
                path: request.url.path().to_owned(),
                kind,
                rule,
            });
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(url: &str, page: &str) -> Request {
        Request {
            view: ViewId(1),
            url: Url::parse(url).unwrap(),
            page: Url::parse(page).unwrap(),
            kind: RequestKind::Script,
        }
    }

    #[test]
    fn counts_what_it_blocks_and_respects_exceptions() {
        let guard = Guard::new(None, HashSet::from(["friend.example".to_owned()]));
        let tracker = "https://www.google-analytics.com/analytics.js";
        assert!(!guard.allows(&request(tracker, "https://news.example/")));
        assert!(guard.allows(&request(
            "https://news.example/a.js",
            "https://news.example/"
        )));
        let tally = guard.tally(ViewId(1));
        assert_eq!((tally.blocked_count, tally.allowed_count), (1, 1));
        assert_eq!(tally.blocked[0].host, "www.google-analytics.com");
        assert!(!tally.blocked[0].rule.is_empty());

        assert!(guard.allows(&request(tracker, "https://friend.example/")));
        guard.reset(ViewId(1));
        assert_eq!(guard.blocked_count(ViewId(1)), 0);
    }
}
