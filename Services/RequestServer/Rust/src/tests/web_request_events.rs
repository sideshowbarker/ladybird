/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libhttp_rust::cache::{CacheMode, TEST_CACHE_ENABLED_HEADER};

use super::harness::{
    TemporaryDirectory, TestClient, TestHttpServer, TestService, create_test_disk_cache, default_options, header,
    network_isolation_key, run_test, start_request, wire_url,
};
use super::scripted_http_server::{ScriptedHttpServer, ServerResponse};
use crate::ipc_types::{
    HTTP_CacheMode, HTTP_Cookie_IncludeCredentials, HTTP_Cookie_SameSiteContext, HTTP_Cookie_SameSiteStatus,
    RequestServer_SiteBinding, Requests_NetworkError, Requests_WebRequestContext, Requests_WebRequestDecision,
    Requests_WebRequestEvent as Event, Requests_WebRequestEventDetails, Requests_WebRequestInterest, request_client,
    request_server, request_server_control, request_server_control_client,
};
use crate::server::Options;
use libipc_rust::wire::ByteString;

const EVENTS: [Event; 9] = [
    Event::BeforeRequest,
    Event::BeforeSendHeaders,
    Event::SendHeaders,
    Event::HeadersReceived,
    Event::AuthRequired,
    Event::BeforeRedirect,
    Event::ResponseStarted,
    Event::Completed,
    Event::ErrorOccurred,
];

fn listen_to_every_event(service: &TestService, types: &[&str]) {
    listen(service, types, false);
}

fn listen(service: &TestService, types: &[&str], blocking: bool) {
    service.post(request_server_control::messages::SetWebRequestInterest {
        interest: EVENTS
            .iter()
            .map(|&event| Requests_WebRequestInterest {
                event,
                urls: vec!["<all_urls>".into()],
                types: types.iter().map(|&t| t.into()).collect(),
                blocking,
            })
            .collect(),
    });
}

fn context(serial: u64, request_type: &str) -> Requests_WebRequestContext {
    Requests_WebRequestContext {
        serial,
        r#type: request_type.into(),
        document_url: None,
        origin_url: None,
        page_id: 1,
        navigable: None,
        is_navigation: false,
    }
}

/// Whether listeners hear nothing more of a request after the event. A redirect's own response never completes as far
/// as they can tell.
fn ends_the_request(event: Event) -> bool {
    matches!(event, Event::Completed | Event::ErrorOccurred | Event::BeforeRedirect)
}

async fn events_until_the_end(service: &mut TestService) -> Vec<Requests_WebRequestEventDetails> {
    let mut events = Vec::new();
    loop {
        let details = service
            .wait_for(|message| match message {
                request_server_control_client::Message::WebRequestEvent(event) => Some(event.details),
                _ => None,
            })
            .await;
        let ends = ends_the_request(details.event);
        events.push(details);
        if ends {
            return events;
        }
    }
}

#[test]
fn events_are_reported_in_order_for_requests_listeners_want() {
    run_test(default_options(), async |mut service| {
        let server = TestHttpServer::start(
            "HTTP/1.1 200 OK\r\n\
             Content-Length: 2\r\n\
             Cache-Control: no-store\r\n\
             \r\n\
             ok",
        )
        .await;
        listen_to_every_event(&service, &["script"]);
        service.wait_until_messages_are_handled().await;

        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        // NB: Requests that no listener wants, and requests with no context, are never reported. They finish first,
        //     so a report of either would come ahead of the reports of the last request.
        client.post(request_server::messages::StartRequest {
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            web_request_context: Some(context(1, "image")),
            ..start_request(1, &server.url("/image"))
        });
        client.wait_for_request_finished(1).await;
        client.post(request_server::messages::StartRequest {
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            ..start_request(2, &server.url("/no-context"))
        });
        client.wait_for_request_finished(2).await;
        client.post(request_server::messages::StartRequest {
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            web_request_context: Some(context(3, "script")),
            ..start_request(3, &server.url("/script"))
        });

        let events = events_until_the_end(&mut service).await;
        assert_eq!(
            events.iter().map(|details| details.event).collect::<Vec<_>>(),
            [
                Event::BeforeRequest,
                Event::BeforeSendHeaders,
                Event::SendHeaders,
                Event::HeadersReceived,
                Event::ResponseStarted,
                Event::Completed,
            ]
        );
        assert!(events.iter().all(|details| details.context.serial == 3));
        assert!(events[1].request_headers.is_some());
        assert_eq!(events[3].status_code, Some(200));
        assert!(
            events[3]
                .status_line
                .as_ref()
                .is_some_and(|line| line.0.starts_with(b"HTTP/1.1 200"))
        );
        assert!(events[3].response_headers.is_some());
        assert_eq!(events[5].error, None);
    });
}

