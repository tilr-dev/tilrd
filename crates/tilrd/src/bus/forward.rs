//! `tilr.v1` forwarding (design D6 of `panes-out-of-core`): while a participant
//! holds the namespace `pane`, the panes a `tilr.v1` client sees are the holder's.
//!
//! Each greeted `tilr.v1` client gets one bus connection made in process
//! ([`BrokerHandle::attach_in_process`]): the owner, with the client's
//! `client_id`. Its pane messages are translated to `pane.*` calls and the
//! `pane.output` stream (T2 read backwards); the answers come back as `tilr.v1`
//! messages, and the frames of the stream are re-tagged as `ServerMessage.frame`,
//! not re-encoded. A client's `HelloAck` waits until the holder provides
//! `pane.create` (and, with a `client_id`, for `pane.applied`) while the holder
//! is on its way (an instance starting, restarting or reloading), so the
//! messages it sends meanwhile wait in its pending Hello, bounded as before.
//! Without a holder on its way it goes at once; the client's pane messages are
//! refused `unavailable` until a holder comes, then forwarded.
//!
//! One more connection of the core ([`start_watcher`]) follows `pane.*` events:
//! the SSH agent's sockets of the panes (D7), the `PaneList`, `PaneActivity` and
//! `PaneExited` pushes to the `tilr.v1` clients. The forwarding table (which
//! client watches which pane) serves host events, agent streams and copies.
//!
//! Deleted with `tilr.v1`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::os::fd::OwnedFd;
use std::pin::Pin;
use std::time::Duration;

use bytes::{BufMut, Bytes, BytesMut};
use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use prost::Message;
use tilr_bus::client::{ChunkStream, Reply};
use tilr_bus::pane;
use tilr_bus::{Bus, BusError, CallOptions, ConnectOptions, StreamOptions, codes, methods};
use tilr_proto::{ClientMessage, ServerMessage, client_message::Msg, server_message};
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;

use super::broker::{BrokerHandle, NamespaceRule};
use crate::outbox::{Outgoing, ToClient};
use crate::supervisor::{ClientId, Event, PaneId, Supervisor};

/// How long a `tilr.v1` client's `Hello` (or a forwarded call) waits for the
/// holder of `pane` to come up, while it is on its way ([`Holder::up`]), before
/// it goes without it.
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
/// How long a frame of a pane whose size changed waits for the core to push the
/// `PaneList` with the new size ([`Listed`]): long only if the core's watch of
/// the panes is broken (it asks the holder at once).
const LISTED_WAIT: Duration = Duration::from_secs(2);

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
    broker: BrokerHandle,
    /// Its bus connection, once made (0 before).
    connection: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// The bus connection itself, once made: kept open by a superseded
    /// forwarding ([`Forward::superseded`]) until its successor's supersedes it.
    bus: std::sync::Arc<std::sync::Mutex<Option<Bus>>>,
}

impl Forward {
    /// The client's newer connection took over: nothing more is served, but the
    /// bus connection stays until the newer one's supersedes it (B12), so the
    /// holder hears that it was superseded.
    pub(crate) fn superseded(self) -> Self {
        self.task.abort();
        self
    }
}

impl Drop for Forward {
    /// The client is gone: so is its bus connection, at once, so that the holder
    /// hears of its end before the calls of the client's next connection.
    fn drop(&mut self) {
        self.task.abort();
        let connection = self.connection.load(std::sync::atomic::Ordering::SeqCst);
        if connection != 0 {
            self.broker.end_in_process(connection);
        }
    }
}

/// The sizes of the holder's panes as the core last listed them to the
/// forwarded clients (by `PaneList`), by pane id as listed.
pub(crate) type Sizes = HashMap<String, (u32, u32)>;

/// The core's last `pane.list` as the forwarded frames wait for it: the pane
/// sizes, and the number of the call (the watcher numbers its calls as it
/// makes them, [`Lists::fetches`]).
#[derive(Clone, Default)]
pub(crate) struct ListedSizes {
    sizes: Sizes,
    fetch: u64,
}

/// What the core's watch of the panes shares with the forwarded streams.
#[derive(Clone)]
pub(crate) struct Lists {
    /// Published once the `PaneList` of the call is queued to the clients.
    listed: tokio::sync::watch::Sender<ListedSizes>,
    /// The `pane.list` calls the watcher started.
    fetches: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// A frame waits for a `pane.list` called after it came: the watcher calls
    /// it again.
    refresh: std::sync::Arc<tokio::sync::Notify>,
}

impl Default for Lists {
    fn default() -> Self {
        Self {
            listed: tokio::sync::watch::Sender::new(ListedSizes::default()),
            fetches: Default::default(),
            refresh: Default::default(),
        }
    }
}

impl Lists {
    /// The number of the next `pane.list` call, made now.
    fn fetch(&self) -> u64 {
        self.fetches
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1
    }
}

/// Whether the core's `PaneList` after a `pane.list` goes to the clients.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Push {
    /// No: the first list of the watch.
    Never,
    /// Yes: a pane changed.
    Always,
    /// If it says what the last one did not: a call a frame asked for.
    IfChanged,
}

/// What the supervisor keeps of the forwarding.
#[derive(Default)]
pub(crate) struct Table {
    /// The panes of the holder the core knows of (by `pane.list` after its
    /// events), with their creators (`PaneInfo.created_by`): the owner of a copy
    /// the clipboard shims make in one (D7).
    pub(crate) known: HashMap<PaneId, String>,
    /// The `tilr.v1` clients watching each pane (`Subscribe`).
    pub(crate) watching: HashMap<PaneId, HashSet<ClientId>>,
    /// How many `Subscribe`s of each pane a client sent: the forwarding names
    /// one that failed by its number ([`Table::subscribe_failed`]).
    subscribes: HashMap<(PaneId, ClientId), u64>,
    /// [`start_watcher`] ran.
    watcher: bool,
    /// Who asks the holder for the creators of panes the core has not heard
    /// of yet ([`ask_creator`]), made with the first such ask.
    creators: Option<Creators>,
    /// The pane sizes of the last `pane.list`, published once its `PaneList`
    /// is queued to the clients: a resized pane's frame goes after it.
    lists: Lists,
    /// The last `PaneList` the watcher pushed.
    pushed: Option<tilr_proto::PaneList>,
}

impl Table {
    /// `client` sent its next `Subscribe` of `pane_id`: it watches the pane.
    fn subscribe(&mut self, pane_id: PaneId, client: ClientId) {
        self.watching.entry(pane_id).or_default().insert(client);
        *self.subscribes.entry((pane_id, client)).or_default() += 1;
    }

    /// `Subscribe` number `number` of `pane_id` by `client` failed (no such pane,
    /// no holder): it no longer watches the pane, unless it subscribed again
    /// since. Whether it was let go.
    fn subscribe_failed(&mut self, pane_id: PaneId, client: ClientId, number: u64) -> bool {
        if self.subscribes.get(&(pane_id, client)) != Some(&number) {
            return false;
        }
        self.unwatch(pane_id, client);
        true
    }

