#[path = "../../../tilr-bus/test-support/runtime_path.rs"]
#[allow(dead_code)] // Only the SDK harness searches above the test executable.
mod bus_runtime;

/// Start a real daemon with an explicitly started provider. The start reply
/// guarantees the instance has completed its handshake before any test call.
fn bus_machine() -> Machine {
    let machine = Machine::new();
    let runtime = bus_runtime::checked_path(
        Path::new(TILR)
            .with_file_name("examples")
            .join(bus_runtime::executable_name()),
    );
    let config = machine.dir.join("config");
    std::fs::create_dir_all(&config).unwrap();
    let module = toml::toml! {
        [modules.t]
        command = [(runtime.to_str().unwrap())]
        [instances.t-1]
        module = "t"
        autostart = false
        [instances.t-1.rights]
        provide = ["test.*"]
    };
    std::fs::write(config.join("bus.toml"), toml::to_string(&module).unwrap()).unwrap();
    machine.ok(&["new", "-d"]);
    let reply = bus_json(&machine, &["bus", "start", "t-1"]);
    assert!(reply["pid"].as_u64().unwrap() > 0);
    machine
}

fn bus_json(machine: &Machine, args: &[&str]) -> serde_json::Value {
    serde_json::from_str(&machine.ok(args)).unwrap()
}

fn bus_error(machine: &Machine, args: &[&str], code: &str) {
    let result = machine.tilr(args);
    let error = String::from_utf8_lossy(&result.stderr);
    assert_eq!(result.status.code(), Some(1), "{error}");
    assert!(error.starts_with(&format!("{code}: ")), "{error}");
    assert!(result.stdout.is_empty());
}

#[test]
fn profiles_and_bus_commands_require_a_running_server() {
    let machine = Machine::new();
    for args in [
        &["profiles"][..],
        &["bus", "ls"],
        &["bus", "call", "pane.list"],
        &["bus", "sub", "pane.*"],
        &["bus", "start", "t-1"],
        &["bus", "stop", "t-1"],
        &["bus", "reload", "t-1"],
        &["bus", "reload-config"],
        &["bus", "token", "--name", "s", "--call", "test.echo"],
        &["bus", "revoke", "--id", "example"],
        &["bus", "rotate-key"],
    ] {
        let output = machine.tilr(args);
        let error = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{args:?}: {error}");
        assert!(error.contains("no tilrd runs"), "{args:?}: {error}");
        assert!(!machine.socket().exists(), "{args:?} started a server");
    }
}

#[test]
fn tilr_bus_ls_lists_panes_and_participants_by_default() {
    let machine = Machine::new();
    machine.ok(&["new", "-d"]);
    let listing = bus_json(&machine, &["bus", "ls"]);
    let instances = listing["instances"].as_array().unwrap();
    assert_eq!(instances.len(), 1, "{listing}");
    assert_eq!(instances[0]["name"], "panes");
    assert_eq!(instances[0]["state"], "up");
    assert!(!listing["participants"].as_array().unwrap().is_empty());
}

