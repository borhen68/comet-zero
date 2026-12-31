/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! [Comet Zero patch] Decides whether a request comes from another site, for `SameSite`
//! cookies: <https://www.ietf.org/archive/id/draft-ietf-httpbis-rfc6265bis-20.html#section-5.2>.

use std::time::{Duration, SystemTime};

use cookie::SameSite;
use net_traits::CookieSource;
use net_traits::pub_domains::is_same_site;
use net_traits::request::{Origin, Request, SiteForCookies};
use net_traits::response::RedirectTaint;

/// How long a cookie without `SameSite` still goes along with a form that another site sends
/// here. Signing in through another site relies on it, and Chrome allows it too.
const LAX_ALLOWING_UNSAFE: Duration = Duration::from_secs(120);

/// How a request relates to the site it goes to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SiteContext {
    /// Nobody but the site itself, or the person, is behind the request.
    SameSite,
    /// Another site leads the tab here, with a request that changes nothing.
    CrossSiteNavigation,
    /// Another site leads the tab here with a request that may change something: a form.
    CrossSiteFormNavigation,
    /// Another site makes the request from within its own page, or has it in a frame.
    CrossSite,
}

impl SiteContext {
    pub fn of_request(request: &Request) -> Self {
        let Origin::Origin(origin) = &request.origin else {
            // Every request that gets as far as the network has an origin.
            return Self::CrossSite;
        };
        let target = request.current_url().origin();
        let came_through_another_site =
            || request.redirect_taint_for_request() == RedirectTaint::CrossSite;
        let site = request.client.as_ref().map(|client| &client.site_for_cookies);
        let is_same_site = match site {
            Some(SiteForCookies::Browser) => {
                // Whoever redirected here chose the address, not the person.
                request
                    .url_list
                    .iter()
                    .all(|url| is_same_site(&url.origin(), &target))
            },
            Some(SiteForCookies::Page(site)) => {
                is_same_site(site, &target) &&
                    is_same_site(origin, &target) &&
                    !came_through_another_site()
            },
            Some(SiteForCookies::TopLevelNavigation) | None => {
                is_same_site(origin, &target) && !came_through_another_site()
            },
        };
        if is_same_site {
            return Self::SameSite;
        }
        match site {
            Some(SiteForCookies::Browser | SiteForCookies::TopLevelNavigation) => {
                if request.method.is_safe() {
                    Self::CrossSiteNavigation
                } else {
                    Self::CrossSiteFormNavigation
                }
            },
            _ => Self::CrossSite,
        }
    }

    pub fn of_source(source: CookieSource) -> Self {
        match source {
            CookieSource::HTTP | CookieSource::NonHTTP => Self::SameSite,
            CookieSource::NonHTTPCrossSite => Self::CrossSite,
        }
    }

    /// Whether a request may carry a cookie. No `SameSite` at all means the same as `Lax`.
    pub fn may_send(self, same_site: Option<SameSite>, created: SystemTime) -> bool {
        match self {
            Self::SameSite => true,
            _ if same_site == Some(SameSite::None) => true,
            Self::CrossSiteNavigation => same_site != Some(SameSite::Strict),
            Self::CrossSiteFormNavigation => {
                same_site.is_none() &&
                    created
                        .elapsed()
                        .is_ok_and(|age| age < LAX_ALLOWING_UNSAFE)
            },
            Self::CrossSite => false,
        }
    }

    /// Whether the answer to a request may set a cookie. A page that the tab goes to may set
    /// any, wherever the link to it was.
    pub fn may_set(self, same_site: Option<SameSite>) -> bool {
        self != Self::CrossSite || same_site == Some(SameSite::None)
    }
}
