/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::harness::{TestHttpServer, TestService, default_options, run_test, start_request};
use crate::ipc_types::{
    HTTP_Cookie_IncludeCredentials, RequestServer_SiteBinding, Requests_WebRequestContext,
    Requests_WebRequestEvent as Event, Requests_WebRequestEventDetails, Requests_WebRequestInterest, request_server,
    request_server_control, request_server_control_client,
};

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
    service.post(request_server_control::messages::SetWebRequestInterest {
        interest: EVENTS
            .iter()
            .map(|&event| Requests_WebRequestInterest {
                event,
                urls: vec!["<all_urls>".into()],
                types: types.iter().map(|&t| t.into()).collect(),
                blocking: false,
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

async fn events_until_the_end(service: &mut TestService) -> Vec<Requests_WebRequestEventDetails> {
    let mut events = Vec::new();
    loop {
        let details = service
            .wait_for(|message| match message {
                request_server_control_client::Message::WebRequestEvent(event) => Some(event.details),
                _ => None,
            })
            .await;
        let ends = matches!(details.event, Event::Completed | Event::ErrorOccurred);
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
