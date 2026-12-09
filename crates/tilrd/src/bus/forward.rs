//! `tilr.v1` forwarding (design D6 of `panes-out-of-core`): while a participant
//! holds the namespace `pane`, the panes a `tilr.v1` client sees are the holder's.
//!
//! Each greeted `tilr.v1` client gets one bus connection made in process
//! ([`BrokerHandle::attach_in_process`]): the owner, with the client's
//! `client_id`. Its pane messages are translated to `pane.*` calls and the
//! `pane.output` stream (T2 read backwards); the answers come back as `tilr.v1`
//! messages, and the frames of the stream are re-tagged as `ServerMessage.frame`,
//! not re-encoded. A client's `HelloAck` waits until the holder provides
//! `pane.create` (and, with a `client_id`, for `pane.applied`), so the messages
//! it sends meanwhile wait in its pending Hello, bounded as before.
//!
//! One more connection of the core ([`start_watcher`]) follows `pane.*` events:
//! the SSH agent's sockets of the panes (D7), the `PaneList`, `PaneActivity` and
//! `PaneExited` pushes to the `tilr.v1` clients. The forwarding table (which
//! client watches which pane) serves host events, agent streams and copies.
//!
//! Deleted with `tilr.v1`.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::os::fd::OwnedFd;
use std::pin::Pin;
use std::time::Duration;

use bytes::{BufMut, Bytes, BytesMut};
use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use prost::Message;
use tilr_bus::pane;
use tilr_bus::{Bus, BusError, CallOptions, ConnectOptions, StreamOptions, codes, methods};
use tilr_proto::{ClientMessage, ServerMessage, client_message::Msg, server_message};
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;

use super::broker::{BrokerHandle, NamespaceRule};
use crate::outbox::{Outgoing, ToClient};
use crate::supervisor::{ClientId, Event, PaneId, Supervisor};

/// How long a `tilr.v1` client's `Hello` waits for the holder of `pane` to come
/// up before it is answered without the panes.
const PROVIDER_WAIT: Duration = Duration::from_secs(30);
/// The forwarding's frames leave the client's interactive lane this many
/// packets short of full, for what the supervisor sends it.
const FRAMES_BELOW: usize = 256;
/// `ServerMessage.frame` (field 5, length-delimited) and `PaneOutput.frame`
/// (field 1) and `PaneOutput.images` (field 2): a frame chunk of `pane.output`
/// is a `ServerMessage` once its first byte is re-tagged.
const SERVER_MESSAGE_FRAME_TAG: u8 = 5 << 3 | 2;
const PANE_OUTPUT_FRAME_TAG: u8 = 1 << 3 | 2;
const PANE_OUTPUT_IMAGES_TAG: u8 = 2 << 3 | 2;

/// Whether `tilr.v1` pane messages are forwarded: a participant holds `pane`.
pub(crate) fn on(s: &Supervisor) -> bool {
    s.bus.broker().is_some_and(|broker| {
        broker.namespace_rule(methods::PANE_CREATE.name) != NamespaceRule::Core
    })
}

/// Whether `msg` is a pane message the forwarding translates.
pub(crate) fn is_pane_message(msg: &Msg) -> bool {
    matches!(
        msg,
        Msg::CreatePane(_)
            | Msg::ClosePane(_)
            | Msg::ListPanes(_)
            | Msg::Subscribe(_)
            | Msg::Unsubscribe(_)
            | Msg::Resize(_)
            | Msg::Key(_)
            | Msg::Mouse(_)
            | Msg::Paste(_)
            | Msg::Raw(_)
            | Msg::Scroll(_)
            | Msg::ClearPane(_)
            | Msg::FinalizeInput(_)
    )
}

/// A client's forwarding, kept on its `Client`; dropping it ends the task and
/// with it the bus connection (and its streams).
pub(crate) struct Forward {
    tx: mpsc::UnboundedSender<ClientMessage>,
    task: AbortHandle,
}

