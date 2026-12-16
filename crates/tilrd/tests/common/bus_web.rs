//! WebSocket pages and window providers shared by the bus tests.

use super::bus::BusServer;
use super::bus_rights::wait_logged;
use super::bus_streams::within;
use tilr_bus::bus::{MethodSpec, PingReply, PingRequest, Select};
use tilr_bus::{
    Bus, BusError, CallOptions, ConnectOptions, Credential, Handler, Request, Transport,
};

pub const APP: &str = "tilr://app";

/// Like a browser, send Origin in the upgrade and the token in Hello.
pub async fn connect_from(
    server: &BusServer,
    credential: &Credential,
    origin: Option<&str>,
    options: ConnectOptions,
) -> Result<Bus, BusError> {
    within(Bus::connect(
        Transport::WebSocket {
            url: server.url(),
            access_token: None,
            credential: Some(credential.clone()),
            origin: origin.map(str::to_owned),
        },
        options,
    ))
    .await
}

pub async fn page(server: &BusServer, credential: &Credential, options: ConnectOptions) -> Bus {
    connect_from(server, credential, Some(APP), options)
        .await
        .expect("page connected")
}

/// A window providing `ui.notify` for the last active one; it answers its name.
pub fn window(name: &'static str) -> ConnectOptions {
    ConnectOptions::new(name).provide(
        MethodSpec::unary("ui.notify").with_select(Select::LastActive),
        Handler::unary(move |_: Request| async move { Ok(name) }),
    )
}

/// Wait for broker removal before asking which window is active now.
pub async fn close_window(server: &BusServer, window: Bus) {
    let gone = format!("connection={} ", window.connection_id());
    window.close();
    drop(window);
    wait_logged(server, &["bus participant gone", &gone]).await;
}

/// Activate, and know the broker has taken it: what one connection sends is
/// handled in order, so the ping's reply comes after.
pub async fn activate(bus: &Bus) {
    within(bus.activate()).await.unwrap();
    let _: PingReply = bus
        .call_typed(
            "bus.ping",
            &PingRequest { nonce: 1 },
            CallOptions::default(),
        )
        .await
        .unwrap();
}
