//! `pane.*` on the bus, served by the pane provider (T2, T4, T5, T9; taken from
//! the core's `bus/core/panes.rs` and `profiles.rs`): create, list, close, resize,
//! input, applied, input_finalize, output, read, profiles, with
//! `PaneInfo.created_by` stamped; the pane events `pane.created`, `pane.changed`,
//! `pane.title`, `pane.bell`, `pane.command_finished`, `pane.exited`, each scoped
//! to `pane:<id>` and owned by the pane's creator; `metrics.text`.
//!
//! Every method's work runs on the host's actor ([`Host`]), queued in the
//! synchronous part of its handler, which the client runs in the order the calls
//! arrive: calls of one connection run in the order sent (B5).
//!
//! **Rights** (D5). The provider cannot see the caller's token: it asks the broker
//! with `bus.authorize {call_id, request}` whether the caller of the call may
//! create the pane or access the pane, which decides with the core's pane rights
//! as before. Calls of the owner and of `tilrd` without a per-call credential are
//! not asked about (they may do anything with panes). A call that needs an answer
//! of the broker waits for it before its work is queued; the calls its connection
//! sent after it wait for it too ([`Order`]), so the order holds.
//!
//! **Input.** Every `pane.input` and `pane.resize` is sent to the pane process as
//! delivery input, so the pane process says when it was applied: numbered input
//! (`input_seq` > 0) under the identity of the caller's `client_id`, applied at
//! most once across reconnects; other input under an identity of its connection
//! (`bus:<connection id>`) numbered here, forgotten when the connection ends
//! (`bus.connection_ended`). The reply is that acknowledgement.
//!
//! **Output** (T4). Each `pane.output` stream has a task that owns its writer; the
//! host hands it each frame of the pane (a clone of the pane process's packet)
//! through a short queue, without waiting. The task skips frames while the
//! consumer lags (its stream credit is spent, or its queue here was full), asks
//! the pane for a full frame once it caught up and sends that one with the
//! consumer's latest echoed seq. A frame goes out as `PaneOutput{frame}`: the pane
//! process's encoding of the `Frame` with only the tag of the wrapping message
//! changed. A pane's last frame is full: a consumer still behind when the program
//! ended gets it before `End`.
//!
//! **Cleanup.** The client stops a handler when its caller cancels: what a handler
//! leaves on the host (a watcher, a text request, a wait) is dropped by a guard
//! made before the host's part runs.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use prost::Message;
use tilr_bus::bus::{
    AuthorizeReply, AuthorizeRequest, Lane, MethodSpec, PaneAccessCheck, PaneCreateCheck,
    authorize_request,
};
use tilr_bus::pane::{self, CreateRequest, ProfileInfo, ProfilesReply, ProfilesRequest};
use tilr_bus::{Bus, BusError, CONTENT_TYPE_JSON, CallOptions, Reply, codes, methods};
use tilr_bus::{ConnectOptions, Handler, Request, StreamWriter};
use tilr_proto::{ClientMessage, ServerMessage, client_message::Msg, server_message};
use tilrd_common::json::{self, Json};
use tilrd_common::time::now_ms;
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::time::Instant;

use super::host::{Host, HostHandle, PaneId, ask_full_frame, gone};
use crate::link::{self, FrameHead};
use crate::profile::{self, Error, Snapshot};

/// `pane.title {pane_id, title}`; the payload is the pane's `PaneInfo`.
pub const PANE_TITLE: &str = "pane.title";
/// The method that gives the pane families of `/metrics` (D8).
pub const METRICS_TEXT: &str = "metrics.text";

/// Frames queued for one `pane.output` task; a full queue counts as lag.
const FEED: usize = 16;
/// `pane.read`: rows of history at most, and the longest wait (T9).
const MAX_HISTORY: u32 = 10_000;
const MAX_WAIT: Duration = Duration::from_secs(25);
/// `pane.read` answers this long before the call's deadline.
const DEADLINE_MARGIN: Duration = Duration::from_millis(100);
/// How long a pane process may take to answer a text request of a call without a
/// deadline.
const TEXT_WAIT: Duration = Duration::from_secs(5);
/// How long a pane process may take to report its input counters (`pane.applied`).
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// `pane.applied` probes count from here, above every `tilr.v1` client id.
const PROBE_BASE: u64 = 1 << 63;
/// A chunk's payload at most: `max_frame` less room for the envelope.
const MAX_CHUNK: usize = tilr_bus::codec::MAX_FRAME - 1024;
/// The tag of field 5 (`frame`) of `tilr.v1`'s `ServerMessage`, and of field 1
/// (`frame`) of `PaneOutput`, both length-delimited.
const SERVER_MESSAGE_FRAME_TAG: u8 = 5 << 3 | 2;
const PANE_OUTPUT_FRAME_TAG: u8 = 1 << 3 | 2;

/// What `pane.*` keeps on the host.
#[derive(Default)]
pub struct PanesState {
    /// `pane.create` calls waiting for their pane's program to run.
    creating: HashMap<PaneId, oneshot::Sender<Result<pane::PaneInfo, BusError>>>,
    /// The open `pane.output` streams, by pane.
    watchers: HashMap<PaneId, Vec<Watcher>>,
    /// The `PaneInfo` last told, `used_at_ms` left out: what `pane.changed` compares.
    listed: HashMap<PaneId, pane::PaneInfo>,
    /// Input waiting for its acknowledgement, by delivery identity and pane.
    acks: HashMap<(String, PaneId), Vec<AckWait>>,
    /// The panes each numbered identity sent input to: what `pane.applied` probes.
    /// Carried across a reload of the provider.
    pub delivered: HashMap<String, HashSet<PaneId>>,
    /// The connections that sent input or asked for their counters.
    sessions: HashMap<u64, Session>,
    probes: HashMap<u64, Probe>,
    next_probe: u64,
    closing: HashMap<PaneId, Vec<oneshot::Sender<Result<pane::CloseReply, BusError>>>>,
    /// Text requests sent to pane processes, by request id.
    reads: HashMap<u64, ReadWait>,
    /// Panes `pane.read` waits on for a change, with the calls that wait.
    changes: HashMap<PaneId, (watch::Sender<Change>, HashSet<u64>)>,
}

struct ReadWait {
    pane: PaneId,
    call: u64,
    reply: oneshot::Sender<Result<pane::ReadReply, BusError>>,
}

fn next_token() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

struct Watcher {
    token: u64,
    viewer: pane::Viewer,
    feed: mpsc::Sender<FrameHeadPacket>,
    shared: Arc<WatchShared>,
    /// The consumer's connection: its seqs are `connection_id << 32` and up.
    conn: u64,
}

type FrameHeadPacket = (u64, FrameHead, Bytes);
type Unsent = (u64, FrameHead, Bytes);

#[derive(Default)]
struct WatchShared {
    offered: AtomicU64,
    missed: AtomicBool,
    missed_upto: AtomicU64,
    missed_seq: AtomicU64,
    missed_full: std::sync::Mutex<Option<Unsent>>,
    exit: OnceLock<i32>,
    wake: Notify,
    /// The pane's, once the stream watches it.
    tally: OnceLock<Arc<super::metrics::FrameTally>>,
    /// Whether the consumer cancelled the stream: its watcher goes before the next
    /// call of its connection is served ([`unwatch_cancelled`]).
    ended: OnceLock<tilr_bus::StreamEnded>,
}

impl WatchShared {
    fn tally(&self, count: impl Fn(&super::metrics::FrameTally)) {
        if let Some(tally) = self.tally.get() {
            count(tally);
        }
    }
}