#[test]
fn a_failed_request_reports_its_error_name() {
    run_test(default_options(), async |mut service| {
        listen_to_every_event(&service, &[]);
        service.wait_until_messages_are_handled().await;

        // NB: Nothing listens on a port that was just free.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|listener| listener.local_addr())
            .expect("a free port")
            .port();
        let client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(request_server::messages::StartRequest {
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            web_request_context: Some(context(1, "script")),
            ..start_request(1, &format!("http://127.0.0.1:{port}/"))
        });

        let events = events_until_the_end(&mut service).await;
        let last = events.last().expect("the request ended");
        assert_eq!(last.event, Event::ErrorOccurred);
        assert_eq!(
            last.error.as_ref().map(|error| error.0.as_slice()),
            Some(b"NS_ERROR_CONNECTION_REFUSED".as_slice())
        );
    });
}

const NO_DECISION: Requests_WebRequestDecision = Requests_WebRequestDecision {
    cancel: false,
    redirect_url: None,
    request_headers: None,
    response_headers: None,
};

/// Answers each event that waits for an answer with what `decide` says, until `done` is, and then until the request
/// ends. Returns what `done` gave, and every event of the request.
async fn decide_until<Output>(
    service: &mut TestService,
    done: impl Future<Output = Output>,
    decide: impl Fn(&Requests_WebRequestEventDetails) -> Requests_WebRequestDecision,
) -> (Output, Vec<Requests_WebRequestEventDetails>) {
    let mut events = Vec::new();
    let output = service
        .handle_messages_until(done, |service, message| {
            let request_server_control_client::Message::WebRequestEvent(event) = message else {
                return;
            };
            if event.wants_answer {
                service.post(request_server_control::messages::WebRequestDecision {
                    client_id: event.client_id,
                    request_id: event.request_id,
                    for_websocket: event.details.is_websocket,
                    decision: decide(&event.details),
                });
            }
            events.push(event.details);
        })
        .await;
    if !events.last().is_some_and(|details| ends_the_request(details.event)) {
        events.extend(events_until_the_end(service).await);
    }
    (output, events)
}

const RESPONSE: &str = "HTTP/1.1 200 OK\r\n\
                        Content-Length: 2\r\n\
                        Cache-Control: no-store\r\n\
                        \r\n\
                        ok";

#[test]
fn a_blocking_listener_cancels_a_request_before_it_starts() {
    run_test(default_options(), async |mut service| {
        let server = TestHttpServer::start(RESPONSE).await;
        listen(&service, &[], true);
        service.wait_until_messages_are_handled().await;

        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(request_server::messages::StartRequest {
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            web_request_context: Some(context(1, "script")),
            ..start_request(1, &server.url("/"))
        });
        let (finished, events) = decide_until(&mut service, client.wait_for_request_finished(1), |details| {
            Requests_WebRequestDecision {
                cancel: details.event == Event::BeforeRequest,
                ..NO_DECISION
            }
        })
        .await;

        assert_eq!(finished.network_error, Some(Requests_NetworkError::BlockedByExtension));
        assert_eq!(
            events.iter().map(|details| details.event).collect::<Vec<_>>(),
            [Event::BeforeRequest, Event::ErrorOccurred]
        );
        assert_eq!(
            events[1].error.as_ref().map(|error| error.0.as_slice()),
            Some(b"NS_ERROR_ABORT".as_slice())
        );
        assert!(server.request_heads().is_empty());
    });
}

