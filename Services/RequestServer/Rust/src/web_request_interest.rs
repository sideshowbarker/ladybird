/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The requests that extensions' webRequest listeners want to hear about.

use crate::ipc_types::{Requests_WebRequestContext, Requests_WebRequestEvent, Requests_WebRequestInterest};
use liburl_rust::Url;

/// The schemes a match pattern may name. "*" stands for the first four.
const SUPPORTED_SCHEMES: [&str; 6] = ["http", "https", "ws", "wss", "file", "ftp"];
const STAR_SCHEMES: [&str; 4] = ["http", "https", "ws", "wss"];

/// Whether a request comes from one of an extension's own pages, which never wait at startup, since their extension may
/// be the one starting.
pub fn is_from_extension_page(context: &Requests_WebRequestContext) -> bool {
    context
        .document_url
        .as_ref()
        .is_some_and(|url| url.serialized.0.starts_with(b"ladybird-extension:"))
}

/// Matches text against a glob whose only metacharacter is "*", which stands for any run of characters.
fn glob_matches(glob: &[u8], text: &[u8]) -> bool {
    let mut glob_index = 0;
    let mut text_index = 0;
    let mut star: Option<(usize, usize)> = None;

    while text_index < text.len() {
        if glob.get(glob_index) == Some(&b'*') {
            star = Some((glob_index, text_index));
            glob_index += 1;
            continue;
        }
        if glob.get(glob_index) == Some(&text[text_index]) {
            glob_index += 1;
            text_index += 1;
            continue;
        }
        let Some((star_glob_index, star_text_index)) = star else {
            return false;
        };
        glob_index = star_glob_index + 1;
        text_index = star_text_index + 1;
        star = Some((star_glob_index, text_index));
    }

    glob[glob_index..].iter().all(|&byte| byte == b'*')
}

/// A WebExtension match pattern, as the UI process serializes one it parsed: "<all_urls>" or
/// "<scheme>://<host><path>", with the host already in its canonical form. The path pattern is matched against the URL's
/// path plus its query string.
/// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/Match_patterns
#[derive(Debug)]
enum MatchPattern {
    AllUrls,
    Pattern { scheme: String, host: String, path: String },
}

impl MatchPattern {
    fn parse(pattern: &str) -> Option<Self> {
        if pattern == "<all_urls>" {
            return Some(Self::AllUrls);
        }
        let (scheme, rest) = pattern.split_once("://")?;
        let (host, path) = rest.split_at(rest.find('/')?);
        if scheme != "*" && !SUPPORTED_SCHEMES.contains(&scheme) {
            return None;
        }
        Some(Self::Pattern {
            scheme: scheme.to_owned(),
            host: host.to_owned(),
            path: path.to_owned(),
        })
    }

    fn matches(&self, url: &Url) -> bool {
        let Self::Pattern { scheme, host, path } = self else {
            return SUPPORTED_SCHEMES.contains(&url.scheme());
        };

        let scheme_matches = if scheme == "*" {
            STAR_SCHEMES.contains(&url.scheme())
        } else {
            scheme == url.scheme()
        };
        if !scheme_matches {
            return false;
        }

        let url_host = url.serialized_host().unwrap_or("");
        let host_matches = if scheme == "file" {
            // A file URL has no host, so a file pattern names none.
            url_host.is_empty()
        } else if host == "*" {
            true
        } else if let Some(suffix) = host.strip_prefix("*.") {
            url_host.eq_ignore_ascii_case(suffix)
                || (url_host.len() > suffix.len()
                    && url_host.as_bytes()[url_host.len() - suffix.len() - 1] == b'.'
                    && url_host[url_host.len() - suffix.len()..].eq_ignore_ascii_case(suffix))
        } else {
            url_host.eq_ignore_ascii_case(host)
        };
        if !host_matches {
            return false;
        }

        let mut path_and_query = url.serialize_path().to_owned();
        if let Some(query) = url.query() {
            path_and_query.push('?');
            path_and_query.push_str(query);
        }
        glob_matches(path.as_bytes(), path_and_query.as_bytes())
    }
}

#[derive(Debug)]
struct Entry {
    event: Requests_WebRequestEvent,
    urls: Vec<MatchPattern>,
    types: Vec<String>,
    blocking: bool,
}

/// The requests extensions' webRequest listeners want to hear about, as the UI process last sent them. With none, no
/// request is reported, so a page load with no listening extension takes the same path as with none installed.
#[derive(Debug, Default)]
pub struct WebRequestInterestSet {
    entries: Vec<Entry>,
}

impl WebRequestInterestSet {
    pub fn set(&mut self, interest: Vec<Requests_WebRequestInterest>) {
        self.entries = interest
            .into_iter()
            .filter_map(|entry| {
                // The UI process sends only patterns that parsed in the extension's process; anything else matches
                // nothing.
                let urls: Vec<_> = entry
                    .urls
                    .iter()
                    .filter_map(|url| MatchPattern::parse(url.as_str().ok()?))
                    .collect();
                if urls.is_empty() {
                    return None;
                }
                Some(Entry {
                    event: entry.event,
                    urls,
                    types: entry.types.into_iter().filter_map(|t| t.into_string().ok()).collect(),
                    blocking: entry.blocking,
                })
            })
            .collect();
    }

    fn find(&self, event: Requests_WebRequestEvent, url: &Url, request_type: &str, blocking_only: bool) -> bool {
        self.entries.iter().any(|entry| {
            entry.event == event
                && (!blocking_only || entry.blocking)
                && (entry.types.is_empty() || entry.types.iter().any(|t| t == request_type))
                && entry.urls.iter().any(|pattern| pattern.matches(url))
        })
    }

    pub fn should_report(&self, event: Requests_WebRequestEvent, url: &Url, request_type: &str) -> bool {
        self.find(event, url, request_type, false)
    }

    /// Whether a listener that may change the request hears it, so the request waits for the answer.
    pub fn wants_answer(&self, event: Requests_WebRequestEvent, url: &Url, request_type: &str) -> bool {
        self.find(event, url, request_type, true)
    }
}