impl Watcher {
    /// Hand a frame to the stream's task; never waits.
    fn offer(&self, head: FrameHead, packet: &Bytes) {
        let n = self.shared.offered.fetch_add(1, Ordering::Relaxed) + 1;
        match self.feed.try_send((n, head, packet.clone())) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => {
                if own_seq(head.last_input_seq, self.conn) != 0 {
                    self.shared
                        .missed_seq
                        .fetch_max(head.last_input_seq, Ordering::Relaxed);
                }
                if head.full
                    && let Ok(mut kept) = self.shared.missed_full.lock()
                {
                    *kept = Some((n, head, packet.clone()));
                }
                self.shared.tally(super::metrics::FrameTally::skipped);
                self.shared.missed_upto.fetch_max(n, Ordering::AcqRel);
                self.shared.missed.store(true, Ordering::Release);
                self.shared.wake.notify_one();
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {}
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Change {
    frames: u64,
    exit: Option<i32>,
}

struct AckWait {
    conn: u64,
    seq: u64,
    input_seq: u64,
    reply: oneshot::Sender<Result<pane::InputAck, BusError>>,
}

struct Session {
    numbered: String,
    plain: String,
    next_plain: u64,
}

struct Probe {
    identity: String,
    waiting: HashSet<PaneId>,
    applied: Vec<pane::InputAck>,
    reply: Option<oneshot::Sender<Result<pane::AppliedReply, BusError>>>,
}

// ---------------------------------------------------------------------------
// Callers and their rights
// ---------------------------------------------------------------------------

/// Who calls (`Request.from` and `Request.caller`), and the call.
#[derive(Clone)]
pub struct Caller {
    call_id: u64,
    from: String,
    conn: u64,
    client_id: String,
    client_name: String,
    /// Where it comes from, as a viewer shows it: a `tilr.v1` client's address,
    /// else how it is connected ("unix", "tcp", "instance").
    address: String,
    /// The owner or `tilrd` without a per-call credential: not asked about.
    trusted: bool,
    bus: Bus,
}

impl Caller {
    fn of(request: &Request) -> Self {
        let info = request.caller.clone().unwrap_or_default();
        Self {
            call_id: request.id,
            from: request.from.clone(),
            conn: info.connection_id,
            client_id: info.client_id,
            client_name: info.client_name,
            address: if info.address.is_empty() {
                info.transport
            } else {
                info.address
            },
            trusted: (request.from == "owner" || request.from == "tilrd")
                && request.credential.is_empty(),
            bus: request.bus().clone(),
        }
    }

    fn viewer(&self) -> pane::Viewer {
        pane::Viewer {
            client_id: self.client_id.clone(),
            client_name: self.client_name.clone(),
            address: self.address.clone(),
            identity: self.from.clone(),
        }
    }
}

/// `bus.authorize` for the caller's call.
async fn authorize(caller: &Caller, request: authorize_request::Request) -> Result<(), BusError> {
    caller
        .bus
        .call_typed::<_, AuthorizeReply>(
            methods::BUS_AUTHORIZE.name,
            &AuthorizeRequest {
                call_id: caller.call_id,
                request: Some(request),
            },
            CallOptions::default(),
        )
        .await
        .map(|_| ())
}

/// Which panes the caller of a call may access: all of them (a trusted caller), or
/// those the broker answered for.
pub struct Access {
    checked: Option<HashMap<PaneId, Result<(), BusError>>>,
    /// The failpoint `bus-pane-access`: a test stands in for a refusal.
    refused: bool,
}

impl Access {
    fn all(refused: bool) -> Self {
        Self {
            checked: None,
            refused,
        }
    }

    /// Whether the caller may access the pane (T7).
    fn may(&self, pane_id: PaneId) -> Result<(), BusError> {
        if self.refused {
            return Err(BusError::new(
                codes::DENIED,
                "denied: failpoint bus-pane-access",
            ));
        }
        match &self.checked {
            None => Ok(()),
            Some(checked) => checked.get(&pane_id).cloned().unwrap_or_else(|| {
                Err(BusError::new(
                    codes::DENIED,
                    "denied: the pane was not checked",
                ))
            }),
        }
    }
}

/// The calls of each connection waiting for the broker's answer: a call queues
/// its work only after the call its connection sent before it did.
#[derive(Default)]
pub struct Order(Mutex<HashMap<u64, oneshot::Receiver<()>>>);

impl Order {
    /// The last call of `conn` before this one, and this one's: dropped once its
    /// work is queued.
    fn ticket(&self, conn: u64) -> (Option<oneshot::Receiver<()>>, oneshot::Sender<()>) {
        let (done, queued) = oneshot::channel();
        let prev = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(conn, queued);
        (prev, done)
    }

    /// Forget every connection's last call: none of them is in flight (a
    /// reload of the server stopped the handlers and answered their calls).
    pub fn clear(&self) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    pub fn forget(&self, conn: u64) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&conn);
    }
}

/// What every handler needs.
#[derive(Clone)]
pub struct Serve {
    pub host: HostHandle,
    pub order: Arc<Order>,
    pub ended: EndedConnections,
}

/// The subscription to `bus.connection_ended`: an ended connection is forgotten
/// before the work of any call that came after the event is queued (the broker
/// sends the event before it routes a later call), by the handler that starts
/// next or, without calls, by [`EndedConnections::follow`].
#[derive(Clone, Default)]
pub struct EndedConnections(Arc<Mutex<Option<tilr_bus::Subscription>>>);

impl EndedConnections {
    pub fn set(&self, subscription: tilr_bus::Subscription) {
        *self.lock() = Some(subscription);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<tilr_bus::Subscription>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Forget the connections whose end came already.
    fn drain(&self, serve: &Serve) {
        let mut subscription = self.lock();
        while let Some(event) = subscription.as_mut().and_then(|s| s.try_next()) {
            forget_ended(serve, &event);
        }
    }

    /// Forget each connection as its end comes, until the subscription ends.
    pub async fn follow(self, serve: Serve) {
        std::future::poll_fn(|cx| {
            let mut subscription = self.lock();
            let Some(events) = subscription.as_mut() else {
                return std::task::Poll::Ready(());
            };
            // Taken and forgotten under the lock, so that a handler draining
            // meanwhile cannot get ahead of it.
            loop {
                match events.poll_next_event(cx) {
                    std::task::Poll::Ready(Some(event)) => forget_ended(&serve, &event),
                    std::task::Poll::Ready(None) => return std::task::Poll::Ready(()),
                    std::task::Poll::Pending => return std::task::Poll::Pending,
                }
            }
        })
        .await;
    }
}

fn forget_ended(serve: &Serve, event: &tilr_bus::Event) {
    let Ok(ended) = event.decode::<tilr_bus::bus::ConnectionEnded>() else {
        return;
    };
    let (conn, by) = (ended.connection_id, ended.superseded_by);
    serve.order.forget(conn);
    let _ = serve.host.with(move |h| connection_ended(h, conn, by));
}

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// Run `work` on the host for the call of `caller`, with the access the broker
/// gives to the panes `targets` names. Queued now when nothing has to be asked
/// (the call keeps its place among its connection's calls), else once the broker
/// answered and the connection's call before it is queued.
fn run<R, T, W>(
    serve: &Serve,
    caller: Caller,
    targets: T,
    work: W,
) -> BoxFuture<Result<R, BusError>>
where
    R: Send + 'static,
    T: FnOnce(&mut Host, &Caller) -> Vec<PaneId> + Send + 'static,
    W: FnOnce(&mut Host, &Caller, &Access) -> R + Send + 'static,
{
    let refused = tilrd_common::fail::point("bus-pane-access").is_err();
    let work = move |h: &mut Host, caller: &Caller, access: &Access| {
        unwatch_cancelled(h, caller.conn);
        work(h, caller, access)
    };
    serve.ended.drain(serve);
    let (prev, mine) = serve.order.ticket(caller.conn);
    let prev = pending(prev);
    if caller.trusted && prev.is_none() {
        let queued = serve
            .host
            .queue(move |h| work(h, &caller, &Access::all(refused)));
        drop(mine);
        return Box::pin(async move { queued?.await.map_err(|_| gone()) });
    }
    run_after(
        serve.host.clone(),
        prev,
        mine,
        caller,
        refused,
        targets,
        work,
    )
}

/// The call before, if its work is not queued yet.
fn pending(prev: Option<oneshot::Receiver<()>>) -> Option<oneshot::Receiver<()>> {
    let mut prev = prev?;
    match prev.try_recv() {
        Err(oneshot::error::TryRecvError::Empty) => Some(prev),
        _ => None,
    }
}

fn run_after<R, T, W>(
    host: HostHandle,
    prev: Option<oneshot::Receiver<()>>,
    mine: oneshot::Sender<()>,
    caller: Caller,
    refused: bool,
    targets: T,
    work: W,
) -> BoxFuture<Result<R, BusError>>
where
    R: Send + 'static,
    T: FnOnce(&mut Host, &Caller) -> Vec<PaneId> + Send + 'static,
    W: FnOnce(&mut Host, &Caller, &Access) -> R + Send + 'static,
{
    Box::pin(async move {
        if let Some(prev) = prev {
            let _ = prev.await;
        }
        let access = if caller.trusted {
            Access::all(refused)
        } else {
            let asker = caller.clone();
            let creators = host
                .queue(move |h| {
                    targets(h, &asker)
                        .into_iter()
                        .filter_map(|id| Some((id, h.panes.get(&id)?.created_by.clone())))
                        .collect::<Vec<_>>()
                })?
                .await
                .map_err(|_| gone())?;
            let mut checked = HashMap::new();
            for (pane_id, creator) in creators {
                let check = authorize_request::Request::PaneAccess(PaneAccessCheck {
                    pane_id: pane_id.to_string(),
                    creator,
                });
                checked.insert(pane_id, authorize(&caller, check).await);
            }
            Access {
                checked: Some(checked),
                refused,
            }
        };
        let queued = host.queue(move |h| work(h, &caller, &access));
        drop(mine);
        queued?.await.map_err(|_| gone())
    })
}

/// What a handler's part on the host gives back: the answer, or a promise of it.
enum Answer<R> {
    Now(Result<R, BusError>),
    Later(oneshot::Receiver<Result<R, BusError>>),
}

fn wants_json(request: &Request) -> bool {
    request.content_type.starts_with(CONTENT_TYPE_JSON)
}

/// Runs `f` on the host when dropped: the cleanup of a handler, which the client
/// stops when its caller cancels.
struct OnDrop<F: FnOnce(&mut Host) + Send + 'static> {
    host: HostHandle,
    f: Option<F>,
}

impl<F: FnOnce(&mut Host) + Send + 'static> Drop for OnDrop<F> {
    fn drop(&mut self) {
        if let Some(f) = self.f.take() {
            let _ = self.host.with(f);
        }
    }
}

/// `no such pane: <name as sent>` (T5).
pub fn no_such_pane(named: &str) -> BusError {
    BusError::new(codes::NOT_FOUND, format!("no such pane: {named}"))
}

fn find_pane(h: &Host, named: &str) -> Result<PaneId, BusError> {
    named
        .parse::<PaneId>()
        .ok()
        .filter(|id| h.panes.contains_key(id))
        .ok_or_else(|| no_such_pane(named))
}

/// The pane `named` names, as the target of a check.
fn named_target(h: &Host, named: &str) -> Vec<PaneId> {
    find_pane(h, named).into_iter().collect()
}

/// The pane `named` names if it runs and the caller may access it. A pane the
/// caller may not access is `no such pane` as well.
fn accessible_pane(h: &Host, access: &Access, named: &str) -> Result<PaneId, BusError> {
    let pane_id = find_pane(h, named)?;
    match access.may(pane_id) {
        Ok(()) => Ok(pane_id),
        Err(err) if err.code == codes::DENIED => Err(no_such_pane(named)),
        Err(err) => Err(err),
    }
}

/// The pane's `PaneInfo`: the `pane.output` consumers are its viewers.
pub fn pane_info(h: &Host, pane_id: PaneId) -> Option<pane::PaneInfo> {
    let p = h.panes.get(&pane_id)?;
    let mut viewed_by: Vec<pane::Viewer> = Vec::new();
    if let Some(watchers) = h.st.watchers.get(&pane_id) {
        viewed_by.extend(watchers.iter().map(|w| w.viewer.clone()));
    }
    viewed_by.sort_by(|a, b| {
        (&a.identity, &a.client_name, &a.client_id, &a.address).cmp(&(
            &b.identity,
            &b.client_name,
            &b.client_id,
            &b.address,
        ))
    });
    Some(pane::PaneInfo {
        pane_id: pane_id.to_string(),
        cols: u32::from(p.cols),
        rows: u32::from(p.rows),
        command: p.command.clone(),
        title: p.title.clone(),
        cwd: p.cwd.clone(),
        viewers: u32::try_from(viewed_by.len()).unwrap_or(u32::MAX),
        created_at_ms: p.created_at_ms,
        pid: p.pid,
        viewed_by,
        used_at_ms: p.used_at_ms,
        created_by: p.created_by.clone(),
        sandboxed: p.sandboxed,
        profile: p.profile.clone(),
    })
}

fn emit(h: &Host, subject: &'static str, pane_id: PaneId, payload: Vec<u8>) {
    let creator = h
        .panes
        .get(&pane_id)
        .map(|p| p.created_by.clone())
        .unwrap_or_default();
    h.emit(subject, pane_id, &creator, payload);
}

/// A seq of the consumer on connection `conn` (`conn << 32` and up), else 0.
fn own_seq(seq: u64, conn: u64) -> u64 {
    if seq != 0 && seq >> 32 == conn {
        seq
    } else {
        0
    }
}

// ---------------------------------------------------------------------------
// Registration
// ---------------------------------------------------------------------------

/// Provide `pane.*` and `metrics.text` on `options`.
pub fn provide(options: ConnectOptions, serve: &Serve) -> ConnectOptions {
    let unary_spec = |method: &str| MethodSpec::unary(method);
    options
        .provide(unary_spec(methods::PANE_CREATE.name), create_handler(serve))
        .provide(
            unary_spec(methods::PANE_LIST.name),
            unary(
                serve,
                |h, _, _: &pane::ListRequest| h.panes.keys().copied().collect(),
                list,
            ),
        )
        .provide(
            unary_spec(methods::PANE_CLOSE.name),
            unary(
                serve,
                |h, _, r: &pane::CloseRequest| named_target(h, &r.pane_id),
                close,
            ),
        )
        .provide(
            unary_spec(methods::PANE_RESIZE.name),
            unary(
                serve,
                |h, _, r: &pane::ResizeRequest| named_target(h, &r.pane_id),
                resize,
            ),
        )
        .provide(
            unary_spec(methods::PANE_INPUT.name),
            unary(
                serve,
                |h, _, r: &pane::InputRequest| named_target(h, &r.pane_id),
                input,
            ),
        )
        .provide(
            unary_spec(methods::PANE_APPLIED.name),
            unary(serve, applied_targets, applied),
        )
        .provide(
            unary_spec(methods::PANE_INPUT_FINALIZE.name),
            unary(
                serve,
                |_, _, _: &pane::InputFinalizeRequest| Vec::new(),
                input_finalize,
            ),
        )
        .provide(unary_spec(methods::PANE_READ.name), read_handler(serve))
        .provide(
            unary_spec(methods::PANE_PROFILES.name),
            Handler::unary(|request: Request| async move { profiles(&request).await }),
        )
        .provide(
            MethodSpec::stream(methods::PANE_OUTPUT.name, Lane::Interactive),
            output_handler(serve),
        )
        .provide(unary_spec(METRICS_TEXT), metrics_handler(serve))
}

/// A unary method whose work runs on the host, after the pane checks of the panes
/// `targets` names.
fn unary<Req, Resp, T, F>(serve: &Serve, targets: T, handler: F) -> Handler
where
    Req: Message + Default + Json + Clone + Send + 'static,
    Resp: Message + Json + Send + 'static,
    T: Fn(&mut Host, &Caller, &Req) -> Vec<PaneId> + Send + Sync + 'static,
    F: Fn(&mut Host, &Caller, Req, &Access) -> Answer<Resp> + Send + Sync + 'static,
{
    let serve = serve.clone();
    let targets = Arc::new(targets);
    let handler = Arc::new(handler);
    Handler::unary(move |request: Request| {
        let wants_json = wants_json(&request);
        let caller = Caller::of(&request);
        let asked =
            json::decode::<Req>(wants_json, &request.method, &request.payload).map(|decoded| {
                let (targets, handler) = (Arc::clone(&targets), Arc::clone(&handler));
                let named = decoded.clone();
                run(
                    &serve,
                    caller,
                    move |h, caller| targets(h, caller, &named),
                    move |h, caller, access| handler(h, caller, decoded, access),
                )
            });
        async move {
            let response = match asked?.await? {
                Answer::Now(result) => result?,
                Answer::Later(rx) => rx.await.map_err(|_| gone())??,
            };
            Ok::<_, BusError>(json::reply(wants_json, &response))
        }
    })
}

// ---------------------------------------------------------------------------
// The host's calls into this module
// ---------------------------------------------------------------------------

/// The panes taken over from a reload are not new: listed, so no `pane.created`
/// is told for them.
pub fn seed_listed(h: &mut Host) {
    let infos: Vec<_> = h
        .panes
        .keys()
        .filter_map(|&id| pane_info(h, id).map(|info| (id, info)))
        .collect();
    for (id, mut info) in infos {
        info.used_at_ms = 0;
        h.st.listed.insert(id, info);
    }
}

/// Whether a `pane.output` stream watches the pane.
#[cfg(feature = "failpoints")]
pub fn watched(st: &PanesState, pane_id: PaneId) -> bool {
    st.watchers.contains_key(&pane_id)
}

/// A frame of the pane: per watcher a clone of the packet into its queue.
pub fn pane_output(h: &mut Host, pane_id: PaneId, head: FrameHead, packet: &Bytes) {
    if let Some((change, _)) = h.st.changes.get(&pane_id) {
        change.send_modify(|change| change.frames += 1);
    }
    if let Some(watchers) = h.st.watchers.get(&pane_id) {
        for watcher in watchers {
            watcher.offer(head, packet);
        }
    }
}

