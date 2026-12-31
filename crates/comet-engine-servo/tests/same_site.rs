//! Which cookies go along when one site makes the browser contact another.
//! The code under test is our patch to Servo's network crate.

use std::time::{Duration, SystemTime};

use http::Method;
use net::cookie::ServoCookie;
use net::cookie_storage::CookieStorage;
use net::same_site::SiteContext;
use net_traits::CookieSource;
use net_traits::blob_url_store::UrlWithBlobClaim;
use net_traits::request::{
    InsecureRequestsPolicy, Origin, Referrer, Request, RequestBuilder, RequestClient,
    SiteForCookies,
};
use servo::ServoUrl;

fn url(text: &str) -> ServoUrl {
    // Links this file with the crate that holds the public suffix list.
    comet_engine_servo::install_crypto_provider();
    ServoUrl::parse(text).unwrap()
}

/// A request that `page` makes to the last of `urls`, sent on by all before it.
fn request(site: SiteForCookies, page: &str, urls: &[&str], method: Method) -> Request {
    let claim = |text: &&str| UrlWithBlobClaim::from_url_without_having_claimed_blob(url(text));
    let list: Vec<_> = urls.iter().map(claim).collect();
    let origin = url(page).origin();
    RequestBuilder::new(None, list[0].clone(), Referrer::NoReferrer)
        .origin(origin.clone())
        .url_list(list)
        .method(method)
        .client(RequestClient {
            preloaded_resources: Default::default(),
            policy_container: Default::default(),
            origin: Origin::Origin(origin),
            is_nested_browsing_context: false,
            insecure_requests_policy: InsecureRequestsPolicy::DoNotUpgrade,
            upgrade_insecure_navigations_set: Default::default(),
            has_trustworthy_ancestor_origin: false,
            network_partition_key: None,
            site_for_cookies: site,
        })
        .build()
}

/// A picture, script or `fetch` in a page that is not in a frame.
fn within(page: &str, urls: &[&str]) -> SiteContext {
    let site = SiteForCookies::Page(url(page).origin());
    SiteContext::of_request(&request(site, page, urls, Method::GET))
}

/// The same in a page inside frames. The outermost page comes first.
fn within_frames(pages: &[&str], target: &str) -> SiteContext {
    let mut site = None;
    for page in pages {
        site = Some(SiteForCookies::of_document(
            site.as_ref(),
            &url(page).origin(),
        ));
    }
    let site = SiteForCookies::Page(site.unwrap());
    let page = pages.last().unwrap();
    SiteContext::of_request(&request(site, page, &[target], Method::GET))
}

fn link(page: &str, urls: &[&str], method: Method) -> SiteContext {
    let site = SiteForCookies::TopLevelNavigation;
    SiteContext::of_request(&request(site, page, urls, method))
}

fn typed(urls: &[&str]) -> SiteContext {
    let site = SiteForCookies::Browser;
    SiteContext::of_request(&request(site, "data:,", urls, Method::GET))
}

const COOKIES: [&str; 4] = [
    "strict=1; SameSite=Strict; Secure",
    "lax=1; SameSite=Lax; Secure",
    "none=1; SameSite=None; Secure",
    "plain=1; Secure",
];

fn jar_with(cookies: &[&str], from: &str, context: SiteContext) -> CookieStorage {
    let mut jar = CookieStorage::new(150);
    let from = url(from);
    for text in cookies {
        let source = CookieSource::HTTP;
        if let Some(cookie) = ServoCookie::from_cookie_string(text, &from, source, context) {
            jar.push(cookie, &from, source);
        }
    }
    jar
}

/// The names of the cookies in the jar that such a request would carry.
fn names(jar: &mut CookieStorage, to: &str, source: CookieSource, context: SiteContext) -> String {
    let list = jar.cookies_for_url(&url(to), source, context);
    let list = list.unwrap_or_default();
    let mut names: Vec<_> = list
        .split("; ")
        .filter_map(|cookie| Some(cookie.split_once('=')?.0))
        .collect();
    names.sort_unstable();
    names.join(" ")
}