#[test]
fn a_blocking_listener_replaces_the_headers_a_request_sends() {
    run_test(default_options(), async |mut service| {
        let server = TestHttpServer::start(RESPONSE).await;
        listen(&service, &[], true);
        service.wait_until_messages_are_handled().await;

        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(request_server::messages::StartRequest {
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            web_request_context: Some(context(1, "script")),
            ..start_request(1, &server.url("/"))
        });
        let (finished, events) = decide_until(&mut service, client.wait_for_request_finished(1), |details| {
            if details.event != Event::BeforeSendHeaders {
                return NO_DECISION;
            }
            let mut headers = details.request_headers.clone().expect("the headers go with the event");
            headers.push(header("X-Added-By-Extension", "yes"));
            Requests_WebRequestDecision {
                request_headers: Some(headers),
                ..NO_DECISION
            }
        })
        .await;

        assert_eq!(finished.network_error, None);
        let send_headers = events
            .iter()
            .find(|details| details.event == Event::SendHeaders)
            .expect("onSendHeaders is reported");
        assert!(
            send_headers
                .request_headers
                .as_ref()
                .is_some_and(|headers| headers.iter().any(|header| header.name.0 == b"X-Added-By-Extension"))
        );
        assert!(
            server.request_heads()[0]
                .to_ascii_lowercase()
                .contains("x-added-by-extension: yes")
        );
    });
}

#[test]
fn a_blocking_listener_replaces_the_headers_of_a_response() {
    run_test(default_options(), async |mut service| {
        let server = TestHttpServer::start(RESPONSE).await;
        listen(&service, &[], true);
        service.wait_until_messages_are_handled().await;

        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(request_server::messages::StartRequest {
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            web_request_context: Some(context(1, "script")),
            ..start_request(1, &server.url("/"))
        });
        let (headers, _) = decide_until(&mut service, client.wait_for_headers(1), |details| {
            if details.event != Event::HeadersReceived {
                return NO_DECISION;
            }
            let mut headers = details.response_headers.clone().expect("the headers go with the event");
            headers.push(header("X-Replaced", "yes"));
            Requests_WebRequestDecision {
                response_headers: Some(headers),
                ..NO_DECISION
            }
        })
        .await;

        assert!(
            headers
                .response_headers
                .iter()
                .any(|header| header.name.0 == b"X-Replaced" && header.value.0 == b"yes")
        );
    });
}

#[test]
fn a_blocking_listener_redirects_a_request() {
    run_test(default_options(), async |mut service| {
        let server = TestHttpServer::start(RESPONSE).await;
        listen(&service, &[], true);
        service.wait_until_messages_are_handled().await;

        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(request_server::messages::StartRequest {
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            web_request_context: Some(context(1, "script")),
            ..start_request(1, &server.url("/"))
        });
        let (headers, events) = decide_until(&mut service, client.wait_for_headers(1), |details| {
            if details.event != Event::BeforeRequest {
                return NO_DECISION;
            }
            Requests_WebRequestDecision {
                redirect_url: Some(wire_url("data:text/plain,redirected")),
                ..NO_DECISION
            }
        })
        .await;

        assert_eq!(headers.status_code, Some(307));
        assert!(
            headers
                .response_headers
                .iter()
                .any(|header| header.name.0 == b"Location" && header.value.0 == b"data:text/plain,redirected")
        );
        assert_eq!(
            events.iter().map(|details| details.event).collect::<Vec<_>>(),
            [Event::BeforeRequest, Event::BeforeRedirect]
        );
        assert_eq!(
            events[1].redirect_url.as_ref().map(|url| url.serialized.0.as_slice()),
            Some(b"data:text/plain,redirected".as_slice())
        );
        assert!(server.request_heads().is_empty());
    });
}