/// A bell or a finished command in the pane.
pub fn activity(h: &Host, pane_id: PaneId, activity: &tilr_proto::PaneActivity) {
    let kind = pane::PaneActivityKind::try_from(activity.kind)
        .unwrap_or(pane::PaneActivityKind::Unspecified);
    let subject = match kind {
        pane::PaneActivityKind::Bell => methods::events::PANE_BELL,
        pane::PaneActivityKind::CommandFinished => methods::events::PANE_COMMAND_FINISHED,
        pane::PaneActivityKind::Unspecified => return,
    };
    let payload = pane::PaneActivity {
        pane_id: pane_id.to_string(),
        kind: kind as i32,
        at_ms: activity.at_ms,
    };
    emit(h, subject, pane_id, payload.encode_to_vec());
}

/// The pane's program ended (the pane is out of the table, made by `creator`):
/// `pane.exited`, and what waited for it is answered.
pub fn exited(h: &mut Host, pane_id: PaneId, creator: &str, exit_code: i32) {
    let exited = pane::PaneExited {
        pane_id: pane_id.to_string(),
        exit_code,
    };
    h.emit(
        methods::events::PANE_EXITED,
        pane_id,
        creator,
        exited.encode_to_vec(),
    );
    for watcher in h.st.watchers.get(&pane_id).into_iter().flatten() {
        let _ = watcher.shared.exit.set(exit_code);
        watcher.shared.wake.notify_one();
    }
    if let Some((change, _)) = h.st.changes.get(&pane_id) {
        change.send_modify(|change| change.exit = Some(exit_code));
    }
    let st = &mut h.st;
    st.watchers.remove(&pane_id);
    st.listed.remove(&pane_id);
    st.changes.remove(&pane_id);
    let unanswered: Vec<u64> = st
        .reads
        .iter()
        .filter(|(_, wait)| wait.pane == pane_id)
        .map(|(&id, _)| id)
        .collect();
    for id in unanswered {
        if let Some(wait) = st.reads.remove(&id) {
            let _ = wait.reply.send(Ok(pane::ReadReply {
                alive: false,
                exit_code: Some(exit_code),
                ..Default::default()
            }));
        }
    }
    st.delivered.retain(|_, panes| {
        panes.remove(&pane_id);
        !panes.is_empty()
    });
    let closing = st.closing.remove(&pane_id).unwrap_or_default();
    st.acks.retain(|(_, pane), waits| {
        if *pane != pane_id {
            return true;
        }
        for wait in waits.drain(..) {
            let _ = wait.reply.send(Err(no_such_pane(&pane_id.to_string())));
        }
        false
    });
    let probes: Vec<u64> = st
        .probes
        .iter_mut()
        .filter_map(|(&id, probe)| probe.waiting.remove(&pane_id).then_some(id))
        .collect();
    for id in probes {
        finish_probe(st, id);
    }
    // After `pane.exited`, as the core answers them.
    h.then(move || {
        for reply in closing {
            let _ = reply.send(Ok(pane::CloseReply { exit_code }));
        }
    });
}

/// What changed in the list since it was last told: `pane.created` for a new pane
/// (and the reply of its `pane.create`), `pane.changed` for a new size, title,
/// directory or viewers, `pane.title`.
pub fn panes_changed(h: &mut Host) {
    let infos: Vec<(PaneId, pane::PaneInfo)> = h
        .panes
        .keys()
        .filter_map(|&id| pane_info(h, id).map(|info| (id, info)))
        .collect();
    let mut told = Vec::new();
    let mut orphans = Vec::new();
    let mut replies = Vec::new();
    let st = &mut h.st;
    st.listed
        .retain(|id, _| infos.iter().any(|(pane, _)| pane == id));
    for (id, info) in infos {
        let mut key = info.clone();
        key.used_at_ms = 0;
        match st.listed.insert(id, key.clone()) {
            None => {
                if let Some(reply) = st.creating.remove(&id) {
                    if reply.is_closed() {
                        // Its `pane.create` was cancelled or its connection ended
                        // while it started: nobody holds the pane, it is closed.
                        orphans.push(id);
                    } else {
                        replies.push((reply, info.clone()));
                    }
                }
                told.push((methods::events::PANE_CREATED, id, info));
            }
            Some(old) if old != key => {
                let title = old.title != key.title;
                told.push((methods::events::PANE_CHANGED, id, info.clone()));
                if title {
                    told.push((PANE_TITLE, id, info));
                }
            }
            Some(_) => {}
        }
    }
    for (subject, id, info) in told {
        emit(h, subject, id, info.encode_to_vec());
    }
    if !replies.is_empty() {
        h.then(move || {
            for (reply, info) in replies {
                let _ = reply.send(Ok(info));
            }
        });
    }
    for pane_id in orphans {
        tracing::info!(pane = %pane_id, "pane.create was cancelled, closing its pane");
        send_close(h, pane_id);
    }
}

/// The pane's process ended before its program ran; its `pane.create` fails.
pub fn create_failed(h: &mut Host, pane_id: PaneId, reason: &str) {
    if let Some(reply) = h.st.creating.remove(&pane_id) {
        let _ = reply.send(Err(create_error(reason)));
    }
}

/// A pane process acknowledged delivery input or answered a probe.
pub fn input_ack(h: &mut Host, pane_id: PaneId, ack: &tilr_proto::PaneInputAck) {
    let st = &mut h.st;
    if ack.probe != 0 {
        if let Some(probe) = st.probes.get_mut(&ack.probe)
            && probe.identity == ack.identity
            && probe.waiting.remove(&pane_id)
        {
            probe.applied.push(pane::InputAck {
                pane_id: pane_id.to_string(),
                seq: ack.seq,
            });
            finish_probe(st, ack.probe);
        }
        return;
    }
    let key = (ack.identity.clone(), pane_id);
    let Some(waits) = st.acks.get_mut(&key) else {
        return;
    };
    // Acknowledgements are cumulative: everything up to `seq` is applied.
    let pending = std::mem::take(waits);
    for wait in pending {
        if wait.seq <= ack.seq {
            let _ = wait.reply.send(Ok(pane::InputAck {
                pane_id: pane_id.to_string(),
                seq: wait.input_seq,
            }));
        } else {
            waits.push(wait);
        }
    }
    if waits.is_empty() {
        st.acks.remove(&key);
    }
}

/// The pane process's answer to a text request.
pub fn text_reply(h: &mut Host, pane_id: PaneId, packet: Bytes) {
    let (Some(id), Some(&status)) = (
        packet.get(..8).and_then(|id| <[u8; 8]>::try_from(id).ok()),
        packet.get(8),
    ) else {
        tracing::warn!(pane = %pane_id, "bad text from pane process");
        return;
    };
    let body = &packet[9..];
    let reply = match status {
        link::TEXT_OK => match pane::ReadReply::decode(body) {
            Ok(reply) => Ok(reply),
            Err(err) => {
                tracing::warn!(pane = %pane_id, "bad text from pane process: {err}");
                Err(BusError::handler_error(
                    "pane.read: bad text from the pane process",
                ))
            }
        },
        link::TEXT_TOO_LARGE => Err(BusError::new(
            codes::TOO_LARGE,
            format!("pane.read: {}", String::from_utf8_lossy(body)),
        )),
        _ => Err(BusError::handler_error(format!(
            "pane.read: {}",
            String::from_utf8_lossy(body)
        ))),
    };
    let st = &mut h.st;
    let id = u64::from_le_bytes(id);
    if let Some(wait) = st.reads.remove(&id) {
        if wait.pane == pane_id {
            let _ = wait.reply.send(reply);
        } else {
            st.reads.insert(id, wait);
        }
    }
}

/// The connection `conn` ended (`bus.connection_ended`): its own input identity at
/// once, its `client_id`'s an hour after its last connection.
pub fn connection_ended(h: &mut Host, conn: u64, superseded_by: u64) {
    if let Some(session) = h.st.sessions.remove(&conn) {
        h.forget_input(&session.plain);
        drop_acks(&mut h.st, "the connection ended", |_, wait| {
            wait.conn == conn
        });
        // Superseded (B12): its successor carries on with its numbered identity,
        // which is not disconnected meanwhile, as `tilr.v1` superseded a client.
        if superseded_by != 0 && !session.numbered.is_empty() {
            h.st.sessions
                .entry(superseded_by)
                .or_insert_with(|| Session {
                    numbered: session.numbered.clone(),
                    plain: format!("bus:{superseded_by}"),
                    next_plain: 0,
                });
        }
        let shared =
            h.st.sessions
                .values()
                .any(|other| other.numbered == session.numbered);
        if !session.numbered.is_empty() && !shared {
            h.input_retention
                .disconnect(session.numbered, std::time::Instant::now());
        }
    }
    forget_delivered(h);
}

/// The provider was told the server reloads and carried on without an exec of
/// its own (it declined: a pane still starting, a successor check failed, no
/// descriptor to hand over). No `bus.connection_ended` comes for the callers'
/// connections the server's exec ended, so every session ends here, its
/// numbered identity kept as a disconnected one's is: as its own successor
/// would have started. A caller whose connection lives on (the server's exec
/// failed) makes its session again with its next call.
pub fn sessions_end_with_reload(h: &mut Host) {
    let conns: Vec<u64> = h.st.sessions.keys().copied().collect();
    if !conns.is_empty() {
        tracing::info!(
            sessions = conns.len(),
            "carrying on after the server's reload: the callers' sessions end"
        );
    }
    for conn in conns {
        connection_ended(h, conn, 0);
    }
}

fn drop_acks(st: &mut PanesState, why: &str, which: impl Fn(&(String, PaneId), &AckWait) -> bool) {
    st.acks.retain(|key, waits| {
        let (gone, kept): (Vec<_>, Vec<_>) = waits.drain(..).partition(|wait| which(key, wait));
        for wait in gone {
            let _ = wait.reply.send(Err(BusError::unavailable(format!(
                "pane.input: {why}; its acknowledgement does not come"
            ))));
        }
        *waits = kept;
        !waits.is_empty()
    });
}

/// Forget which panes the numbered identities that are gone (finalized, expired)
/// sent input to: only those of a session or kept for a reconnect stay.
pub fn forget_delivered(h: &mut Host) {
    let retained = &h.input_retention.disconnected;
    let st = &mut h.st;
    let sessions = &st.sessions;
    st.delivered.retain(|identity, _| {
        retained.contains_key(identity)
            || sessions
                .values()
                .any(|session| &session.numbered == identity)
    });
}

// ---------------------------------------------------------------------------
// pane.create, pane.profiles, pane.list, pane.close
// ---------------------------------------------------------------------------

/// What a `pane.create` that names a profile starts (P4, P5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub snapshot: Snapshot,
    pub command: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
}

/// `pane.create`: the broker's answer to `PaneCreate` (unless the caller is
/// trusted) and the profile, read when the call's turn comes, then the pane.
fn create_handler(serve: &Serve) -> Handler {
    let serve = serve.clone();
    Handler::unary(move |request: Request| {
        let wants_json = wants_json(&request);
        let caller = Caller::of(&request);
        let decoded = json::decode::<CreateRequest>(wants_json, &request.method, &request.payload);
        serve.ended.drain(&serve);
        let (prev, mine) = serve.order.ticket(caller.conn);
        let prev = pending(prev);
        let host = serve.host.clone();
        let fast = caller.trusted && prev.is_none();
        // Queued now when nothing has to be asked or waited for.
        let queued = if fast {
            Some(decoded.clone().and_then(|request| {
                let resolved = resolve(&request)?;
                let caller = caller.clone();
                host.queue(move |h| create(h, &caller, request, resolved))
            }))
        } else {
            None
        };
        async move {
            let asked = match queued {
                Some(queued) => {
                    drop(mine);
                    queued?
                }
                None => {
                    if let Some(prev) = prev {
                        let _ = prev.await;
                    }
                    let request = decoded?;
                    if !caller.trusted {
                        let overrides = !request.command.is_empty() || !request.cwd.is_empty();
                        let check = authorize_request::Request::PaneCreate(PaneCreateCheck {
                            profile: request.profile.clone(),
                            overrides,
                        });
                        authorize(&caller, check).await?;
                    }
                    let resolved = resolve(&request)?;
                    let queued = host.queue(move |h| create(h, &caller, request, resolved));
                    drop(mine);
                    queued?
                }
            };
            let response = match asked.await.map_err(|_| gone())? {
                Answer::Now(result) => result?,
                Answer::Later(rx) => rx.await.map_err(|_| gone())??,
            };
            Ok::<_, BusError>(json::reply(wants_json, &response))
        }
    })
}

