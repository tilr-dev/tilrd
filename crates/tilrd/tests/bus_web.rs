//! Tilr Web participants on the bus.

mod common;

use common::bus::{BusOptions, BusServer, text};
use common::bus_rights::{
    Rights, as_instance_with, calls, mint, socket_instance, token_file, wait_logged,
};
use common::bus_streams::within;
use common::bus_web::{APP, activate, close_window, connect_from, page, window};
use tilr_bus::bus::{Lane, MethodSpec, Select};
use tilr_bus::{Bus, CallOptions, ConnectOptions, Handler, Request, StreamOptions, codes};

/// Drive the Python side of the exchange through a real instance socket.
async fn with_instance(method: &str, options: ConnectOptions) -> (BusServer, Bus) {
    let (file, _scratch) = token_file("python");
    let server = BusServer::start(BusOptions {
        bus_toml: Some(socket_instance(
            "python",
            &file,
            &[("provide", &["nlp.*"]), ("call", &[method])],
        )),
        ..BusOptions::default()
    });
    let instance = as_instance_with(&server, "python", &file, options).await;
    (server, instance)
}

#[tokio::test]
async fn a_page_calls_subscribes_and_provides() {
    let (server, python) = with_instance(
        "ui.notify",
        ConnectOptions::new("python")
            .provide(
                MethodSpec::unary("nlp.upper"),
                Handler::unary(|request: Request| async move {
                    assert_eq!(request.from, "token:plugin");
                    Ok(text(&request.payload).to_uppercase())
                }),
            )
            .provide(
                MethodSpec::stream("nlp.words", Lane::Interactive),
                Handler::stream(|request, writer| async move {
                    writer.write(request.payload).await?;
                    Ok(None)
                }),
            ),
    )
    .await;
    let owner = server.owner().await;
    let (token, _) = mint(
        &owner,
        "plugin",
        Rights::default()
            .call(&["nlp.*"])
            .provide(&["ui.*"])
            .subscribe(&["doc.*"]),
    )
    .await;
    let plugin = page(
        &server,
        &token,
        ConnectOptions::new("plugin").provide(
            MethodSpec::unary("ui.notify").with_select(Select::LastActive),
            Handler::unary(|request: Request| async move {
                assert_eq!(request.from, "instance:python");
                assert_eq!(text(&request.payload), "done");
                Ok("shown")
            }),
        ),
    )
    .await;
    assert_eq!(
        calls(&plugin, "nlp.upper", "hi", CallOptions::default())
            .await
            .unwrap(),
        "HI"
    );
    assert_eq!(
        calls(&python, "ui.notify", "done", CallOptions::default())
            .await
            .unwrap(),
        "shown"
    );
    assert_eq!(
        calls(&plugin, "ui.notify", "no", CallOptions::default())
            .await
            .unwrap_err()
            .code,
        codes::DENIED
    );

    let mut words = within(plugin.stream("nlp.words", "hello", StreamOptions::default()))
        .await
        .unwrap();
    assert_eq!(
        text(&within(words.next()).await.unwrap().unwrap().payload),
        "hello"
    );
    assert!(within(words.next()).await.is_none());
    assert!(words.end_payload().is_some());

    let mut events = within(plugin.subscribe("doc.*")).await.unwrap();
    owner.emit("doc.saved", "draft").await.unwrap();
    assert_eq!(text(&within(events.next()).await.unwrap().payload), "draft");
}

#[tokio::test]
async fn only_allowed_origins_connect() {
    let config = r#"allow_origins = ["http://config.test"]"#;
    let defaults = [
        APP,
        "tilr://tilr",
        "http://127.0.0.1:7891",
        "http://localhost:7891",
    ];
    for (options, allowed, refused) in [
        (
            BusOptions::default(),
            defaults.as_slice(),
            "http://config.test",
        ),
        (
            BusOptions {
                server_toml: Some(config.into()),
                ..BusOptions::default()
            },
            &["http://config.test"][..],
            APP,
        ),
        (
            BusOptions {
                server_toml: Some(config.into()),
                args: vec!["--allow-origin".into(), "http://app.test".into()],
                ..BusOptions::default()
            },
            &["http://app.test"][..],
            "http://config.test",
        ),
    ] {
        let server = BusServer::start(options);
        let (token, _) = mint(&server.owner().await, "page", Rights::default()).await;
        let connect = |origin| connect_from(&server, &token, origin, ConnectOptions::new("page"));
        for origin in allowed {
            connect(Some(origin)).await.unwrap();
        }
        connect(None).await.unwrap();
        for origin in [refused, "http://evil.test"] {
            let error = connect(Some(origin)).await.unwrap_err();
            assert!(error.message.contains("HTTP 403"), "{error}");
        }
        wait_logged(&server, &["rejected connection from disallowed origin"]).await;
    }
}

