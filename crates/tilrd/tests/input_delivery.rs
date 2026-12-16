//! Input deduplication, session cleanup and the delivery reset at exec.
#![cfg(feature = "failpoints")]
mod common;
use common::*;
use tilr_proto::input::Outbox;

fn server() -> Server {
    let dir = Server::scratch_dir();
    Server::start_failing(dir, Path::new(env!("CARGO_BIN_EXE_tilrd")), &[], "")
}

async fn identify(server: &Server) -> (Client, HelloAck) {
    let mut client = Client::connect_silent(server).await;
    client.client_id = "input-session".into();
    let hello = client.hello().await;
    (client, hello)
}

async fn delivery_responses(client: &mut Client) -> (Vec<String>, Vec<tilr_proto::InputAck>) {
    client.ping(315).await;
    let mut errors = Vec::new();
    let mut acknowledgements = Vec::new();
    client
        .wait_for(|msg| match msg {
            server_message::Msg::Error(error) => {
                errors.push(error.message.clone());
                None
            }
            server_message::Msg::InputAck(ack) => {
                acknowledgements.push(ack.clone());
                None
            }
            // Supervisor replies before processing this ordered barrier.
            server_message::Msg::Pong(pong) if pong.nonce == 315 => Some(()),
            _ => None,
        })
        .await;
    (errors, acknowledgements)
}

// @spec protocol/missing-pane-input-receives-a-terminal-acknowledgement
#[tokio::test]
async fn missing_pane_input_is_rejected_and_reclaimed_across_reconnect() {
    let server = server();
    let (mut client, _) = identify(&server).await;
    let live = client.open_pane().await;
    let mut queue = Outbox::default();
    // Retain an unsent live-pane entry to prove rejection is scoped by pane.
    queued(&mut queue, live, b"live");
    let missing = uuid::Uuid::new_v4().to_string();
    let mut expected = Vec::new();
    for named in [missing.as_str(), "not-a-pane"] {
        for msg in [
            Msg::Key(KeyInput {
                pane_id: named.into(),
                ..Default::default()
            }),
            Msg::Mouse(tilr_proto::MouseInput {
                pane_id: named.into(),
                ..Default::default()
            }),
            Msg::Paste(tilr_proto::Paste {
                pane_id: named.into(),
                ..Default::default()
            }),
            Msg::Raw(RawInput {
                pane_id: named.into(),
                ..Default::default()
            }),
            Msg::Scroll(Scroll {
                pane_id: named.into(),
                ..Default::default()
            }),
            Msg::Resize(Resize {
                pane_id: named.into(),
                cols: 80,
                rows: 24,
                ..Default::default()
            }),
        ] {
            let message = queue.push(msg.into()).unwrap();
            expected.push(tilr_proto::InputAck {
                pane_id: named.into(),
                seq: message.input_seq,
            });
            send(&mut client, &message).await;
        }
    }
    let (errors, acks) = delivery_responses(&mut client).await;
    assert_eq!(
        errors,
        expected
            .iter()
            .map(|a| format!("no such pane: {}", a.pane_id))
            .collect::<Vec<_>>()
    );
    // Intentionally lose the first acknowledgements: all rejected entries
    // remain retained and must get the same terminal response on replay.
    assert_eq!(acks, expected);
    drop(client);
    let (mut client, hello) = resume(&server, &mut queue).await;
    assert!(
        hello
            .applied_input
            .iter()
            .all(|a| a.pane_id == live.to_string())
    );
    let (errors, acks) = delivery_responses(&mut client).await;
    assert_eq!(errors.len(), expected.len());
    let rejected: Vec<_> = acks
        .iter()
        .filter(|a| a.pane_id != live.to_string())
        .cloned()
        .collect();
    assert_eq!(rejected, expected);
    // The live pane may answer asynchronously; only consume the rejections.
    for ack in &rejected {
        queue.acknowledge(ack);
    }
    assert_eq!(queue.pending().count(), 1);
    assert_eq!(
        tilr_proto::input::pane(queue.pending().next().unwrap().msg.as_ref().unwrap()),
        Some(live.to_string().as_str())
    );
    let live_ack = match acks.iter().find(|a| a.pane_id == live.to_string()) {
        Some(ack) => ack.clone(),
        None => ack(&mut client, live, 1).await,
    };
    queue.acknowledge(&live_ack);
    assert_eq!(queue.pending().count(), 0);
    // Reclaimed capacity admits new input and keeps the per-pane counter.
    let next = queue
        .push(
            Msg::Raw(RawInput {
                pane_id: missing.clone(),
                ..Default::default()
            })
            .into(),
        )
        .unwrap();
    assert_eq!(next.input_seq, 7);
    send(&mut client, &next).await;
    let (_, acks) = delivery_responses(&mut client).await;
    for ack in &acks {
        queue.acknowledge(ack);
    }
    assert_eq!(queue.pending().count(), 0);
    drop(client);
    let (mut client, hello) = resume(&server, &mut queue).await;
    assert!(
        hello
            .applied_input
            .iter()
            .all(|a| a.pane_id == live.to_string())
    );
    let (errors, acks) = delivery_responses(&mut client).await;
    assert!(errors.is_empty());
    assert!(acks.is_empty());

    // Neither unnumbered input nor non-input controls acquire delivery acks.
    client
        .send(Msg::Raw(RawInput {
            pane_id: missing.clone(),
            ..Default::default()
        }))
        .await;
    client
        .send(Msg::Subscribe(Subscribe {
            pane_id: missing.clone(),
        }))
        .await;
    let (errors, acks) = delivery_responses(&mut client).await;
    assert_eq!(errors, vec![format!("no such pane: {missing}"); 2]);
    assert!(acks.is_empty());
}