/// The resolution of `pane.create {profile}` (P4, P5, P7) on the provider's profile
/// directory.
fn resolve(request: &CreateRequest) -> Result<Option<Resolved>, BusError> {
    resolve_in(
        profile::dir(),
        profile::home().as_deref(),
        request,
        crate::sandbox::features().is_ok(),
    )
}

/// [`resolve`] over the directory `dir`, for the user whose home directory is
/// `home`, on a server that can enforce a sandbox when `enforceable`.
fn resolve_in(
    dir: Option<&std::path::Path>,
    home: Option<&std::path::Path>,
    request: &CreateRequest,
    enforceable: bool,
) -> Result<Option<Resolved>, BusError> {
    if request.profile.is_empty() {
        return Ok(None);
    }
    let name = &request.profile;
    if !profile::valid_name(name) {
        return Err(refused(name, &Error::BadName(name.clone())));
    }
    let snapshot = match dir {
        Some(dir) => profile::load(dir, name, home),
        None => Err(Error::NoSuch(name.clone())),
    }
    .map_err(|err| refused(name, &err))?;
    if snapshot.sandbox.is_some() && !enforceable {
        return Err(BusError::bad_request(format!(
            "create pane: profile {name} asks for a sandbox, which this server cannot enforce"
        )));
    }
    let command = if request.command.is_empty() {
        snapshot.argv.clone()
    } else {
        request.command.clone()
    };
    let existing = |path: &std::path::Path| path.is_dir();
    let cwd = Some(PathBuf::from(&request.cwd))
        .filter(|cwd| !request.cwd.is_empty() && existing(cwd))
        .or_else(|| snapshot.cwd.clone().filter(|cwd| existing(cwd)));
    let env = snapshot
        .env
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    Ok(Some(Resolved {
        snapshot,
        command,
        cwd,
        env,
    }))
}

fn refused(name: &str, err: &Error) -> BusError {
    match err {
        Error::BadName(_) | Error::NoSuch(_) => {
            BusError::bad_request(format!("create pane: {err}"))
        }
        Error::Invalid(reason) => {
            BusError::bad_request(format!("create pane: profile {name}: {reason}"))
        }
    }
}

/// `pane.create`, authorized and its profile resolved.
fn create(
    h: &mut Host,
    caller: &Caller,
    request: CreateRequest,
    resolved: Option<Resolved>,
) -> Answer<pane::PaneInfo> {
    let size = |n: u32, default: u16| if n == 0 { u32::from(default) } else { n };
    let (command, cwd, env, snapshot) = match resolved {
        None => (request.command, request.cwd, Vec::new(), None),
        Some(resolved) => (
            resolved.command,
            resolved
                .cwd
                .map(|cwd| cwd.to_string_lossy().into_owned())
                .unwrap_or_default(),
            resolved
                .env
                .into_iter()
                .map(|(name, value)| (OsString::from(name), OsString::from(value)))
                .collect(),
            Some(resolved.snapshot),
        ),
    };
    let create = tilr_proto::CreatePane {
        cols: size(request.cols, crate::pane::DEFAULT_COLS),
        rows: size(request.rows, crate::pane::DEFAULT_ROWS),
        command,
        cwd,
        request_id: 0,
    };
    let (env, sandbox) = env_and_sandbox(snapshot.as_ref(), env);
    let handover = match applies(sandbox, crate::sandbox::features()) {
        Ok(handover) => handover,
        Err(err) => return Answer::Now(Err(err)),
    };
    let profile = snapshot.map(|s| s.name).unwrap_or_default();
    match h.create_pane(
        &create,
        caller.from.clone(),
        profile,
        &env,
        handover.as_ref(),
    ) {
        Ok(pane_id) => {
            let (tx, rx) = oneshot::channel();
            h.st.creating.insert(pane_id, tx);
            Answer::Later(rx)
        }
        Err(err) => Answer::Now(Err(create_error(&format!("{err:#}")))),
    }
}

/// Fail closed: a sandbox is applied only where the start-up check says it can be
/// enforced.
fn applies(
    sandbox: Option<crate::sandbox::Request>,
    features: Result<crate::sandbox::Features, String>,
) -> Result<Option<crate::sandbox::Handover>, BusError> {
    let Some(request) = sandbox else {
        return Ok(None);
    };
    if features.is_err() {
        return Err(BusError::handler_error(
            "create pane: this server cannot apply a sandbox",
        ));
    }
    Ok(Some(crate::sandbox::Handover {
        request,
        dirs: crate::sandbox::server_dirs(),
    }))
}

/// What the pane process of a pane of `snapshot` gets: `env` in its environment for
/// an unsandboxed pane; for a sandboxed one nothing there and the sandbox request,
/// whose `[env]` is set over an environment made from scratch (S6).
fn env_and_sandbox(
    snapshot: Option<&Snapshot>,
    env: Vec<(OsString, OsString)>,
) -> (Vec<(OsString, OsString)>, Option<crate::sandbox::Request>) {
    let sandbox = snapshot.and_then(|snapshot| {
        let spec = snapshot.sandbox.as_ref()?;
        Some(sandbox_request(spec, &snapshot.env))
    });
    let env = if sandbox.is_some() { Vec::new() } else { env };
    (env, sandbox)
}

fn sandbox_request(
    spec: &crate::profile::SandboxSpec,
    env: &std::collections::BTreeMap<String, String>,
) -> crate::sandbox::Request {
    use crate::profile::Network as From;
    use crate::sandbox::Network as To;
    crate::sandbox::Request {
        read_only: spec.read_only.clone(),
        read_write: spec.read_write.clone(),
        executables: spec.executables.clone(),
        pass_env: spec.env.clone(),
        network: match spec.network {
            From::None => To::None,
            From::Client => To::Client,
            From::Server => To::Server,
        },
        env: env
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect(),
    }
}

fn create_error(reason: &str) -> BusError {
    let message = format!("create pane: {reason}");
    if reason.starts_with("sandbox: ") {
        BusError::bad_request(message)
    } else {
        BusError::handler_error(message)
    }
}

/// `pane.profiles` (P6).
async fn profiles(request: &Request) -> Result<Reply, BusError> {
    let wants_json = wants_json(request);
    check_profiles_request(wants_json, &request.payload)?;
    let listed = tokio::task::spawn_blocking(|| {
        let Some(dir) = profile::dir() else {
            return Ok(Vec::new());
        };
        profile::list(dir, profile::home().as_deref())
    })
    .await
    .map_err(|err| BusError::handler_error(format!("pane.profiles: {err}")))?
    .map_err(|err| BusError::handler_error(format!("pane.profiles: {err}")))?;
    let infos = listed.into_iter().map(|row| ProfileInfo {
        name: row.name,
        description: row.description,
        sandboxed: row.sandboxed,
        error: row.error,
    });
    if wants_json {
        let rows: Vec<serde_json::Value> = infos
            .map(|info| {
                serde_json::json!({
                    "name": info.name,
                    "description": info.description,
                    "sandboxed": info.sandboxed,
                    "error": info.error,
                })
            })
            .collect();
        let body = serde_json::json!({ "profiles": rows }).to_string();
        return Ok(Reply::new(body).with_content_type(CONTENT_TYPE_JSON));
    }
    Ok(Reply::encode(&ProfilesReply {
        profiles: infos.collect(),
    }))
}

fn check_profiles_request(wants_json: bool, payload: &[u8]) -> Result<(), BusError> {
    if wants_json {
        if payload.is_empty() {
            return Ok(());
        }
        return match serde_json::from_slice::<serde_json::Value>(payload) {
            Ok(serde_json::Value::Object(_) | serde_json::Value::Null) => Ok(()),
            Ok(_) => Err(BusError::bad_request(
                "pane.profiles: the request is not an object",
            )),
            Err(err) => Err(BusError::bad_request(format!("pane.profiles: {err}"))),
        };
    }
    ProfilesRequest::decode(payload)
        .map(|_| ())
        .map_err(|err| BusError::bad_request(format!("pane.profiles: {err}")))
}

fn list(
    h: &mut Host,
    _: &Caller,
    _: pane::ListRequest,
    access: &Access,
) -> Answer<pane::ListReply> {
    let mut panes: Vec<pane::PaneInfo> = h
        .panes
        .keys()
        .filter(|&&id| access.may(id).is_ok())
        .filter_map(|&id| pane_info(h, id))
        .collect();
    // Oldest first, as `tilr.v1`'s list.
    panes.sort_by(|a, b| (a.created_at_ms, &a.pane_id).cmp(&(b.created_at_ms, &b.pane_id)));
    Answer::Now(Ok(pane::ListReply { panes }))
}

fn close(
    h: &mut Host,
    _: &Caller,
    request: pane::CloseRequest,
    access: &Access,
) -> Answer<pane::CloseReply> {
    let pane_id = match accessible_pane(h, access, &request.pane_id) {
        Ok(id) => id,
        Err(err) => return Answer::Now(Err(err)),
    };
    let (tx, rx) = oneshot::channel();
    h.st.closing.entry(pane_id).or_default().push(tx);
    send_close(h, pane_id);
    Answer::Later(rx)
}

/// The pane process hangs up its shell and exits with it.
fn send_close(h: &Host, pane_id: PaneId) {
    let packet = tilr_proto::encode(&ClientMessage::from(Msg::ClosePane(
        tilr_proto::ClosePane {
            pane_id: pane_id.to_string(),
        },
    )));
    if let Some(p) = h.panes.get(&pane_id) {
        let _ = p.to_pane.send((packet, None));
    }
}

// ---------------------------------------------------------------------------
// pane.input, pane.resize, pane.applied, pane.input_finalize
// ---------------------------------------------------------------------------

/// The delivery identity of numbered input of `identity` with `client_id`: another
/// hash than `tilr.v1`'s, so the two protocols never share counters.
fn numbered_identity(identity: &str, client_id: &str) -> String {
    use sha2::{Digest, Sha256};
    if client_id.is_empty() {
        return String::new();
    }
    let mut digest = Sha256::new();
    digest.update(b"tilr.bus.v1\0");
    digest.update((identity.len() as u64).to_le_bytes());
    digest.update(identity.as_bytes());
    digest.update(client_id.as_bytes());
    digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The caller's session, made on first use.
fn session<'a>(h: &'a mut Host, caller: &Caller) -> &'a mut Session {
    let conn = caller.conn;
    if !h.st.sessions.contains_key(&conn) {
        // As `tilr.v1`'s `Hello`: what expired goes first, its own identity
        // included; a superseded connection's session is its successor's already.
        let numbered = numbered_identity(&caller.from, &caller.client_id);
        h.expire_input(std::time::Instant::now());
        h.input_retention.reconnect(&numbered);
        h.st.sessions.insert(
            conn,
            Session {
                numbered,
                plain: format!("bus:{conn}"),
                next_plain: 0,
            },
        );
    }
    h.st.sessions
        .get_mut(&conn)
        .expect("the session was just made")
}

/// Send input to the pane process as delivery input and wait for its
/// acknowledgement. `received`: it is input to count (`None` for a resize).
fn deliver(
    h: &mut Host,
    caller: &Caller,
    pane_id: PaneId,
    msg: Msg,
    seq: u64,
    input_seq: u64,
    received: Option<std::time::Instant>,
) -> Answer<pane::InputAck> {
    let session = session(h, caller);
    let (identity, delivery_seq) = if input_seq > 0 {
        (session.numbered.clone(), input_seq)
    } else {
        session.next_plain += 1;
        (session.plain.clone(), session.next_plain)
    };
    let packet = tilr_proto::encode(&ClientMessage {
        msg: Some(msg),
        seq,
        input_seq: delivery_seq,
        input_identity: identity.clone(),
        ..Default::default()
    });
    let (tx, rx) = oneshot::channel();
    let st = &mut h.st;
    if input_seq > 0 {
        st.delivered
            .entry(identity.clone())
            .or_default()
            .insert(pane_id);
    }
    let waits = st.acks.entry((identity, pane_id)).or_default();
    // Calls cancelled (or past their deadline) while their input waited.
    waits.retain(|wait| !wait.reply.is_closed());
    waits.push(AckWait {
        conn: caller.conn,
        seq: delivery_seq,
        input_seq,
        reply: tx,
    });
    if let Some(p) = h.panes.get_mut(&pane_id) {
        if received.is_some() {
            p.counters.input += 1;
            p.counters.input_bytes += packet.len() as u64;
            p.used_at_ms = now_ms();
        }
        let _ = p.to_pane.send((packet, received));
    }
    Answer::Later(rx)
}

/// The checks of T5 before input is taken: numbered input needs a `client_id` (and
/// a session not finalized), then the pane must run and be the caller's.
fn input_target(
    h: &mut Host,
    caller: &Caller,
    access: &Access,
    named: &str,
    input_seq: u64,
) -> Result<PaneId, BusError> {
    if input_seq > 0 && session(h, caller).numbered.is_empty() {
        return Err(BusError::bad_request(
            "numbered input requires a stable client_id",
        ));
    }
    accessible_pane(h, access, named)
}