/// What a site that has set every kind of cookie long ago gets back.
fn sent(context: SiteContext) -> String {
    let bank = "https://bank.example/";
    let mut jar = CookieStorage::new(150);
    for text in COOKIES {
        let source = CookieSource::HTTP;
        let same = SiteContext::SameSite;
        let mut cookie = ServoCookie::from_cookie_string(text, &url(bank), source, same).unwrap();
        cookie.creation_time = SystemTime::now() - Duration::from_secs(3600);
        jar.push(cookie, &url(bank), source);
    }
    names(&mut jar, bank, CookieSource::HTTP, context)
}

const ALL: &str = "lax none plain strict";

#[test]
fn a_site_gets_all_its_cookies_from_itself() {
    let bank = "https://bank.example/account";
    assert_eq!(sent(within(bank, &["https://bank.example/logo"])), ALL);
    // Subdomains are the same site, and ports do not matter.
    assert_eq!(sent(within(bank, &["https://img.bank.example:81/"])), ALL);
    assert_eq!(
        sent(link(bank, &["https://bank.example/"], Method::POST)),
        ALL
    );
    assert_eq!(sent(typed(&["https://bank.example/"])), ALL);
}

#[test]
fn another_site_cannot_use_a_sign_in_from_within_its_page() {
    let evil = "https://evil.example/";
    assert_eq!(sent(within(evil, &["https://bank.example/pay"])), "none");
}

#[test]
fn a_link_from_another_site_carries_lax_cookies() {
    let evil = "https://evil.example/";
    let bank = "https://bank.example/";
    assert_eq!(sent(link(evil, &[bank], Method::GET)), "lax none plain");
    assert_eq!(sent(link(evil, &[bank], Method::HEAD)), "lax none plain");
}

#[test]
fn a_form_on_another_site_does_not() {
    let context = link(
        "https://evil.example/",
        &["https://bank.example/"],
        Method::POST,
    );
    assert_eq!(sent(context), "none");
}

#[test]
fn a_form_may_carry_a_new_cookie_that_names_no_rule() {
    let bank = "https://bank.example/";
    let context = link("https://evil.example/", &[bank], Method::POST);
    let mut jar = jar_with(&COOKIES, bank, SiteContext::SameSite);
    let sent = names(&mut jar, bank, CookieSource::HTTP, context);
    assert_eq!(sent, "none plain");
}

#[test]
fn the_scheme_and_the_public_suffix_list_count() {
    let to = |page, target| within(page, &[target]);
    let cross = SiteContext::CrossSite;
    assert_eq!(to("http://a.example/", "https://a.example/"), cross);
    assert_eq!(to("https://a.github.io/", "https://b.github.io/"), cross);
    assert_eq!(to("https://a.co.uk/", "https://b.co.uk/"), cross);
    assert_eq!(to("http://localhost/", "http://127.0.0.1/"), cross);
    assert_eq!(
        to("https://a.example/", "https://a.example.evil.example/"),
        cross
    );
    let same = SiteContext::SameSite;
    assert_eq!(to("https://a.b.co.uk/", "https://c.b.co.uk/"), same);
    assert_eq!(to("http://127.0.0.1:1/", "http://127.0.0.1:2/"), same);
}

#[test]
fn a_redirect_through_another_site_counts_as_that_site() {
    let bank = "https://bank.example/";
    let evil = "https://evil.example/";
    assert_eq!(within(bank, &[bank, evil, bank]), SiteContext::CrossSite);
    let context = link(bank, &[bank, evil, bank], Method::GET);
    assert_eq!(context, SiteContext::CrossSiteNavigation);
    let context = link(evil, &[bank, "https://bank.example/2"], Method::GET);
    assert_eq!(context, SiteContext::CrossSiteNavigation);
    assert_eq!(typed(&[evil, bank]), SiteContext::CrossSiteNavigation);
    let same = SiteContext::SameSite;
    assert_eq!(typed(&[bank, "https://www.bank.example/"]), same);
    assert_eq!(within(bank, &[bank, "https://www.bank.example/"]), same);
}