#[tokio::test]
async fn a_pending_hello_is_superseded_before_the_pane_answers() {
    let server = server();
    let pauses = PauseController::bind(&server.dir);
    let mut owner = Client::connect(&server).await;
    owner.open_pane().await;
    pause(&server, "input-before-probe");
    let mut old = Client::connect_silent(&server).await;
    old.client_id = "input-session".into();
    old.hello_as(PROTOCOL_VERSION).await;
    let hit = pauses.wait("input-before-probe").await;
    let mut new = Client::connect_silent(&server).await;
    new.client_id = old.client_id.clone();
    new.hello_as(PROTOCOL_VERSION).await;
    // Superseding must finish while the first handshake is still blocked.
    let closed = tokio::time::timeout(TIMEOUT, async {
        while let Some(Ok(message)) = old.ws.next().await {
            if let Message::Close(Some(frame)) = message {
                return u16::from(frame.code);
            }
        }
        panic!("missing superseded close frame");
    })
    .await
    .expect("pending handshake was left open");
    assert_eq!(closed, tilr_proto::close::SUPERSEDED);
    clear(&server);
    hit.release().await;
    new.wait_for(|msg| match msg {
        server_message::Msg::HelloAck(ack) => Some(ack.clone()),
        _ => None,
    })
    .await;
    assert_eq!(new.list_panes().await.len(), 1);
}