fn input(
    h: &mut Host,
    caller: &Caller,
    request: pane::InputRequest,
    access: &Access,
) -> Answer<pane::InputAck> {
    use pane::input_request::Input;
    let received = std::time::Instant::now();
    let Some(input) = request.input else {
        return Answer::Now(Err(BusError::bad_request(
            "pane.input: one of key, mouse, paste, raw, scroll, clear is needed",
        )));
    };
    let pane_id = match input_target(h, caller, access, &request.pane_id, request.input_seq) {
        Ok(id) => id,
        Err(err) => return Answer::Now(Err(err)),
    };
    let named = pane_id.to_string();
    let msg = match input {
        Input::Key(key) => Msg::Key(tilr_proto::KeyInput {
            pane_id: named,
            action: key.action,
            mods: key.mods,
            named: key.named,
            codepoint: key.codepoint,
            text: key.text,
            code: key.code,
        }),
        Input::Mouse(mouse) => Msg::Mouse(tilr_proto::MouseInput {
            pane_id: named,
            action: mouse.action,
            button: mouse.button,
            mods: mouse.mods,
            x: mouse.x,
            y: mouse.y,
        }),
        Input::Paste(paste) => Msg::Paste(tilr_proto::Paste {
            pane_id: named,
            text: paste.text,
        }),
        Input::Raw(raw) => Msg::Raw(tilr_proto::RawInput {
            pane_id: named,
            data: raw.data,
        }),
        Input::Scroll(scroll) => Msg::Scroll(tilr_proto::Scroll {
            pane_id: named,
            delta: scroll.delta,
            to_bottom: scroll.to_bottom,
        }),
        Input::Clear(clear) => Msg::ClearPane(tilr_proto::ClearPane {
            pane_id: named,
            history: clear.history,
        }),
    };
    deliver(
        h,
        caller,
        pane_id,
        msg,
        request.seq,
        request.input_seq,
        Some(received),
    )
}

fn resize(
    h: &mut Host,
    caller: &Caller,
    request: pane::ResizeRequest,
    access: &Access,
) -> Answer<pane::InputAck> {
    let pane_id = match input_target(h, caller, access, &request.pane_id, request.input_seq) {
        Ok(id) => id,
        Err(err) => return Answer::Now(Err(err)),
    };
    let clamp = |n: u32| n.clamp(1, u32::from(u16::MAX)) as u16;
    // As `tilr.v1`: numbered resizes report their size in the acknowledgement.
    if request.input_seq == 0
        && let Some(p) = h.panes.get_mut(&pane_id)
    {
        p.cols = clamp(request.cols);
        p.rows = clamp(request.rows);
    }
    let msg = Msg::Resize(tilr_proto::Resize {
        pane_id: pane_id.to_string(),
        cols: request.cols,
        rows: request.rows,
        cell_width_px: request.cell_width_px,
        cell_height_px: request.cell_height_px,
    });
    let answer = deliver(
        h,
        caller,
        pane_id,
        msg,
        request.seq,
        request.input_seq,
        None,
    );
    if request.input_seq == 0 {
        panes_changed(h);
    }
    answer
}

/// The panes `pane.applied` asks about: those it names, else those the caller's
/// numbered identity sent input to.
fn applied_targets(h: &mut Host, caller: &Caller, request: &pane::AppliedRequest) -> Vec<PaneId> {
    if !request.pane_ids.is_empty() {
        return request
            .pane_ids
            .iter()
            .filter_map(|named| find_pane(h, named).ok())
            .collect();
    }
    let identity = session(h, caller).numbered.clone();
    h.st.delivered
        .get(&identity)
        .into_iter()
        .flatten()
        .copied()
        .collect()
}

fn applied(
    h: &mut Host,
    caller: &Caller,
    request: pane::AppliedRequest,
    access: &Access,
) -> Answer<pane::AppliedReply> {
    let identity = session(h, caller).numbered.clone();
    // The panes named, else only those it sent numbered input to.
    let waiting: HashSet<PaneId> = applied_targets(h, caller, &request)
        .into_iter()
        .filter(|id| h.panes.contains_key(id) && access.may(*id).is_ok())
        .collect();
    if waiting.is_empty() {
        return Answer::Now(Ok(pane::AppliedReply::default()));
    }
    h.st.next_probe += 1;
    let probe = PROBE_BASE + h.st.next_probe;
    let (tx, rx) = oneshot::channel();
    let ask = tilr_proto::encode(&ClientMessage {
        input_identity: identity.clone(),
        input_probe: probe,
        ..Default::default()
    });
    for pane_id in &waiting {
        if let Some(p) = h.panes.get(pane_id) {
            let _ = p.to_pane.send((ask.clone(), None));
        }
    }
    h.st.probes.insert(
        probe,
        Probe {
            identity,
            waiting,
            applied: Vec::new(),
            reply: Some(tx),
        },
    );
    let host = h.events.clone();
    let caller = caller.clone();
    tokio::spawn(async move {
        tokio::time::sleep(PROBE_TIMEOUT).await;
        if caller.trusted {
            let _ = host.with(move |h| probe_expired(h, probe, None));
            return;
        }
        let Ok(waiting) = host.queue(move |h| {
            h.st.probes
                .get(&probe)
                .into_iter()
                .flat_map(|probe| &probe.waiting)
                .filter_map(|&id| Some((id, h.panes.get(&id)?.created_by.clone())))
                .collect::<Vec<_>>()
        }) else {
            return;
        };
        let Ok(waiting) = waiting.await else {
            return;
        };
        let mut allowed = HashSet::new();
        for (pane_id, creator) in waiting {
            let check = authorize_request::Request::PaneClose(PaneAccessCheck {
                pane_id: pane_id.to_string(),
                creator,
            });
            if authorize(&caller, check).await.is_ok() {
                allowed.insert(pane_id);
            }
        }
        let _ = host.with(move |h| probe_expired(h, probe, Some(allowed)));
    });
    Answer::Later(rx)
}

/// Omit unresponsive panes. For those the caller may close, wait until each exits.
fn probe_expired(h: &mut Host, id: u64, allowed: Option<HashSet<PaneId>>) {
    let Some(probe) = h.st.probes.get_mut(&id) else {
        return;
    };
    if let Some(allowed) = allowed {
        probe.waiting.retain(|pane_id| allowed.contains(pane_id));
    }
    for pane_id in &probe.waiting {
        if let Some(p) = h.panes.get_mut(pane_id)
            && !p.probe_killed
        {
            p.probe_killed = true;
            tracing::error!(pane = %pane_id, "pane process did not answer pane.applied, closing it");
            // SAFETY: kill has no memory-safety preconditions.
            unsafe {
                libc::kill(p.pid as libc::pid_t, libc::SIGKILL);
            }
        }
    }
    finish_probe(&mut h.st, id);
}

fn finish_probe(st: &mut PanesState, id: u64) {
    if !st.probes.get(&id).is_some_and(|p| p.waiting.is_empty()) {
        return;
    }
    let Some(mut probe) = st.probes.remove(&id) else {
        return;
    };
    probe.applied.sort_by(|a, b| a.pane_id.cmp(&b.pane_id));
    if let Some(reply) = probe.reply.take() {
        let _ = reply.send(Ok(pane::AppliedReply {
            applied: probe.applied,
        }));
    }
}

fn input_finalize(
    h: &mut Host,
    caller: &Caller,
    _: pane::InputFinalizeRequest,
    _: &Access,
) -> Answer<pane::InputFinalizeReply> {
    let identity = std::mem::take(&mut session(h, caller).numbered);
    h.input_retention.reconnect(&identity);
    h.forget_input(&identity);
    if !identity.is_empty() {
        let st = &mut h.st;
        drop_acks(st, "the input session was finalized", |(of, _), _| {
            *of == identity
        });
        st.delivered.remove(&identity);
    }
    Answer::Now(Ok(pane::InputFinalizeReply {}))
}

// ---------------------------------------------------------------------------
// metrics.text
// ---------------------------------------------------------------------------

fn metrics_handler(serve: &Serve) -> Handler {
    let host = serve.host.clone();
    Handler::unary(move |_: Request| {
        let asked = host.queue(|h| {
            let panes: Vec<(String, super::metrics::PaneCounters)> = h
                .panes
                .iter()
                .map(|(id, pane)| (id.to_string(), pane.tally.added_to(pane.counters)))
                .collect();
            super::metrics::render(&panes, &h.metrics)
        });
        async move {
            let text = asked?.await.map_err(|_| gone())?;
            Ok::<_, BusError>(Reply::new(text).with_content_type("text/plain; version=0.0.4"))
        }
    })
}

// ---------------------------------------------------------------------------
// pane.output
// ---------------------------------------------------------------------------

/// Register a stream of the pane's frames and ask the pane for a full frame.
fn start_watching(
    h: &mut Host,
    caller: &Caller,
    access: &Access,
    request: &pane::OutputRequest,
    token: u64,
    feed: mpsc::Sender<FrameHeadPacket>,
    shared: Arc<WatchShared>,
) -> Result<PaneId, BusError> {
    let pane_id = accessible_pane(h, access, &request.pane_id)?;
    if let Some(p) = h.panes.get(&pane_id) {
        let _ = shared.tally.set(Arc::clone(&p.tally));
    }
    h.st.watchers.entry(pane_id).or_default().push(Watcher {
        token,
        viewer: caller.viewer(),
        feed,
        shared,
        conn: caller.conn,
    });
    let Some(p) = h.panes.get_mut(&pane_id) else {
        return Err(no_such_pane(&request.pane_id));
    };
    p.used_at_ms = now_ms();
    if request.cell_width_px > 0 && request.cell_height_px > 0 {
        let resize = ClientMessage::from(Msg::Resize(tilr_proto::Resize {
            pane_id: pane_id.to_string(),
            cols: u32::from(p.cols),
            rows: u32::from(p.rows),
            cell_width_px: request.cell_width_px,
            cell_height_px: request.cell_height_px,
        }));
        let _ = p.to_pane.send((tilr_proto::encode(&resize), None));
    }
    // A subscribe is what makes a pane send a full frame.
    let ask = ClientMessage::from(Msg::Subscribe(tilr_proto::Subscribe {
        pane_id: pane_id.to_string(),
    }));
    let _ = p.to_pane.send((tilr_proto::encode(&ask), None));
    p.full_asked = true;
    panes_changed(h);
    Ok(pane_id)
}

/// The stream `token` is over: its caller is no viewer any more.
/// The watchers of `conn` whose streams it cancelled: gone before its next call is
/// served (their handlers are dropped some time after), so a `pane.list` after
/// cancelling a `pane.output` no longer counts the viewer.
fn unwatch_cancelled(h: &mut Host, conn: u64) {
    let cancelled: Vec<u64> =
        h.st.watchers
            .values()
            .flatten()
            .filter(|w| w.conn == conn && w.shared.ended.get().is_some_and(|e| e.is_ended()))
            .map(|w| w.token)
            .collect();
    for token in cancelled {
        unwatch(h, token);
    }
}

fn unwatch(h: &mut Host, token: u64) {
    let st = &mut h.st;
    let Some(pane_id) = st
        .watchers
        .iter()
        .find(|(_, watchers)| watchers.iter().any(|w| w.token == token))
        .map(|(&id, _)| id)
    else {
        return;
    };
    if let Some(watchers) = st.watchers.get_mut(&pane_id) {
        watchers.retain(|w| w.token != token);
        if watchers.is_empty() {
            st.watchers.remove(&pane_id);
        }
    }
    if h.panes.contains_key(&pane_id) {
        panes_changed(h);
    }
}

