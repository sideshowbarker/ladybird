/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ipc_types::{Requests_WebRequestEvent as Event, Requests_WebRequestInterest};
use crate::web_request_interest::WebRequestInterestSet;
use liburl_rust::{BasicParseOptions, Url};

fn url(string: &str) -> Url {
    liburl_rust::basic_parse(string, BasicParseOptions::new()).unwrap()
}

fn interest(event: Event, urls: &[&str], types: &[&str], blocking: bool) -> Requests_WebRequestInterest {
    Requests_WebRequestInterest {
        event,
        urls: urls.iter().map(|&url| url.into()).collect(),
        types: types.iter().map(|&t| t.into()).collect(),
        blocking,
    }
}

#[test]
fn interest_skips_unmatched_requests() {
    let mut set = WebRequestInterestSet::default();
    assert!(!set.should_report(Event::BeforeRequest, &url("https://a.example/"), "script"));

    set.set(vec![
        interest(Event::BeforeRequest, &["*://a.example/*"], &[], true),
        interest(Event::Completed, &["<all_urls>"], &["script"], false),
        interest(Event::Completed, &["not a pattern"], &[], false),
    ]);
    assert!(set.should_report(Event::BeforeRequest, &url("https://a.example/x.js"), "script"));
    assert!(!set.should_report(Event::BeforeRequest, &url("https://b.example/x.js"), "script"));
    assert!(!set.should_report(Event::SendHeaders, &url("https://a.example/x.js"), "script"));
    assert!(set.should_report(Event::Completed, &url("https://b.example/x.js"), "script"));
    assert!(!set.should_report(Event::Completed, &url("https://b.example/x.png"), "image"));
    assert!(set.wants_answer(Event::BeforeRequest, &url("https://a.example/x.js"), "script"));
    assert!(!set.wants_answer(Event::Completed, &url("https://b.example/x.js"), "script"));

    set.set(Vec::new());
    assert!(!set.should_report(Event::Completed, &url("https://b.example/x.js"), "script"));
}

#[test]
fn patterns_match_hosts_paths_and_queries() {
    let mut set = WebRequestInterestSet::default();
    set.set(vec![
        interest(Event::BeforeRequest, &["https://*.b.example/ads/*"], &[], false),
        interest(Event::BeforeRequest, &["http://c.example/*?q=1"], &[], false),
        interest(Event::BeforeRequest, &["file:///*"], &[], false),
    ]);
    let reports = |string: &str| set.should_report(Event::BeforeRequest, &url(string), "script");
    assert!(reports("https://b.example/ads/x.js"));
    assert!(reports("https://x.y.B.example/ads/x.js"));
    assert!(!reports("https://xb.example/ads/x.js"));
    assert!(!reports("http://b.example/ads/x.js"));
    assert!(!reports("https://b.example/other/x.js"));
    assert!(reports("http://c.example/x?q=1"));
    assert!(!reports("http://c.example/x?q=2"));
    assert!(reports("file:///tmp/x.html"));
    assert!(!reports("data:text/plain,x"));
}