    fn unwatch(&mut self, pane_id: PaneId, client: ClientId) {
        if let Some(clients) = self.watching.get_mut(&pane_id) {
            clients.remove(&client);
            if clients.is_empty() {
                self.watching.remove(&pane_id);
            }
        }
    }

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
/// The forwardings of the client's connections it superseded (`superseded`) end
/// once its own bus connection superseded theirs (B12), so the holder hears that.
pub(crate) fn start(
    s: &mut Supervisor,
    client: ClientId,
    client_id: &str,
    name: &str,
    superseded: Vec<Forward>,
) -> Forward {
    start_watcher(s);
    let broker = s
        .bus
        .broker()
        .cloned()
        .expect("forwarding needs the broker");
    let events = s.events.clone();
    let to_client = s.clients[&client].tx.clone();
    let address = s.clients[&client].addr.to_string();
    let (tx, rx) = mpsc::unbounded_channel();
    let (client_id, name) = (client_id.to_owned(), name.to_owned());
    let connection = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let made = std::sync::Arc::clone(&connection);
    let kept = std::sync::Arc::new(std::sync::Mutex::new(None));
    let keep = std::sync::Arc::clone(&kept);
    let forward_broker = broker.clone();
    let listed = Listed::new(&s.forwarding.lists);
    let holder = Holder::new(broker.clone(), super::runner::runner_of(s));
    let task = tokio::spawn(async move {
        let mut rx = rx;
        let mut subscribes = Subscribes::new(events.clone(), client);
        let made_now = || async {
            connect(&broker, &client_id, &name, &address)
                .await
                .map(|(bus, id)| {
                    made.store(id, std::sync::atomic::Ordering::SeqCst);
                    *keep.lock().unwrap_or_else(|err| err.into_inner()) = Some(bus.clone());
                    bus
                })
        };
        let bus = match holder.up(methods::PANE_CREATE.name).await {
            true => made_now().await,
            false => Err(BusError::unavailable(
                "the holder of the namespace pane is not up",
            )),
        };
        // Its bus connection superseded theirs (or there is none): they end.
        drop(superseded);
        let (bus, greeted) = match bus {
            Ok(bus) => (bus, false),
            Err(err) => {
                tracing::warn!(client, "tilr.v1 forwarding: {err}");
                let _ = events.send(Event::Forwarded(Ready {
                    client,
                    seq_base: None,
                    applied: Vec::new(),
                }));
                // Refused until a holder comes; then served on a connection made
                // then (its seq base is not the client's: no latency marks).
                if !refuse_until_up(&mut rx, &to_client, &broker, &err, &mut subscribes).await {
                    return;
                }
                match made_now().await {
                    Ok(bus) => {
                        tracing::info!(
                            client,
                            "tilr.v1 forwarding: the holder of pane came, forwarding now"
                        );
                        (bus, true)
                    }
                    Err(err) => return refuse_all(rx, to_client, err, subscribes).await,
                }
            }
        };
        if greeted {
            // Its panes, as the core pushed a list on a change: it saw none.
            match list_reply(&bus, None)
                .await
                .and_then(|reply| v1_pane_list(&reply, 0))
            {
                Ok(list) => {
                    let _ = send(&to_client, server_message::Msg::PaneList(list)).await;
                }
                Err(err) => tracing::warn!(client, "tilr.v1 forwarding: {}", err.message),
            }
        }
        let panes = running_panes(&bus).await.unwrap_or_default();
        if !greeted {
            let applied = if client_id.is_empty() {
                Vec::new()
            } else {
                applied_everywhere(&bus, &panes).await.unwrap_or_default()
            };
            let _ = events.send(Event::Forwarded(Ready {
                client,
                seq_base: Some(bus.seq_base()),
                applied,
            }));
        }
        serve(bus, holder, rx, to_client, subscribes, panes, listed).await;
    });
    Forward {
        tx,
        task: task.abort_handle(),
        broker: forward_broker,
        connection,
        bus: kept,
    }
}

/// `HelloAck.applied_input` as the core gave it: the client's applied counters in
/// every running pane (`pane.applied` alone reports those it sent input to).
async fn applied_everywhere(
    bus: &Bus,
    panes: &[String],
) -> Result<Vec<tilr_proto::InputAck>, BusError> {
    if panes.is_empty() {
        return Ok(Vec::new());
    }
    let request = pane::AppliedRequest {
        pane_ids: panes.to_vec(),
    };
    let reply = bus
        .call_typed::<_, pane::AppliedReply>(
            methods::PANE_APPLIED.name,
            &request,
            CallOptions::default(),
        )
        .await?;
    Ok(reply.applied.into_iter().map(v1_ack).collect())
}

/// The panes of the holder, by id.
async fn running_panes(bus: &Bus) -> Result<Vec<String>, BusError> {
    let reply = bus
        .call_typed::<_, pane::ListReply>(
            methods::PANE_LIST.name,
            &pane::ListRequest {},
            CallOptions::default(),
        )
        .await?;
    Ok(reply.panes.into_iter().map(|info| info.pane_id).collect())
}

/// Pass a pane message of a greeted client on to its forwarding; `Subscribe` and
/// `Unsubscribe` update the forwarding table on the way.
pub(crate) fn route(s: &mut Supervisor, client: ClientId, message: ClientMessage) {
    match &message.msg {
        Some(Msg::Subscribe(subscribe)) => {
            if let Ok(pane_id) = subscribe.pane_id.parse::<PaneId>() {
                s.forwarding.subscribe(pane_id, client);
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
    s.forwarding.unwatch(pane_id, client);
}

/// A client is gone: out of the forwarding table.
pub(crate) fn drop_client(s: &mut Supervisor, client: ClientId) {
    s.forwarding.watching.retain(|_, clients| {
        clients.remove(&client);
        !clients.is_empty()
    });
    s.forwarding.subscribes.retain(|(_, of), _| *of != client);
}

/// The `Subscribe`s of a client as its forwarding counts them, as [`route`]
/// did: one that fails is told to the supervisor by its number, so that a
/// pane with that id made later does not count the client as its viewer.
#[derive(Clone)]
struct Subscribes {
    events: mpsc::UnboundedSender<Event>,
    client: ClientId,
    sent: HashMap<PaneId, u64>,
}

impl Subscribes {
    fn new(events: mpsc::UnboundedSender<Event>, client: ClientId) -> Self {
        Self {
            events,
            client,
            sent: HashMap::new(),
        }
    }

    /// `msg` is on its way: its number if it is a `Subscribe` the table counts.
    fn sent(&mut self, msg: &Msg) -> Option<(PaneId, u64)> {
        let Msg::Subscribe(subscribe) = msg else {
            return None;
        };
        let pane_id = subscribe.pane_id.parse::<PaneId>().ok()?;
        let number = self.sent.entry(pane_id).or_default();
        *number += 1;
        Some((pane_id, *number))
    }

    /// `Subscribe` number `number` of `pane_id` failed.
    fn failed(&self, (pane_id, number): (PaneId, u64)) {
        let client = self.client;
        let _ = self
            .events
            .send(Event::Core(super::CoreCmd::With(Box::new(move |s| {
                if s.forwarding.subscribe_failed(pane_id, client, number)
                    && let Some(agent) = &mut s.agent
                {
                    agent.unsubscribed(pane_id, client);
                }
            }))));
    }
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

/// For `/metrics` (D8): the holder's pane processes
/// (from `pane.list`, without counters) and the `metrics.text` of every instance
/// that provides it, asked all at once. What does not answer within
/// [`METRICS_ASK`] (or fails) is left out, alone; nothing waits for a provider.
pub(crate) async fn metrics_of_instances(
    broker: &BrokerHandle,
) -> (Vec<crate::metrics::PaneSnapshot>, Vec<String>) {
    let Ok((bus, _)) = connect(broker, "", "tilrd metrics", "").await else {
        return (Vec::new(), Vec::new());
    };
    let panes = async {
        let listed = tokio::time::timeout(
            METRICS_ASK,
            bus.call_typed::<_, pane::ListReply>(
                methods::PANE_LIST.name,
                &pane::ListRequest {},
                CallOptions::default(),
            ),
        )
        .await;
        match listed {
            Ok(Ok(reply)) => {
                let mut panes = reply.panes;
                panes.sort_by_key(|info| info.created_at_ms);
                panes
                    .into_iter()
                    .map(|info| crate::metrics::PaneSnapshot {
                        id: info.pane_id,
                        pid: info.pid,
                    })
                    .collect()
            }
            Ok(Err(err)) => {
                tracing::debug!("/metrics: pane.list: {err}");
                Vec::new()
            }
            Err(_) => {
                tracing::debug!("/metrics: pane.list did not answer in time");
                Vec::new()
            }
        }
    };
    let texts = futures_util::future::join_all(broker.providers(METRICS_TEXT).into_iter().map(
        |provider| {
            let bus = &bus;
            async move {
                let asked = bus.call(
                    METRICS_TEXT,
                    Vec::new(),
                    CallOptions::default().target(provider.identity.clone()),
                );
                match tokio::time::timeout(METRICS_ASK, asked).await {
                    Ok(Ok(reply)) => String::from_utf8(reply.payload.to_vec()).ok(),
                    Ok(Err(err)) => {
                        tracing::debug!(instance = %provider.identity, "/metrics: metrics.text: {err}");
                        None
                    }
                    Err(_) => {
                        tracing::debug!(instance = %provider.identity, "/metrics: metrics.text did not answer in time");
                        None
                    }
                }
            }
        },
    ));
    let (panes, texts) = tokio::join!(panes, texts);
    (panes, texts.into_iter().flatten().collect())
}

/// How long `/metrics` waits for each answer of an instance, below the
/// scrape's own limit.
const METRICS_ASK: Duration = Duration::from_secs(2);

/// The creator of the holder's pane `pane_id`, which the core has not heard of
/// yet (a copy of the clipboard shims made right after the pane started): asked
/// with `pane.list` ([`Creators`]), within [`CREATOR_ASK`]; `None` if the holder
/// does not list it. `None` here: nobody to ask.
pub(crate) fn ask_creator(
    s: &mut Supervisor,
    pane_id: PaneId,
) -> Option<impl Future<Output = Option<String>> + Send + 'static> {
    if !on(s) {
        return None;
    }
    let broker = s.bus.broker().cloned()?;
    let creators = s
        .forwarding
        .creators
        .get_or_insert_with(|| Creators::start(list_creators(broker)))
        .clone();
    let named = pane_id.to_string();
    Some(async move {
        tokio::time::timeout(CREATOR_ASK, creators.ask(&named))
            .await
            .ok()
            .flatten()
    })
}

/// A `pane.list` of the holder as the creators of its panes, by pane id.
type Listing = Pin<Box<dyn Future<Output = Option<HashMap<String, String>>> + Send>>;

/// `pane.list` of the holder as the creators of its panes, on one connection of
/// the core's made at the first ask and again after a failed one.
fn list_creators(broker: BrokerHandle) -> impl FnMut() -> Listing + Send + 'static {
    let bus: std::sync::Arc<tokio::sync::Mutex<Option<Bus>>> = Default::default();
    move || {
        let (broker, bus) = (broker.clone(), std::sync::Arc::clone(&bus));
        Box::pin(async move {
            let mut bus = bus.lock().await;
            if bus.is_none() {
                *bus = Some(connect(&broker, "", "tilrd", "").await.ok()?.0);
            }
            let listed = list_reply(bus.as_ref()?, None).await;
            let Ok(reply) = listed else {
                *bus = None;
                return None;
            };
            Some(
                reply
                    .panes
                    .into_iter()
                    .map(|info| (info.pane_id, info.created_by))
                    .collect(),
            )
        })
    }
}

/// The creators of the holder's panes by `pane.list`, asked for the copies of
/// panes the core has not heard of yet: one call at a time, and the asks made
/// while one runs share the next one (a pane listed by a call that started
/// before it was asked about may be missing from it).
#[derive(Clone)]
pub(crate) struct Creators(std::sync::Arc<CreatorsShared>);

struct CreatorsShared {
    /// Calls started.
    started: std::sync::atomic::AtomicU64,
    /// An ask is waiting for a call.
    wanted: tokio::sync::Notify,
    /// The last answer: the number of its call and the creators by pane id
    /// (empty if the call failed).
    answer: tokio::sync::watch::Sender<(u64, std::sync::Arc<HashMap<String, String>>)>,
}

impl Creators {
    /// Ask with `list`, one call at a time.
    fn start<F, Fut>(mut list: F) -> Self
    where
        F: FnMut() -> Fut + Send + 'static,
        Fut: Future<Output = Option<HashMap<String, String>>> + Send,
    {
        let shared = std::sync::Arc::new(CreatorsShared {
            started: Default::default(),
            wanted: Default::default(),
            answer: tokio::sync::watch::Sender::new((0, Default::default())),
        });
        let asked = std::sync::Arc::clone(&shared);
        // As long as the server: the forwarding keeps its `Creators`.
        tokio::spawn(async move {
            loop {
                asked.wanted.notified().await;
                let number = asked
                    .started
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                    + 1;
                let creators = list().await.unwrap_or_default();
                asked
                    .answer
                    .send_replace((number, std::sync::Arc::new(creators)));
            }
        });
        Self(shared)
    }

    /// The creator of pane `named` by a call started after this ask.
    async fn ask(&self, named: &str) -> Option<String> {
        let mut answers = self.0.answer.subscribe();
        let after = self.0.started.load(std::sync::atomic::Ordering::SeqCst);
        self.0.wanted.notify_one();
        let answer = answers.wait_for(|(number, _)| *number > after).await.ok()?;
        answer.1.get(named).cloned()
    }
}

/// How long a copy waits for the holder to say who created its pane.
const CREATOR_ASK: Duration = Duration::from_secs(2);

/// The method whose text `/metrics` appends (D8).
const METRICS_TEXT: &str = "metrics.text";

/// A connection of the core's, for the `tilr.v1` client at `address` (empty: for
/// the core itself).
async fn connect(
    broker: &BrokerHandle,
    client_id: &str,
    name: &str,
    address: &str,
) -> Result<(Bus, super::broker::ConnId), BusError> {
    let (ours, theirs) = std::os::unix::net::UnixStream::pair()
        .map_err(|err| BusError::unavailable(format!("socket pair: {err}")))?;
    let attached = broker.attach_in_process(OwnedFd::from(ours), address.to_owned());
    let mut options = ConnectOptions::new(if name.is_empty() { "tilr.v1" } else { name });
    if !client_id.is_empty() {
        options = options.client_id(client_id);
    }
    let bus = Bus::connect(tilr_bus::Transport::Fd(OwnedFd::from(theirs)), options).await?;
    Ok((bus, attached.connection_id))
}

/// Without a holder up: the pane messages are answered with the refusal until a
/// participant provides `pane.create` (true) or the client is gone (false).
async fn refuse_until_up(
    rx: &mut mpsc::UnboundedReceiver<ClientMessage>,
    to_client: &ToClient,
    broker: &BrokerHandle,
    err: &BusError,
    subscribes: &mut Subscribes,
) -> bool {
    let forever = tokio::time::Instant::now() + Duration::from_secs(365 * 24 * 3600);
    let up = broker.wait_for_provider(methods::PANE_CREATE.name, forever);
    tokio::pin!(up);
    loop {
        tokio::select! {
            // First: a message that comes once the holder is up goes to it.
            biased;
            up = &mut up => return up,
            message = rx.recv() => {
                let Some(message) = message else { return false };
                if let Some(reply) = refusal(message, err, subscribes)
                    && send(to_client, reply).await.is_err()
                {
                    return false;
                }
            }
        }
    }
}

/// The answer to a pane message without a holder: `None` for `Unsubscribe`.
fn refusal(
    message: ClientMessage,
    err: &BusError,
    subscribes: &mut Subscribes,
) -> Option<server_message::Msg> {
    let msg = message.msg?;
    if let Some(subscribe) = subscribes.sent(&msg) {
        subscribes.failed(subscribe);
    }
    Some(match msg {
        Msg::Unsubscribe(_) => return None,
        Msg::Ping(ping) => pong(ping.nonce),
        _ => error(format!("{}: {}", err.code, err.message)),
    })
}

/// Without a holder up: every pane message is answered with the refusal.
async fn refuse_all(
    mut rx: mpsc::UnboundedReceiver<ClientMessage>,
    to_client: ToClient,
    err: BusError,
    mut subscribes: Subscribes,
) {
    while let Some(message) = rx.recv().await {
        let Some(reply) = refusal(message, &err, &mut subscribes) else {
            continue;
        };
        if send(&to_client, reply).await.is_err() {
            return;
        }
    }
}

/// `Pong` for `Ping` number `nonce`.
fn pong(nonce: u64) -> server_message::Msg {
    server_message::Msg::Pong(tilr_proto::Pong { nonce })
}

/// `Ping`: the panes of the holder once it has taken the messages sent before
/// it ([`Answers::listed`]); `None` if it did not say.
async fn barrier(bus: Bus, holder: Holder) -> Done {
    let panes = holder
        .typed::<_, pane::ListReply>(&bus, methods::PANE_LIST.name, &pane::ListRequest {})
        .await
        .ok()
        .map(|list| list.panes.into_iter().map(|info| info.pane_id).collect());
    Done::Listed(panes)
}

type Pending = Pin<Box<dyn Future<Output = (u64, Done)> + Send>>;

/// The forwarded message number `number` as it comes to `done`.
fn numbered(number: u64, done: impl Future<Output = Done> + Send + 'static) -> Pending {
    Box::pin(async move { (number, done.await) })
}

/// What a forwarded message came to.
enum Done {
    Send(Vec<server_message::Msg>),
    /// A `pane.output` stream runs for `Subscribe` number `generation` of the pane.
    Watching(String, u64, Stop),
    /// `Ping`: the holder's panes after the messages before it.
    Listed(Option<HashSet<String>>),
}

/// What the answer of a forwarded message waits for.
#[derive(Clone, Debug, PartialEq)]
enum Waits {
    /// Nothing: the holder answers at once (`ListPanes`, `FinalizeInput`).
    No,
    /// The pane's process: input, resizes and `Subscribe` (its acknowledgement,
    /// its first frame come once the pane took it), at once if the pane is not
    /// there.
    Pane(String),
    /// A pane's start or end (`CreatePane`, `ClosePane`): the core answered the
    /// messages after it meanwhile.
    Long,
}

fn waits(msg: &Msg) -> Waits {
    let named: &str = match msg {
        Msg::CreatePane(_) | Msg::ClosePane(_) => return Waits::Long,
        Msg::Subscribe(subscribe) => &subscribe.pane_id,
        msg => match tilr_proto::input::pane(msg) {
            Some(named) => named,
            None => return Waits::No,
        },
    };
    Waits::Pane(as_listed(named))
}

/// A pane's name as the holder lists it.
fn as_listed(named: &str) -> String {
    named
        .parse::<PaneId>()
        .map_or_else(|_| named.to_owned(), |id| id.to_string())
}

/// The answers of a client's forwarded messages, in the order `tilr.v1` gave
/// them: the holder answers its calls each in a task of its own, so their
/// replies may come in another order than the calls went.
///
/// An answer goes once every message before it is answered, but for the
/// messages that wait for a running pane (input, resizes and `Subscribe` of a
/// pane the holder has) or a pane's start or end ([`Waits`]): the core did not
/// hold the others' answers for them either. The answers about one pane go in the order of its
/// messages, as the core acknowledged its input. A `Pong` goes so as well, the
/// panes the holder has taken from `pane.list` after the messages before it, and
/// a `Pong`, a client's sign of life, never waits for a pane.
#[derive(Default)]
struct Answers {
    /// The messages whose answer did not go yet, by number, with what they wait
    /// for.
    open: BTreeMap<u64, Waits>,
    /// Answers that came before one that goes first.
    held: BTreeMap<u64, Vec<server_message::Msg>>,
    /// `Ping`s by number: the nonce and, once `pane.list` came back, whether it
    /// did (the panes are taken into `running`).
    pongs: BTreeMap<u64, (u64, bool)>,
    /// The panes the holder has, as far as the answers said.
    running: HashSet<String>,
}

impl Answers {
    fn open(&mut self, number: u64, pane: Waits) {
        self.open.insert(number, pane);
    }

    /// `Ping` number `number`: its `Pong` goes after those before it.
    fn ping(&mut self, number: u64, nonce: u64) {
        self.pongs.insert(number, (nonce, false));
    }

    /// The holder's panes now.
    fn running(&mut self, panes: impl IntoIterator<Item = String>) {
        self.running = panes.into_iter().collect();
    }

    /// The answer of message `number` came: what goes now, in order.
    fn answered(
        &mut self,
        number: u64,
        msgs: Vec<server_message::Msg>,
    ) -> Vec<server_message::Msg> {
        for msg in &msgs {
            match msg {
                server_message::Msg::PaneCreated(created) => {
                    if let Some(pane) = &created.pane {
                        self.running.insert(pane.pane_id.clone());
                    }
                }
                server_message::Msg::PaneList(list) => {
                    self.running(list.panes.iter().map(|pane| pane.pane_id.clone()));
                }
                _ => {}
            }
        }
        self.held.insert(number, msgs);
        self.release()
    }

    /// `Ping` number `number` got the holder's panes (`None`: it did not say).
    fn listed(&mut self, number: u64, panes: Option<HashSet<String>>) -> Vec<server_message::Msg> {
        if let Some(panes) = panes {
            self.running = panes;
        }
        if let Some((_, listed)) = self.pongs.get_mut(&number) {
            *listed = true;
        }
        self.release()
    }

    /// Whether an earlier message waiting for `earlier` holds back the answer of
    /// one waiting for `later`.
    fn holds(&self, earlier: &Waits, later: &Waits) -> bool {
        match earlier {
            Waits::No => true,
            Waits::Long => false,
            Waits::Pane(pane) => later == earlier || !self.running.contains(pane),
        }
    }

    fn release(&mut self) -> Vec<server_message::Msg> {
        let mut out = Vec::new();
        loop {
            let mut moved = false;
            let numbers: Vec<u64> = self.held.keys().copied().collect();
            for number in numbers {
                let about = self.open.get(&number).cloned().unwrap_or(Waits::No);
                let behind = self.pongs.range(..number).next().is_some()
                    || self
                        .open
                        .range(..number)
                        .any(|(_, pane)| self.holds(pane, &about));
                if !behind {
                    out.extend(self.held.remove(&number).unwrap_or_default());
                    self.open.remove(&number);
                    moved = true;
                }
            }
            while let Some((&number, &(nonce, true))) = self.pongs.first_key_value() {
                if self
                    .open
                    .range(..number)
                    .any(|(_, pane)| self.holds(pane, &Waits::No))
                {
                    break;
                }
                out.push(pong(nonce));
                self.pongs.pop_first();
                moved = true;
            }
            if !moved {
                return out;
            }
        }
    }
}

/// The client's pane messages, in the order sent: each call is queued on the
/// connection before the next message is looked at (the futures are polled
/// first in the order pushed, the connection's slots and send budget are
/// fair), while their answers come back as they come.
async fn serve(
    bus: Bus,
    holder: Holder,
    mut rx: mpsc::UnboundedReceiver<ClientMessage>,
    to_client: ToClient,
    mut subscribes: Subscribes,
    running: Vec<String>,
    listed: Listed,
) {
    let (events, client) = (subscribes.events.clone(), subscribes.client);
    let mut pending: FuturesUnordered<Pending> = FuturesUnordered::new();
    let mut answers = Answers::default();
    answers.running(running);
    let mut number = 0;
    let mut watches: HashMap<String, (u64, Option<Stop>)> = HashMap::new();
    let mut generation = 0;
    let closed = bus.closed();
    tokio::pin!(closed);
    loop {
        tokio::select! {
            biased;
            Some((number, done)) = pending.next(), if !pending.is_empty() => {
                let release = match done {
                    Done::Send(msgs) => answers.answered(number, msgs),
                    Done::Watching(named, generation, stop) => {
                        match watches.get_mut(&named) {
                            Some((current, slot)) if *current == generation => *slot = Some(stop),
                            _ => stop.now().await,
                        }
                        answers.answered(number, Vec::new())
                    }
                    Done::Listed(panes) => answers.listed(number, panes),
                };
                for msg in release {
                    if send(&to_client, msg).await.is_err() {
                        return;
                    }
                }
            },
            message = rx.recv() => {
                let Some(ClientMessage { msg: Some(msg), seq, input_seq, .. }) = message else {
                    if message.is_none() {
                        return;
                    }
                    continue;
                };
                number += 1;
                let number = number;
                if !matches!(msg, Msg::Unsubscribe(_) | Msg::Ping(_)) {
                    answers.open(number, waits(&msg));
                }
                let counted = subscribes.sent(&msg);
                match msg {
                    Msg::Subscribe(subscribe) => {
                        generation += 1;
                        if let Some((_, Some(old))) =
                            watches.insert(subscribe.pane_id.clone(), (generation, None))
                        {
                            old.now().await;
                        }
                        let watched = watch(
                            bus.clone(),
                            holder.clone(),
                            subscribe.pane_id,
                            generation,
                            to_client.clone(),
                            listed.clone(),
                        );
                        let told = subscribes.clone();
                        pending.push(numbered(number, async move {
                            let done = watched.await;
                            // Refused (no such pane): the client watches nothing.
                            if let (Done::Send(_), Some(counted)) = (&done, counted) {
                                told.failed(counted);
                            }
                            done
                        }));
                    }
                    Msg::Unsubscribe(unsubscribe) => {
                        // Its stream is cancelled before the next message's call
                        // goes: a `ListPanes` after it no longer counts the viewer.
                        if let Some((_, Some(stop))) = watches.remove(&unsubscribe.pane_id) {
                            stop.now().await;
                        }
                    }
                    Msg::Ping(ping) => {
                        answers.ping(number, ping.nonce);
                        pending.push(numbered(number, barrier(bus.clone(), holder.clone())));
                    }
                    msg => pending.push(numbered(number, call(
                        bus.clone(),
                        holder.clone(),
                        msg,
                        seq,
                        input_seq,
                    ))),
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
async fn call(bus: Bus, holder: Holder, msg: Msg, seq: u64, input_seq: u64) -> Done {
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
            let answer = holder
                .typed::<_, pane::PaneInfo>(&bus, methods::PANE_CREATE.name, &request)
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
            return Done::Send(vec![
                match pane_list(&bus, Some(&holder), list.request_id).await {
                    Ok(list) => server_message::Msg::PaneList(list),
                    Err(err) => error(err.message),
                },
            ]);
        }
        Msg::ClosePane(close) => {
            let request = pane::CloseRequest {
                pane_id: close.pane_id,
            };
            let answer = holder
                .typed::<_, pane::CloseReply>(&bus, methods::PANE_CLOSE.name, &request)
                .await;
            return Done::Send(match answer {
                Ok(_) => Vec::new(),
                Err(err) => vec![error(err.message)],
            });
        }
        Msg::FinalizeInput(_) => {
            let _ = holder
                .typed::<_, pane::InputFinalizeReply>(
                    &bus,
                    methods::PANE_INPUT_FINALIZE.name,
                    &pane::InputFinalizeRequest {},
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
    let answer = holder.call(&bus, method, payload.into()).await;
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
async fn pane_list(
    bus: &Bus,
    holder: Option<&Holder>,
    request_id: u64,
) -> Result<tilr_proto::PaneList, BusError> {
    v1_pane_list(&list_reply(bus, holder).await?, request_id)
}

/// `pane.list` of the holder (through `holder` when given).
async fn list_reply(bus: &Bus, holder: Option<&Holder>) -> Result<pane::ListReply, BusError> {
    match holder {
        Some(holder) => {
            holder
                .typed::<_, pane::ListReply>(bus, methods::PANE_LIST.name, &pane::ListRequest {})
                .await
        }
        None => {
            bus.call_typed::<_, pane::ListReply>(
                methods::PANE_LIST.name,
                &pane::ListRequest {},
                CallOptions::default(),
            )
            .await
        }
    }
}

/// A reply of `pane.list` as `tilr.v1`'s `PaneList`.
fn v1_pane_list(
    reply: &pane::ListReply,
    request_id: u64,
) -> Result<tilr_proto::PaneList, BusError> {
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

/// How many times in a row the forwarding opens `pane.output` again for a
/// client after the holder of `pane` went away, without a chunk in between.
const REOPENS: u32 = 3;

/// The holder of `pane` as the forwarding calls it: a call it does not take
/// because it is away (a reload or a restart of the pane provider) waits for it
/// to be back and goes again, as the core took a `tilr.v1` client's messages
/// at any time. Calls go again one at a time, in the order they were refused,
/// and the calls made meanwhile wait behind them.
#[derive(Clone)]
struct Holder {
    broker: BrokerHandle,
    /// Who knows whether the holder, an instance, is on its way.
    runner: Option<super::runner::Runner>,
    turn: std::sync::Arc<tokio::sync::Mutex<()>>,
}

impl Holder {
    fn new(broker: BrokerHandle, runner: Option<super::runner::Runner>) -> Self {
        Self {
            broker,
            runner,
            turn: Default::default(),
        }
    }

    /// Whether the holder of `pane` is an instance on its way: starting,
    /// restarting, reloading or held across a reload of the server.
    fn on_its_way(&self) -> bool {
        let NamespaceRule::Held(holder) = self.broker.namespace_rule(methods::PANE_CREATE.name)
        else {
            return false;
        };
        self.runner
            .as_ref()
            .is_some_and(|runner| runner.expects(&holder))
    }

    /// Whether a participant provides `method`, waiting for it (at most
    /// [`PROVIDER_WAIT`]) only while the holder is on its way.
    async fn up(&self, method: &str) -> bool {
        let deadline = tokio::time::Instant::now() + PROVIDER_WAIT;
        let mut said = false;
        loop {
            // Before looking: a change after the look wakes the wait below.
            let changes = self.runner.as_ref().map(super::runner::Runner::changes);
            let now = tokio::time::Instant::now();
            if self.broker.wait_for_provider(method, now).await {
                return true;
            }
            let Some(mut changes) = changes.filter(|_| self.on_its_way()) else {
                tracing::info!(
                    "tilr.v1 forwarding: the holder of pane is not up nor on its way: going without it"
                );
                return false;
            };
            if !said {
                tracing::info!("tilr.v1 forwarding: waiting for the holder of pane, on its way");
                said = true;
            }
            tokio::select! {
                up = self.broker.wait_for_provider(method, deadline) => return up,
                changed = changes.changed() => {
                    if changed.is_err() || tokio::time::Instant::now() >= deadline {
                        return self.broker.wait_for_provider(method, deadline).await;
                    }
                }
            }
        }
    }

    /// Wait until no call that the holder refused is going again.
    async fn behind_retries(&self) {
        if self.turn.try_lock().is_err() {
            drop(self.turn.lock().await);
        }
    }

    /// Whether `err` says that no provider took the call: nobody saw it.
    fn away(err: &BusError) -> bool {
        err.code == codes::UNAVAILABLE && super::broker::is_no_provider(&err.message)
    }

    /// `ask` of `method`, again while the holder is away and comes back.
    async fn again<T, F, Fut>(&self, method: &str, ask: F) -> Result<T, BusError>
    where
        F: Fn() -> Fut,
        Fut: Future<Output = Result<T, BusError>>,
    {
        self.behind_retries().await;
        let mut err = match ask().await {
            Err(err) if Self::away(&err) => err,
            answer => return answer,
        };
        let _turn = self.turn.lock().await;
        for _ in 0..REOPENS {
            if !self.up(method).await {
                break;
            }
            match ask().await {
                Err(again) if Self::away(&again) => err = again,
                answer => return answer,
            }
        }
        Err(err)
    }

    async fn call(&self, bus: &Bus, method: &str, payload: Bytes) -> Result<Reply, BusError> {
        self.again(method, || {
            bus.call(method, payload.clone(), CallOptions::default())
        })
        .await
    }

    async fn typed<Req: Message, Resp: Message + Default>(
        &self,
        bus: &Bus,
        method: &str,
        request: &Req,
    ) -> Result<Resp, BusError> {
        self.call(bus, method, request.encode_to_vec().into())
            .await?
            .decode()
    }

    /// `pane.output` of `named`.
    async fn output(&self, bus: &Bus, named: &str) -> Result<ChunkStream, BusError> {
        let request = pane::OutputRequest {
            pane_id: named.to_owned(),
            ..Default::default()
        };
        let payload = Bytes::from(request.encode_to_vec());
        self.again(methods::PANE_OUTPUT.name, || {
            bus.stream(
                methods::PANE_OUTPUT.name,
                payload.clone(),
                StreamOptions::default(),
            )
        })
        .await
    }
}

/// `Subscribe`: open `pane.output` and run its stream to the client. When the
/// holder of `pane` goes away (its reload or restart ends its streams), the
/// stream is opened again once it is back: its first frame is a full one, so
/// the client's screen is right again, as a client of the core never noticed.
///
/// A frame of a new size goes after the `PaneList` with that size ([`Listed`]),
/// as the core sent them: the pane told its size before its frames.
async fn watch(
    bus: Bus,
    holder: Holder,
    named: String,
    number: u64,
    to_client: ToClient,
    mut listed: Listed,
) -> Done {
    let mut stream = match holder.output(&bus, &named).await {
        Ok(stream) => stream,
        Err(err) => return Done::Send(vec![error(err.message)]),
    };
    // Its first item, the full frame or the refusal (no such pane), answers the
    // `Subscribe`, as the core answered it at once.
    let mut first = match stream.next().await {
        Some(Err(err)) if err.code != codes::UNAVAILABLE => {
            return Done::Send(vec![error(err.message)]);
        }
        first => Some(first),
    };
    let pane_id = named.clone();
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
        let mut reopens = 0;
        let mut size = None;
        loop {
            let next = match first.take() {
                Some(item) => item,
                None => or_stop!(stream.next()),
            };
            let chunk = match next {
                Some(Ok(chunk)) => chunk,
                Some(Err(err)) if err.code == codes::UNAVAILABLE && reopens < REOPENS => {
                    reopens += 1;
                    let up = or_stop!(holder.up(methods::PANE_OUTPUT.name));
                    let reopened = match up {
                        true => or_stop!(holder.output(&bus, &pane_id)),
                        false => Err(err),
                    };
                    match reopened {
                        Ok(again) => {
                            tracing::info!(pane = %pane_id, "tilr.v1 forwarding: pane.output opened again");
                            stream = again;
                        }
                        Err(err) => {
                            let _ = send(&to_client, error(err.message)).await;
                            return;
                        }
                    }
                    continue;
                }
                Some(Err(err)) => {
                    let _ = send(&to_client, error(err.message)).await;
                    return;
                }
                None => break,
            };
            reopens = 0;
            let read_at = std::time::Instant::now();
            let Ok(bytes) = chunk.bytes() else { continue };
            let Some(packet) = frame_packet(&bytes, &mut images) else {
                continue;
            };
            if let Some(now) = frame_size(&bytes) {
                if let Some(before) = size.filter(|&before| before != now) {
                    // forward-frame-resized: a frame of a new size is late.
                    #[cfg(feature = "failpoints")]
                    crate::fail::point_async("forward-frame-resized".into()).await;
                    let named = as_listed(&pane_id);
                    or_stop!(listed.resized(&named, before));
                }
                size = Some(now);
            }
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

/// The core's listing of the panes, as a forwarded stream waits for it: a
/// frame of a pane's new size goes after the core's `PaneList` that lists the
/// pane at a size it took after the stream's previous frame, as the core sent
/// the list before the frames of a resized pane. The list comes by another way
/// (the watch of `pane.*` events, then `pane.list`) than the frames.
#[derive(Clone)]
pub(crate) struct Listed {
    listed: tokio::sync::watch::Receiver<ListedSizes>,
    fetches: std::sync::Arc<std::sync::atomic::AtomicU64>,
    refresh: std::sync::Arc<tokio::sync::Notify>,
}

impl Listed {
    fn new(lists: &Lists) -> Self {
        Self {
            listed: lists.listed.subscribe(),
            fetches: std::sync::Arc::clone(&lists.fetches),
            refresh: std::sync::Arc::clone(&lists.refresh),
        }
    }

    /// A frame of pane `named` came at another size than the stream's frame
    /// `before` it. It goes at once unless the core still lists the pane at
    /// `before`: then (the list behind it, or the pane back at `before` before
    /// the core listed it again) once the core lists it at another size or
    /// pushed a `pane.list` it called after the frame came, which it calls now;
    /// at most [`LISTED_WAIT`]. A list at the new size or at a third one has
    /// moved on: a stream's frames wait like this from its second frame on, so
    /// the list is not behind the previous frame's size.
    async fn resized(&mut self, named: &str, before: (u32, u32)) {
        if self.listed.borrow_and_update().sizes.get(named) != Some(&before) {
            return;
        }
        let after = self.fetches.load(std::sync::atomic::Ordering::SeqCst);
        self.refresh.notify_one();
        let caught_up = self
            .listed
            .wait_for(|listed| listed.fetch > after || listed.sizes.get(named) != Some(&before));
        if tokio::time::timeout(LISTED_WAIT, caught_up).await.is_err() {
            tracing::warn!(pane = %named, "tilr.v1 forwarding: no PaneList with the new size");
        }
    }
}

/// The size of the frame in a `pane.output` frame chunk (the other fields
/// skipped, not decoded).
fn frame_size(chunk: &Bytes) -> Option<(u32, u32)> {
    #[derive(Clone, PartialEq, prost::Message)]
    struct Size {
        #[prost(uint32, tag = "4")]
        cols: u32,
        #[prost(uint32, tag = "5")]
        rows: u32,
    }
    #[derive(Clone, PartialEq, prost::Message)]
    struct Output {
        #[prost(message, optional, tag = "1")]
        frame: Option<Size>,
    }
    if chunk.first() != Some(&PANE_OUTPUT_FRAME_TAG) {
        return None;
    }
    let frame = Output::decode(chunk.as_ref()).ok()?.frame?;
    Some((frame.cols, frame.rows))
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
    let lists = s.forwarding.lists.clone();
    tokio::spawn(async move {
        loop {
            let forever = tokio::time::Instant::now() + Duration::from_secs(365 * 24 * 3600);
            if !broker
                .wait_for_provider(methods::PANE_CREATE.name, forever)
                .await
            {
                continue;
            }
            match follow(&broker, &handle, &lists).await {
                Ok(()) => return,
                Err(err) => tracing::warn!("tilr.v1 forwarding: watching the panes: {err}"),
            }
        }
    });
}

async fn follow(
    broker: &BrokerHandle,
    supervisor: &super::SupervisorHandle,
    lists: &Lists,
) -> Result<(), BusError> {
    let (bus, _) = connect(broker, "", "tilrd", "").await?;
    let mut events = bus.subscribe("pane.*").await?;
    let fetch = lists.fetch();
    let list = list_reply(&bus, None).await?;
    let _ = supervisor.with(move |s| s.forwarded_panes(&list, None, Push::Never, fetch));
    loop {
        let event = tokio::select! {
            event = events.next() => match event {
                Some(event) => event,
                None => break,
            },
            // A frame waits for a list called after it came.
            () = lists.refresh.notified() => {
                let fetch = lists.fetch();
                let list = list_reply(&bus, None).await?;
                let _ = supervisor.with(move |s| s.forwarded_panes(&list, None, Push::IfChanged, fetch));
                continue;
            }
        };
        match event.subject.as_str() {
            methods::events::PANE_CREATED
            | methods::events::PANE_CHANGED
            | methods::events::PANE_EXITED => {
                // forward-pane-created: the core has not heard of a new pane yet
                // (no agent socket), whatever its clients do meanwhile.
                #[cfg(feature = "failpoints")]
                if event.subject == methods::events::PANE_CREATED {
                    crate::fail::point_async("forward-pane-created".into()).await;
                }
                // forward-pane-changed: the core's `PaneList` of a change is late.
                #[cfg(feature = "failpoints")]
                if event.subject == methods::events::PANE_CHANGED {
                    crate::fail::point_async("forward-pane-changed".into()).await;
                }
                let exited = (event.subject == methods::events::PANE_EXITED)
                    .then(|| pane::PaneExited::decode(event.payload.as_ref()).ok())
                    .flatten();
                let fetch = lists.fetch();
                let list = list_reply(&bus, None).await?;
                let _ =
                    supervisor.with(move |s| s.forwarded_panes(&list, exited, Push::Always, fetch));
            }
            methods::events::PANE_BELL | methods::events::PANE_COMMAND_FINISHED => {
                // forward-pane-activity: the core's `PaneActivity` is late. It
                // comes by this watch, the frames by each client's stream, and
                // the pane provider sends its events and its frames apart: no
                // order between them is kept (README "Pane activity").
                #[cfg(feature = "failpoints")]
                crate::fail::point_async("forward-pane-activity".into()).await;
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
    /// The holder's panes now (`pane.list` call number `fetch`), after `exited`
    /// if one did: agent sockets made and removed, `PaneExited` and, as `push`
    /// says, `PaneList` to the forwarded clients.
    pub(crate) fn forwarded_panes(
        &mut self,
        reply: &pane::ListReply,
        exited: Option<pane::PaneExited>,
        push: Push,
        fetch: u64,
    ) {
        let now: HashMap<PaneId, String> = reply
            .panes
            .iter()
            .filter_map(|info| Some((info.pane_id.parse().ok()?, info.created_by.clone())))
            .collect();
        let gone: Vec<PaneId> = self
            .forwarding
            .known
            .keys()
            .filter(|id| !now.contains_key(id))
            .copied()
            .collect();
        for pane_id in gone {
            self.forwarding.known.remove(&pane_id);
            if let Some(agent) = &mut self.agent {
                agent.close_pane(pane_id);
            }
        }
        for (pane_id, creator) in now {
            if self.forwarding.known.insert(pane_id, creator).is_some() {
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
        if push != Push::Never {
            match v1_pane_list(reply, 0) {
                Ok(list)
                    if push == Push::Always || self.forwarding.pushed.as_ref() != Some(&list) =>
                {
                    for client in forwarded {
                        self.send(client, server_message::Msg::PaneList(list.clone()));
                    }
                    self.forwarding.pushed = Some(list);
                }
                Ok(_) => {}
                Err(err) => tracing::warn!("tilr.v1 forwarding: {}", err.message),
            }
        }
        // After the `PaneList` is queued: the frames of a resized pane wait for it.
        self.forwarding.lists.listed.send_replace(ListedSizes {
            sizes: reply
                .panes
                .iter()
                .map(|info| (info.pane_id.clone(), (info.cols, info.rows)))
                .collect(),
            fetch,
        });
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

    /// Asks of the creators made while a `pane.list` runs share the next one;
    /// none is refused, and the one before them is answered by the first.
    #[tokio::test]
    async fn asks_of_creators_while_a_pane_list_runs_share_the_next_one() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = std::sync::Arc::new(AtomicUsize::new(0));
        let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
        let creators = {
            let (calls, gate) = (calls.clone(), gate.clone());
            Creators::start(move || {
                let number = calls.fetch_add(1, Ordering::SeqCst) + 1;
                let gate = gate.clone();
                async move {
                    gate.acquire().await.unwrap().forget();
                    Some(HashMap::from([("7".to_owned(), format!("call {number}"))]))
                }
            })
        };
        let first = tokio::spawn({
            let creators = creators.clone();
            async move { creators.ask("7").await }
        });
        while calls.load(Ordering::SeqCst) < 1 {
            tokio::task::yield_now().await;
        }
        let later: Vec<_> = (0..100)
            .map(|_| {
                let creators = creators.clone();
                tokio::spawn(async move { creators.ask("7").await })
            })
            .collect();
        // The test runs on one thread: the asks above ran up to their wait.
        tokio::task::yield_now().await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        gate.add_permits(1);
        assert_eq!(first.await.unwrap().as_deref(), Some("call 1"));
        while calls.load(Ordering::SeqCst) < 2 {
            tokio::task::yield_now().await;
        }
        gate.add_permits(1);
        for ask in later {
            assert_eq!(ask.await.unwrap().as_deref(), Some("call 2"));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    fn said(msgs: &[server_message::Msg]) -> Vec<String> {
        msgs.iter()
            .map(|msg| match msg {
                server_message::Msg::Error(error) => error.message.clone(),
                server_message::Msg::Pong(pong) => format!("pong {}", pong.nonce),
                other => format!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn answers_about_one_pane_go_in_order_and_do_not_wait_for_another_running_pane() {
        let mut answers = Answers::default();
        answers.running(["a".to_owned(), "b".to_owned()]);
        answers.open(1, Waits::Pane("a".into()));
        answers.open(2, Waits::Pane("b".into()));
        answers.open(3, Waits::Pane("b".into()));
        // b's second answer waits for its first, not for a's.
        assert!(answers.answered(3, vec![error("b2")]).is_empty());
        assert_eq!(said(&answers.answered(2, vec![error("b1")])), ["b1", "b2"]);
        assert_eq!(said(&answers.answered(1, vec![error("a1")])), ["a1"]);
    }

    #[test]
    fn a_pane_the_holder_does_not_have_holds_back_what_comes_after_it() {
        let mut answers = Answers::default();
        answers.open(1, Waits::Pane("gone".into()));
        answers.open(2, Waits::No);
        assert!(answers.answered(2, vec![error("list")]).is_empty());
        assert_eq!(
            said(&answers.answered(1, vec![error("no such pane")])),
            ["no such pane", "list"]
        );
    }

    #[test]
    fn a_pong_goes_in_order_once_the_messages_before_it_are_taken_in() {
        let mut answers = Answers::default();
        answers.open(1, Waits::No);
        answers.ping(2, 42);
        answers.ping(3, 43);
        answers.open(4, Waits::Long);
        assert!(answers.listed(3, None).is_empty());
        assert!(answers.listed(2, None).is_empty());
        // Message 4 (a pane's start) does not hold back the pongs before it.
        assert_eq!(
            said(&answers.answered(1, vec![error("first")])),
            ["first", "pong 42", "pong 43"]
        );
        // A running pane's input does not hold back a later pong.
        let mut answers = Answers::default();
        answers.running(["a".to_owned()]);
        answers.open(1, Waits::Pane("a".into()));
        answers.ping(2, 7);
        assert_eq!(
            said(&answers.listed(2, Some(HashSet::from(["a".to_owned()])))),
            ["pong 7"]
        );
    }

    /// A `Subscribe` that failed (no such pane) leaves no intent behind: a pane
    /// made later with that id does not count the client as its watcher. One
    /// that failed after the client subscribed again keeps the later one.
    #[test]
    fn a_failed_subscribe_leaves_no_watcher_behind() {
        let mut table = Table::default();
        let (pane, other) = (PaneId::new_v4(), PaneId::new_v4());
        table.subscribe(pane, 7);
        table.subscribe(other, 7);
        assert!(table.subscribe_failed(pane, 7, 1));
        assert!(table.watchers(pane).is_empty());
        assert_eq!(table.watchers(other), [7]);
        // Subscribed again before the first one's failure came: kept.
        table.subscribe(pane, 7);
        table.subscribe(pane, 7);
        assert!(!table.subscribe_failed(pane, 7, 2));
        assert_eq!(table.watchers(pane), [7]);
        assert!(table.subscribe_failed(pane, 7, 3));
        assert!(table.watchers(pane).is_empty());
    }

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