fn output_handler(serve: &Serve) -> Handler {
    let serve = serve.clone();
    Handler::stream(move |request: Request, out: StreamWriter| {
        let wants_json = wants_json(&request);
        let caller = Caller::of(&request);
        let conn = caller.conn;
        let shared = Arc::new(WatchShared::default());
        let _ = shared.ended.set(out.ended());
        let (feed, frames) = mpsc::channel(FEED);
        let token = next_token();
        // The guard exists before the host's part runs: the watcher goes with it.
        let unwatch = OnDrop {
            host: serve.host.clone(),
            f: Some(move |h: &mut Host| unwatch(h, token)),
        };
        let host = serve.host.clone();
        let decoded =
            json::decode::<pane::OutputRequest>(wants_json, &request.method, &request.payload);
        let start = {
            let serve = serve.clone();
            let shared = Arc::clone(&shared);
            move |request: pane::OutputRequest| {
                let named = request.pane_id.clone();
                run(
                    &serve,
                    caller,
                    move |h, _| named_target(h, &named),
                    move |h, caller, access| {
                        start_watching(h, caller, access, &request, token, feed, shared)
                    },
                )
            }
        };
        // reconnect-subscribe:<pane>: before the watcher is registered and a full
        // frame asked for.
        #[cfg(feature = "failpoints")]
        let held = decoded
            .as_ref()
            .ok()
            .map(|request| format!("reconnect-subscribe:{}", request.pane_id))
            .filter(|point| tilrd_common::fail::armed(point));
        #[cfg(feature = "failpoints")]
        let started = match held {
            Some(point) => decoded.map(|request| -> BoxFuture<_> {
                Box::pin(async move {
                    tilrd_common::fail::point_async(point).await;
                    start(request).await
                })
            }),
            None => decoded.map(start),
        };
        #[cfg(not(feature = "failpoints"))]
        let started = decoded.map(start);
        async move {
            let _unwatch = unwatch;
            let pane_id = started?.await??;
            let ended = Watch {
                host: &host,
                out: &out,
                shared: &shared,
                pacing: Pacing::new(pane_id, conn),
                need: 1,
                sent: 0,
                unsent: None,
            }
            .run(frames)
            .await;
            match ended {
                Ended::Exit(exit_code) => Ok(Some(Bytes::from(
                    pane::PaneExited {
                        pane_id: pane_id.to_string(),
                        exit_code,
                    }
                    .encode_to_vec(),
                ))),
                Ended::Failed(err) => Err(err),
                Ended::Gone => Ok(None),
            }
        }
    })
}

enum Ended {
    Exit(i32),
    Gone,
    Failed(BusError),
}

enum Step {
    Go,
    Closed,
    Failed(BusError),
}

/// Which frames of a pane a stream passes on (T4), apart from sending them.
struct Pacing {
    pane_id: PaneId,
    conn: u64,
    waiting_full: bool,
    lagging: bool,
    asked: bool,
    own_seq: u64,
}

#[derive(Debug, PartialEq, Eq)]
enum Admit {
    Skip,
    Send { patch: Option<u64>, carried: u64 },
}

impl Pacing {
    fn new(pane_id: PaneId, conn: u64) -> Self {
        Self {
            pane_id,
            conn,
            waiting_full: true,
            lagging: false,
            asked: false,
            own_seq: 0,
        }
    }

    fn take_missed(&mut self, shared: &WatchShared) {
        if shared.missed.swap(false, Ordering::Acquire) {
            let seq = shared.missed_seq.swap(0, Ordering::Relaxed);
            if !self.lagging {
                tracing::debug!(pane = %self.pane_id, connection = self.conn, "pane.output consumer lags, skipping frames");
            }
            self.lagging = true;
            self.asked = false;
            self.own_seq = self.own_seq.max(own_seq(seq, self.conn));
        }
    }

    fn skip(&mut self, seq: u64) {
        if !self.lagging && !self.waiting_full {
            tracing::debug!(pane = %self.pane_id, connection = self.conn, "pane.output consumer lags, skipping frames");
            self.asked = false;
        }
        if !self.waiting_full {
            self.lagging = true;
        }
        self.own_seq = self.own_seq.max(own_seq(seq, self.conn));
    }

    fn admit(&mut self, shared: &WatchShared, n: u64, head: FrameHead) -> Admit {
        self.take_missed(shared);
        let own = own_seq(head.last_input_seq, self.conn);
        let carried = self.own_seq.max(own);
        if head.full {
            let patch = (self.own_seq != 0 && carried != head.last_input_seq).then_some(carried);
            self.waiting_full = false;
            if n > shared.missed_upto.load(Ordering::Acquire) {
                self.lagging = false;
                self.own_seq = 0;
            } else {
                if !self.lagging {
                    self.asked = false;
                }
                self.lagging = true;
                self.own_seq = carried;
            }
            return Admit::Send { patch, carried };
        }
        if self.waiting_full || self.lagging {
            self.own_seq = self.own_seq.max(own);
            return Admit::Skip;
        }
        Admit::Send {
            patch: None,
            carried,
        }
    }
}

struct Watch<'a> {
    host: &'a HostHandle,
    out: &'a StreamWriter,
    shared: &'a WatchShared,
    pacing: Pacing,
    need: u64,
    sent: u64,
    unsent: Option<Unsent>,
}

impl Watch<'_> {
    async fn run(mut self, mut frames: mpsc::Receiver<FrameHeadPacket>) -> Ended {
        loop {
            self.pacing.take_missed(self.shared);
            if self.shared.exit.get().is_some() {
                return self.finish(&mut frames).await;
            }
            let ask = self.pacing.lagging && !self.pacing.asked;
            tokio::select! {
                biased;
                frame = frames.recv() => match frame {
                    Some((n, head, packet)) => match self.frame(n, head, &packet).await {
                        Step::Go => {}
                        Step::Closed => return Ended::Gone,
                        Step::Failed(err) => return Ended::Failed(err),
                    },
                    None => return self.finish(&mut frames).await,
                },
                () = self.shared.wake.notified() => {}
                // Credit for the chunk that did not fit, not a byte (T4).
                credit = self.out.wait_credit(self.need), if ask => {
                    if credit.is_err() {
                        return Ended::Gone;
                    }
                    self.pacing.asked = true;
                    let pane_id = self.pacing.pane_id;
                    let _ = self.host.with(move |h| {
                        if let Some(p) = h.panes.get_mut(&pane_id) {
                            ask_full_frame(pane_id, p);
                        }
                    });
                }
            }
        }
    }

    async fn finish(&mut self, frames: &mut mpsc::Receiver<FrameHeadPacket>) -> Ended {
        let Some(&exit_code) = self.shared.exit.get() else {
            return Ended::Gone;
        };
        while let Ok((n, head, packet)) = frames.try_recv() {
            match self.frame(n, head, &packet).await {
                Step::Go => {}
                Step::Closed => return Ended::Gone,
                Step::Failed(err) => return Ended::Failed(err),
            }
        }
        self.pacing.take_missed(self.shared);
        if !(self.pacing.waiting_full || self.pacing.lagging) {
            return Ended::Exit(exit_code);
        }
        let missed = self
            .shared
            .missed_full
            .lock()
            .ok()
            .and_then(|mut kept| kept.take());
        let last = [self.unsent.take(), missed]
            .into_iter()
            .flatten()
            .max_by_key(|(n, _, _)| *n)
            .filter(|(n, _, _)| *n > self.sent);
        if let Some((_, head, packet)) = last {
            let carried = self
                .pacing
                .own_seq
                .max(own_seq(head.last_input_seq, self.pacing.conn));
            let patch = (carried != 0 && carried != head.last_input_seq).then_some(carried);
            match output_chunks(&packet, patch, self.limit()) {
                Ok(chunks) => {
                    for chunk in chunks {
                        if self.out.write(chunk).await.is_err() {
                            return Ended::Gone;
                        }
                    }
                }
                Err(FrameError::TooLarge(err)) => return Ended::Failed(too_large(&err)),
                Err(FrameError::Bad(err)) => {
                    tracing::warn!(pane = %self.pacing.pane_id, "last frame not sent on the bus: {err}");
                }
            }
        }
        Ended::Exit(exit_code)
    }

    fn limit(&self) -> usize {
        usize::try_from(self.out.window()).map_or(MAX_CHUNK, |window| window.min(MAX_CHUNK))
    }

    /// Pass frame `n` on or skip it. A frame goes whole or not at all.
    async fn frame(&mut self, n: u64, head: FrameHead, packet: &Bytes) -> Step {
        let (patch, carried) = match self.pacing.admit(self.shared, n, head) {
            Admit::Skip => {
                if self.pacing.lagging {
                    self.shared.tally(super::metrics::FrameTally::skipped);
                }
                return Step::Go;
            }
            Admit::Send { patch, carried } => (patch, carried),
        };
        let chunks = match output_chunks(packet, patch, self.limit()) {
            Ok(chunks) => chunks,
            Err(FrameError::TooLarge(err)) => return Step::Failed(too_large(&err)),
            Err(FrameError::Bad(err)) => {
                tracing::warn!(pane = %self.pacing.pane_id, "frame not sent on the bus: {err}");
                return Step::Go;
            }
        };
        // reconnect-full-frame:<pane>: before a full frame goes to the consumer.
        #[cfg(feature = "failpoints")]
        if head.full {
            failpoint(format!("reconnect-full-frame:{}", self.pacing.pane_id)).await;
        }
        let mut chunks = chunks.into_iter();
        if let Some(first) = chunks.next() {
            let len = first.len();
            match self.out.try_write(first, "").await {
                Ok(true) => {}
                // No credit: lagging, this frame skipped; a full frame is asked for
                // once there is credit for this chunk.
                Ok(false) => {
                    // reconnect-client-lagging:<pane>: lag found, before this frame is skipped.
                    #[cfg(feature = "failpoints")]
                    if !self.pacing.lagging {
                        failpoint(format!("reconnect-client-lagging:{}", self.pacing.pane_id))
                            .await;
                    }
                    self.shared.tally(super::metrics::FrameTally::skipped);
                    self.pacing.skip(0);
                    self.pacing.own_seq = carried;
                    self.need = (len as u64).max(1);
                    if head.full {
                        self.unsent = Some((n, head, packet.clone()));
                    }
                    return Step::Go;
                }
                Err(_) => return Step::Closed,
            }
        }
        for chunk in chunks {
            if self.out.write(chunk).await.is_err() {
                return Step::Closed;
            }
        }
        self.shared.tally(super::metrics::FrameTally::sent);
        self.need = 1;
        self.sent = n;
        Step::Go
    }
}

/// Pass the point `name` if a test set it (a detour to a blocking thread only then).
#[cfg(feature = "failpoints")]
async fn failpoint(name: String) {
    if tilrd_common::fail::armed(&name) {
        tilrd_common::fail::point_async(name).await;
    }
}

#[derive(Debug)]
enum FrameError {
    Bad(String),
    TooLarge(String),
}

impl From<String> for FrameError {
    fn from(err: String) -> Self {
        Self::Bad(err)
    }
}

impl From<&str> for FrameError {
    fn from(err: &str) -> Self {
        Self::Bad(err.into())
    }
}

fn too_large(err: &str) -> BusError {
    BusError::new(codes::TOO_LARGE, format!("pane.output: {err}"))
}

/// The chunks of `pane.output` for a frame packet of a pane process, with
/// `Frame.last_input_seq` set to `patch` if given, each at most `limit` bytes. A
/// frame over it goes as its images first, then the frame without them.
fn output_chunks(
    packet: &Bytes,
    patch: Option<u64>,
    limit: usize,
) -> Result<Vec<Bytes>, FrameError> {
    let flag = *packet.first().ok_or("empty packet")?;
    if patch.is_none() {
        let plain = match flag {
            0 => Some(BytesMut::from(&packet[1..])),
            1 => tilr_bus::Chunk {
                payload: packet.slice(1..),
                content_encoding: tilr_bus::codec::ENCODING_ZSTD.into(),
            }
            .bytes()
            .ok()
            .map(BytesMut::from),
            other => return Err(format!("unknown packet flag {other}").into()),
        };
        if let Some(mut plain) = plain
            && plain.first() == Some(&SERVER_MESSAGE_FRAME_TAG)
            && plain.len() <= limit
        {
            plain[0] = PANE_OUTPUT_FRAME_TAG;
            return Ok(vec![plain.freeze()]);
        }
    }
    let message = tilr_proto::decode::<ServerMessage>(packet)
        .map_err(|err| FrameError::Bad(err.to_string()))?;
    let Some(server_message::Msg::Frame(frame)) = message.msg else {
        return Err("not a frame".into());
    };
    let mut frame = pane::Frame::decode(frame.encode_to_vec().as_slice())
        .map_err(|err| FrameError::Bad(format!("frame: {err}")))?;
    if let Some(seq) = patch {
        frame.last_input_seq = seq;
    }
    let mut chunks = Vec::new();
    let whole = pane::PaneOutput {
        output: Some(pane::pane_output::Output::Frame(Box::new(frame))),
    };
    if whole.encoded_len() <= limit {
        chunks.push(Bytes::from(whole.encode_to_vec()));
        return Ok(chunks);
    }
    let Some(pane::pane_output::Output::Frame(mut frame)) = whole.output else {
        unreachable!("built as a frame");
    };
    let mut batch: Vec<pane::Image> = Vec::new();
    let mut size = 0;
    for image in std::mem::take(&mut frame.images) {
        let len = image.encoded_len() + 8;
        if len > limit {
            tracing::warn!(
                image = image.id,
                bytes = len,
                limit,
                "an image over the largest chunk of pane.output left out of a frame"
            );
            continue;
        }
        if size + len > limit && !batch.is_empty() {
            chunks.push(images_chunk(std::mem::take(&mut batch)));
            size = 0;
        }
        size += len;
        batch.push(image);
    }
    if !batch.is_empty() {
        chunks.push(images_chunk(batch));
    }
    let rest = pane::PaneOutput {
        output: Some(pane::pane_output::Output::Frame(frame)),
    };
    let len = rest.encoded_len();
    if len > limit {
        return Err(FrameError::TooLarge(format!(
            "a frame of {len} bytes without its images is over the largest chunk of the stream ({limit} bytes: its window, at most max_frame)"
        )));
    }
    chunks.push(Bytes::from(rest.encode_to_vec()));
    Ok(chunks)
}