// @spec protocol/messages-after-hello-are-processed-in-order
#[tokio::test]
async fn pipelined_requests_wait_for_each_hello_ack() {
    let server = server();
    let pauses = PauseController::bind(&server.dir);
    let mut owner = Client::connect(&server).await;
    let pane = owner.open_pane().await;
    let point = format!("input-before-probe:{pane}");
    let mut client = Client::connect_silent(&server).await;
    client.client_id = "pipelined".into();

    // Exercise both the first Hello and a repeated Hello on this connection.
    for first_nonce in [42, 44] {
        pause(&server, &point);
        client.hello_as(PROTOCOL_VERSION).await;
        let held = pauses.wait(&point).await;
        client.ping(first_nonce).await;
        client.ping(first_nonce + 1).await;

        // The WebSocket's automatic Pong proves its reader has queued both
        // preceding binary frames on the supervisor event channel. A probe
        // reply sent after release therefore cannot overtake either request.
        let mark = Bytes::from_static(b"pipelined requests received");
        client.ws.send(Message::Ping(mark.clone())).await.unwrap();
        tokio::time::timeout(TIMEOUT, async {
            loop {
                match client.ws.next().await {
                    Some(Ok(Message::Pong(payload))) if payload == mark => break,
                    Some(Ok(Message::Binary(packet))) => {
                        let reply = tilr_proto::decode::<ServerMessage>(&packet).unwrap().msg;
                        assert!(
                            !matches!(
                                reply,
                                Some(
                                    server_message::Msg::HelloAck(_)
                                        | server_message::Msg::Pong(_)
                                        | server_message::Msg::Error(_)
                                )
                            ),
                            "unexpected reply while the probe is held: {reply:?}"
                        );
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    other => panic!("expected WebSocket Pong, got {other:?}"),
                }
            }
        })
        .await
        .expect("WebSocket did not acknowledge the pipelined requests");
        clear(&server);
        held.release().await;

        let reply = client.next().await;
        assert!(
            matches!(
                reply,
                Some(server_message::Msg::HelloAck(ref ack))
                    if ack.applied_input.iter().any(|entry| entry.pane_id == pane.to_string())
            ),
            "expected HelloAck from the held probe, got {reply:?}"
        );
        for nonce in [first_nonce, first_nonce + 1] {
            let reply = client.next().await;
            assert!(
                matches!(reply, Some(server_message::Msg::Pong(ref pong)) if pong.nonce == nonce),
                "expected Pong {nonce}, got {reply:?}"
            );
        }
    }
}

// @spec protocol/messages-after-hello-are-processed-in-order
#[tokio::test]
async fn pipelined_requests_are_bounded_while_hello_waits() {
    let server = server();
    let pauses = PauseController::bind(&server.dir);
    let mut owner = Client::connect(&server).await;
    let pane = owner.open_pane().await;
    let point = format!("input-before-probe:{pane}");
    pause(&server, &point);

    let mut client = Client::connect_silent(&server).await;
    client.client_id = "pipelined".into();
    client.hello_as(PROTOCOL_VERSION).await;
    let held = pauses.wait(&point).await;
    for nonce in 0..128 {
        client.ping(nonce).await;
    }

    // Unknown field 99 is ignored even with a full queue. The malformed
    // packet still gets its own error and leaves the connection open.
    for packet in [
        Bytes::from_static(&[0, 0x9a, 0x06, 0x00]),
        Bytes::from_static(&[9]),
    ] {
        client.ws.send(Message::Binary(packet)).await.unwrap();
    }
    assert!(client.error().await.starts_with("bad packet: "));
    client.ping(128).await;

    let reply = client.next().await;
    assert!(
        matches!(
            reply,
            Some(server_message::Msg::Error(ref error))
                if error.message == "too much data before HelloAck"
        ),
        "expected the pending Hello queue refusal, got {reply:?}"
    );
    assert!(client.next().await.is_none());
    clear(&server);
    held.release().await;
}

// @spec protocol/hello-input-probes-are-bounded
#[tokio::test]
async fn a_stuck_pane_does_not_block_other_panes_hello() {
    let server = server();
    let pauses = PauseController::bind(&server.dir);
    let (mut client, _) = identify(&server).await;
    let healthy = client.open_pane().await;
    let file = collector(&server, &mut client, healthy).await;
    let stuck = client.open_pane().await;
    let mut queue = Outbox::default();
    let first = queued(&mut queue, healthy, b"first\n");
    send(&mut client, &first).await;
    ack(&mut client, healthy, 1).await;
    drop(client); // Keep the applied input in the outbox as if its ack was lost.

    let point = format!("input-before-probe:{stuck}");
    pause(&server, &point);
    let mut returning = Client::connect_silent(&server).await;
    returning.client_id = "input-session".into();
    returning.hello_as(PROTOCOL_VERSION).await;
    let held = pauses.wait(&point).await;
    let mut other = Client::connect_silent(&server).await;
    other.client_id = "another-input-session".into();
    other.hello_as(PROTOCOL_VERSION).await;
    let hello = returning
        .wait_for(|msg| match msg {
            server_message::Msg::HelloAck(hello) => Some(hello.clone()),
            _ => None,
        })
        .await;
    let other_hello = other
        .wait_for(|msg| match msg {
            server_message::Msg::HelloAck(hello) => Some(hello.clone()),
            _ => None,
        })
        .await;
    assert_eq!(hello.applied_input.len(), 1);
    assert_eq!(hello.applied_input[0].pane_id, healthy.to_string());
    assert_eq!(hello.applied_input[0].seq, 1);
    assert_eq!(other_hello.applied_input.len(), 1);
    assert_eq!(other_hello.applied_input[0].pane_id, healthy.to_string());
    assert_eq!(other_hello.applied_input[0].seq, 0);
    let panes = returning.list_panes().await;
    assert_eq!(panes.len(), 1);
    assert_eq!(panes[0].pane_id, healthy.to_string());
    clear(&server);
    drop(held); // Its pane has exited; the controller must not release it.

    returning.subscribe(healthy).await;
    queue.acknowledge(&hello.applied_input[0]);
    assert_eq!(queue.pending().count(), 0);
    send(&mut returning, &first).await; // A stale replay must still be harmless.
    ack(&mut returning, healthy, 1).await;
    let second = queued(&mut queue, healthy, b"second\n");
    send(&mut returning, &second).await;
    ack(&mut returning, healthy, 2).await;
    finish(&mut returning, healthy, &file).await;
}

fn queued(queue: &mut Outbox, pane: PaneId, data: &[u8]) -> ClientMessage {
    queue
        .push(
            Msg::Raw(RawInput {
                pane_id: pane.to_string(),
                data: Bytes::copy_from_slice(data),
            })
            .into(),
        )
        .unwrap()
}
async fn send(client: &mut Client, message: &impl prost::Message) {
    client
        .ws
        .send(Message::Binary(tilr_proto::encode(message)))
        .await
        .unwrap();
}
async fn ack(client: &mut Client, pane: PaneId, seq: u64) -> tilr_proto::InputAck {
    client
        .wait_for(|msg| match msg {
            server_message::Msg::InputAck(ack)
                if ack.pane_id == pane.to_string() && ack.seq == seq =>
            {
                Some(ack.clone())
            }
            _ => None,
        })
        .await
}
async fn resume(server: &Server, queue: &mut Outbox) -> (Client, HelloAck) {
    let (mut client, hello) = identify(server).await;
    for applied in &hello.applied_input {
        queue.acknowledge(applied);
    }
    for message in queue.pending() {
        send(&mut client, message).await;
    }
    (client, hello)
}
fn pause(server: &Server, name: &str) {
    std::fs::write(server.dir.join("failpoints"), format!("{name}=pause")).unwrap();
}
fn clear(server: &Server) {
    std::fs::write(server.dir.join("failpoints"), "").unwrap();
}
async fn collector(server: &Server, client: &mut Client, pane: PaneId) -> PathBuf {
    let file = server.dir.join("typed");
    client.type_line(pane, &format!("stty -echo; printf 'collector-%s\\n' ready; cat > '{}'; printf 'collector-%s\\n' finished", file.display())).await;
    client.wait_screen("collector-ready").await;
    file
}
async fn finish(client: &mut Client, pane: PaneId, file: &Path) {
    client
        .send(Msg::Raw(RawInput {
            pane_id: pane.to_string(),
            data: Bytes::from_static(b"\x04"),
        }))
        .await;
    client.wait_screen("collector-finished").await;
    assert_eq!(std::fs::read(file).unwrap(), b"first\nsecond\n");
}

// @spec protocol/input-is-acknowledged-after-application
// @spec reload/client-connections-end-and-clients-reconnect
#[tokio::test]
async fn unread_input_is_replayed_after_reload_in_the_middle_of_a_batch() {
    let server = server();
    let pauses = PauseController::bind(&server.dir);
    let (mut client, _) = identify(&server).await;
    let pane = client.open_pane().await;
    let file = collector(&server, &mut client, pane).await;
    let mut queue = Outbox::default();
    let first = queued(&mut queue, pane, b"first\n");
    send(&mut client, &first).await;
    queue.acknowledge(&ack(&mut client, pane, 1).await);
    pause(&server, "reload-after-drain");
    server.signal("-USR1");
    let hit = pauses.wait("reload-after-drain").await;
    // The supervisor has made its last read. This successful socket write
    // cannot be included in the state handed to the successor.
    let second = queued(&mut queue, pane, b"second\n");
    send(&mut client, &second).await;
    clear(&server);
    hit.release().await;
    let mut client = reconnect(&server, client).await;
    drop(client);
    let (fresh, hello) = resume(&server, &mut queue).await;
    client = fresh;
    assert_eq!(
        hello
            .applied_input
            .iter()
            .find(|a| a.pane_id == pane.to_string())
            .unwrap()
            .seq,
        0
    );
    client.subscribe(pane).await;
    queue.acknowledge(&ack(&mut client, pane, 2).await);
    assert_eq!(queue.pending().count(), 0);
    finish(&mut client, pane, &file).await;
}

// @spec protocol/input-is-acknowledged-after-application
#[tokio::test]
async fn applied_input_with_a_lost_ack_is_not_applied_twice() {
    let server = server();
    let pauses = PauseController::bind(&server.dir);
    let (mut client, _) = identify(&server).await;
    let pane = client.open_pane().await;
    let file = collector(&server, &mut client, pane).await;
    let mut queue = Outbox::default();
    pause(&server, "input-before-ack");
    let first = queued(&mut queue, pane, b"first\n");
    send(&mut client, &first).await;
    let hit = pauses.wait("input-before-ack").await;
    // The PTY already owns these bytes. Close before any acknowledgement.
    drop(client);
    clear(&server);
    hit.release().await;
    let (mut client, hello) = resume(&server, &mut queue).await;
    assert_eq!(
        hello
            .applied_input
            .iter()
            .find(|a| a.pane_id == pane.to_string())
            .unwrap()
            .seq,
        1
    );
    assert_eq!(queue.pending().count(), 0);
    // Even a stale replay must be harmless.
    send(&mut client, &first).await;
    ack(&mut client, pane, 1).await;
    let second = queued(&mut queue, pane, b"second\n");
    send(&mut client, &second).await;
    ack(&mut client, pane, 2).await;
    client.subscribe(pane).await;
    finish(&mut client, pane, &file).await;
}

// @spec protocol/input-is-acknowledged-after-application
#[tokio::test]
async fn disconnect_before_application_replays_one_copy() {
    let server = server();
    let pauses = PauseController::bind(&server.dir);
    let (mut client, _) = identify(&server).await;
    let pane = client.open_pane().await;
    let file = collector(&server, &mut client, pane).await;
    let mut queue = Outbox::default();
    pause(&server, "input-before-apply");
    let first = queued(&mut queue, pane, b"first\n");
    send(&mut client, &first).await;
    let hit = pauses.wait("input-before-apply").await;
    drop(client);
    clear(&server);
    hit.release().await;
    let (mut client, _) = resume(&server, &mut queue).await;
    let second = queued(&mut queue, pane, b"second\n");
    send(&mut client, &second).await;
    ack(&mut client, pane, 2).await;
    client.subscribe(pane).await;
    finish(&mut client, pane, &file).await;
}

// @spec protocol/input-is-acknowledged-after-application
// @spec reload/pane-input-and-output-are-not-lost-across-a-reload
#[tokio::test]
async fn exec_resets_delivery_history_and_preserves_pending_bytes() {
    cleanup_preserves_pending_bytes(true).await;
}

// @spec protocol/input-delivery-identities-have-a-bounded-lifetime
#[tokio::test]
async fn expiry_preserves_pending_bytes_without_stale_ack_markers() {
    cleanup_preserves_pending_bytes(false).await;
}

async fn cleanup_preserves_pending_bytes(reload: bool) {
    let server = server();
    let pauses = PauseController::bind(&server.dir);
    let (fifo, mut release) = activity_fifo(&server, "activity-release");
    let (mut client, _) = identify(&server).await;
    let pane = client.open_pane().await;
    let file = server.dir.join("large-input");
    let tail = server.dir.join("after-input");
    client.type_line(pane, &format!(
        "stty -echo -icanon min 1 time 0; printf 'reader-%s\\n' ready; read -r _ < '{}'; head -c 1048576 > '{}'; printf 'payload-%s\\n' saved; head -c 4 > '{}'; printf 'reader-%s\\n' finished",
        fifo.display(), file.display(), tail.display()
    )).await;
    client.wait_screen("reader-ready").await;
    let mut queue = Outbox::default();
    send(&mut client, &queued(&mut queue, pane, b"")).await;
    queue.acknowledge(&ack(&mut client, pane, 1).await);
    pause(&server, "input-before-apply");
    let message = queued(&mut queue, pane, &vec![b'a'; 1048576]);
    send(&mut client, &message).await;
    let hit = pauses.wait("input-before-apply").await;
    clear(&server);
    hit.release().await;
    // A probe is ordered after acceptance; the blocked reader prevents the
    // whole frame fitting in the PTY. No applied ACK is allowed yet.
    let hello = client.hello().await;
    assert_eq!(
        hello
            .applied_input
            .iter()
            .find(|a| a.pane_id == pane.to_string())
            .unwrap()
            .seq,
        1
    );
    if reload {
        pause(&server, "reload-after-drain");
        server.signal("-USR1");
        let hit = pauses.wait("reload-after-drain").await;
        clear(&server);
        hit.release().await;
        client = reconnect(&server, client).await;
        drop(client);
    } else {
        drop(client);
        server.wait_logged("client disconnected").await;
        std::fs::write(server.dir.join("failpoints"), "input-retention=error").unwrap();
    }
    let (mut client, hello) = identify(&server).await;
    assert_eq!(
        hello
            .applied_input
            .iter()
            .find(|a| a.pane_id == pane.to_string())
            .unwrap()
            .seq,
        0
    );
    client.subscribe(pane).await;
    release_activity_fifo(&mut release);
    // Wait until the first reader exits so its read-ahead cannot consume END.
    client.wait_screen("payload-saved").await;
    let end = queued(&mut queue, pane, b"END\n");
    send(&mut client, &end).await;
    ack(&mut client, pane, 3).await;
    client.wait_screen("reader-finished").await;
    assert_eq!(std::fs::read(file).unwrap(), vec![b'a'; 1048576]);
    assert_eq!(std::fs::read(tail).unwrap(), b"END\n");
}

// @spec panes/applied-resize-dimensions-precede-delayed-input-acknowledgement
#[tokio::test]
async fn a_numbered_resize_updates_the_pane_list_while_pty_input_waits() {
    let server = server();
    let (fifo, mut release) = activity_fifo(&server, "activity-release");
    let (mut client, hello) = identify(&server).await;
    let pane = client.open_pane().await;
    client.type_line(pane, &format!(
        "stty -echo -icanon min 1 time 0; printf 'reader-%s\\n' ready; read -r _ < '{}'; head -c 1048576 > /dev/null; printf 'reader-%s\\n' finished",
        fifo.display()
    )).await;
    client.wait_screen("reader-ready").await;
    let mut queue = Outbox::default();
    send(&mut client, &queued(&mut queue, pane, &vec![b'a'; 1048576])).await;
    let mut resize: ClientMessage = Msg::Resize(Resize {
        pane_id: pane.to_string(),
        cols: 120,
        rows: 40,
        ..Default::default()
    })
    .into();
    resize.seq = hello.seq_base + 1;
    let resize = queue.push(resize).unwrap();
    send(&mut client, &resize).await;
    // The frame proves Resize was applied. The PaneList of the new size comes
    // before the first frame of that size: the pane tells its size before its
    // frames, and the forwarding holds a frame of a new size until the core
    // pushed the list (`a_resized_panes_frame_comes_after_the_pane_list_with_its_size`).
    let mut pushed_size = None;
    client
        .wait_for(|msg| {
            match msg {
                server_message::Msg::InputAck(ack) => assert_eq!(ack.seq, 0),
                server_message::Msg::PaneList(list) => {
                    let info = list
                        .panes
                        .iter()
                        .find(|info| info.pane_id == pane.to_string())
                        .unwrap();
                    pushed_size = Some((info.cols, info.rows));
                }
                server_message::Msg::Frame(frame) if frame.last_input_seq == hello.seq_base + 1 => {
                    assert_eq!((frame.cols, frame.rows), (120, 40));
                    return Some(());
                }
                _ => {}
            }
            None
        })
        .await;
    assert_eq!(pushed_size, Some((120, 40)));
    let info = client.list_panes().await;
    assert_eq!((info[0].cols, info[0].rows), (120, 40));
    drop(client);
    // Back, the client replays what it holds, as clients SHALL (protocol
    // "Input is acknowledged after application", client-liveness: "reconcile
    // HelloAck counters and replay in order"): the acknowledgement answers the
    // replayed input, which waits behind the original pending bytes ("Pending
    // duplicate"). The bus answers a call only to the connection that made it.
    let (mut client, hello) = resume(&server, &mut queue).await;
    assert_eq!(
        hello
            .applied_input
            .iter()
            .find(|ack| ack.pane_id == pane.to_string())
            .unwrap()
            .seq,
        0
    );
    release_activity_fifo(&mut release);
    ack(&mut client, pane, 2).await;
}

/// The core's `PaneList` comes by its watch of the pane events, the frames by
/// the client's stream: when the list is late (`forward-pane-changed`), the
/// frame of the new size still comes after it.
// @spec panes/applied-resize-dimensions-precede-delayed-input-acknowledgement
#[tokio::test]
async fn a_resized_panes_frame_comes_after_the_pane_list_with_its_size() {
    let server = server();
    let mut client = Client::connect(&server).await;
    let pane_id = client.open_pane().await;
    client
        .type_line(pane_id, "printf 'settled-%s\\n' here")
        .await;
    client.wait_screen("settled-here").await;
    std::fs::write(
        server.dir.join("failpoints"),
        "forward-pane-changed=sleep:300",
    )
    .unwrap();
    client
        .send(Msg::Resize(Resize {
            pane_id: pane_id.to_string(),
            cols: 120,
            rows: 40,
            ..Default::default()
        }))
        .await;
    let mut listed = false;
    client
        .wait_for(|msg| match msg {
            server_message::Msg::PaneList(list) => {
                listed |= list.panes.iter().any(|pane| {
                    pane.pane_id == pane_id.to_string() && (pane.cols, pane.rows) == (120, 40)
                });
                None
            }
            server_message::Msg::Frame(frame) if (frame.cols, frame.rows) == (120, 40) => Some(()),
            _ => None,
        })
        .await;
    assert!(listed, "the frame of the new size came before the PaneList");
}

/// A resize to `size`, not numbered.
fn resize_to(pane_id: PaneId, (cols, rows): (u32, u32)) -> Msg {
    Msg::Resize(Resize {
        pane_id: pane_id.to_string(),
        cols,
        rows,
        ..Default::default()
    })
}

/// Read until a `PaneList` lists `pane_id` at `size`.
async fn wait_listed(client: &mut Client, pane_id: PaneId, size: (u32, u32)) {
    client
        .wait_for(|msg| match msg {
            server_message::Msg::PaneList(list)
                if list.panes.iter().any(|pane| {
                    pane.pane_id == pane_id.to_string() && (pane.cols, pane.rows) == size
                }) =>
            {
                Some(())
            }
            _ => None,
        })
        .await;
}

/// Read until a frame of `size`.
async fn wait_frame_of(client: &mut Client, size: (u32, u32)) {
    client
        .wait_for(|msg| match msg {
            server_message::Msg::Frame(frame) if (frame.cols, frame.rows) == size => Some(()),
            _ => None,
        })
        .await;
}

/// A pane dragged through sizes B, C and D while its frame of B is late
/// (`forward-frame-resized`): the core's list says D, ahead of that frame,
/// which goes at once rather than wait for a list of another size than D.
// @spec panes/applied-resize-dimensions-precede-delayed-input-acknowledgement
#[tokio::test]
async fn a_resized_panes_frame_does_not_wait_for_a_pane_list_ahead_of_it() {
    let server = server();
    let pauses = PauseController::bind(&server.dir);
    let mut client = Client::connect(&server).await;
    let pane_id = client.open_pane().await;
    client
        .type_line(pane_id, "printf 'settled-%s\\n' here")
        .await;
    client.wait_screen("settled-here").await;
    std::fs::write(server.dir.join("failpoints"), "forward-frame-resized=pause").unwrap();
    client.send(resize_to(pane_id, (90, 28))).await;
    let late = pauses.wait("forward-frame-resized").await;
    clear(&server);
    client.send(resize_to(pane_id, (110, 35))).await;
    client.send(resize_to(pane_id, (120, 40))).await;
    wait_listed(&mut client, pane_id, (120, 40)).await;
    // The server is past pushing that list (the pong comes after it).
    client.ping(41).await;
    client
        .wait_for(|msg| match msg {
            server_message::Msg::Pong(pong) if pong.nonce == 41 => Some(()),
            _ => None,
        })
        .await;
    late.release().await;
    wait_frame_of(&mut client, (120, 40)).await;
    assert!(
        !server.logged("no PaneList with the new size"),
        "a frame waited for a PaneList ahead of it"
    );
}

/// A pane resized to B and back to A before the core listed it at B (its
/// watch of the panes late, `forward-pane-changed`): the late frame of B
/// waits only for the core's next `pane.list`, which lists A, not for a list
/// of another size than A.
// @spec panes/applied-resize-dimensions-precede-delayed-input-acknowledgement
#[tokio::test]
async fn a_resized_panes_frame_does_not_wait_for_a_size_the_pane_left() {
    let server = server();
    let pauses = PauseController::bind(&server.dir);
    let mut client = Client::connect(&server).await;
    let pane_id = client.open_pane().await;
    client
        .type_line(pane_id, "printf 'settled-%s\\n' here")
        .await;
    client.wait_screen("settled-here").await;
    let listed = client.list_panes().await;
    let back = (listed[0].cols, listed[0].rows);
    std::fs::write(
        server.dir.join("failpoints"),
        "forward-frame-resized=pause;forward-pane-changed=pause",
    )
    .unwrap();
    client.send(resize_to(pane_id, (90, 28))).await;
    let names = ["forward-frame-resized", "forward-pane-changed"];
    let (first, one) = pauses.wait_any(&names).await;
    let (second, other) = pauses.wait_any(&names).await;
    assert_ne!(first, second);
    let (frame, watch) = if first == names[0] {
        (one, other)
    } else {
        (other, one)
    };
    clear(&server);
    // Back at A before the core lists B: the pane provider lists A (its
    // `InputAck` would come by the paused stream).
    client.send(resize_to(pane_id, back)).await;
    while client
        .list_panes()
        .await
        .iter()
        .all(|pane| (pane.cols, pane.rows) != back)
    {}
    frame.release().await;
    watch.release().await;
    wait_frame_of(&mut client, (90, 28)).await;
    wait_frame_of(&mut client, back).await;
    assert!(
        !server.logged("no PaneList with the new size"),
        "a frame waited for a list of a size the pane left"
    );
}

// @spec protocol/anonymous-resize-updates-pane-size-without-an-input-acknowledgement
#[tokio::test]
async fn anonymous_unnumbered_resize_updates_the_pane_list_without_input_ack() {
    let server = server();
    let mut client = Client::connect(&server).await;
    assert!(client.client_id.is_empty());
    let pane_id = client.open_pane().await.to_string();
    client
        .send(Msg::Resize(Resize {
            pane_id: pane_id.clone(),
            cols: 120,
            rows: 40,
            ..Default::default()
        }))
        .await;

    let mut resized_pane_list = false;
    client
        .wait_for(|msg| match msg {
            server_message::Msg::PaneList(list) => {
                resized_pane_list |= list
                    .panes
                    .iter()
                    .any(|pane| pane.pane_id == pane_id && (pane.cols, pane.rows) == (120, 40));
                None
            }
            server_message::Msg::Frame(frame)
                if frame.pane_id == pane_id && (frame.cols, frame.rows) == (120, 40) =>
            {
                Some(())
            }
            server_message::Msg::InputAck(ack) => {
                panic!("unexpected input acknowledgement: {ack:?}")
            }
            _ => None,
        })
        .await;
    assert!(resized_pane_list);
    // The pane flushes resize notifications before frames, so the resized frame
    // proves the supervisor has processed the resize notification before the ping.
    let (errors, acknowledgements) = delivery_responses(&mut client).await;
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert!(
        acknowledgements.is_empty(),
        "unexpected input acknowledgements: {acknowledgements:?}"
    );
}

#[tokio::test]
async fn an_old_input_ack_cannot_leave_a_later_unnumbered_resize_stale() {
    let server = server();
    let pauses = PauseController::bind(&server.dir);
    let (mut client, _) = identify(&server).await;
    let pane = client.open_pane().await;
    let mut queue = Outbox::default();
    pause(&server, "input-before-ack");
    send(&mut client, &queued(&mut queue, pane, b"")).await;
    let hit = pauses.wait("input-before-ack").await;
    client
        .send(Msg::Resize(Resize {
            pane_id: pane.to_string(),
            cols: 120,
            rows: 40,
            ..Default::default()
        }))
        .await;
    let info = client.list_panes().await;
    assert_eq!((info[0].cols, info[0].rows), (120, 40));
    clear(&server);
    hit.release().await;
    client
        .wait_for(|msg| match msg {
            server_message::Msg::Frame(frame) if frame.cols == 120 && frame.rows == 40 => Some(()),
            _ => None,
        })
        .await;
    let info = client.list_panes().await;
    assert_eq!((info[0].cols, info[0].rows), (120, 40));
}

// @spec protocol/input-is-acknowledged-after-application
#[tokio::test]
async fn numbered_input_requires_a_stable_client_id() {
    let server = server();
    let mut client = Client::connect(&server).await;
    assert!(client.client_id.is_empty());
    let pane = client.open_pane().await;
    let mut queue = Outbox::default();
    send(
        &mut client,
        &queued(&mut queue, pane, b"must not be applied\n"),
    )
    .await;
    assert_eq!(
        client.error().await,
        "numbered input requires a stable client_id"
    );
}

// @spec protocol/hello-comes-first
#[tokio::test]
async fn numbered_input_before_hello_is_refused_and_closed() {
    let server = Server::start_failing(
        Server::scratch_dir(),
        Path::new(env!("CARGO_BIN_EXE_tilrd")),
        // Ping after 2s, with a 6s liveness window to tolerate CI scheduling stalls.
        &["--client-timeout", "6"],
        "refusal-before-close=pause",
    );
    let pauses = PauseController::bind(&server.dir);
    let mut client = Client::connect_silent(&server).await;
    let mut queue = Outbox::default();
    send(
        &mut client,
        &queued(&mut queue, uuid::Uuid::new_v4(), b"ignored"),
    )
    .await;
    let hit = pauses.wait("refusal-before-close").await;
    assert_eq!(client.error().await, "expected Hello first");
    // Keep the actual liveness Ping queued ahead of Close, regardless of scheduling.
    let mut frames = (&mut client.ws).peekable();
    let ping = tokio::time::timeout(TIMEOUT, std::pin::Pin::new(&mut frames).peek())
        .await
        .unwrap();
    assert!(
        matches!(ping, Some(Ok(Message::Ping(mark))) if mark.starts_with(b"tilr-bulk:")),
        "{ping:?}"
    );
    hit.release().await;
    // Control frames are legal until Close, but cannot extend the deadline.
    tokio::time::timeout(TIMEOUT, async {
        loop {
            match frames.next().await {
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                // Refusal flushes with an empty Close; a liveness timeout has
                // code 4002 and must not stand in for the refusal's closure.
                Some(Ok(Message::Close(None))) => break,
                other => panic!("expected refusal Close(None), got {other:?}"),
            }
        }
    })
    .await
    .expect("connection did not close after refusal");
}

// @spec protocol/input-delivery-identities-have-a-bounded-lifetime
#[tokio::test]
async fn finalized_sessions_do_not_accumulate_delivery_history() {
    let server = server();
    let mut owner = Client::connect(&server).await;
    let pane = owner.open_pane().await;
    for n in 0..32 {
        let mut client = Client::connect_silent(&server).await;
        client.client_id = format!("completed-{n}");
        client.hello().await;
        let mut queue = Outbox::default();
        send(&mut client, &queued(&mut queue, pane, b"")).await;
        ack(&mut client, pane, 1).await;
        client
            .send(Msg::FinalizeInput(tilr_proto::FinalizeInput {}))
            .await;
        // Same connection must no longer admit numbered input.
        send(&mut client, &queued(&mut queue, pane, b"")).await;
        client
            .wait_for(|msg| match msg {
                server_message::Msg::Error(error)
                    if error.message == "numbered input requires a stable client_id" =>
                {
                    Some(())
                }
                _ => None,
            })
            .await;
        let mut fresh = Client::connect_silent(&server).await;
        fresh.client_id = client.client_id.clone();
        let hello = fresh.hello().await;
        assert_eq!(
            hello
                .applied_input
                .iter()
                .find(|ack| ack.pane_id == pane.to_string())
                .unwrap()
                .seq,
            0,
            "retained identity {n}"
        );
    }
}

// @spec protocol/input-delivery-identities-have-a-bounded-lifetime
#[tokio::test]
async fn expired_sessions_are_removed_but_active_sessions_are_retained() {
    let server = server();
    let (mut client, _) = identify(&server).await;
    let pane = client.open_pane().await;
    let mut queue = Outbox::default();
    send(&mut client, &queued(&mut queue, pane, b"")).await;
    ack(&mut client, pane, 1).await;
    std::fs::write(server.dir.join("failpoints"), "input-retention=error").unwrap();
    // An active identity must survive even with a zero test retention period.
    let (client, hello) = identify(&server).await;
    assert_eq!(hello.applied_input[0].seq, 1);
    clear(&server);
    drop(client);
    server.wait_logged("client disconnected").await;
    std::fs::write(server.dir.join("failpoints"), "input-retention=error").unwrap();
    let (_, hello) = identify(&server).await;
    assert_eq!(hello.applied_input[0].seq, 0);
}

// @spec protocol/input-delivery-identities-have-a-bounded-lifetime
#[tokio::test]
async fn reconnect_before_expiry_cancels_delivery_cleanup() {
    let server = server();
    let (mut client, _) = identify(&server).await;
    let pane = client.open_pane().await;
    let mut queue = Outbox::default();
    send(&mut client, &queued(&mut queue, pane, b"")).await;
    ack(&mut client, pane, 1).await;
    drop(client);
    server.wait_logged("client disconnected").await;

    // Reconnect with the normal retention period, before the deadline.
    let (mut client, hello) = identify(&server).await;
    assert_eq!(hello.applied_input[0].seq, 1);
    std::fs::write(server.dir.join("failpoints"), "input-retention=error").unwrap();
    // Another identity's Hello runs expiry without refreshing this identity.
    let mut other = Client::connect_silent(&server).await;
    other.client_id = "expiry-trigger".into();
    other.hello().await;
    let hello = client.hello().await;
    assert_eq!(hello.applied_input[0].seq, 1);
}

// @spec protocol/input-delivery-identities-have-a-bounded-lifetime
#[tokio::test]
async fn clients_cannot_forge_internal_delivery_cleanup() {
    let server = server();
    let (mut client, _) = identify(&server).await;
    let pane = client.open_pane().await;
    let mut queue = Outbox::default();
    send(&mut client, &queued(&mut queue, pane, b"")).await;
    ack(&mut client, pane, 1).await;
    // Encode the old private tags alongside a valid public input message.
    let packet = tilr_proto::encode(&queued(&mut queue, pane, b""));
    let mut forged = tilr_proto::decode::<tilr_proto::PaneCommand>(&packet).unwrap();
    forged.input_forget = true;
    forged.input_identity = "forged".into();
    forged.input_probe = 123;
    send(&mut client, &forged).await;
    ack(&mut client, pane, 2).await;
    let (_, hello) = identify(&server).await;
    assert_eq!(hello.applied_input[0].seq, 2);
}