fn page_context(serial: u64, request_type: &str, document_url: &str) -> Requests_WebRequestContext {
    Requests_WebRequestContext {
        document_url: Some(wire_url(document_url)),
        ..context(serial, request_type)
    }
}

/// A URL nothing listens on: the port was free a moment ago.
fn unreachable_url(scheme: &str) -> String {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("a free port")
        .port();
    format!("{scheme}://127.0.0.1:{port}/")
}

fn websocket_connect(
    websocket_id: u64,
    url: &str,
    web_request_context: Requests_WebRequestContext,
) -> request_server::messages::WebsocketConnect {
    request_server::messages::WebsocketConnect {
        websocket_id,
        url: wire_url(url),
        network_isolation_key: None,
        origin: ByteString(b"https://page.example".to_vec()),
        protocols: Vec::new(),
        extensions: Vec::new(),
        additional_request_headers: Vec::new(),
        originating_page_id: 1,
        same_site_context: HTTP_Cookie_SameSiteContext {
            status: HTTP_Cookie_SameSiteStatus::CrossSite,
            is_top_level_navigation: false,
            is_safe_method: false,
        },
        include_credentials: HTTP_Cookie_IncludeCredentials::No,
        web_request_context: Some(web_request_context),
    }
}

fn set_startup_gate(service: &TestService, on: bool) {
    service.post(request_server_control::messages::SetWebRequestStartupGate { on });
}

#[test]
fn a_page_request_waits_for_the_startup_gate() {
    run_test(default_options(), async |mut service| {
        let server = TestHttpServer::start(RESPONSE).await;
        set_startup_gate(&service, true);
        service.wait_until_messages_are_handled().await;

        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(request_server::messages::StartRequest {
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            web_request_context: Some(page_context(1, "script", "https://page.example/")),
            ..start_request(1, &server.url("/held"))
        });
        // NB: A request of no page, and a request of an extension's own page, never wait.
        client.post(request_server::messages::StartRequest {
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            ..start_request(2, &server.url("/no-context"))
        });
        client.post(request_server::messages::StartRequest {
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            web_request_context: Some(page_context(3, "script", "ladybird-extension://abcdef/background.html")),
            ..start_request(3, &server.url("/extension-page"))
        });
        client.wait_for_request_finished(2).await;
        client.wait_for_request_finished(3).await;
        assert!(!server.request_heads().iter().any(|head| head.contains("/held")));

        set_startup_gate(&service, false);
        client.wait_for_request_finished(1).await;
        assert!(server.request_heads().iter().any(|head| head.contains("/held")));
    });
}

#[test]
fn a_page_websocket_waits_for_the_startup_gate_and_then_reaches_listeners() {
    run_test(default_options(), async |mut service| {
        let server = TestHttpServer::start(RESPONSE).await;
        listen_to_every_event(&service, &[]);
        set_startup_gate(&service, true);
        service.wait_until_messages_are_handled().await;

        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(websocket_connect(
            7,
            &unreachable_url("ws"),
            page_context(1, "websocket", "https://page.example/"),
        ));
        // NB: The extension page's request isn't held, so its reports would follow any report of the WebSocket.
        client.post(request_server::messages::StartRequest {
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            web_request_context: Some(page_context(2, "script", "ladybird-extension://abcdef/background.html")),
            ..start_request(1, &server.url("/extension-page"))
        });
        let events = events_until_the_end(&mut service).await;
        assert!(events.iter().all(|details| !details.is_websocket));

        set_startup_gate(&service, false);
        let events = events_until_the_end(&mut service).await;
        assert_eq!(
            events.iter().map(|details| details.event).collect::<Vec<_>>(),
            [
                Event::BeforeRequest,
                Event::BeforeSendHeaders,
                Event::SendHeaders,
                Event::ErrorOccurred,
            ]
        );
        assert!(
            events
                .iter()
                .all(|details| details.is_websocket && details.context.serial == 1)
        );
        assert!(events[1].request_headers.is_some());
        client
            .wait_for(|message| match message {
                request_client::Message::WebsocketErrored(errored) if errored.websocket_id == 7 => Some(()),
                _ => None,
            })
            .await;
    });
}