#[test]
fn tilr_bus_call_prints_the_reply() {
    let machine = bus_machine();
    let mut child = machine
        .command(&["bus", "call", "test.echo", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"a\0b").unwrap();
    let echo = child.wait_with_output().unwrap();
    assert!(echo.status.success());
    assert_eq!(echo.stdout, b"a\0b");
    let file = machine.dir.join("input");
    std::fs::write(&file, [0xff, 0, 7]).unwrap();
    let reply = machine.tilr(&[
        "bus",
        "call",
        "test.echo",
        "--file",
        file.to_str().unwrap(),
        "--content-type",
        "application/octet-stream",
    ]);
    assert!(reply.status.success());
    assert_eq!(reply.stdout, [0xff, 0, 7]);
    assert_eq!(
        machine.ok(&[
            "bus",
            "call",
            "test.whoami",
            "--target",
            "instance:t-1",
            "--timeout",
            "5s"
        ]),
        "instance:t-1"
    );
    assert_eq!(
        bus_json(&machine, &["bus", "call", "bus.ping", r#"{"nonce":"42"}"#])["nonce"],
        "42"
    );
    bus_error(&machine, &["bus", "call", "nobody.here"], "not_found");
}

#[test]
fn tilr_bus_manages_instances() {
    let machine = bus_machine();
    let instance = || {
        let listing = bus_json(&machine, &["bus", "ls"]);
        listing["instances"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["name"] == "t-1")
            .unwrap()
            .clone()
    };
    let before = instance();
    assert_eq!(before["state"], "up");
    let reload = bus_json(&machine, &["bus", "reload", "--module", "t"]);
    let changed = &reload["reloaded"][0];
    assert_eq!(changed["instance"], "t-1");
    assert_eq!(changed["oldPid"], before["pid"]);
    assert_eq!(changed["newPid"], instance()["pid"]);
    assert_ne!(changed["oldPid"], changed["newPid"]);
    let config = bus_json(&machine, &["bus", "reload-config"]);
    assert!(
        config["kept"]
            .as_array()
            .unwrap()
            .iter()
            .any(|name| name == "t-1")
    );
    assert_eq!(
        bus_json(&machine, &["bus", "stop", "t-1"]),
        serde_json::json!({})
    );
    assert_eq!(instance()["state"], "stopped");
}

#[test]
fn tilr_bus_token_mints_a_token_that_works() {
    let machine = bus_machine();
    let mint = || {
        machine
            .ok(&[
                "bus",
                "token",
                "--name",
                "s",
                "--call",
                "test.echo",
                "--ttl",
                "1h",
            ])
            .trim()
            .to_owned()
    };
    let echo = |token: &str| {
        assert_eq!(
            machine.ok(&["bus", "call", "test.echo", "hi", "--credential", token]),
            "hi"
        );
    };
    let denied = |token: &str, method: &str| {
        bus_error(
            &machine,
            &["bus", "call", method, "--credential", token],
            "denied",
        );
    };
    let token = mint();
    echo(&token);
    denied(&token, "test.whoami");
    machine.ok(&["bus", "revoke", &token]);
    denied(&token, "test.echo");
    let next = mint();
    echo(&next);
    machine.ok(&["bus", "rotate-key"]);
    denied(&next, "test.echo");
    let long = machine.tilr(&[
        "bus",
        "token",
        "--name",
        "s",
        "--call",
        "test.echo",
        "--ttl",
        "48h",
    ]);
    assert_eq!(long.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&long.stderr).contains("ttl is at most 24h"));
}

#[tokio::test]
async fn tilr_bus_sub_prints_events() {
    use tilr_bus::bus::{Event, Reply, envelope::Msg};
    use tokio::io::AsyncBufReadExt;

    bus_peer::within(async {
        let machine = Machine::new();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let mut child = tokio::process::Command::from(machine.command(&[
            "--connect",
            &url,
            "bus",
            "sub",
            "pane.*",
        ]))
        .kill_on_drop(true)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
        let mut lines = tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
        let mut peer = bus_peer::Peer::accept_ws(&listener).await;
        peer.greet(bus_peer::ack("owner")).await;
        let Msg::Subscribe(sub) = peer.recv().await else {
            panic!("expected a subscription")
        };
        assert_eq!(sub.pattern, "pane.*");
        peer.send(Msg::Reply(Reply {
            id: sub.id,
            ..Default::default()
        }))
        .await;
        let pane = tilr_bus::pane::PaneInfo {
            pane_id: "p".into(),
            ..Default::default()
        };
        for subject in ["pane.created", "pane.changed", "pane.title"] {
            peer.send(Msg::Event(Event {
                subject: subject.into(),
                from: "instance:panes".into(),
                payload: tilr_bus::Reply::encode(&pane).payload,
                ..Default::default()
            }))
            .await;
            let line = lines.next_line().await.unwrap().unwrap();
            let info: serde_json::Value =
                serde_json::from_str(line.strip_prefix(&format!("{subject} ")).unwrap()).unwrap();
            assert_eq!(info["paneId"], "p");
        }
        peer.send(Msg::Event(Event {
            subject: "pane.marker".into(),
            from: "instance:panes".into(),
            payload: bytes::Bytes::from_static(b"a\0b"),
            ..Default::default()
        }))
        .await;
        assert_eq!(
            lines.next_line().await.unwrap().unwrap(),
            "pane.marker YQBi"
        );
        child.kill().await.unwrap();
    })
    .await;
}