fn images_chunk(images: Vec<pane::Image>) -> Bytes {
    Bytes::from(
        pane::PaneOutput {
            output: Some(pane::pane_output::Output::Images(pane::FrameImages {
                images,
            })),
        }
        .encode_to_vec(),
    )
}

// ---------------------------------------------------------------------------
// pane.read
// ---------------------------------------------------------------------------

type TextWait = (u64, oneshot::Receiver<Result<pane::ReadReply, BusError>>);

fn request_text(
    h: &mut Host,
    pane_id: PaneId,
    history: u32,
    call: u64,
) -> Result<TextWait, BusError> {
    let Some(p) = h.panes.get(&pane_id) else {
        return Err(no_such_pane(&pane_id.to_string()));
    };
    let id = next_token();
    let mut packet = Vec::with_capacity(13);
    packet.push(link::READ_TEXT);
    packet.extend_from_slice(&id.to_le_bytes());
    packet.extend_from_slice(&history.to_le_bytes());
    let _ = p.to_pane.send((packet.into(), None));
    let (tx, rx) = oneshot::channel();
    h.st.reads.insert(
        id,
        ReadWait {
            pane: pane_id,
            call,
            reply: tx,
        },
    );
    Ok((id, rx))
}

type ReadStart = (PaneId, TextWait, Option<watch::Receiver<Change>>);

fn start_read(
    h: &mut Host,
    access: &Access,
    named: &str,
    history: u32,
    wait: bool,
    call: u64,
) -> Result<ReadStart, BusError> {
    let pane_id = accessible_pane(h, access, named)?;
    let change = wait.then(|| {
        let (change, calls) =
            h.st.changes
                .entry(pane_id)
                .or_insert_with(|| (watch::channel(Change::default()).0, HashSet::new()));
        calls.insert(call);
        change.subscribe()
    });
    let text = request_text(h, pane_id, history, call)?;
    Ok((pane_id, text, change))
}

fn end_read(h: &mut Host, call: u64) {
    let st = &mut h.st;
    st.reads.retain(|_, wait| wait.call != call);
    st.changes.retain(|_, (_, calls)| {
        calls.remove(&call);
        !calls.is_empty()
    });
}

fn read_handler(serve: &Serve) -> Handler {
    let serve = serve.clone();
    Handler::unary(move |request: Request| {
        let wants_json = wants_json(&request);
        let call = next_token();
        let guard = OnDrop {
            host: serve.host.clone(),
            f: Some(move |h: &mut Host| end_read(h, call)),
        };
        let deadline = request.deadline;
        let host = serve.host.clone();
        let caller = Caller::of(&request);
        let started =
            json::decode::<pane::ReadRequest>(wants_json, &request.method, &request.payload).map(
                |request| {
                    let named = request.pane_id.clone();
                    let history = request.history_lines.min(MAX_HISTORY);
                    let wait = request.since_seq.is_some();
                    let for_targets = named.clone();
                    let asked = run(
                        &serve,
                        caller,
                        move |h, _| named_target(h, &for_targets),
                        move |h, _, access| start_read(h, access, &named, history, wait, call),
                    );
                    (request, history, asked)
                },
            );
        async move {
            let _guard = guard;
            let (request, history, asked) = started?;
            let (pane_id, (id, text), change) = asked.await??;
            let first = text_of(&host, deadline, id, text, None).await?;
            let answer = match change {
                None => first,
                Some(change) => {
                    #[cfg(feature = "failpoints")]
                    {
                        const SNAPSHOT_READY: &str = "bus-pane-read-snapshot-ready";
                        if tilrd_common::fail::armed(SNAPSHOT_READY) {
                            tilrd_common::fail::point_async(SNAPSHOT_READY.into()).await;
                        }
                    }
                    let wait = Wait {
                        host: &host,
                        deadline,
                        pane_id,
                        history,
                        call,
                    };
                    wait.for_change(&request, first, change).await
                }
            };
            fits(json::reply(wants_json, &answer))
        }
    })
}

fn text_too_large() -> BusError {
    BusError::new(
        codes::TOO_LARGE,
        "pane.read: the screen as text is over max_frame",
    )
}

fn fits(reply: Reply) -> Result<Reply, BusError> {
    if reply.payload.len() > MAX_CHUNK {
        return Err(text_too_large());
    }
    Ok(reply)
}

/// How long a text request may wait for the pane process: what the call has
/// left before its deadline, less [`DEADLINE_MARGIN`], or [`TEXT_WAIT`] without
/// a deadline; never past the end of a `since_seq` wait (`wait_left`).
fn text_wait(deadline_left: Option<Duration>, wait_left: Option<Duration>) -> Duration {
    let wait = deadline_left.map_or(TEXT_WAIT, |left| left.saturating_sub(DEADLINE_MARGIN));
    wait_left.map_or(wait, |left| wait.min(left))
}

async fn text_of(
    host: &HostHandle,
    deadline: Option<std::time::Instant>,
    id: u64,
    text: oneshot::Receiver<Result<pane::ReadReply, BusError>>,
    until: Option<Instant>,
) -> Result<pane::ReadReply, BusError> {
    let wait = text_wait(
        deadline.map(|deadline| deadline.saturating_duration_since(std::time::Instant::now())),
        until.map(|until| until.saturating_duration_since(Instant::now())),
    );
    match tokio::time::timeout(wait, text).await {
        Ok(Ok(reply)) => {
            let reply = reply?;
            if reply.encoded_len() > MAX_CHUNK {
                return Err(text_too_large());
            }
            Ok(reply)
        }
        Ok(Err(_)) => Err(gone()),
        Err(_) => {
            let _ = host.with(move |h| {
                h.st.reads.remove(&id);
            });
            Err(BusError::unavailable(
                "pane.read: the pane process did not answer",
            ))
        }
    }
}

struct Wait<'a> {
    host: &'a HostHandle,
    deadline: Option<std::time::Instant>,
    pane_id: PaneId,
    history: u32,
    call: u64,
}