#[test]
fn a_blocking_listener_cancels_a_websocket_before_it_connects() {
    run_test(default_options(), async |mut service| {
        listen(&service, &[], true);
        service.wait_until_messages_are_handled().await;

        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(websocket_connect(
            7,
            &unreachable_url("ws"),
            page_context(1, "websocket", "https://page.example/"),
        ));
        let closed = client.wait_for(|message| match message {
            request_client::Message::WebsocketClosed(closed) if closed.websocket_id == 7 => Some(closed.clean),
            _ => None,
        });
        let (clean, events) = decide_until(&mut service, closed, |_| Requests_WebRequestDecision {
            cancel: true,
            ..NO_DECISION
        })
        .await;
        assert!(!clean);
        assert_eq!(
            events.iter().map(|details| details.event).collect::<Vec<_>>(),
            [Event::BeforeRequest, Event::ErrorOccurred]
        );
        assert_eq!(
            events[1].error.as_ref().map(|error| error.0.as_slice()),
            Some(crate::request::web_request_error_name(
                Requests_NetworkError::BlockedByExtension
            ))
        );
    });
}

fn events_of(events: &[Requests_WebRequestEventDetails]) -> Vec<Event> {
    events.iter().map(|details| details.event).collect()
}

fn has_header(headers: &Option<Vec<crate::ipc_types::HTTP_Header>>, name: &[u8]) -> bool {
    headers
        .as_ref()
        .is_some_and(|headers| headers.iter().any(|header| header.name.0.eq_ignore_ascii_case(name)))
}

#[test]
fn a_300_response_with_a_location_is_not_a_redirect() {
    run_test(default_options(), async |mut service| {
        let server = TestHttpServer::start(
            "HTTP/1.1 300 Multiple Choices\r\n\
             Location: /elsewhere\r\n\
             Content-Length: 2\r\n\
             Cache-Control: no-store\r\n\
             \r\n\
             ok",
        )
        .await;
        listen(&service, &[], true);
        service.wait_until_messages_are_handled().await;

        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(request_server::messages::StartRequest {
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            web_request_context: Some(context(1, "script")),
            ..start_request(1, &server.url("/"))
        });
        let (_, events) = decide_until(&mut service, client.wait_for_request_finished(1), |_| NO_DECISION).await;

        let events = events_of(&events);
        assert!(!events.contains(&Event::BeforeRedirect), "{events:?}");
        assert_eq!(events.last(), Some(&Event::Completed));
    });
}

#[test]
fn a_redirect_whose_location_a_listener_removes_completes_as_a_response() {
    run_test(default_options(), async |mut service| {
        let server = TestHttpServer::start(
            "HTTP/1.1 302 Found\r\n\
             Location: /elsewhere\r\n\
             Content-Length: 2\r\n\
             Cache-Control: no-store\r\n\
             \r\n\
             ok",
        )
        .await;
        listen(&service, &[], true);
        service.wait_until_messages_are_handled().await;

        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(request_server::messages::StartRequest {
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            web_request_context: Some(context(1, "script")),
            ..start_request(1, &server.url("/"))
        });
        let (_, events) = decide_until(&mut service, client.wait_for_request_finished(1), |details| {
            if details.event != Event::HeadersReceived {
                return NO_DECISION;
            }
            let mut headers = details.response_headers.clone().expect("the headers go with the event");
            headers.retain(|header| !header.name.0.eq_ignore_ascii_case(b"Location"));
            Requests_WebRequestDecision {
                response_headers: Some(headers),
                ..NO_DECISION
            }
        })
        .await;

        let events = events_of(&events);
        assert!(!events.contains(&Event::BeforeRedirect), "{events:?}");
        assert_eq!(events.last(), Some(&Event::Completed));
    });
}

/// A body whose content coding libcurl can't decode, so that the service fetches it again with decoding disabled.
const UNDECODABLE_RESPONSE: &str = "HTTP/1.1 200 OK\r\n\
                                    Content-Type: text/plain\r\n\
                                    Content-Encoding: base64\r\n\
                                    Content-Length: 4\r\n\
                                    Connection: close\r\n\
                                    \r\n\
                                    aGk=";