impl Drop for Forward {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// What the supervisor keeps of the forwarding.
#[derive(Default)]
pub(crate) struct Table {
    /// The panes of the holder the core knows of (by `pane.list` after its
    /// events).
    pub(crate) known: HashSet<PaneId>,
    /// The `tilr.v1` clients watching each pane (`Subscribe`).
    pub(crate) watching: HashMap<PaneId, HashSet<ClientId>>,
    /// [`start_watcher`] ran.
    watcher: bool,
}

impl Table {
    /// The clients watching `pane_id` through the forwarding.
    pub(crate) fn watchers(&self, pane_id: PaneId) -> Vec<ClientId> {
        self.watching
            .get(&pane_id)
            .map(|clients| clients.iter().copied().collect())
            .unwrap_or_default()
    }
}

/// The forwarding of a client is ready (or will not be): its `HelloAck` goes out.
pub(crate) struct Ready {
    pub(crate) client: ClientId,
    /// `HelloAck.seq_base`: the bus connection's, so `ClientMessage.seq` is
    /// the connection's own seq as the holder sees it. `None`: no forwarding.
    pub(crate) seq_base: Option<u64>,
    pub(crate) applied: Vec<tilr_proto::InputAck>,
}

/// Start the forwarding of a client that said `Hello`: the task waits for the
/// holder of `pane`, connects, asks `pane.applied` and reports [`Ready`].
pub(crate) fn start(s: &mut Supervisor, client: ClientId, client_id: &str, name: &str) -> Forward {
    start_watcher(s);
    let broker = s
        .bus
        .broker()
        .cloned()
        .expect("forwarding needs the broker");
    let events = s.events.clone();
    let to_client = s.clients[&client].tx.clone();
    let (tx, rx) = mpsc::unbounded_channel();
    let (client_id, name) = (client_id.to_owned(), name.to_owned());
    let task = tokio::spawn(async move {
        let deadline = tokio::time::Instant::now() + PROVIDER_WAIT;
        let up = broker
            .wait_for_provider(methods::PANE_CREATE.name, deadline)
            .await;
        let bus = match up {
            true => connect(&broker, &client_id, &name).await,
            false => Err(BusError::unavailable(
                "the holder of the namespace pane is not up",
            )),
        };
        let bus = match bus {
            Ok(bus) => bus,
            Err(err) => {
                tracing::warn!(client, "tilr.v1 forwarding: {err}");
                let _ = events.send(Event::Forwarded(Ready {
                    client,
                    seq_base: None,
                    applied: Vec::new(),
                }));
                return refuse_all(rx, to_client, err).await;
            }
        };
        let applied = if client_id.is_empty() {
            Vec::new()
        } else {
            bus.call_typed::<_, pane::AppliedReply>(
                methods::PANE_APPLIED.name,
                &pane::AppliedRequest {},
                CallOptions::default(),
            )
            .await
            .map(|reply| reply.applied.into_iter().map(v1_ack).collect())
            .unwrap_or_default()
        };
        let _ = events.send(Event::Forwarded(Ready {
            client,
            seq_base: Some(bus.seq_base()),
            applied,
        }));
        serve(bus, rx, to_client, events, client).await;
    });
    Forward {
        tx,
        task: task.abort_handle(),
    }
}

/// Pass a pane message of a greeted client on to its forwarding; `Subscribe` and
/// `Unsubscribe` update the forwarding table on the way.
pub(crate) fn route(s: &mut Supervisor, client: ClientId, message: ClientMessage) {
    match &message.msg {
        Some(Msg::Subscribe(subscribe)) => {
            if let Ok(pane_id) = subscribe.pane_id.parse::<PaneId>() {
                s.forwarding
                    .watching
                    .entry(pane_id)
                    .or_default()
                    .insert(client);
                if let Some(agent) = &mut s.agent {
                    agent.subscribed(pane_id, client);
                }
            }
        }
        Some(Msg::Unsubscribe(unsubscribe)) => {
            if let Ok(pane_id) = unsubscribe.pane_id.parse::<PaneId>() {
                unwatch(s, pane_id, client);
                if let Some(agent) = &mut s.agent {
                    agent.unsubscribed(pane_id, client);
                }
            }
        }
        _ => {}
    }
    if let Some(forward) = s.clients.get(&client).and_then(|c| c.forward.as_ref()) {
        let _ = forward.tx.send(message);
    }
}

fn unwatch(s: &mut Supervisor, pane_id: PaneId, client: ClientId) {
    if let Some(clients) = s.forwarding.watching.get_mut(&pane_id) {
        clients.remove(&client);
        if clients.is_empty() {
            s.forwarding.watching.remove(&pane_id);
        }
    }
}

/// A client is gone: out of the forwarding table.
pub(crate) fn drop_client(s: &mut Supervisor, client: ClientId) {
    s.forwarding.watching.retain(|_, clients| {
        clients.remove(&client);
        !clients.is_empty()
    });
}

/// The `client_id` of a client's bus connection: its own, marked with the start
/// of its `tilr.v1` input identity (of the transport, the token and the
/// `client_id`), so the broker supersedes it exactly when `tilr.v1` would
/// (B12: the same identity and `client_id`). Empty without a `client_id`.
pub(crate) fn bus_client_id(client_id: &str, input_identity: &str) -> String {
    if client_id.is_empty() {
        return String::new();
    }
    let mark = input_identity.get(..12).unwrap_or(input_identity);
    format!("{client_id}{CLIENT_ID_MARK}{mark}")
}

/// What separates a client's `client_id` from its mark ([`bus_client_id`]).
const CLIENT_ID_MARK: char = '#';

/// A `client_id` as `tilr.v1` shows it: without the mark of [`bus_client_id`].
fn v1_client_id(client_id: &str) -> &str {
    client_id
        .rsplit_once(CLIENT_ID_MARK)
        .map_or(client_id, |(own, _)| own)
}

/// For `/metrics` while another holds the panes (D8): the holder's pane processes
/// (from `pane.list`, without counters) and the `metrics.text` of every instance
/// that provides it. What does not answer is left out.
pub(crate) async fn metrics_of_instances(
    broker: &BrokerHandle,
) -> (Vec<crate::metrics::PaneSnapshot>, Vec<String>) {
    // A scrape right after the start waits for the holder, as a client's panes do.
    let deadline = tokio::time::Instant::now() + PROVIDER_WAIT;
    if !broker
        .wait_for_provider(methods::PANE_CREATE.name, deadline)
        .await
    {
        return (Vec::new(), Vec::new());
    }
    let Ok(bus) = connect(broker, "", "tilrd metrics").await else {
        return (Vec::new(), Vec::new());
    };
    let panes = bus
        .call_typed::<_, pane::ListReply>(
            methods::PANE_LIST.name,
            &pane::ListRequest {},
            CallOptions::default(),
        )
        .await
        .map(|reply| {
            let mut panes = reply.panes;
            panes.sort_by_key(|info| info.created_at_ms);
            panes
                .into_iter()
                .map(|info| crate::metrics::PaneSnapshot {
                    id: info.pane_id,
                    pid: info.pid,
                    counters: Default::default(),
                })
                .collect()
        })
        .unwrap_or_default();
    let mut texts = Vec::new();
    for provider in broker.providers(METRICS_TEXT) {
        let asked = bus
            .call(
                METRICS_TEXT,
                Vec::new(),
                CallOptions::default().target(provider.identity),
            )
            .await;
        if let Ok(reply) = asked
            && let Ok(text) = String::from_utf8(reply.payload.to_vec())
        {
            texts.push(text);
        }
    }
    (panes, texts)
}

/// The method whose text `/metrics` appends (D8).
const METRICS_TEXT: &str = "metrics.text";

async fn connect(broker: &BrokerHandle, client_id: &str, name: &str) -> Result<Bus, BusError> {
    let (ours, theirs) = std::os::unix::net::UnixStream::pair()
        .map_err(|err| BusError::unavailable(format!("socket pair: {err}")))?;
    broker.attach_in_process(OwnedFd::from(ours));
    let mut options = ConnectOptions::new(if name.is_empty() { "tilr.v1" } else { name });
    if !client_id.is_empty() {
        options = options.client_id(client_id);
    }
    Bus::connect(tilr_bus::Transport::Fd(OwnedFd::from(theirs)), options).await
}

/// Without a holder up: every pane message is answered with the refusal.
async fn refuse_all(
    mut rx: mpsc::UnboundedReceiver<ClientMessage>,
    to_client: ToClient,
    err: BusError,
) {
    while let Some(message) = rx.recv().await {
        let Some(msg) = message.msg else { continue };
        if matches!(msg, Msg::Unsubscribe(_)) {
            continue;
        }
        let refusal = error(format!("{}: {}", err.code, err.message));
        if send(&to_client, refusal).await.is_err() {
            return;
        }
    }
}

type Pending = Pin<Box<dyn Future<Output = Done> + Send>>;

/// What a forwarded message came to.
enum Done {
    Send(Vec<server_message::Msg>),
    /// A `pane.output` stream runs for `Subscribe` number `generation` of the pane.
    Watching(String, u64, Stop),
}

/// The client's pane messages, in the order sent: each call is queued on the
/// connection before the next message is looked at (the futures are polled
/// first in the order pushed, the connection's slots and send budget are
/// fair), while their answers come back as they come.
async fn serve(
    bus: Bus,
    mut rx: mpsc::UnboundedReceiver<ClientMessage>,
    to_client: ToClient,
    events: mpsc::UnboundedSender<Event>,
    client: ClientId,
) {
    let mut pending: FuturesUnordered<Pending> = FuturesUnordered::new();
    let mut watches: HashMap<String, (u64, Option<Stop>)> = HashMap::new();
    let mut generation = 0;
    let closed = bus.closed();
    tokio::pin!(closed);
    loop {
        tokio::select! {
            biased;
            Some(done) = pending.next(), if !pending.is_empty() => match done {
                Done::Send(msgs) => {
                    for msg in msgs {
                        if send(&to_client, msg).await.is_err() {
                            return;
                        }
                    }
                }
                Done::Watching(named, number, stop) => match watches.get_mut(&named) {
                    Some((current, slot)) if *current == number => *slot = Some(stop),
                    _ => stop.now().await,
                },
            },
            message = rx.recv() => {
                let Some(ClientMessage { msg: Some(msg), seq, input_seq, .. }) = message else {
                    if message.is_none() {
                        return;
                    }
                    continue;
                };
                match msg {
                    Msg::Subscribe(subscribe) => {
                        generation += 1;
                        if let Some((_, Some(old))) =
                            watches.insert(subscribe.pane_id.clone(), (generation, None))
                        {
                            old.now().await;
                        }
                        pending.push(Box::pin(watch(
                            bus.clone(),
                            subscribe.pane_id,
                            generation,
                            to_client.clone(),
                        )));
                    }
                    Msg::Unsubscribe(unsubscribe) => {
                        // Its stream is cancelled before the next message's call
                        // goes: a `ListPanes` after it no longer counts the viewer.
                        if let Some((_, Some(stop))) = watches.remove(&unsubscribe.pane_id) {
                            stop.now().await;
                        }
                    }
                    msg => pending.push(Box::pin(call(bus.clone(), msg, seq, input_seq))),
                }
            }
            info = &mut closed => {
                tracing::info!(client, reason = %info.reason, "tilr.v1 forwarding: its bus connection ended");
                let _ = events.send(Event::Core(super::CoreCmd::With(Box::new(move |s| {
                    s.refuse_forwarded(client);
                }))));
                return;
            }
        }
    }
}

/// One pane message other than `Subscribe` and `Unsubscribe` as its call.
async fn call(bus: Bus, msg: Msg, seq: u64, input_seq: u64) -> Done {
    use pane::input_request::Input;
    let input = |named: String, input: Input| pane::InputRequest {
        pane_id: named,
        input: Some(input),
        seq,
        input_seq,
    };
    // Field for field the same messages, but for `pane_id` (field 1 of
    // `tilr.v1`'s, reserved in the bus's): decoding skips it.
    fn same<From: Message, To: Message + Default>(from: &From) -> To {
        To::decode(from.encode_to_vec().as_slice()).unwrap_or_default()
    }
    let (named, method, payload) = match msg {
        Msg::CreatePane(create) => {
            let request = pane::CreateRequest {
                cols: create.cols,
                rows: create.rows,
                command: create.command,
                cwd: create.cwd,
                profile: String::new(),
            };
            let answer = bus
                .call_typed::<_, pane::PaneInfo>(
                    methods::PANE_CREATE.name,
                    &request,
                    CallOptions::default(),
                )
                .await;
            return Done::Send(vec![match answer {
                Ok(info) => server_message::Msg::PaneCreated(tilr_proto::PaneCreated {
                    pane: Some(same(&info)),
                    request_id: create.request_id,
                }),
                Err(err) => error(format!("create pane: {}", err.message)),
            }]);
        }
        Msg::ListPanes(list) => {
            return Done::Send(vec![match pane_list(&bus, list.request_id).await {
                Ok(list) => server_message::Msg::PaneList(list),
                Err(err) => error(err.message),
            }]);
        }
        Msg::ClosePane(close) => {
            let request = pane::CloseRequest {
                pane_id: close.pane_id,
            };
            let answer = bus
                .call_typed::<_, pane::CloseReply>(
                    methods::PANE_CLOSE.name,
                    &request,
                    CallOptions::default(),
                )
                .await;
            return Done::Send(match answer {
                Ok(_) => Vec::new(),
                Err(err) => vec![error(err.message)],
            });
        }
        Msg::FinalizeInput(_) => {
            let _ = bus
                .call_typed::<_, pane::InputFinalizeReply>(
                    methods::PANE_INPUT_FINALIZE.name,
                    &pane::InputFinalizeRequest {},
                    CallOptions::default(),
                )
                .await;
            return Done::Send(Vec::new());
        }
        Msg::Resize(resize) => (
            resize.pane_id.clone(),
            methods::PANE_RESIZE.name,
            pane::ResizeRequest {
                pane_id: resize.pane_id,
                cols: resize.cols,
                rows: resize.rows,
                cell_width_px: resize.cell_width_px,
                cell_height_px: resize.cell_height_px,
                seq,
                input_seq,
            }
            .encode_to_vec(),
        ),
        Msg::Key(key) => {
            let named = key.pane_id.clone();
            let request = input(named.clone(), Input::Key(same(&key)));
            (named, methods::PANE_INPUT.name, request.encode_to_vec())
        }
        Msg::Mouse(mouse) => {
            let named = mouse.pane_id.clone();
            let request = input(named.clone(), Input::Mouse(same(&mouse)));
            (named, methods::PANE_INPUT.name, request.encode_to_vec())
        }
        Msg::Paste(paste) => {
            let named = paste.pane_id.clone();
            let request = input(named.clone(), Input::Paste(same(&paste)));
            (named, methods::PANE_INPUT.name, request.encode_to_vec())
        }
        Msg::Raw(raw) => {
            let named = raw.pane_id.clone();
            let request = input(named.clone(), Input::Raw(same(&raw)));
            (named, methods::PANE_INPUT.name, request.encode_to_vec())
        }
        Msg::Scroll(scroll) => {
            let named = scroll.pane_id.clone();
            let request = input(named.clone(), Input::Scroll(same(&scroll)));
            (named, methods::PANE_INPUT.name, request.encode_to_vec())
        }
        Msg::ClearPane(clear) => {
            let named = clear.pane_id.clone();
            let request = input(named.clone(), Input::Clear(same(&clear)));
            (named, methods::PANE_INPUT.name, request.encode_to_vec())
        }
        _ => return Done::Send(Vec::new()),
    };
    let answer = bus.call(method, payload, CallOptions::default()).await;
    // As `tilr.v1` acknowledged input: numbered input only, also when its pane
    // is gone (no replay can apply it).
    let ack = |seq: u64| {
        server_message::Msg::InputAck(tilr_proto::InputAck {
            pane_id: named.clone(),
            seq,
        })
    };
    Done::Send(
        match answer.and_then(|reply| reply.decode::<pane::InputAck>()) {
            Ok(applied) if input_seq != 0 => vec![ack(applied.seq)],
            Ok(_) => Vec::new(),
            Err(err) if input_seq != 0 && err.code == codes::NOT_FOUND => {
                vec![error(err.message), ack(input_seq)]
            }
            Err(err) => vec![error(err.message)],
        },
    )
}

/// `pane.list` as `tilr.v1`'s `PaneList`.
async fn pane_list(bus: &Bus, request_id: u64) -> Result<tilr_proto::PaneList, BusError> {
    let reply = bus
        .call_typed::<_, pane::ListReply>(
            methods::PANE_LIST.name,
            &pane::ListRequest {},
            CallOptions::default(),
        )
        .await?;
    let panes = reply
        .panes
        .iter()
        .map(|info| tilr_proto::PaneInfo::decode(info.encode_to_vec().as_slice()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| BusError::bad_reply(format!("pane.list: {err}")))?;
    let panes = panes
        .into_iter()
        .map(|mut info| {
            for viewer in &mut info.viewed_by {
                viewer.client_id = v1_client_id(&viewer.client_id).to_owned();
            }
            info
        })
        .collect();
    Ok(tilr_proto::PaneList { panes, request_id })
}

/// `Subscribe`: open `pane.output` and run its stream to the client.
async fn watch(bus: Bus, named: String, number: u64, to_client: ToClient) -> Done {
    let request = pane::OutputRequest {
        pane_id: named.clone(),
        ..Default::default()
    };
    let opened = bus
        .stream(
            methods::PANE_OUTPUT.name,
            request.encode_to_vec(),
            StreamOptions::default(),
        )
        .await;
    let mut stream = match opened {
        Ok(stream) => stream,
        Err(err) => return Done::Send(vec![error(err.message)]),
    };
    let (stop, mut stopped) = oneshot::channel::<oneshot::Sender<()>>();
    tokio::spawn(async move {
        let mut images = Vec::new();
        // Asked to stop: the stream is dropped (its `Cancel` queued) before the
        // asker goes on.
        macro_rules! or_stop {
            ($future:expr) => {
                tokio::select! {
                    biased;
                    done = &mut stopped => {
                        drop(stream);
                        if let Ok(done) = done {
                            let _ = done.send(());
                        }
                        return;
                    }
                    value = $future => value,
                }
            };
        }
        loop {
            let chunk = match or_stop!(stream.next()) {
                Some(Ok(chunk)) => chunk,
                Some(Err(err)) => {
                    let _ = send(&to_client, error(err.message)).await;
                    return;
                }
                None => break,
            };
            let read_at = std::time::Instant::now();
            let Ok(bytes) = chunk.bytes() else { continue };
            let Some(packet) = frame_packet(&bytes, &mut images) else {
                continue;
            };
            // `tilrd_route_seconds` from here: the frame as the core read it.
            let packet = Outgoing::new(packet, Some(read_at));
            if or_stop!(to_client.send_with_room(packet, FRAMES_BELOW)).is_err() {
                return;
            }
        }
        let exited = stream
            .end_payload()
            .and_then(|end| pane::PaneExited::decode(end.as_ref()).ok());
        if let Some(exited) = exited {
            let _ = send(&to_client, exit(&exited)).await;
        }
    });
    Done::Watching(named, number, Stop(stop))
}

/// Stops a `pane.output` stream of the forwarding.
struct Stop(oneshot::Sender<oneshot::Sender<()>>);

impl Stop {
    /// Stop the stream and wait until it is dropped (an ended one is at once).
    async fn now(self) {
        let (done, dropped) = oneshot::channel();
        if self.0.send(done).is_ok() {
            let _ = dropped.await;
        }
    }
}

/// A chunk of `pane.output` as the `tilr.v1` frame packet: the frame's bytes
/// re-tagged; images sent ahead in chunks of their own join the next frame.
fn frame_packet(chunk: &Bytes, images: &mut Vec<pane::Image>) -> Option<Bytes> {
    match chunk.first() {
        Some(&PANE_OUTPUT_IMAGES_TAG) => {
            if let Ok(pane::PaneOutput {
                output: Some(pane::pane_output::Output::Images(more)),
            }) = pane::PaneOutput::decode(chunk.as_ref())
            {
                images.extend(more.images);
            }
            None
        }
        Some(&PANE_OUTPUT_FRAME_TAG) if images.is_empty() => {
            // A large frame goes compressed, as `tilr_proto::encode` sends it.
            let mut body = BytesMut::with_capacity(chunk.len());
            body.put_u8(SERVER_MESSAGE_FRAME_TAG);
            body.extend_from_slice(&chunk[1..]);
            Some(tilr_proto::encode_body(&body))
        }
        Some(&PANE_OUTPUT_FRAME_TAG) => {
            let pane::PaneOutput {
                output: Some(pane::pane_output::Output::Frame(mut frame)),
            } = pane::PaneOutput::decode(chunk.as_ref()).ok()?
            else {
                return None;
            };
            frame.images.splice(0..0, images.drain(..));
            let whole = pane::PaneOutput {
                output: Some(pane::pane_output::Output::Frame(frame)),
            };
            frame_packet(&Bytes::from(whole.encode_to_vec()), images)
        }
        _ => None,
    }
}

fn error(message: impl Into<String>) -> server_message::Msg {
    server_message::Msg::Error(tilr_proto::Error {
        message: message.into(),
    })
}

fn exit(exited: &pane::PaneExited) -> server_message::Msg {
    server_message::Msg::PaneExited(tilr_proto::PaneExited {
        pane_id: exited.pane_id.clone(),
        exit_code: exited.exit_code,
    })
}

fn v1_ack(ack: pane::InputAck) -> tilr_proto::InputAck {
    tilr_proto::InputAck {
        pane_id: ack.pane_id,
        seq: ack.seq,
    }
}

async fn send(to_client: &ToClient, msg: server_message::Msg) -> Result<(), Bytes> {
    let packet = tilr_proto::encode(&ServerMessage::from(msg));
    to_client.send_with_room(packet, FRAMES_BELOW).await
}

// ---------------------------------------------------------------------------
// The core's watch of the holder's panes
// ---------------------------------------------------------------------------

/// Follow the holder's panes for the core, once a holder provides
/// `pane.create`: agent sockets, and the pushes to the forwarded clients.
/// Started with the server while a participant holds `pane`, else with the
/// first forwarded client (a `bus.toml` that gave `pane` to one later).
pub(crate) fn start_watcher(s: &mut Supervisor) {
    if s.forwarding.watcher || !on(s) {
        return;
    }
    let Some(broker) = s.bus.broker().cloned() else {
        return;
    };
    s.forwarding.watcher = true;
    let handle = super::SupervisorHandle::new(s.events.clone());
    tokio::spawn(async move {
        loop {
            let forever = tokio::time::Instant::now() + Duration::from_secs(365 * 24 * 3600);
            if !broker
                .wait_for_provider(methods::PANE_CREATE.name, forever)
                .await
            {
                continue;
            }
            match follow(&broker, &handle).await {
                Ok(()) => return,
                Err(err) => tracing::warn!("tilr.v1 forwarding: watching the panes: {err}"),
            }
        }
    });
}

async fn follow(
    broker: &BrokerHandle,
    supervisor: &super::SupervisorHandle,
) -> Result<(), BusError> {
    let bus = connect(broker, "", "tilrd").await?;
    let mut events = bus.subscribe("pane.*").await?;
    let list = pane_list(&bus, 0).await?;
    let _ = supervisor.with(move |s| s.forwarded_panes(list, None, false));
    while let Some(event) = events.next().await {
        match event.subject.as_str() {
            methods::events::PANE_CREATED
            | methods::events::PANE_CHANGED
            | methods::events::PANE_EXITED => {
                let exited = (event.subject == methods::events::PANE_EXITED)
                    .then(|| pane::PaneExited::decode(event.payload.as_ref()).ok())
                    .flatten();
                let list = pane_list(&bus, 0).await?;
                let _ = supervisor.with(move |s| s.forwarded_panes(list, exited, true));
            }
            methods::events::PANE_BELL | methods::events::PANE_COMMAND_FINISHED => {
                if let Ok(activity) = tilr_proto::PaneActivity::decode(event.payload.as_ref()) {
                    let _ = supervisor.with(move |s| s.forwarded_activity(activity));
                }
            }
            _ => {}
        }
    }
    Err(BusError::unavailable("the subscription ended"))
}

impl Supervisor {
    /// The holder's panes now (`pane.list`), after `exited` if one did: agent
    /// sockets made and removed, `PaneExited` and, if `push` (a change), `PaneList`
    /// to the forwarded clients.
    pub(crate) fn forwarded_panes(
        &mut self,
        list: tilr_proto::PaneList,
        exited: Option<pane::PaneExited>,
        push: bool,
    ) {
        let now: HashSet<PaneId> = list
            .panes
            .iter()
            .filter_map(|info| info.pane_id.parse().ok())
            .collect();
        let gone: Vec<PaneId> = self
            .forwarding
            .known
            .iter()
            .filter(|id| !now.contains(id))
            .copied()
            .collect();
        for pane_id in gone {
            self.forwarding.known.remove(&pane_id);
            if let Some(agent) = &mut self.agent {
                agent.close_pane(pane_id);
            }
        }
        for pane_id in now {
            if !self.forwarding.known.insert(pane_id) {
                continue;
            }
            if let Some(agent) = &mut self.agent
                && agent.listen(pane_id).is_some()
            {
                // Clients that subscribed before the core heard of the pane.
                for client in self.forwarding.watchers(pane_id) {
                    agent.subscribed(pane_id, client);
                }
            }
        }
        let forwarded: Vec<ClientId> = self
            .clients
            .iter()
            .filter(|(_, client)| client.greeted && client.forward.is_some())
            .map(|(&id, _)| id)
            .collect();
        if let Some(exited) = exited
            && let Ok(pane_id) = exited.pane_id.parse::<PaneId>()
        {
            // A client watching the pane hears it at the end of its stream.
            let watchers = self
                .forwarding
                .watching
                .remove(&pane_id)
                .unwrap_or_default();
            for &client in &forwarded {
                if !watchers.contains(&client) {
                    self.send(client, exit(&exited));
                }
            }
        }
        if push {
            for client in forwarded {
                self.send(client, server_message::Msg::PaneList(list.clone()));
            }
        }
    }

    /// `pane.bell`, `pane.command_finished`: `PaneActivity` to the forwarded clients.
    pub(crate) fn forwarded_activity(&mut self, activity: tilr_proto::PaneActivity) {
        let forwarded: Vec<ClientId> = self
            .clients
            .iter()
            .filter(|(_, client)| client.greeted && client.forward.is_some())
            .map(|(&id, _)| id)
            .collect();
        for client in forwarded {
            self.send(client, server_message::Msg::PaneActivity(activity.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(rows: usize) -> tilr_proto::Frame {
        tilr_proto::Frame {
            pane_id: "p".into(),
            seq: 7,
            full: true,
            cols: 80,
            rows: rows as u32,
            changed: (0..rows)
                .map(|y| tilr_proto::Row {
                    y: y as u32,
                    runs: vec![tilr_proto::Run {
                        text: format!("row {y}"),
                        ..Default::default()
                    }],
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn a_frame_chunk_is_the_frame_packet_re_tagged() {
        let original = frame(3);
        let chunk = Bytes::from(
            pane::PaneOutput {
                output: Some(pane::pane_output::Output::Frame(Box::new(
                    pane::Frame::decode(original.encode_to_vec().as_slice()).unwrap(),
                ))),
            }
            .encode_to_vec(),
        );
        let packet = frame_packet(&chunk, &mut Vec::new()).unwrap();
        let message: ServerMessage = tilr_proto::decode(&packet).unwrap();
        let Some(server_message::Msg::Frame(got)) = message.msg else {
            panic!("not a frame");
        };
        assert_eq!(got, original);
        // Only the tag changed.
        assert_eq!(&packet[2..], &chunk[1..]);
    }

    /// A large frame goes compressed, as `tilr.v1` sends one from the core.
    #[test]
    fn a_large_frame_chunk_goes_compressed_as_tilr_v1_sends_it() {
        let original = frame(50);
        let chunk = Bytes::from(
            pane::PaneOutput {
                output: Some(pane::pane_output::Output::Frame(Box::new(
                    pane::Frame::decode(original.encode_to_vec().as_slice()).unwrap(),
                ))),
            }
            .encode_to_vec(),
        );
        let packet = frame_packet(&chunk, &mut Vec::new()).unwrap();
        let message = ServerMessage::from(server_message::Msg::Frame(original.clone()));
        assert_eq!(packet, tilr_proto::encode(&message));
        assert_eq!(packet[0], 1, "the zstd flag");
        let message: ServerMessage = tilr_proto::decode(&packet).unwrap();
        assert_eq!(message.msg, Some(server_message::Msg::Frame(original)));
    }

    #[test]
    fn images_sent_ahead_join_the_next_frame() {
        let image = pane::Image {
            id: 7,
            ..Default::default()
        };
        let images_chunk = Bytes::from(
            pane::PaneOutput {
                output: Some(pane::pane_output::Output::Images(pane::FrameImages {
                    images: vec![image.clone()],
                })),
            }
            .encode_to_vec(),
        );
        let mut held = Vec::new();
        assert!(frame_packet(&images_chunk, &mut held).is_none());
        let chunk = Bytes::from(
            pane::PaneOutput {
                output: Some(pane::pane_output::Output::Frame(Box::new(
                    pane::Frame::decode(frame(1).encode_to_vec().as_slice()).unwrap(),
                ))),
            }
            .encode_to_vec(),
        );
        let packet = frame_packet(&chunk, &mut held).unwrap();
        let message: ServerMessage = tilr_proto::decode(&packet).unwrap();
        let Some(server_message::Msg::Frame(got)) = message.msg else {
            panic!("not a frame");
        };
        assert_eq!(got.images.len(), 1);
        assert_eq!(got.images[0].id, 7);
        assert!(held.is_empty());
    }
}