#[tokio::test]
async fn a_token_bound_to_an_origin_works_only_there() {
    let server = BusServer::start(BusOptions::default());
    let owner = server.owner().await;
    let (bound, _) = mint(
        &owner,
        "bound",
        Rights {
            origin: APP.into(),
            ..Rights::default().call(&["pane.list"])
        },
    )
    .await;
    let (plain, _) = mint(&owner, "plain", Rights::default().call(&["pane.list"])).await;
    let narrowed = plain
        .attenuate(r#"check if origin("tilr://app");"#)
        .unwrap();
    for token in [bound, narrowed] {
        let allowed = page(&server, &token, ConnectOptions::new("plugin")).await;
        assert!(common::bus_panes::list(&allowed).await.is_empty());
        for origin in [Some("tilr://tilr"), None] {
            let error = connect_from(&server, &token, origin, ConnectOptions::new("other"))
                .await
                .unwrap_err();
            assert_eq!(error.code, codes::DENIED);
            assert!(error.message.contains("origin"), "{error}");
        }
    }
}

#[tokio::test]
async fn a_closed_window_makes_its_methods_unavailable() {
    let (server, python) = with_instance("ui.pick_file", ConnectOptions::new("python")).await;
    let (token, _) = mint(
        &server.owner().await,
        "window",
        Rights::default().provide(&["ui.*"]),
    )
    .await;
    let called = std::sync::Arc::new(tokio::sync::Notify::new());
    let received = called.clone();
    let picker = page(
        &server,
        &token,
        ConnectOptions::new("picker").provide(
            MethodSpec::unary("ui.pick_file").with_select(Select::LastActive),
            Handler::unary(move |_: Request| {
                received.notify_one();
                std::future::pending::<Result<String, tilr_bus::BusError>>()
            }),
        ),
    )
    .await;
    let pick = || calls(&python, "ui.pick_file", "", CallOptions::default());
    let (result, ()) = tokio::join!(pick(), async {
        within(called.notified()).await;
        close_window(&server, picker).await;
    });
    assert_eq!(result.unwrap_err().code, codes::UNAVAILABLE);
    let error = pick().await.unwrap_err();
    assert_eq!(error.code, codes::UNAVAILABLE);
    assert!(error.message.contains("ui.pick_file"), "{error}");
}

#[tokio::test]
async fn two_windows_one_provider() {
    let server = BusServer::start(BusOptions::default());
    let owner = server.owner().await;
    let (token, _) = mint(
        &owner,
        "windows",
        Rights::default().provide(&["ui.*"]).subscribe(&["doc.*"]),
    )
    .await;
    let b = page(&server, &token, window("b")).await;
    let a = page(&server, &token, window("a")).await;
    assert_eq!(a.identity(), b.identity());
    let notify = || calls(&owner, "ui.notify", "", CallOptions::default());
    assert_eq!(notify().await.unwrap(), "a");
    activate(&a).await;
    activate(&b).await;
    assert_eq!(notify().await.unwrap(), "b");

    let mut one = within(a.subscribe("doc.*")).await.unwrap();
    let mut two = within(b.subscribe("doc.*")).await.unwrap();
    owner.emit("doc.saved", "both").await.unwrap();
    for events in [&mut one, &mut two] {
        assert_eq!(text(&within(events.next()).await.unwrap().payload), "both");
    }
    close_window(&server, b).await;
    assert_eq!(notify().await.unwrap(), "a");
}

#[cfg(feature = "failpoints")]
#[tokio::test]
async fn a_page_keeps_its_identity_and_renews_its_token() {
    use common::bus_panes::{call, list};
    use common::bus_profiles::{create, start_full, write_profile};
    use common::bus_rights::{HOUR_US, TestClock};
    use tilr_bus::Credential;
    use tilr_bus::bus::{RenewReply, RenewRequest};

    let start = 1_795_392_000_000_000;
    let clock = TestClock::new(start);
    let (key, value) = clock.env();
    let server = start_full("", "", &[(&key, &value)]);
    write_profile(&server, "demo", r#"command = ["/bin/sh"]"#);
    let owner = server.owner().await;
    let (token, _) = mint(
        &owner,
        "web",
        Rights {
            origin: APP.into(),
            ttl_ms: 2 * HOUR_US / 1000,
            pane: vec!["profile:demo".into(), "access:own".into()],
            ..Rights::default().call(&["pane.create", "pane.list"])
        },
    )
    .await;
    let first = page(&server, &token, ConnectOptions::new("tab")).await;
    let connection = first.connection_id();
    assert_eq!(first.identity(), "token:web");
    let pane = create(&first, "demo", &[], "").await.unwrap();
    assert_eq!(pane.created_by, first.identity());

    clock.set(start + HOUR_US);
    let reply: RenewReply = call(&first, "bus.renew", &RenewRequest::default())
        .await
        .unwrap();
    assert_ne!(&reply.credential, token.as_bytes());
    let renewed = Credential::from_bytes(reply.credential);
    first.update_credential(renewed.clone()).await.unwrap();

    // The reply confirms the broker processed the preceding update.
    assert_eq!(list(&first).await[0].pane_id, pane.pane_id);
    // Past the original expiry, the same connection can still see its pane.
    clock.set(start + 5 * HOUR_US / 2);
    assert_eq!(list(&first).await[0].pane_id, pane.pane_id);
    assert_eq!(first.connection_id(), connection);
    close_window(&server, first).await;

    let next = page(&server, &renewed, ConnectOptions::new("another-tab")).await;
    assert_ne!(next.connection_id(), connection);
    assert_eq!(next.identity(), "token:web");
    let panes = list(&next).await;
    assert_eq!(panes.len(), 1);
    assert_eq!(panes[0].pane_id, pane.pane_id);
    assert_eq!(panes[0].created_by, "token:web");
}