#[test]
fn a_cookie_a_listener_removes_stays_removed_when_the_request_is_retried() {
    run_test(default_options(), async |mut service| {
        let server = TestHttpServer::start(UNDECODABLE_RESPONSE).await;
        listen(&service, &[], true);
        service.wait_until_messages_are_handled().await;

        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(request_server::messages::StartRequest {
            cache_mode: HTTP_CacheMode(CacheMode::NoStore),
            web_request_context: Some(context(1, "script")),
            ..start_request(1, &server.url("/"))
        });
        let finished = service
            .handle_messages_until(client.wait_for_request_finished(1), |service, message| match message {
                request_server_control_client::Message::RetrieveHttpCookie(retrieve) => {
                    service.post(request_server_control::messages::RetrievedHttpCookie {
                        client_id: retrieve.client_id,
                        request_id: retrieve.request_id,
                        request_type: retrieve.request_type,
                        cookie_request_id: retrieve.cookie_request_id,
                        cookie: "session=1".into(),
                    });
                }
                request_server_control_client::Message::WebRequestEvent(event) if event.wants_answer => {
                    let mut decision = NO_DECISION;
                    if event.details.event == Event::BeforeSendHeaders {
                        let mut headers = event
                            .details
                            .request_headers
                            .clone()
                            .expect("the headers go with the event");
                        headers.retain(|header| !header.name.0.eq_ignore_ascii_case(b"Cookie"));
                        decision.request_headers = Some(headers);
                    }
                    service.post(request_server_control::messages::WebRequestDecision {
                        client_id: event.client_id,
                        request_id: event.request_id,
                        for_websocket: false,
                        decision,
                    });
                }
                _ => {}
            })
            .await;

        assert_eq!(finished.network_error, None);
        let heads = server.request_heads();
        assert_eq!(heads.len(), 2);
        for head in heads {
            assert!(!head.contains("session=1"), "{head}");
        }
    });
}

#[test]
fn a_listener_edits_the_response_of_a_retried_request() {
    run_test(default_options(), async |mut service| {
        let server = TestHttpServer::start(UNDECODABLE_RESPONSE).await;
        listen(&service, &[], true);
        service.wait_until_messages_are_handled().await;

        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(request_server::messages::StartRequest {
            cache_mode: HTTP_CacheMode(CacheMode::NoStore),
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            web_request_context: Some(context(1, "script")),
            ..start_request(1, &server.url("/"))
        });
        let (headers, _) = decide_until(&mut service, client.wait_for_headers(1), |details| {
            if details.event != Event::HeadersReceived {
                return NO_DECISION;
            }
            let mut headers = details.response_headers.clone().expect("the headers go with the event");
            headers.push(header("X-Replaced", "yes"));
            Requests_WebRequestDecision {
                response_headers: Some(headers),
                ..NO_DECISION
            }
        })
        .await;

        assert_eq!(server.request_heads().len(), 2);
        assert!(
            headers
                .response_headers
                .iter()
                .any(|header| header.name.0 == b"X-Replaced")
        );
    });
}

