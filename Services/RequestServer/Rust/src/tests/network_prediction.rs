/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use tokio::net::TcpListener;

use super::harness::{TestClient, default_options, run_test, wire_url};
use crate::ipc_types::{RequestServer_CacheLevel, RequestServer_SiteBinding, request_server, request_server_control};

fn preconnect(client: &TestClient, request_id: u64, url: &str) {
    client.post(request_server::messages::EnsureConnection {
        request_id,
        url: wire_url(url),
        cache_level: RequestServer_CacheLevel::CreateConnection,
    });
}

#[test]
fn network_prediction_off_skips_preconnect() {
    run_test(default_options(), async |mut service| {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a listening socket");
        let url = format!(
            "http://127.0.0.1:{}/",
            listener.local_addr().expect("an address").port()
        );
        let connections = Rc::new(Cell::new(0));
        let accepted = connections.clone();
        let _accept_task = tokio::task::spawn_local(async move {
            let mut sockets = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                sockets.push(socket);
                accepted.set(accepted.get() + 1);
            }
        });

        service.post(request_server_control::messages::SetNetworkPredictionEnabled { enabled: false });
        service.wait_until_messages_are_handled().await;
        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        preconnect(&client, 1, &url);
        client.wait_until_messages_are_handled().await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(connections.get(), 0);

        service.post(request_server_control::messages::SetNetworkPredictionEnabled { enabled: true });
        service.wait_until_messages_are_handled().await;
        preconnect(&client, 2, &url);
        while connections.get() == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
}