impl Wait<'_> {
    /// T9: the first text after `since_seq`, or the last one when the program ended
    /// or the wait is over.
    async fn for_change(
        &self,
        request: &pane::ReadRequest,
        mut latest: pane::ReadReply,
        mut change: watch::Receiver<Change>,
    ) -> pane::ReadReply {
        let since = request.since_seq.unwrap_or(0);
        let mut wait = request.wait_ms.map_or(MAX_WAIT, |ms| {
            Duration::from_millis(u64::from(ms)).min(MAX_WAIT)
        });
        if let Some(deadline) = self.deadline {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            wait = wait.min(left.saturating_sub(DEADLINE_MARGIN));
        }
        let until = Instant::now() + wait;
        loop {
            if latest.seq > since || !latest.alive {
                return latest;
            }
            if let Some(exit_code) = change.borrow().exit {
                latest.alive = false;
                latest.exit_code = Some(exit_code);
                return latest;
            }
            if Instant::now() >= until {
                return latest;
            }
            tokio::select! {
                changed = change.changed() => {
                    if changed.is_err() {
                        return latest;
                    }
                }
                () = tokio::time::sleep_until(until) => return latest,
            }
            if change.borrow().exit.is_some() {
                continue;
            }
            let (pane_id, history, call) = (self.pane_id, self.history, self.call);
            let asked = match self
                .host
                .queue(move |h| request_text(h, pane_id, history, call))
            {
                Ok(asked) => asked.await.ok(),
                Err(_) => None,
            };
            if let Some(Ok((id, text))) = asked
                && let Ok(text) = text_of(self.host, self.deadline, id, text, Some(until)).await
            {
                if text.alive {
                    latest = text;
                } else {
                    latest.alive = false;
                    latest.exit_code = text.exit_code;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Declined its own reload: the sessions of the callers from before end as
    /// if `bus.connection_ended` had come for each, their numbered identities
    /// kept as disconnected ones (expiring in an hour), nothing left behind.
    #[tokio::test]
    async fn sessions_end_when_the_provider_carries_on_after_a_reload() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut h = Host::new(HostHandle(tx), Vec::new(), None, Arc::default());
        for (conn, numbered) in [(5, "numbered-a"), (6, "")] {
            h.st.sessions.insert(
                conn,
                Session {
                    numbered: numbered.into(),
                    plain: format!("bus:{conn}"),
                    next_plain: 0,
                },
            );
        }
        sessions_end_with_reload(&mut h);
        assert!(h.st.sessions.is_empty());
        assert!(h.input_retention.disconnected.contains_key("numbered-a"));
        assert!(!h.input_retention.disconnected.contains_key(""));
    }

    #[test]
    fn the_text_after_a_change_is_waited_for_within_the_reads_wait() {
        let s = Duration::from_secs;
        // No deadline: TEXT_WAIT, but not past the end of a `since_seq` wait.
        assert_eq!(text_wait(None, None), TEXT_WAIT);
        assert_eq!(text_wait(None, Some(s(1))), s(1));
        assert_eq!(text_wait(None, Some(Duration::ZERO)), Duration::ZERO);
        assert_eq!(text_wait(None, Some(s(30))), TEXT_WAIT);
        // A deadline: what is left of it less the margin, the wait's end still a cap.
        assert_eq!(text_wait(Some(s(10)), None), s(10) - DEADLINE_MARGIN);
        assert_eq!(text_wait(Some(s(10)), Some(s(2))), s(2));
        assert_eq!(text_wait(Some(s(2)), Some(s(10))), s(2) - DEADLINE_MARGIN);
        assert_eq!(text_wait(Some(DEADLINE_MARGIN), None), Duration::ZERO);
        assert_eq!(
            text_wait(None, Some(Duration::from_millis(300))),
            Duration::from_millis(300)
        );
    }

    #[test]
    fn own_seqs_are_told_apart_by_connection() {
        assert_eq!(own_seq((7 << 32) + 1, 7), (7 << 32) + 1);
        assert_eq!(own_seq((7 << 32) + 1, 8), 0);
        assert_eq!(own_seq(0, 0), 0);
    }

    #[test]
    fn numbered_identities_differ_by_identity_and_client_id() {
        assert_eq!(numbered_identity("owner", ""), "");
        let a = numbered_identity("owner", "c1");
        assert_ne!(a, numbered_identity("owner", "c2"));
        assert_ne!(a, numbered_identity("token:x", "c1"));
        assert_eq!(a, numbered_identity("owner", "c1"));
    }

    #[test]
    fn a_sandboxed_profiles_env_stays_out_of_the_pane_process() {
        let mut snapshot = Snapshot::default();
        snapshot.env.insert("API_TOKEN".into(), "tok-123".into());
        let env = || vec![(OsString::from("API_TOKEN"), OsString::from("tok-123"))];
        let (plain, none) = env_and_sandbox(Some(&snapshot), env());
        assert_eq!(plain, env());
        assert!(none.is_none());
        snapshot.sandbox = Some(crate::profile::SandboxSpec {
            network: crate::profile::Network::Client,
            ..crate::profile::SandboxSpec::default()
        });
        let (boxed, request) = env_and_sandbox(Some(&snapshot), env());
        assert!(boxed.is_empty(), "{boxed:?}");
        let request = request.expect("a sandbox request");
        assert_eq!(
            request.env,
            [("API_TOKEN".to_owned(), "tok-123".to_owned())]
        );
        assert_eq!(request.network, crate::sandbox::Network::Client);
    }

    #[test]
    fn the_start_path_refuses_a_sandbox_it_does_not_apply() {
        let features = crate::sandbox::Features { landlock_abi: 6 };
        assert_eq!(applies(None, Ok(features)), Ok(None));
        assert_eq!(applies(None, Err("none".into())), Ok(None));
        let request = crate::sandbox::Request {
            read_write: vec!["/w".into()],
            ..crate::sandbox::Request::default()
        };
        let handover = applies(Some(request.clone()), Ok(features))
            .unwrap()
            .expect("a handover");
        assert_eq!(handover.request, request);
        let refused = applies(Some(request), Err("no sandbox here".into())).unwrap_err();
        assert_eq!(refused.code, codes::HANDLER_ERROR);
        assert_eq!(
            refused.message,
            "create pane: this server cannot apply a sandbox"
        );
    }

    fn frame_packet(frame: tilr_proto::Frame) -> Bytes {
        tilr_proto::encode(&ServerMessage::from(server_message::Msg::Frame(frame)))
    }

    fn frame(rows: usize, last_input_seq: u64) -> tilr_proto::Frame {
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
                        text: format!("row {y} {}", "x".repeat(60)),
                        ..Default::default()
                    }],
                })
                .collect(),
            last_input_seq,
            ..Default::default()
        }
    }

    fn decoded(chunk: &Bytes) -> pane::PaneOutput {
        pane::PaneOutput::decode(chunk.as_ref()).unwrap()
    }

    #[test]
    fn a_frame_goes_on_the_bus_as_the_pane_encoded_it() {
        for rows in [1, 50] {
            // Small: a plain packet; large: compressed by the pane process.
            let original = frame(rows, 5);
            let packet = frame_packet(original.clone());
            assert_eq!(packet[0], u8::from(rows > 1), "flag of {rows} rows");
            // A chunk is plain bytes, decompressed if the pane compressed it, and
            // goes with no content encoding: on the bus,
            // `bus_terminal::the_pane_methods_are_provided_by_the_pane_provider`.
            let chunks = output_chunks(&packet, None, MAX_CHUNK).unwrap();
            assert_eq!(chunks.len(), 1);
            // The bytes of the frame are the pane's: only the outer tag differs.
            let plain = tilr_proto::decode::<ServerMessage>(&packet)
                .unwrap()
                .encode_to_vec();
            assert_eq!(&chunks[0][1..], &plain[1..]);
            let Some(pane::pane_output::Output::Frame(frame)) = decoded(&chunks[0]).output else {
                panic!("a frame");
            };
            assert_eq!(frame.encode_to_vec(), original.encode_to_vec());
        }
    }

    #[test]
    fn a_frame_after_lag_carries_the_consumers_seq() {
        let packet = frame_packet(frame(3, 9));
        let chunks = output_chunks(&packet, Some(42), MAX_CHUNK).unwrap();
        let Some(pane::pane_output::Output::Frame(frame)) = decoded(&chunks[0]).output else {
            panic!("a frame");
        };
        assert_eq!((frame.last_input_seq, frame.seq), (42, 7));
    }

    #[test]
    fn a_frame_over_max_frame_sends_its_images_first() {
        let image = |id| tilr_proto::Image {
            id,
            generation: 1,
            width: 1,
            height: 1,
            png: vec![id as u8; 6 << 20].into(),
        };
        let mut big = frame(2, 0);
        // Three images of 6 MiB: two chunks of images, then the frame; one of
        // 17 MiB is left out.
        big.images = vec![image(1), image(2), image(3)];
        big.images.push(tilr_proto::Image {
            png: vec![0; 17 << 20].into(),
            ..image(4)
        });
        let chunks = output_chunks(&frame_packet(big), None, MAX_CHUNK).unwrap();
        let outputs: Vec<_> = chunks.iter().map(decoded).collect();
        let ids: Vec<Vec<u32>> = outputs
            .iter()
            .map(|output| match &output.output {
                Some(pane::pane_output::Output::Images(images)) => {
                    images.images.iter().map(|image| image.id).collect()
                }
                Some(pane::pane_output::Output::Frame(frame)) => {
                    assert!(frame.images.is_empty());
                    Vec::new()
                }
                None => panic!("empty output"),
            })
            .collect();
        assert_eq!(ids, [vec![1, 2], vec![3], vec![]]);
        assert!(chunks.iter().all(|chunk| chunk.len() <= MAX_CHUNK));
    }

    #[test]
    fn a_frame_is_split_to_the_streams_window() {
        let image = |id| tilr_proto::Image {
            id,
            generation: 1,
            width: 1,
            height: 1,
            png: vec![id as u8; 40 << 10].into(),
        };
        // A 64 KiB window: the images go in chunks of it, then the frame.
        let window = 64 << 10;
        let mut framed = frame(2, 0);
        framed.images = vec![image(1), image(2), image(3)];
        let chunks = output_chunks(&frame_packet(framed), None, window).unwrap();
        assert_eq!(chunks.len(), 4);
        assert!(chunks.iter().all(|chunk| chunk.len() <= window));
        assert!(matches!(
            decoded(&chunks[3]).output,
            Some(pane::pane_output::Output::Frame(_))
        ));
        // A frame of text over the window cannot go: too_large, not skipped.
        let err = output_chunks(&frame_packet(frame(50, 0)), None, 1 << 10).unwrap_err();
        assert!(matches!(err, FrameError::TooLarge(_)), "{err:?}");
    }

    /// What a stream's task passes on of the frames in its queue, the queue
    /// filled by [`Watcher::offer`] as the observer does: frame numbers sent.
    fn drain(
        pacing: &mut Pacing,
        shared: &WatchShared,
        frames: &mut mpsc::Receiver<FrameHeadPacket>,
        sent: &mut Vec<(u64, bool)>,
    ) {
        pacing.take_missed(shared);
        while let Ok((n, head, _)) = frames.try_recv() {
            if let Admit::Send { .. } = pacing.admit(shared, n, head) {
                sent.push((n, head.full));
            }
        }
    }

    #[test]
    fn a_full_frame_queued_before_a_missed_frame_does_not_end_the_lag() {
        let conn = 1;
        let shared = Arc::new(WatchShared::default());
        let (feed, mut frames) = mpsc::channel(FEED);
        let watcher = Watcher {
            token: 0,
            viewer: pane::Viewer::default(),
            feed,
            shared: Arc::clone(&shared),
            conn,
        };
        let full = FrameHead {
            full: true,
            last_input_seq: 0,
        };
        let delta = FrameHead::default();
        let packet = Bytes::new();
        let mut pacing = Pacing::new(PaneId::nil(), conn);
        let mut sent = Vec::new();
        // The stream starts: its full frame 1, then a delta.
        watcher.offer(full, &packet);
        watcher.offer(delta, &packet);
        drain(&mut pacing, &shared, &mut frames, &mut sent);
        // The task waits for credit: its queue fills with full frame 3 and
        // deltas 4..=18, delta 19 does not fit.
        watcher.offer(full, &packet);
        for _ in 4..=19 {
            watcher.offer(delta, &packet);
        }
        drain(&mut pacing, &shared, &mut frames, &mut sent);
        // Frame 3 went, yet it is older than the missed 19: still lagging, and
        // a full frame is to be asked for.
        assert!(pacing.lagging && !pacing.asked);
        // Delta 20 does not go on the screen of 3; the full frame 21 asked for
        // ends the lag.
        watcher.offer(delta, &packet);
        watcher.offer(full, &packet);
        watcher.offer(delta, &packet);
        drain(&mut pacing, &shared, &mut frames, &mut sent);
        assert!(!pacing.lagging);
        assert_eq!(
            sent,
            [(1, true), (2, false), (3, true), (21, true), (22, false)]
        );
        // Each delta sent follows the frame sent before it.
        for pair in sent.windows(2) {
            assert!(pair[1].1 || pair[1].0 == pair[0].0 + 1, "{sent:?}");
        }
    }

    #[test]
    fn a_text_reply_over_max_frame_as_json_is_too_large() {
        // Control characters: a byte each in protobuf, six in JSON.
        let text = pane::ReadReply {
            lines: vec!["\u{1}".repeat(4 << 20)],
            ..Default::default()
        };
        assert!(text.encoded_len() <= MAX_CHUNK);
        assert!(fits(Reply::encode(&text)).is_ok());
        let err = fits(Reply::new(text.to_json().to_string())).unwrap_err();
        assert_eq!(
            (err.code.as_str(), err.message.as_str()),
            (
                codes::TOO_LARGE,
                "pane.read: the screen as text is over max_frame"
            )
        );
    }

    use crate::profile::test_support::{Scratch, write};
    use std::path::Path;

    /// A profiles directory in `tree` holding `files` (mode 0600).
    fn dir_with(tree: &Scratch, files: &[(&str, &str)]) -> PathBuf {
        let dir = tree.dir("profiles");
        for (name, text) in files {
            write(&dir, name, text, 0o600);
        }
        dir
    }

    fn request(profile: &str, command: &[&str], cwd: &str) -> CreateRequest {
        CreateRequest {
            profile: profile.into(),
            command: command.iter().map(|s| (*s).to_owned()).collect(),
            cwd: cwd.into(),
            ..CreateRequest::default()
        }
    }

    fn resolve(
        tree: &Scratch,
        dir: &Path,
        request: &CreateRequest,
    ) -> Result<Option<Resolved>, BusError> {
        resolve_in(Some(dir), tree.home(), request, false)
    }

    fn err(tree: &Scratch, dir: &Path, request: &CreateRequest) -> String {
        resolve(tree, dir, request).unwrap_err().message
    }

    #[test]
    fn no_profile_is_left_to_pane_create() {
        let tree = Scratch::new();
        let dir = dir_with(&tree, &[]);
        assert_eq!(resolve(&tree, &dir, &request("", &["x"], "")), Ok(None));
    }

    #[test]
    fn a_bad_name_is_refused_before_any_file_is_touched() {
        let tree = Scratch::new();
        let dir = dir_with(&tree, &[]);
        for name in ["../server", "/etc/passwd", ".hidden", "a/b"] {
            assert_eq!(
                err(&tree, &dir, &request(name, &[], "")),
                format!("create pane: bad profile name: {name}")
            );
        }
        // Even where there is no directory at all.
        let gone = dir.join("absent");
        assert_eq!(
            err(&tree, &gone, &request("a/b", &[], "")),
            "create pane: bad profile name: a/b"
        );
        assert_eq!(
            err(&tree, &gone, &request("nope", &[], "")),
            "create pane: no such profile: nope"
        );
    }

    #[test]
    fn an_unknown_or_invalid_profile_is_bad_request_with_its_file() {
        let tree = Scratch::new();
        let dir = dir_with(&tree, &[("bad.toml", "comand = []")]);
        assert_eq!(
            err(&tree, &dir, &request("nope", &[], "")),
            "create pane: no such profile: nope"
        );
        let text = err(&tree, &dir, &request("bad", &[], ""));
        assert!(text.starts_with("create pane: profile bad: "), "{text}");
        assert!(
            text.contains("bad.toml") && text.contains("comand"),
            "{text}"
        );
        let error = resolve(&tree, &dir, &request("bad", &[], "")).unwrap_err();
        assert_eq!(error.code, tilr_bus::codes::BAD_REQUEST);
    }

    #[test]
    fn the_request_wins_and_the_profiles_environment_stays() {
        let tree = Scratch::new();
        let other = tree.dir("other");
        let work = tree.dir("work");
        let text = format!(
            "command = [\"/bin/sh\"]\ncwd = \"{}\"\n[env]\nGREETING = \"hi\"",
            work.display()
        );
        let dir = dir_with(&tree, &[("demo.toml", &text)]);
        // Nothing in the request: the profile's.
        let plain = resolve(&tree, &dir, &request("demo", &[], ""))
            .unwrap()
            .unwrap();
        assert_eq!(plain.command, ["/bin/sh"]);
        assert_eq!(plain.cwd.as_deref(), Some(work.as_path()));
        assert_eq!(plain.env, [("GREETING".to_owned(), "hi".to_owned())]);
        assert_eq!(plain.snapshot.name, "demo");
        // The request's command and an existing directory win.
        let given = resolve(
            &tree,
            &dir,
            &request("demo", &["/bin/bash", "--norc"], other.to_str().unwrap()),
        )
        .unwrap()
        .unwrap();
        assert_eq!(given.command, ["/bin/bash", "--norc"]);
        assert_eq!(given.cwd.as_deref(), Some(other.as_path()));
        assert_eq!(given.env, plain.env);
        assert_eq!(given.snapshot, plain.snapshot);
        // A directory that does not exist falls back to the profile's.
        let missing = resolve(&tree, &dir, &request("demo", &[], "/no/such/directory"))
            .unwrap()
            .unwrap();
        assert_eq!(missing.cwd.as_deref(), Some(work.as_path()));
    }

    #[test]
    fn a_profile_without_a_directory_falls_back_to_home() {
        let tree = Scratch::new();
        let dir = dir_with(&tree, &[("demo.toml", "cwd = \"/no/such/directory\"")]);
        let resolved = resolve(&tree, &dir, &request("demo", &[], ""))
            .unwrap()
            .unwrap();
        assert!(resolved.command.is_empty());
        assert_eq!(resolved.cwd, None);
    }

    #[test]
    fn prepare_create_refuses_a_sandbox_it_cannot_enforce() {
        let tree = Scratch::new();
        let dir = dir_with(
            &tree,
            &[(
                "box.toml",
                "command = [\"/bin/sh\"]\n[sandbox]\nread_write = [\"~/w\"]",
            )],
        );
        let boxed = request("box", &["/bin/sh", "-c", "true"], "");
        assert_eq!(
            err(&tree, &dir, &boxed),
            "create pane: profile box asks for a sandbox, which this server cannot enforce"
        );
        // A server that can enforce it resolves the profile, its sandbox kept.
        let resolved = resolve_in(Some(&dir), tree.home(), &boxed, true)
            .unwrap()
            .unwrap();
        assert!(resolved.snapshot.sandbox.is_some());
    }
}