#[test]
fn a_revalidated_response_reaches_header_listeners_as_stored() {
    let cache_directory = TemporaryDirectory::new("web-request-revalidation");
    let options = Options {
        disk_cache: Some(create_test_disk_cache(&cache_directory)),
        ..default_options()
    };
    run_test(options, async |mut service| {
        let server = ScriptedHttpServer::start(|connection_index| {
            Some(ServerResponse::at_once(if connection_index == 0 {
                "HTTP/1.1 200 OK\r\n\
                 Content-Length: 2\r\n\
                 Cache-Control: no-cache\r\n\
                 ETag: \"v1\"\r\n\
                 X-Stored: yes\r\n\
                 Connection: close\r\n\
                 \r\n\
                 ok"
            } else {
                "HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n"
            }))
        });
        let url = server.url("/resource");
        let start = |client: &TestClient, request_id: u64| {
            client.post(request_server::messages::StartRequest {
                // The disk cache only stores responses to requests that opt in while it runs in test mode.
                request_headers: vec![header(TEST_CACHE_ENABLED_HEADER, "1")],
                network_isolation_key: Some(network_isolation_key("http://localhost", Some("http://localhost"))),
                include_credentials: HTTP_Cookie_IncludeCredentials::No,
                web_request_context: Some(context(request_id, "script")),
                ..start_request(request_id, &url)
            });
        };

        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        start(&client, 1);
        client.wait_for_request_to_finish(1).await;

        listen(&service, &[], true);
        service.wait_until_messages_are_handled().await;
        start(&client, 2);
        let (finished, events) =
            decide_until(&mut service, client.wait_for_request_to_finish(2), |_| NO_DECISION).await;

        assert_eq!(finished.cache_status.as_deref(), Some("read-from-cache"));
        assert!(
            events.iter().any(|details| details.event == Event::HeadersReceived
                && details.from_cache
                && has_header(&details.response_headers, b"X-Stored")),
            "{:?}",
            events_of(&events)
        );
    });
}

#[test]
fn a_cookie_a_listener_leaves_alone_is_refreshed_when_the_request_is_retried() {
    run_test(default_options(), async |mut service| {
        let server = TestHttpServer::start(UNDECODABLE_RESPONSE).await;
        listen(&service, &[], true);
        service.wait_until_messages_are_handled().await;

        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(request_server::messages::StartRequest {
            cache_mode: HTTP_CacheMode(CacheMode::NoStore),
            web_request_context: Some(context(1, "script")),
            ..start_request(1, &server.url("/"))
        });
        let mut lookups = 0;
        service
            .handle_messages_until(client.wait_for_request_finished(1), |service, message| match message {
                request_server_control_client::Message::RetrieveHttpCookie(retrieve) => {
                    lookups += 1;
                    service.post(request_server_control::messages::RetrievedHttpCookie {
                        client_id: retrieve.client_id,
                        request_id: retrieve.request_id,
                        request_type: retrieve.request_type,
                        cookie_request_id: retrieve.cookie_request_id,
                        cookie: format!("session={lookups}").into(),
                    });
                }
                request_server_control_client::Message::WebRequestEvent(event) if event.wants_answer => {
                    let mut decision = NO_DECISION;
                    if event.details.event == Event::BeforeSendHeaders {
                        let mut headers = event
                            .details
                            .request_headers
                            .clone()
                            .expect("the headers go with the event");
                        headers.push(header("X-Added-By-Extension", "yes"));
                        decision.request_headers = Some(headers);
                    }
                    service.post(request_server_control::messages::WebRequestDecision {
                        client_id: event.client_id,
                        request_id: event.request_id,
                        for_websocket: false,
                        decision,
                    });
                }
                _ => {}
            })
            .await;

        let heads = server.request_heads();
        assert_eq!(heads.len(), 2);
        assert!(
            heads[1].contains("session=2") && !heads[1].contains("session=1"),
            "{}",
            heads[1]
        );
        assert!(
            heads[1].to_ascii_lowercase().contains("x-added-by-extension: yes"),
            "{}",
            heads[1]
        );
    });
}

#[test]
fn a_request_waiting_for_listeners_goes_on_once_the_ui_process_is_gone() {
    run_test(default_options(), async |mut service| {
        let server = TestHttpServer::start(RESPONSE).await;
        listen(&service, &[], true);
        service.wait_until_messages_are_handled().await;

        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(request_server::messages::StartRequest {
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            web_request_context: Some(context(1, "script")),
            ..start_request(1, &server.url("/"))
        });
        service
            .wait_for(|message| match message {
                request_server_control_client::Message::WebRequestEvent(event) if event.wants_answer => Some(()),
                _ => None,
            })
            .await;
        drop(service);

        let finished = client.wait_for_request_finished(1).await;
        assert_eq!(finished.network_error, None);
    });
}