#[test]
fn every_page_around_a_frame_counts() {
    let bank = "https://bank.example/";
    let evil = "https://evil.example/";
    assert_eq!(within_frames(&[bank, bank], bank), SiteContext::SameSite);
    assert_eq!(within_frames(&[evil, bank], bank), SiteContext::CrossSite);
    assert_eq!(within_frames(&[bank, evil], bank), SiteContext::CrossSite);
    let around = [bank, evil, bank];
    assert_eq!(within_frames(&around, bank), SiteContext::CrossSite);
    // A sandboxed frame has an origin like this one.
    assert_eq!(
        within_frames(&[bank, "data:,"], bank),
        SiteContext::CrossSite
    );
}

#[test]
fn only_none_cookies_can_be_set_from_another_site() {
    let bank = "https://bank.example/";
    let get = |jar: &mut CookieStorage| names(jar, bank, CookieSource::HTTP, SiteContext::SameSite);
    let mut jar = jar_with(&COOKIES, bank, SiteContext::CrossSite);
    assert_eq!(get(&mut jar), "none");
    // Whoever linked to it, a site can sign someone in on its own page.
    for context in [
        SiteContext::CrossSiteNavigation,
        SiteContext::CrossSiteFormNavigation,
    ] {
        let mut jar = jar_with(&COOKIES, bank, context);
        assert_eq!(get(&mut jar), ALL);
    }
}

#[test]
fn a_page_in_another_sites_frame_cannot_touch_the_rest_with_scripts() {
    let bank = "https://bank.example/";
    let mut jar = jar_with(&COOKIES, bank, SiteContext::SameSite);
    let mut read = |source| names(&mut jar, bank, source, SiteContext::of_source(source));
    assert_eq!(read(CookieSource::NonHTTP), ALL);
    assert_eq!(read(CookieSource::NonHTTPCrossSite), "none");
    let context = SiteContext::of_source(CookieSource::NonHTTPCrossSite);
    let mut jar = jar_with(&COOKIES, bank, context);
    let all = names(&mut jar, bank, CookieSource::HTTP, SiteContext::SameSite);
    assert_eq!(all, "none");
}

#[test]
fn scripts_never_see_http_only_cookies() {
    let bank = "https://bank.example/";
    let cookies = ["hidden=1; HttpOnly; SameSite=None; Secure"];
    let mut jar = jar_with(&cookies, bank, SiteContext::SameSite);
    for source in [CookieSource::NonHTTP, CookieSource::NonHTTPCrossSite] {
        assert_eq!(names(&mut jar, bank, source, SiteContext::SameSite), "");
    }
}

#[test]
fn none_needs_secure() {
    let set = |text, from| {
        let context = SiteContext::SameSite;
        ServoCookie::from_cookie_string(text, &url(from), CookieSource::HTTP, context).is_some()
    };
    assert!(!set("a=1; SameSite=None", "https://a.example/"));
    assert!(!set("a=1; SameSite=None; Secure", "http://a.example/"));
    assert!(set("a=1; SameSite=None; Secure", "https://a.example/"));
    // Nobody can listen in on the way to this computer.
    assert!(set("a=1; SameSite=None; Secure", "http://localhost:8000/"));
}

#[test]
fn unknown_rules_count_as_lax() {
    let bank = "https://bank.example/";
    let mut jar = jar_with(&["odd=1; SameSite=Whatever"], bank, SiteContext::SameSite);
    let mut get = |context| names(&mut jar, bank, CookieSource::HTTP, context);
    assert_eq!(get(SiteContext::CrossSiteNavigation), "odd");
    assert_eq!(get(SiteContext::CrossSite), "");
}
