//! Supervisor: serves the clients of `tilr.v1` and the bus. The panes are
//! the pane provider's (the bus instance that holds `pane`): a `tilr.v1`
//! client's pane messages are forwarded to it ([`bus::forward`]).
//!
//! All state lives in one actor task ([`Supervisor::run`]); connection tasks
//! only talk to it through [`Event`]s.
//!
//! The supervisor can replace itself with the executable on disk and keep
//! its listeners and bus instances; see [`crate::reload`].

use std::collections::HashMap;
use std::ffi::OsString;
use std::net::SocketAddr;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use tilr_proto::{
    ClientMessage, ClipboardAck, ClipboardPut, ClipboardWrite, Error as ProtoError, HelloAck,
    HostEvent, InstanceState, PROTOCOL_VERSION, Pong, ServerMessage, SupervisorState,
    client_message::Msg, close, server_message,
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream, UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Interval, MissedTickBehavior};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use uuid::Uuid;

use crate::metrics::{self, ClientDrop};
use crate::outbox::{self, Outgoing, ToClient};
#[cfg(feature = "panes")]
use crate::shell;
use crate::{
    agent, auth, clipboard, cloud, exec, files, host, identity, local, private, reload, socks,
};

/// The bus broker (`tilr.bus.v1`), beside `tilr.v1` until `remove-tilr-v1`. A
/// child of this module so the core's methods (`bus/core/*.rs`) reach the
/// supervisor's state and paths without changes here; `crate::bus` names it.
#[path = "bus/mod.rs"]
pub(crate) mod bus;

/// Bound both packet metadata and payload retained by a pending Hello.
const HELLO_QUEUE_PACKETS: usize = 128;
const HELLO_QUEUE_BYTES: usize = crate::pane_env::MAX_PACKET;
/// Pings sent to a client within the time it may stay silent, so that one
/// lost ping does not cost the connection.
const PINGS_PER_TIMEOUT: u32 = 3;
/// How long closing a connection may take: the close frame going out, and
/// the client's answer coming back. A connection that does not close in time
/// is reset, and whatever it still held for the client is thrown away.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);
/// How long a connection may take from accept to an open WebSocket (or a
/// SOCKS or metrics request): one that connects and says nothing, or sends
/// its request a byte at a time, is closed then, and holds no descriptor
/// longer.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a main-protocol connection may take from its open WebSocket to
/// its `Hello`, whatever the client timeout (which may be off): one that
/// never greets is closed then (checked on every [`LAG_TICK`]).
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
/// Unsent bytes the kernel holds for a client before the writer waits
/// (`TCP_NOTSENT_LOWAT`): what a slow client is behind on stays in its queue,
/// where frames can still be skipped, instead of in the socket. On a lossy
/// network TCP sends a segment or two per round trip, so every few KB held
/// there are seconds of delay; a fast network takes it as soon as it is
/// written.
const UNSENT_LIMIT: libc::c_int = 4 * 1024;
/// Feature name for the shared clipboard, see `HelloAck.features`.
const FEATURE_CLIPBOARD: &str = "clipboard";
/// Feature name for the files protocol, see `HelloAck.features`.
const FEATURE_FILES: &str = "files";
/// Feature name for `HostEvent`, see `HelloAck.features`.
const FEATURE_HOST_EVENTS: &str = "host-events";
/// What a client lists in `Hello.features` to be sent `ClipboardWrite`.
const FEATURE_CLIPBOARD_WRITE: &str = "clipboard-write";
/// Feature name for SSH agent forwarding, see `HelloAck.features`.
const FEATURE_AGENT: &str = "agent";
/// Feature name for Exec, see `HelloAck.features`.
const FEATURE_EXEC: &str = "exec";
/// How long a reload waits for what its clients were last sent (the ends of
/// their execs) to be written out before the connections go.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(1);
/// How often the event loop's lag is measured (`tilrd_supervisor_loop_lag_seconds`).
const LAG_TICK: Duration = Duration::from_secs(1);
/// How long a scrape of `/metrics` waits for the event loop.
const METRICS_TIMEOUT: Duration = Duration::from_secs(5);

type ClientId = u64;
/// Made up when the pane is created; on the wire in its text form.
type PaneId = Uuid;
enum Event {
    #[cfg(feature = "failpoints")]
    TestHelloExpired {
        id: ClientId,
        signal: TcpStream,
    },
    ClientConnected {
        id: ClientId,
        addr: Peer,
        /// Came in on the Unix socket: this user's, no token asked.
        local: bool,
        tx: ToClient,
        /// Ends the connection.
        close: mpsc::UnboundedSender<Closing>,
    },
    ClientPacket {
        id: ClientId,
        packet: Bytes,
        /// When the connection's task read it.
        received: Instant,
    },
    /// The connection ended: closed by the client or the network, or by its
    /// task for `why`.
    ClientGone {
        id: ClientId,
        why: Option<ClientDrop>,
    },
    /// The answer to a files request, worked out off the actor.
    Files(files::Output),
    /// What the agent's tasks report, see [`crate::agent`].
    Agent(agent::Output),
    /// What the tasks of execs report, see [`crate::exec`].
    Exec(exec::Output),
    /// A program in a pane asks the clients watching it for something, see
    /// [`crate::host`]. `reply` gets how many clients it went to.
    Host {
        request: host::Request,
        reply: oneshot::Sender<Result<usize, String>>,
    },
    /// The once-a-second tick that measures how late events are handled;
    /// it was due at this instant.
    Tick(Instant),
    /// A scrape of `/metrics` asks for the counters.
    Metrics {
        reply: oneshot::Sender<metrics::Snapshot>,
    },
    /// Replace the supervisor and every pane process with the executable on
    /// disk.
    Reload,
    Shutdown,
    /// A request of the bus core, run on this task (see [`bus::core`]).
    Core(bus::CoreCmd),
    /// A client's `tilr.v1` forwarding is ready: its `HelloAck` goes out.
    Forwarded(bus::forward::Ready),
}

/// Where a connection comes from.
#[derive(Clone, Copy)]
enum Peer {
    Tcp(SocketAddr),
    /// The Unix socket; the client's pid, if the system says.
    Unix(Option<i32>),
}

impl std::fmt::Display for Peer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Tcp(addr) => write!(f, "{addr}"),
            Self::Unix(Some(pid)) => write!(f, "unix (pid {pid})"),
            Self::Unix(None) => write!(f, "unix"),
        }
    }
}

type ReceivedPacket = (Bytes, Instant);

struct PendingHello {
    ack: HelloAck,
    /// Its forwarding (`bus::forward`) is not ready yet.
    forwarding: bool,
    packets: Vec<ReceivedPacket>,
    queued_bytes: usize,
}

struct Client {
    tx: ToClient,
    close: mpsc::UnboundedSender<Closing>,
    addr: Peer,
    /// Came in on the Unix socket.
    local: bool,
    /// When its WebSocket opened: one that has not said `Hello`
    /// [`HELLO_TIMEOUT`] later is closed.
    connected: Instant,
    /// Said `Hello` with the protocol version this server speaks. Nothing
    /// else is taken from the client before that.
    greeted: bool,
    input_identity: String,
    hello_pending: Option<PendingHello>,
    /// Announced "host-events" in `Hello.features`: it is sent `HostEvent`s.
    host_events: bool,
    /// Announced "agent" in `Hello.features`: it can serve the SSH agent.
    agent: bool,
    /// Announced "clipboard-write" in `Hello.features`: it is sent the
    /// copies made in the panes it watches.
    clipboard_write: bool,
    /// `Hello.client_id`, `client_name` and `token`.
    client_id: String,
    name: String,
    token: String,
    /// Its pane messages go to the holder of `pane` (`bus::forward`).
    forward: Option<bus::forward::Forward>,
    /// The forwardings of the older connections it superseded, until its own
    /// bus connection supersedes theirs.
    superseded: Vec<bus::forward::Forward>,
}

/// How a connection is to end, as its writer is told.
enum Closing {
    /// Write out what is queued (a refusal), then close.
    Flush,
    /// Close at once, whatever is queued, with this code and reason.
    Now(u16, &'static str),
}

/// Why the supervisor forgets a client.
#[derive(Clone, Copy)]
enum Gone {
    /// Its connection ended.
    Disconnected,
    /// Turned away (see [`Supervisor::refuse`]).
    Refused,
    Dropped(ClientDrop),
}

pub struct Options {
    /// The TCP port; `None`: the Unix socket only.
    pub listen: Option<ListenOptions>,
    /// The Unix socket for local clients; `None`: none.
    pub local: Option<LocalOptions>,
    pub allow_origins: Vec<String>,
    pub update_channel: crate::update::Channel,
    pub config_path: Option<PathBuf>,
    /// Ask every client for the access token.
    pub auth: bool,
    /// The `cloudflared` to run for a tunnel.
    pub cloudflared: PathBuf,
    /// `None` turns the shared clipboard off.
    pub clipboard: Option<clipboard::Limits>,
    /// Drop a client nothing was heard from for this long, pings included.
    /// `None` keeps silent clients forever.
    pub client_timeout: Option<Duration>,
    /// Serve the SOCKS proxy, see [`crate::socks`].
    pub socks: bool,
    /// `None` turns the files protocol off, see [`crate::files`].
    pub files: Option<files::Settings>,
    /// Forward the SSH agent of the clients to the panes, see
    /// [`crate::agent`].
    pub agent: bool,
    /// Let clients run programs, see [`crate::exec`].
    pub exec: bool,
}

pub struct ListenOptions {
    pub addr: SocketAddr,
    /// A port that cannot be had stops the server; else it serves the Unix
    /// socket alone.
    pub required: bool,
}

pub struct LocalOptions {
    pub path: PathBuf,
    /// A socket that cannot be taken stops the server; else it serves TCP
    /// alone.
    pub required: bool,
    /// The lock file's descriptor, locked by the `tilr` that started the
    /// server.
    pub lock_fd: Option<RawFd>,
}

/// Who may come in through the listening port, and to what.
struct Door {
    allow_origins: Vec<String>,
    /// The host the server was told to listen on, as a `Host` header may
    /// name it.
    listen_host: String,
    /// The access token; `None` when the server runs without one.
    token: Option<String>,
    /// Whether the SOCKS proxy is served.
    socks: bool,
    /// Where a handshake offering `tilr.bus.v1` goes.
    bus: bus::BrokerHandle,
}

pub fn run(options: Options) -> Result<()> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async move {
            let mut state = reload::take_state()?;
            let handed_over = state
                .as_mut()
                .map(|state| std::mem::take(&mut state.instances))
                .unwrap_or_default();
            // Before anything is made or bound in them, a reload's
            // successor included.
            private::check_start_dirs(
                socket_path(state.as_ref(), options.local.as_ref()).as_deref(),
            )?;
            reload::sweep_stale();
            files::sweep();
            if state.is_some() {
                crate::fail::point("supervisor-resume-live")?;
            } else {
                agent::sweep();
            }
            // A reload keeps what the previous image had: its TCP socket, or
            // none.
            let listener = match &state {
                Some(state) if state.listener >= 0 => {
                    Some(inherit_listener(state.listener).context("take over listener")?)
                }
                Some(_) => None,
                None => match &options.listen {
                    Some(listen) => bind_listener(listen).await?,
                    None => None,
                },
            };
            let listener = listener.map(Arc::new);
            let local = match state.as_ref().and_then(handed_over_socket) {
                Some((fd, lock, path)) => {
                    Some(local::inherit(fd, lock, path).context("take over the Unix socket")?)
                }
                None => match options.local {
                    Some(options) => set_up_local(options)?,
                    None => None,
                },
            };
            if listener.is_none() && local.is_none() {
                anyhow::bail!("nothing to listen on");
            }
            let token = if options.auth {
                Some(
                    auth::token()
                        .context("the access token (start with --no-auth to do without)")?,
                )
            } else {
                tracing::warn!("no authentication: anyone who can reach this server gets a shell");
                None
            };
            if options.socks {
                tracing::info!(
                    "SOCKS proxy on: WebSocket {} and raw SOCKS5 on this port",
                    socks::PATH
                );
            } else {
                tracing::info!("SOCKS proxy off");
            }

            let tunnel = match &listener {
                Some(listener) => {
                    let mut addr = listener.local_addr()?;
                    tracing::info!("listening on ws://{addr}");
                    if addr.ip().is_unspecified() {
                        addr.set_ip(std::net::Ipv4Addr::LOCALHOST.into());
                    }
                    cloud::spawn(cloud::Options {
                        auth: token.is_some(),
                        local: addr,
                        cloudflared: options.cloudflared,
                    })
                }
                None => {
                    tracing::info!("no TCP port: no tilr Cloud tunnel");
                    cloud::Tunnel::off()
                }
            };
            if let Some(local) = &local {
                tracing::info!(path = %local.path().display(), "Unix socket for local clients");
            }

            let (events_tx, events_rx) = mpsc::unbounded_channel();
            let shared_metrics = Arc::new(metrics::Shared::default());
            // Client ids go on from where the server before a reload left
            // them: they make `HelloAck.seq_base`.
            let next_client_id = Arc::new(AtomicU64::new(
                state
                    .as_ref()
                    .map_or(0, |state| state.next_client_id)
                    .max(1),
            ));
            let server_id = identity::server_id();
            // Bus connections take their ids from the same counter.
            let broker = bus::BrokerHandle::new(bus::broker::BrokerOptions {
                authz: bus::default_authorizer(&bus::AuthzConfig {
                    access_token: token.clone(),
                    server_id: server_id.to_string(),
                    state_dir: identity::state_dir(),
                }),
                server_id: server_id.to_string(),
                next_connection_id: Arc::clone(&next_client_id),
                client_timeout: options.client_timeout,
            });
            if let Some(snapshot) = state.as_mut().and_then(|state| state.bus.take()) {
                bus::acl::restore(&broker, snapshot);
            }
            let door = Arc::new(Door {
                allow_origins: options.allow_origins,
                // 0.0.0.0 or :: is not a host a request names.
                listen_host: options
                    .listen
                    .map(|listen| listen.addr.ip())
                    .filter(|ip| !ip.is_unspecified())
                    .map(|ip| ip.to_string())
                    .unwrap_or_default(),
                token: token.clone(),
                socks: options.socks,
                bus: broker.clone(),
            });
            tokio::spawn(lag_ticks(events_tx.clone()));
            // The handlers are in place before anything else can happen;
            // then come the signals held across the exec that started this
            // process, if one did.
            #[cfg(feature = "failpoints")]
            reload::prepare_startup_signal_gate()?;
            crate::fail::point("supervisor-before-signals")?;
            use tokio::signal::unix::{SignalKind, signal};
            let ((term, int, usr1, hup), held) = reload::install_runtime_signals(|| {
                Ok((
                    signal(SignalKind::terminate()).context("install SIGTERM handler")?,
                    signal(SignalKind::interrupt()).context("install SIGINT handler")?,
                    signal(SignalKind::user_defined1()).context("install SIGUSR1 handler")?,
                    signal(SignalKind::hangup()).context("install SIGHUP handler")?,
                ))
            })?;
            tokio::spawn(shutdown_signal(term, int, events_tx.clone()));
            tokio::spawn(reload_signal(usr1, events_tx.clone()));
            tokio::spawn(hangup_signal(hup));
            let during = if state.is_some() {
                "during the reload"
            } else {
                "while the server started"
            };
            if held.hangup {
                tracing::info!("SIGHUP ignored: the server keeps running without its terminal");
            }
            if held.reload {
                if state.is_some() {
                    tracing::info!("SIGUSR1 came during the reload: reloading again");
                } else {
                    tracing::info!("SIGUSR1 came while the server started: reloading");
                }
                let _ = events_tx.send(Event::Reload);
            }
            for (came, name) in [(held.terminate, "SIGTERM"), (held.interrupt, "SIGINT")] {
                if came {
                    tracing::info!("{name} came {during}");
                }
            }
            if held.terminate || held.interrupt {
                let _ = events_tx.send(Event::Shutdown);
            }

            let host_socket = set_up_host_socket(&server_id, events_tx.clone());
            let (clipboard, mut pane_env) = set_up_shims(options.clipboard, host_socket.is_some());
            // The runner gives the pane provider a `TILR_CONFIG_DIR` of its own,
            // which the provider keeps from its panes: they get the server's.
            if let Some(dir) =
                std::env::var_os(tilr_bus::env::CONFIG_DIR).filter(|dir| !dir.is_empty())
            {
                pane_env.push((OsString::from(tilr_bus::env::CONFIG_DIR), dir));
            }
            // `tilr` in a pane talks to this server.
            if let Some(local) = &local {
                pane_env.push((
                    OsString::from(tilr_proto::local::SOCKET_ENV),
                    local.path().as_os_str().to_owned(),
                ));
            }
            if let Some(bound) = &host_socket {
                pane_env.push((
                    OsString::from(host::SOCK_ENV),
                    bound.path.clone().into_os_string(),
                ));
                pane_env.push((
                    OsString::from(host::SERVER_ENV),
                    server_id.to_string().into(),
                ));
            }
            let files = options.files.map(|settings| {
                let events = events_tx.clone();
                files::Files::new(
                    settings,
                    Arc::new(move |output| {
                        let _ = events.send(Event::Files(output));
                    }),
                )
            });
            if files.is_none() {
                tracing::info!("files off");
            }
            let agent = options.agent.then(|| {
                let events = events_tx.clone();
                agent::Agent::new(Arc::new(move |output| {
                    let _ = events.send(Event::Agent(output));
                }))
            });
            if agent.is_some() {
                tracing::info!(target: "tilrd::agent", "SSH agent forwarding on");
            } else {
                tracing::info!(target: "tilrd::agent", "SSH agent forwarding off");
            }
            // Server commands (`tilr token`) run as execs even with exec off.
            let execs = {
                let events = events_tx.clone();
                Some(exec::Execs::new(Arc::new(move |output| {
                    let _ = events.send(Event::Exec(output));
                })))
            };
            if !options.exec {
                tracing::info!(target: "tilrd::exec", "exec off");
            }
            let core = bus::Core {
                supervisor: bus::SupervisorHandle::new(events_tx.clone()),
                broker: broker.clone(),
                config_path: options.config_path.clone(),
                features: bus::core::Features {
                    clipboard: clipboard.is_some(),
                    files: files.is_some(),
                    host_events: host_socket.is_some(),
                    agent: agent.is_some(),
                    exec: options.exec,
                },
                handed_over,
                pane_env: {
                    let mut env = pane_env.clone();
                    if agent.is_some()
                        && let Some(dir) = agent::socket_path(PaneId::nil()).parent()
                    {
                        env.push((
                            OsString::from(crate::pane_env::AGENT_DIR),
                            dir.as_os_str().to_owned(),
                        ));
                    }
                    env
                },
            };
            let mut registry = bus::core::registry(&core);
            let ready = registry.take_ready();
            let methods = registry.into_methods();
            broker.install(methods);
            // The listeners take clients once the built-in instances said Hello (D9):
            // till then a connection waits in the backlog.
            ready.await;
            if let Some(listener) = &listener {
                tokio::spawn(accept_loop(
                    Arc::clone(listener),
                    Arc::clone(&door),
                    options.client_timeout,
                    Arc::clone(&shared_metrics),
                    Arc::clone(&next_client_id),
                    events_tx.clone(),
                ));
            }
            if let Some(local) = &local {
                tokio::spawn(accept_local(
                    Arc::clone(&local.listener),
                    door,
                    options.client_timeout,
                    Arc::clone(&shared_metrics),
                    Arc::clone(&next_client_id),
                    events_tx.clone(),
                ));
            }

            let mut supervisor = Supervisor {
                events: events_tx,
                listener,
                local,
                clients: HashMap::new(),
                server_id,
                update_channel: options.update_channel,
                config_path: options.config_path,
                token,
                tunnel,
                clipboard,
                files,
                host_events: host_socket.is_some(),
                agent,
                execs,
                exec: options.exec,
                metrics: shared_metrics,
                next_client_id,
                copies: HashMap::new(),
                last_copy: state.as_ref().map_or(0, |state| state.last_copy_id),
                bus: bus::core::CoreState::new(broker),
                forwarding: bus::forward::Table::default(),
            };
            if let Some(state) = state {
                supervisor.resume(state);
            }
            bus::forward::start_watcher(&mut supervisor);
            crate::notify::ready();
            let local = supervisor.run(events_rx).await;
            // A reload does not get here: the successor binds the socket anew.
            if let Some(bound) = host_socket {
                bound.remove();
            }
            if let Some(local) = local {
                local.remove();
            }
            Ok(())
        })
}

/// The check child of a reload: show that a supervisor started with
/// `options` resumes from the state in the file `state`, up to where it
/// would take over the descriptors the state names. Nothing is bound,
/// locked, accepted or started.
pub fn check(options: &Options, state: &Path) -> Result<()> {
    let state = reload::decode_state(&reload::read_check_file(state)?)?;
    crate::fail::point("supervisor-resume")?;
    private::check_start_dirs(socket_path(Some(&state), options.local.as_ref()).as_deref())?;
    let mut fds = Vec::new();
    if state.listener >= 0 {
        fds.push(state.listener);
    }
    if let Some((listener, lock, _)) = handed_over_socket(&state) {
        fds.extend([listener, lock]);
    }
    if fds.is_empty() {
        bail!("nothing to listen on: the state hands over no socket");
    }
    for pane in &state.panes {
        let info = pane
            .info
            .as_ref()
            .context("a pane without its description")?;
        info.pane_id
            .parse::<PaneId>()
            .with_context(|| format!("pane id {:?}", info.pane_id))?;
        if pane.pid == 0 {
            bail!("pane {} has no process", info.pane_id);
        }
        fds.extend([pane.to_pane, pane.from_pane]);
    }
    let named = fds.len();
    fds.sort_unstable();
    fds.dedup();
    if fds.first().is_some_and(|&fd| fd < 0) || fds.len() != named {
        bail!("the descriptors the state names do not add up");
    }
    if options.auth {
        auth::token().context("the access token")?;
    }
    Ok(())
}

/// Where the Unix socket is: the one a previous supervisor handed over, else
/// the one this server is to take.
fn socket_path(state: Option<&SupervisorState>, local: Option<&LocalOptions>) -> Option<PathBuf> {
    match state.and_then(handed_over_socket) {
        Some((_, _, path)) => Some(path),
        None => local.map(|local| local.path.clone()),
    }
}

/// The Unix socket the previous supervisor handed over, if it did.
fn handed_over_socket(state: &SupervisorState) -> Option<(RawFd, RawFd, PathBuf)> {
    match (state.local_listener, state.local_lock) {
        (Some(fd), Some(lock)) if !state.local_path.is_empty() => {
            Some((fd, lock, PathBuf::from(&state.local_path)))
        }
        _ => None,
    }
}

/// Take the Unix socket. One that cannot be taken stops the server if it is
/// `required`; otherwise the server goes on with its TCP port alone.
fn set_up_local(options: LocalOptions) -> Result<Option<local::Local>> {
    match local::claim(&options.path, options.lock_fd) {
        Ok(local) => Ok(Some(local)),
        Err(err) if options.required => {
            anyhow::bail!("the Unix socket {}: {err}", options.path.display())
        }
        Err(err) => {
            tracing::warn!(
                path = %options.path.display(),
                "no Unix socket for local clients: {err}"
            );
            Ok(None)
        }
    }
}

/// Bind the TCP port. One that cannot be had stops the server if it is
/// `required`; otherwise the server goes on with its Unix socket alone.
async fn bind_listener(options: &ListenOptions) -> Result<Option<TcpListener>> {
    let addr = options.addr;
    let err = match TcpListener::bind(addr).await {
        Ok(listener) => return Ok(Some(listener)),
        Err(err) => err,
    };
    let why = if err.kind() == std::io::ErrorKind::AddrInUse {
        format!("{addr} is taken: another tilrd, or another program, listens there")
    } else {
        format!("cannot listen on {addr}: {err}")
    };
    if options.required {
        anyhow::bail!("{why}; pick another port with --listen, or none with --no-listen");
    }
    tracing::warn!(
        "{why}; serving the Unix socket only (no Tilr app, remote clients or tilr Cloud tunnel through this server)"
    );
    Ok(None)
}

/// Take over the listening socket the previous supervisor left open.
fn inherit_listener(fd: RawFd) -> std::io::Result<TcpListener> {
    // SAFETY: the supervisor that exec'd this process left the descriptor
    // open for it and nothing else here owns it.
    let listener = unsafe { std::net::TcpListener::from_raw_fd(fd) };
    crate::pane_env::set_cloexec(fd, true)?;
    listener.set_nonblocking(true)?;
    TcpListener::from_std(listener)
}

/// Listen for host events (see [`crate::host`]) and return the socket.
/// `None`, with a warning, if that cannot be done: the server works on
/// without them.
fn set_up_host_socket(
    server_id: &Uuid,
    events: mpsc::UnboundedSender<Event>,
) -> Option<host::Bound> {
    let server_id = server_id.to_string();
    host::sweep(&server_id);
    let path = host::choose_path(&server_id);
    match host::bind(&path) {
        Ok((listener, bound)) => {
            tracing::info!(path = %path.display(), "host events on");
            tokio::spawn(host::serve(
                listener,
                Box::new(move |request, reply| events.send(Event::Host { request, reply }).is_ok()),
            ));
            Some(bound)
        }
        Err(err) => {
            tracing::warn!("host events are off: {err:#}");
            None
        }
    }
}

/// Put this executable on the PATH of the panes as the tools they get from
/// the server: `xclip`, `wl-paste` and `wl-copy` for the clipboard, `tilr`
/// for host events. Returns the clipboard's receiver for uploads, if it is on, and the
/// environment for the panes.
fn set_up_shims(
    clipboard: Option<clipboard::Limits>,
    host_events: bool,
) -> (Option<clipboard::Receiver>, Vec<(OsString, OsString)>) {
    let runtime_dir = clipboard::runtime_dir();
    let mut env = Vec::new();
    let receiver = clipboard.and_then(|limits| {
        let dir = clipboard::clipboard_dir(&runtime_dir);
        match clipboard::Store::create(dir.clone()) {
            Ok(store) => {
                env.push((OsString::from(clipboard::DIR_ENV), dir.into_os_string()));
                env.push((
                    OsString::from(clipboard::MAX_ENV),
                    limits.max_bytes.to_string().into(),
                ));
                if let Some(ttl) = limits.ttl {
                    env.push((
                        OsString::from(clipboard::TTL_ENV),
                        ttl.as_secs().to_string().into(),
                    ));
                }
                Some(clipboard::Receiver::new(store, limits))
            }
            Err(err) => {
                tracing::warn!("clipboard is off: {err:#}");
                None
            }
        }
    });
    let mut names: Vec<&str> = Vec::new();
    if receiver.is_some() {
        names.extend(clipboard::SHIMS);
    }
    if host_events {
        names.push(host::SHIM);
    }
    let all: Vec<&str> = clipboard::SHIMS.into_iter().chain([host::SHIM]).collect();
    let shims = match clipboard::install_shims(&runtime_dir, crate::exe(), &names, &all) {
        Ok(shims) => shims,
        Err(err) => {
            tracing::warn!("no tools for the panes (clipboard, tilr): {err:#}");
            return (None, Vec::new());
        }
    };
    if names.is_empty() {
        return (receiver, env);
    }
    // The login shells' startup wrappers, which keep the tools first on PATH;
    // without them shells start as before (and stale ones must not be used).
    // A server built without the pane provider runs no shells of its own.
    #[cfg(feature = "panes")]
    if let Err(err) = shell::install_wrappers(&runtime_dir) {
        tracing::warn!("shell startup wrappers are off: {err:#}");
        let _ = std::fs::remove_dir_all(shell::wrapper_dir(&runtime_dir));
    }
    env.push((
        OsString::from(clipboard::SHIMS_ENV),
        shims.clone().into_os_string(),
    ));
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<_> = std::env::split_paths(&path)
        .filter(|dir| *dir != shims)
        .collect();
    dirs.insert(0, shims);
    match std::env::join_paths(dirs) {
        Ok(path) => env.insert(0, (OsString::from("PATH"), path)),
        Err(err) => tracing::warn!("no tools for the panes (clipboard, tilr): PATH: {err}"),
    }
    (receiver, env)
}

async fn shutdown_signal(
    mut term: tokio::signal::unix::Signal,
    mut int: tokio::signal::unix::Signal,
    events: mpsc::UnboundedSender<Event>,
) {
    tokio::select! {
        _ = int.recv() => {}
        _ = term.recv() => {}
    }
    let _ = events.send(Event::Shutdown);
}

/// SIGUSR1 reloads the supervisor and the pane processes, to pick up a
/// rebuilt executable without closing any shell.
async fn reload_signal(
    mut usr1: tokio::signal::unix::Signal,
    events: mpsc::UnboundedSender<Event>,
) {
    while usr1.recv().await.is_some() {
        tracing::info!("SIGUSR1 came: reload requested");
        if events.send(Event::Reload).is_err() {
            break;
        }
    }
}

/// SIGHUP is the terminal the server was started from going away (an SSH
/// session dropping, the shell passing it on to its jobs). The server, like
/// its panes, outlives that terminal; reloading is SIGUSR1's.
async fn hangup_signal(mut hup: tokio::signal::unix::Signal) {
    if hup.recv().await.is_some() {
        tracing::info!("SIGHUP ignored: the server keeps running without its terminal");
    }
    while hup.recv().await.is_some() {}
}

/// Tick every [`LAG_TICK`] through the event loop, which measures how late
/// it gets to each.
async fn lag_ticks(events: mpsc::UnboundedSender<Event>) {
    let mut interval = tokio::time::interval(LAG_TICK);
    interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let due = interval.tick().await;
        if events.send(Event::Tick(due.into_std())).is_err() {
            break;
        }
    }
}

async fn accept_loop(
    listener: Arc<TcpListener>,
    door: Arc<Door>,
    client_timeout: Option<Duration>,
    metrics: Arc<metrics::Shared>,
    next_id: Arc<AtomicU64>,
    events: mpsc::UnboundedSender<Event>,
) {
    loop {
        match listener.accept().await {
            Ok((stream, addr)) => {
                let id: ClientId = next_id.fetch_add(1, Ordering::Relaxed);
                tokio::spawn(serve_client(
                    id,
                    stream,
                    addr,
                    Arc::clone(&door),
                    client_timeout,
                    Arc::clone(&metrics),
                    events.clone(),
                ));
            }
            Err(err) => {
                tracing::warn!("accept failed: {err}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

/// Accept local clients on the Unix socket: this user's processes only.
async fn accept_local(
    listener: Arc<UnixListener>,
    door: Arc<Door>,
    client_timeout: Option<Duration>,
    metrics: Arc<metrics::Shared>,
    next_id: Arc<AtomicU64>,
    events: mpsc::UnboundedSender<Event>,
) {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let pid = match local::peer(&stream) {
                    Ok(pid) => pid,
                    Err(err) if local::peer_gone(&err) => {
                        tracing::debug!("a connection to the Unix socket closed before its check");
                        continue;
                    }
                    Err(err) => {
                        tracing::warn!("refused a connection on the Unix socket: {err:#}");
                        continue;
                    }
                };
                let id: ClientId = next_id.fetch_add(1, Ordering::Relaxed);
                tokio::spawn(serve_local(
                    id,
                    stream,
                    pid,
                    Arc::clone(&door),
                    client_timeout,
                    Arc::clone(&metrics),
                    events.clone(),
                ));
            }
            Err(err) => {
                tracing::warn!("accept on the Unix socket failed: {err}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

/// A connection on the Unix socket: the main protocol only, no token.
async fn serve_local(
    id: ClientId,
    stream: UnixStream,
    pid: Option<i32>,
    door: Arc<Door>,
    client_timeout: Option<Duration>,
    shared_metrics: Arc<metrics::Shared>,
    events: mpsc::UnboundedSender<Event>,
) {
    let peer = Peer::Unix(pid);
    let socket = stream.as_raw_fd();
    serve_websocket(
        Connection {
            id,
            peer,
            local: true,
            socket,
        },
        stream,
        &door,
        client_timeout,
        shared_metrics,
        events,
    )
    .await;
}

/// One connection, as [`serve_websocket`] serves it.
struct Connection {
    id: ClientId,
    peer: Peer,
    /// On the Unix socket.
    local: bool,
    socket: RawFd,
}

async fn serve_client(
    id: ClientId,
    stream: TcpStream,
    addr: SocketAddr,
    door: Arc<Door>,
    client_timeout: Option<Duration>,
    shared_metrics: Arc<metrics::Shared>,
    events: mpsc::UnboundedSender<Event>,
) {
    // Keystrokes and small diffs must not wait for Nagle.
    let _ = stream.set_nodelay(true);
    // An HTTP request starts with a letter; a SOCKS5 client with its version.
    let mut first = [0u8; 1];
    let peeked = match tokio::time::timeout(HANDSHAKE_TIMEOUT, stream.peek(&mut first)).await {
        Ok(peeked) => peeked,
        Err(_) => {
            tracing::debug!(%addr, "dropped a connection that said nothing in {HANDSHAKE_TIMEOUT:?}");
            return;
        }
    };
    if matches!(peeked, Ok(1)) && first[0] == socks::VERSION {
        if !door.socks {
            tracing::debug!(%addr, "raw SOCKS connection while the proxy is off");
            return;
        }
        let auth = match &door.token {
            Some(token) => socks::Auth::Password {
                token: token.clone(),
            },
            None => socks::Auth::None,
        };
        if let Err(err) = socks::serve(stream, auth, addr).await {
            tracing::debug!(%addr, "SOCKS session: {err:#}");
        }
        return;
    }
    // A plain HTTP request, not a WebSocket.
    if metrics::is_request(&stream).await {
        return serve_metrics(stream, addr, &door, &shared_metrics, &events).await;
    }
    let socket = stream.as_raw_fd();
    let connection = Connection {
        id,
        peer: Peer::Tcp(addr),
        local: false,
        socket,
    };
    serve_websocket(
        connection,
        stream,
        &door,
        client_timeout,
        shared_metrics,
        events,
    )
    .await;
}

/// The WebSocket on a connection: the main protocol, or SOCKS on TCP.
async fn serve_websocket<S>(
    connection: Connection,
    stream: S,
    door: &Door,
    client_timeout: Option<Duration>,
    shared_metrics: Arc<metrics::Shared>,
    events: mpsc::UnboundedSender<Event>,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let Connection {
        id,
        peer: addr,
        local,
        socket,
    } = connection;
    // What the handshake asked for; the callback tells.
    let mut route = Route::Main;
    #[expect(
        clippy::result_large_err,
        reason = "the handshake callback signature is fixed by tungstenite"
    )]
    let admit = |request: &Request, response: Response| {
        let refuse = |status: StatusCode, why: &str| {
            let mut refused = ErrorResponse::new(Some(why.into()));
            *refused.status_mut() = status;
            refused
        };
        let socks = request.uri().path() == socks::PATH;
        // SOCKS is for the TCP port, where a browser elsewhere comes in.
        if socks && (!door.socks || local) {
            return Err(refuse(StatusCode::NOT_FOUND, "not found"));
        }
        if !door.origin_allowed(request, addr) {
            return Err(refuse(StatusCode::FORBIDDEN, "origin not allowed"));
        }
        if socks {
            // The main protocol asks for the token in `Hello`; SOCKS has no
            // such message, so the handshake carries it.
            if !door.token_shown(request) {
                tracing::warn!(%addr, "rejected SOCKS WebSocket without the access token");
                let mut refused = refuse(StatusCode::UNAUTHORIZED, "access token required");
                refused
                    .headers_mut()
                    .insert("www-authenticate", "Bearer".parse().expect("header value"));
                return Err(refused);
            }
            route = Route::Socks;
            return Ok(response);
        }
        if offers_bus(request) {
            route = Route::Bus(header_text(request, "origin"));
            let mut response = response;
            response.headers_mut().insert(
                "sec-websocket-protocol",
                tokio_tungstenite::tungstenite::http::HeaderValue::from_static(
                    tilr_bus::SUBPROTOCOL,
                ),
            );
            return Ok(response);
        }
        Ok(response)
    };
    let handshake = tokio_tungstenite::accept_hdr_async(stream, admit);
    let ws = match tokio::time::timeout(HANDSHAKE_TIMEOUT, handshake).await {
        Ok(Ok(ws)) => ws,
        Err(_) => {
            tracing::debug!(%addr, "dropped a connection whose handshake took over {HANDSHAKE_TIMEOUT:?}");
            return;
        }
        // `tilr` looks whether the socket is served by connecting to it.
        Ok(Err(err)) if local => {
            tracing::debug!(%addr, "websocket handshake failed: {err}");
            return;
        }
        Ok(Err(err)) => {
            tracing::warn!(%addr, "websocket handshake failed: {err}");
            return;
        }
    };
    if route == Route::Socks {
        let Peer::Tcp(addr) = addr else { return };
        tracing::debug!(%addr, "SOCKS WebSocket connected");
        socks::serve_websocket(ws, client_timeout, addr).await;
        return;
    }
    if let Route::Bus(origin) = route {
        let conn = bus::transport::WsConn {
            id,
            peer: match addr {
                Peer::Tcp(addr) => bus::Peer::Tcp(addr),
                Peer::Unix(pid) => bus::Peer::Unix { pid },
            },
            transport: if local {
                bus::Transport::UnixSocket
            } else {
                bus::Transport::Tcp
            },
            socket,
            origin,
        };
        bus::transport::serve_websocket(ws, conn, door.bus.clone()).await;
        return;
    }
    // reconnect-client-accepted: WebSocket established, before registration.
    #[cfg(feature = "failpoints")]
    crate::fail::point_async("reconnect-client-accepted".into()).await;
    tracing::info!(client = id, %addr, "client connected");
    if !local {
        limit_unsent(socket);
    }
    serve_main_websocket(connection, ws, client_timeout, shared_metrics, events).await;
}

async fn serve_main_websocket<S>(
    connection: Connection,
    ws: tokio_tungstenite::WebSocketStream<S>,
    client_timeout: Option<Duration>,
    shared_metrics: Arc<metrics::Shared>,
    events: mpsc::UnboundedSender<Event>,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let Connection {
        id,
        peer: addr,
        local,
        socket,
    } = connection;
    let (mut sink, mut source) = ws.split();
    let (tx, mut outbox) = outbox::channel();
    let (closer, mut closing) = mpsc::unbounded_channel();
    let connected = Event::ClientConnected {
        id,
        addr,
        local,
        tx,
        close: closer.clone(),
    };
    if events.send(connected).is_err() {
        return;
    }

    // A network that drops out without closing the connection leaves it open
    // for hours. Pings make a client that is still there answer, so one that
    // stays silent is known to be gone, and one that sends but no longer
    // answers is known not to hear the server.
    let mut ping = client_timeout.map(|timeout| {
        let mut ping = tokio::time::interval(timeout / PINGS_PER_TIMEOUT);
        ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
        ping
    });
    // Ends when the connection is to close (see `Closing`), with whether the
    // close went out.
    let (mut window, acks) = outbox::BulkWindow::new();
    let mut writer = tokio::spawn(async move {
        #[cfg(feature = "failpoints")]
        let mut pause_bulk = crate::fail::armed("client-before-first-bulk-write");
        let how = loop {
            let open = window.open();
            let (message, outgoing) = tokio::select! {
                // The supervisor says why before it lets go of the queue.
                biased;
                how = closing.recv() => break how,
                packet = outbox.recv(open) => match packet {
                    Some(mut outgoing) => {
                        let packet = std::mem::take(&mut outgoing.packet);
                        (Message::Binary(packet), Some(outgoing))
                    }
                    None => break closing.try_recv().ok(),
                },
                // It carries the bulk position, so that its pong moves the
                // window even if the client answers only the latest ping.
                () = tick(&mut ping) => (Message::Ping(window.position()), None),
                // The client read more: bulk data may go again.
                () = window.moved(), if !open => continue,
            };
            let mark = match (&message, &outgoing) {
                (Message::Binary(packet), Some(outgoing)) if outgoing.bulk() => {
                    window.wrote(packet.len())
                }
                _ => None,
            };
            #[cfg(feature = "failpoints")]
            if outgoing.as_ref().is_some_and(Outgoing::bulk) && std::mem::take(&mut pause_bulk) {
                crate::fail::point_async("client-before-first-bulk-write".into()).await;
            }
            let send = sink.send(message);
            tokio::pin!(send);
            tokio::select! {
                sent = &mut send => if sent.is_err() {
                    return false;
                },
                how = closing.recv() => {
                    // A close at once does not wait for a client that does
                    // not read; any other finishes what it was writing.
                    if !matches!(how, Some(Closing::Now(..))) {
                        let _ = tokio::time::timeout(CLOSE_TIMEOUT, send).await;
                    }
                    break how;
                }
            }
            // A ping after the bulk data it marks, whose pong says the client
            // has read that far.
            if let Some(mark) = mark
                && sink.send(Message::Ping(mark)).await.is_err()
            {
                return false;
            }
            if let Some(outgoing) = outgoing {
                if let Some(read_at) = outgoing.read_at {
                    shared_metrics.route.observe(read_at.elapsed());
                }
                outbox.written(outgoing);
            }
        };
        let close = async {
            let frame = match how {
                Some(Closing::Now(code, reason)) => Some(CloseFrame {
                    code: code.into(),
                    reason: reason.into(),
                }),
                Some(Closing::Flush) => {
                    while let Some(Outgoing { packet, .. }) = outbox.try_recv() {
                        sink.send(Message::Binary(packet)).await?;
                    }
                    None
                }
                None => None,
            };
            sink.send(Message::Close(frame)).await
        };
        matches!(tokio::time::timeout(CLOSE_TIMEOUT, close).await, Ok(Ok(())))
    });

    let mut heard = tokio::time::Instant::now();
    let mut answered = heard;
    let why = loop {
        let mut wake = None;
        if let Some(timeout) = client_timeout {
            match judge(heard, answered, timeout) {
                Ok(next) => wake = Some(next),
                Err(why) => break Some(why),
            }
        }
        let message = tokio::select! {
            biased;
            // The supervisor closed the connection.
            closed = &mut writer => {
                finish_close(&mut source, socket, closed.unwrap_or(false)).await;
                break None;
            }
            message = source.next() => message,
            () = sleep_until(wake) => continue,
        };
        let Some(Ok(message)) = message else {
            break None;
        };
        heard = tokio::time::Instant::now();
        match message {
            Message::Binary(packet) => {
                let received = Instant::now();
                let event = Event::ClientPacket {
                    id,
                    packet,
                    received,
                };
                if events.send(event).is_err() {
                    break None;
                }
            }
            Message::Pong(payload) => {
                answered = heard;
                acks.pong(&payload);
            }
            Message::Close(_) => break None,
            _ => {}
        }
    };
    let _ = events.send(Event::ClientGone { id, why });
    if why.is_some() {
        let _ = closer.send(Closing::Now(close::TIMEOUT, close::TIMEOUT_REASON));
        if let Ok(closed) = writer.await {
            finish_close(&mut source, socket, closed).await;
        }
    } else if !writer.is_finished() {
        writer.abort();
    }
}

/// Whether a client is still there, from when anything was last `heard`
/// from it and when it last `answered` a ping: `Ok` with when to look again,
/// or why it is to be dropped. Silent: nothing heard for the timeout, the
/// way from it gone (or the client). Deaf: it still sends (within the last
/// ping interval) but answered no ping for the timeout, the way to it gone. A
/// client that went quiet only a while ago is given the rest of its timeout
/// as silent, not judged deaf for the pongs it could not send meanwhile.
fn judge(
    heard: tokio::time::Instant,
    answered: tokio::time::Instant,
    timeout: Duration,
) -> Result<tokio::time::Instant, ClientDrop> {
    let now = tokio::time::Instant::now();
    if now >= heard + timeout {
        return Err(ClientDrop::Silent);
    }
    let talking = now < heard + timeout / PINGS_PER_TIMEOUT;
    if now >= answered + timeout {
        if talking {
            return Err(ClientDrop::NoPong);
        }
        // Deaf as soon as it talks again (a message wakes the loop), silent
        // if it does not.
        return Ok(heard + timeout);
    }
    Ok((answered + timeout).min(heard + timeout))
}

/// After the close frame went out (`sent`), wait a moment for the client's
/// answer, which ends the connection cleanly. A close frame that could not
/// go out leaves the connection to be reset when dropped: what the socket
/// still holds for the client is stale, and a client that does not read
/// would hold it for minutes.
async fn finish_close<S>(source: &mut S, socket: RawFd, sent: bool)
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    if !sent {
        return reset_on_close(socket);
    }
    let _ = tokio::time::timeout(CLOSE_TIMEOUT, async {
        while let Some(Ok(message)) = source.next().await {
            if message.is_close() {
                break;
            }
        }
    })
    .await;
}

/// Sleep until `deadline`; forever without one.
async fn sleep_until(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

/// Keep at most [`UNSENT_LIMIT`] bytes unsent in the client's socket. Best
/// effort: without it a slow client is only found later.
fn limit_unsent(socket: RawFd) {
    #[cfg(target_os = "linux")]
    const TCP_NOTSENT_LOWAT: libc::c_int = libc::TCP_NOTSENT_LOWAT;
    // <netinet/tcp.h>; the libc crate does not have it for Apple.
    #[cfg(target_os = "macos")]
    const TCP_NOTSENT_LOWAT: libc::c_int = 0x201;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    set_socket_option(socket, libc::IPPROTO_TCP, TCP_NOTSENT_LOWAT, &UNSENT_LIMIT);
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let _ = socket;
}

/// Have closing `socket` reset the connection instead of sending what is
/// left: a linger of zero.
fn reset_on_close(socket: RawFd) {
    let linger = libc::linger {
        l_onoff: 1,
        l_linger: 0,
    };
    set_socket_option(socket, libc::SOL_SOCKET, libc::SO_LINGER, &linger);
}

fn set_socket_option<T>(socket: RawFd, level: libc::c_int, name: libc::c_int, value: &T) {
    // SAFETY: `value` points to a live T of the size passed; the socket is
    // the caller's, open for as long as the call.
    let status = unsafe {
        libc::setsockopt(
            socket,
            level,
            name,
            std::ptr::from_ref(value).cast(),
            std::mem::size_of::<T>() as libc::socklen_t,
        )
    };
    if status != 0 {
        tracing::debug!(
            level,
            name,
            "setsockopt failed: {}",
            std::io::Error::last_os_error()
        );
    }
}

/// What a WebSocket on the listening port is for.
#[derive(PartialEq)]
enum Route {
    /// The main protocol, whatever the path.
    Main,
    /// The SOCKS proxy, at [`socks::PATH`].
    Socks,
    /// The bus: the handshake offered `tilr.bus.v1`; the request's `Origin`
    /// (empty without).
    Bus(String),
}

/// Whether a handshake offers the subprotocol `tilr.bus.v1`
/// (`Sec-WebSocket-Protocol`, a comma-separated list, maybe in several headers).
fn offers_bus(request: &Request) -> bool {
    request
        .headers()
        .get_all("sec-websocket-protocol")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|protocol| protocol.trim() == tilr_bus::SUBPROTOCOL)
}

/// A request header as text; empty without (or when it is not text).
fn header_text(request: &Request, name: &str) -> String {
    request
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_owned()
}

impl Door {
    /// Whether a request may come from where it says it does. A browser
    /// attaches the page's origin to every request, WebSocket handshakes
    /// included. With no other authentication, this check is what stops an
    /// arbitrary website from opening a shell on this machine.
    fn origin_allowed(&self, request: &Request, addr: impl std::fmt::Display) -> bool {
        let Some(origin) = request.headers().get("origin") else {
            return true;
        };
        let origin = origin.to_str().unwrap_or("");
        let allowed = self.allow_origins.iter().any(|allowed| allowed == origin);
        if !allowed {
            tracing::warn!(%addr, origin, "rejected connection from disallowed origin");
        }
        allowed
    }

    /// Whether an HTTP request (`/socks`, `/metrics`) shows the access
    /// token, or the server asks for none.
    fn token_shown(&self, request: &Request) -> bool {
        self.token.as_ref().is_none_or(|token| {
            request_token(request).is_some_and(|given| auth::matches(token, given))
        })
    }

    /// Whether a request that needs no token (a server without one) may
    /// have the metrics. A browser page of another site could otherwise
    /// read them: `Sec-Fetch-Site: cross-site` says it is one, and a `Host`
    /// that is not this machine's loopback or the address listened on is
    /// a DNS rebinding.
    fn tokenless_metrics_allowed(&self, request: &Request, addr: SocketAddr) -> bool {
        let header = |name| {
            request
                .headers()
                .get(name)
                .and_then(|value| value.to_str().ok())
        };
        if header("sec-fetch-site").is_some_and(|site| site.eq_ignore_ascii_case("cross-site")) {
            tracing::warn!(%addr, "rejected cross-site metrics request");
            return false;
        }
        let host = header("host").unwrap_or("");
        if !host_allowed(host, &self.listen_host) {
            tracing::warn!(%addr, host, "rejected metrics request for another host");
            return false;
        }
        true
    }
}

/// Whether `host` (a `Host` header: a name or address, maybe a port) is
/// loopback (`localhost`, `127.0.0.1`, `[::1]`) or `listen_host`, the
/// address the server listens on.
fn host_allowed(host: &str, listen_host: &str) -> bool {
    let name = match host.strip_prefix('[') {
        // `[::1]:7890`
        Some(rest) => match rest.split_once(']') {
            Some((name, port)) if port.is_empty() || port.starts_with(':') => name,
            _ => return false,
        },
        None => host.split_once(':').map_or(host, |(name, _)| name),
    };
    if name.is_empty() {
        return false;
    }
    name.eq_ignore_ascii_case("localhost")
        || name == "127.0.0.1"
        || name == "::1"
        || name.eq_ignore_ascii_case(listen_host)
}

/// Answer `GET /metrics`: the token and the origin are checked as for
/// `/socks`, then the event loop is asked for its counters.
async fn serve_metrics(
    mut stream: TcpStream,
    addr: SocketAddr,
    door: &Door,
    shared: &metrics::Shared,
    events: &mpsc::UnboundedSender<Event>,
) {
    let Some(request) = metrics::read_request(&mut stream).await else {
        return metrics::respond(&mut stream, StatusCode::BAD_REQUEST, &[], "bad request\n").await;
    };
    if !door.origin_allowed(&request, addr) {
        return metrics::respond(
            &mut stream,
            StatusCode::FORBIDDEN,
            &[],
            "origin not allowed\n",
        )
        .await;
    }
    if door.token.is_none() && !door.tokenless_metrics_allowed(&request, addr) {
        return metrics::respond(&mut stream, StatusCode::FORBIDDEN, &[], "forbidden\n").await;
    }
    if !door.token_shown(&request) {
        tracing::warn!(%addr, "rejected metrics request without the access token");
        let headers = [("www-authenticate", "Bearer")];
        return metrics::respond(
            &mut stream,
            StatusCode::UNAUTHORIZED,
            &headers,
            "access token required\n",
        )
        .await;
    }
    let (reply, answer) = oneshot::channel();
    let snapshot = match events.send(Event::Metrics { reply }) {
        Ok(()) => tokio::time::timeout(METRICS_TIMEOUT, answer).await.ok(),
        Err(_) => None,
    };
    let Some(Ok(mut snapshot)) = snapshot else {
        let status = StatusCode::SERVICE_UNAVAILABLE;
        return metrics::respond(&mut stream, status, &[], "server busy\n").await;
    };
    // The holder's pane processes, and the instances' families (D8).
    if let Some(broker) = snapshot.holder.take() {
        let asked = bus::forward::metrics_of_instances(&broker);
        if let Ok((panes, instances)) = tokio::time::timeout(METRICS_TIMEOUT, asked).await {
            snapshot.panes = panes;
            snapshot.instances = instances;
        }
    }
    let body = metrics::render(
        &snapshot,
        shared,
        std::process::id(),
        metrics::process_usage,
    );
    let headers = [("content-type", metrics::CONTENT_TYPE)];
    metrics::respond(&mut stream, StatusCode::OK, &headers, &body).await;
}

/// `HelloAck.seq_base` of a connection: its id in the high 32 bits, so every
/// connection's `ClientMessage.seq` (`seq_base + n`) is its own.
fn seq_base(client_id: ClientId) -> u64 {
    client_id << 32
}

/// The access token an HTTP request on the listening port carries (a SOCKS
/// WebSocket handshake, a metrics scrape): `Authorization: Bearer <token>`,
/// else `?token=<token>` (a page cannot set headers on a WebSocket).
fn request_token(request: &Request) -> Option<&str> {
    let header = request
        .headers()
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    header.or_else(|| {
        request
            .uri()
            .query()?
            .split('&')
            .find_map(|pair| pair.strip_prefix("token="))
    })
}

/// The next tick of `interval`; never, without one.
async fn tick(interval: &mut Option<Interval>) {
    match interval {
        Some(interval) => {
            interval.tick().await;
        }
        None => std::future::pending().await,
    }
}

pub(crate) struct Supervisor {
    events: mpsc::UnboundedSender<Event>,
    /// `None`: no TCP port, the Unix socket only.
    listener: Option<Arc<TcpListener>>,
    /// The Unix socket for local clients.
    local: Option<local::Local>,
    clients: HashMap<ClientId, Client>,
    server_id: Uuid,
    update_channel: crate::update::Channel,
    config_path: Option<PathBuf>,
    /// What a client must present in `Hello`. `None`: nothing.
    token: Option<String>,
    /// The tunnel of a server linked to tilr Cloud.
    tunnel: cloud::Tunnel,
    /// `None` when the clipboard is turned off.
    clipboard: Option<clipboard::Receiver>,
    /// `None` when the files protocol is turned off.
    files: Option<files::Files>,
    /// Whether programs in the panes can reach the clients, see
    /// [`crate::host`].
    host_events: bool,
    /// `None` when SSH agent forwarding is turned off.
    agent: Option<agent::Agent>,
    /// `None` when Exec is turned off.
    execs: Option<exec::Execs>,
    /// Clients may run programs (the "exec" feature); server commands run
    /// either way.
    exec: bool,
    /// The measurements the routing tasks share.
    metrics: Arc<metrics::Shared>,
    /// The id the next connection gets; handed on in a reload.
    next_client_id: Arc<AtomicU64>,
    /// The task sending each client a copy made in a pane, while it runs:
    /// a newer copy ends it.
    copies: HashMap<ClientId, tokio::task::AbortHandle>,
    /// `ClipboardWrite.transfer_id` of the last copy sent; handed on in a
    /// reload, so that transfer ids only grow.
    pub(crate) last_copy: u64,
    /// The bus core's observers and state (see [`bus::core::CoreState`]).
    bus: bus::core::CoreState,
    /// What `tilr.v1` forwarding keeps (`bus::forward`).
    forwarding: bus::forward::Table,
}

impl Supervisor {
    /// Returns the Unix socket, for the caller to remove once the panes are
    /// let go of.
    async fn run(mut self, mut events: mpsc::UnboundedReceiver<Event>) -> Option<local::Local> {
        while let Some(event) = events.recv().await {
            match event {
                Event::Reload => {
                    if self.reload(&mut events).await {
                        break;
                    }
                }
                Event::Shutdown => break,
                event => self.on_event(event).await,
            }
        }
        // The instances stop first: the pane provider ends its panes and waits
        // for them, so nothing of a pane outlives the server.
        tracing::info!("shutting down");
        bus::runner::stop_for_exit(&self).await;
        // Asked to exit, so it signs off at Cloudflare, and reaped.
        self.tunnel.hold().await;
        if let Some(agent) = &mut self.agent {
            agent.remove_all();
        }
        if let Some(execs) = &mut self.execs {
            execs.stop_all(exec::End::Shutdown).await;
        }
        self.local.take()
    }

    async fn on_event(&mut self, event: Event) {
        match event {
            #[cfg(feature = "failpoints")]
            Event::TestHelloExpired { id, signal } => {
                if let Some(client) = self.clients.get(&id) {
                    let ungreeted = !client.greeted && client.hello_pending.is_none();
                    crate::time::TestDeadline::acknowledge(signal).await;
                    if ungreeted {
                        self.drop_client(id, Gone::Dropped(ClientDrop::NoHello));
                    }
                }
            }
            Event::ClientConnected {
                id,
                addr,
                local,
                tx,
                close,
            } => {
                #[cfg(feature = "failpoints")]
                let deadline_name = match addr {
                    Peer::Tcp(addr) => format!("hello-{}", addr.port()),
                    Peer::Unix(_) => format!("hello-unix-{id}"),
                };
                #[cfg(feature = "failpoints")]
                if let Some(deadline) =
                    crate::time::TestDeadline::new(&deadline_name, HELLO_TIMEOUT).await
                {
                    let events = self.events.clone();
                    let close = close.clone();
                    tokio::spawn(async move {
                        // Stop listening when the connection ends; a greeted
                        // connection also cannot retain this task indefinitely.
                        let _ = tokio::time::timeout(HELLO_TIMEOUT, async {
                            tokio::select! {
                                signal = deadline.expired() => {
                                    let _ = events.send(Event::TestHelloExpired { id, signal });
                                }
                                _ = close.closed() => {}
                            }
                        })
                        .await;
                    });
                }
                self.clients.insert(
                    id,
                    Client {
                        tx,
                        close,
                        addr,
                        local,
                        connected: Instant::now(),
                        greeted: false,
                        input_identity: String::new(),
                        hello_pending: None,
                        host_events: false,
                        agent: false,
                        clipboard_write: false,
                        client_id: String::new(),
                        name: String::new(),
                        token: String::new(),
                        forward: None,
                        superseded: Vec::new(),
                    },
                );
            }
            Event::ClientPacket {
                id,
                packet,
                received,
            } => self.on_client_packet(id, packet, received).await,
            Event::ClientGone { id, why } => {
                self.drop_client(id, why.map_or(Gone::Disconnected, Gone::Dropped));
            }
            Event::Files(output) => self.on_files_output(output),
            Event::Agent(output) => self.on_agent_output(output),
            Event::Exec(exec::Output::Ended { exec_id }) => {
                if let Some(execs) = &mut self.execs {
                    execs.ended(exec_id);
                }
            }
            // An exec's reply did not fit the client's lane: dropped, as for
            // a frame, rather than left waiting for it.
            Event::Exec(exec::Output::Stuck { client }) => self.drop_stuck(client),
            Event::Host { request, reply } if request.name == host::CLIPBOARD_WRITE => {
                self.on_shim_copy(request, reply);
            }
            Event::Host { request, reply } => {
                let _ = reply.send(self.on_host_event(request));
            }
            Event::Tick(due) => {
                self.metrics.loop_lag.observe(due.elapsed());
                self.close_ungreeted();
            }
            Event::Metrics { reply } => {
                let _ = reply.send(self.metrics_snapshot());
            }
            // Handled by the event loop.
            Event::Reload | Event::Shutdown => {}
            Event::Core(cmd) => self.on_core(cmd),
            Event::Forwarded(ready) => self.on_forwarded(ready).await,
        }
    }

    /// Carry on from the supervisor this one replaced. Its panes are the pane
    /// provider's, which crossed the exec on its own; a state that names panes
    /// of the core (an image that served them) has their pipes closed.
    fn resume(&mut self, state: SupervisorState) {
        for pane in state.panes {
            let pane_id = pane.info.map(|info| info.pane_id).unwrap_or_default();
            tracing::error!(
                pane = pane_id,
                "pane lost in reload: this server serves no panes"
            );
            // SAFETY: the supervisor that exec'd this process left both
            // descriptors open for it and nothing else here owns them.
            drop(unsafe {
                (
                    OwnedFd::from_raw_fd(pane.to_pane),
                    OwnedFd::from_raw_fd(pane.from_pane),
                )
            });
        }
        #[cfg(feature = "failpoints")]
        crate::fail::point("supervisor-resume-ready").expect("resume pause failed");
        tracing::info!("resumed after reload with the listeners of the previous image");
    }

    /// Replace this process with the executable now on disk, which carries
    /// on with the same panes. Returns only if that did not happen: `true`
    /// if the supervisor should shut down, `false` if it carries on itself.
    async fn reload(&mut self, events: &mut mpsc::UnboundedReceiver<Event>) -> bool {
        // A stop during the reload is noted aside as well: from the last
        // read of the events on, the event it turns into is read by nobody
        // before the exec. It is raised again for the successor right
        // before the exec; armed from the start, so that one on its way to
        // the events at their last read is not missed by both.
        reload::arm_stop();
        let shut_down = self.reload_armed(events).await;
        if reload::disarm_stop() && !shut_down {
            tracing::info!("asked to stop during the reload");
            return true;
        }
        shut_down
    }

    async fn reload_armed(&mut self, events: &mut mpsc::UnboundedReceiver<Event>) -> bool {
        let exe = crate::exe();
        let Some(formats) = self
            .while_serving(events, reload::check_executable(exe))
            .await
        else {
            return true;
        };
        let hand_over_socket = match formats {
            Ok(takes_socket) => takes_socket,
            Err(err) => {
                tracing::error!("not reloading: {err:#}");
                return false;
            }
        };
        // Without the socket the successor would leave its file behind with
        // nobody serving it, and the next `tilr` would start a second
        // server.
        if !hand_over_socket && self.local.is_some() {
            tracing::error!(
                "not reloading: {} cannot take over the Unix socket this server serves",
                exe.display()
            );
            return false;
        }

        // The successor shows it can resume from the state as it would be
        // left now, before anything is stopped.
        let broker = self
            .bus
            .broker()
            .expect("the supervisor has a broker")
            .clone();
        let snapshot = bus::acl::with_snapshot(&broker, std::convert::identity);
        let state =
            prost::Message::encode_to_vec(&self.handover_state(hand_over_socket, &[], snapshot).0);
        let check = reload::check_successor(
            exe,
            std::env::args_os().skip(1).collect(),
            reload::check_path(),
            &state,
        );
        let Some(checked) = self.while_serving(events, check).await else {
            return true;
        };
        if let Err(err) = checked {
            tracing::error!("not reloading: the new executable could not resume: {err:#}");
            return false;
        }
        tracing::info!(exe = %exe.display(), "reloading");

        // Execs are not handed over: they end here, and their clients are
        // told so before the connections go.
        if let Some(execs) = &mut self.execs
            && execs.stop_all(exec::End::Reload).await
        {
            #[cfg(feature = "failpoints")]
            if crate::fail::armed("reload-before-client-flush") {
                crate::fail::point_async("reload-before-client-flush".into()).await;
            }
            self.flush_clients().await;
        }

        // Deal with what the clients sent before this point.
        while let Ok(event) = events.try_recv() {
            match event {
                Event::Shutdown => return true,
                event => self.on_event(event).await,
            }
        }
        // A test stops here, after the last read of the events.
        let _ = crate::fail::point("reload-after-drain");

        // It is not carried over: the successor starts its own. The bus instances that
        // are up are held for the successor to adopt (D2); the others are stopped.
        let ((), instances) =
            tokio::join!(self.tunnel.hold(), bus::runner::hand_over_for_exec(self));
        let err = match crate::fail::point("reload-before-exec") {
            Ok(()) => bus::acl::with_snapshot(&broker, |snapshot| {
                self.exec_successor(hand_over_socket, &instances, snapshot)
            }),
            Err(err) => err,
        };
        tracing::error!("reload failed: {err:#}");
        self.tunnel.release();
        bus::runner::resume_after_failed_exit(self);
        false
    }

    /// Wait for `work` while handling the events that come meanwhile, so
    /// that clients and panes are served while a successor is checked.
    /// `None` if the server is to shut down. A reload asked for meanwhile is
    /// the one under way.
    async fn while_serving<T>(
        &mut self,
        events: &mut mpsc::UnboundedReceiver<Event>,
        work: impl std::future::Future<Output = T>,
    ) -> Option<T> {
        tokio::pin!(work);
        loop {
            tokio::select! {
                done = &mut work => return Some(done),
                event = events.recv() => match event {
                    None | Some(Event::Shutdown) => return None,
                    Some(Event::Reload) => {}
                    Some(event) => self.on_event(event).await,
                },
            }
        }
    }

    /// What the successor is left: the listening sockets and the instances.
    /// Also the descriptors that must survive the exec.
    fn handover_state(
        &self,
        hand_over_socket: bool,
        instances: &[InstanceState],
        snapshot: tilr_proto::BusState,
    ) -> (SupervisorState, Vec<RawFd>) {
        let listener = self
            .listener
            .as_ref()
            .map_or(-1, |listener| listener.as_raw_fd());
        let mut inherited: Vec<RawFd> = self
            .listener
            .as_ref()
            .map(|listener| listener.as_raw_fd())
            .into_iter()
            .collect();
        let local = self.local.as_ref().filter(|_| hand_over_socket);
        let (local_listener, local_lock) = local.map(local::Local::fds).unzip();
        inherited.extend(local_listener.into_iter().chain(local_lock));
        for instance in instances {
            inherited.extend(
                [instance.connection, instance.stdout, instance.stderr]
                    .into_iter()
                    .filter(|&fd| fd >= 0),
            );
        }
        let state = SupervisorState {
            listener,
            local_listener,
            local_lock,
            local_path: local
                .map(|local| local.path().to_string_lossy().into_owned())
                .unwrap_or_default(),
            format: reload::STATE_FORMAT,
            next_client_id: self.next_client_id.load(Ordering::Relaxed),
            last_copy_id: self.last_copy,
            instances: instances.to_vec(),
            bus: Some(snapshot),
            panes: Vec::new(),
        };
        (state, inherited)
    }

    /// Exec the executable on disk, leaving it the listening socket and the
    /// instances. Returns only on failure, with every descriptor as it was.
    fn exec_successor(
        &self,
        hand_over_socket: bool,
        instances: &[InstanceState],
        snapshot: tilr_proto::BusState,
    ) -> anyhow::Error {
        let (state, inherited) = self.handover_state(hand_over_socket, instances, snapshot);
        let file = match reload::write_state(&state) {
            Ok(file) => file,
            Err(err) => return err.context("write state file"),
        };

        // These descriptors must survive the exec.
        let set_inheritable = |inheritable: bool| {
            inherited
                .iter()
                .try_for_each(|&fd| crate::pane_env::set_cloexec(fd, !inheritable))
        };
        let exe = crate::exe();
        let err = match set_inheritable(true) {
            Ok(()) => {
                // A test has the exec fail in `execvp`, after what the
                // standard library does before it.
                let program = match crate::fail::point("reload-exec-missing") {
                    Ok(()) => exe.to_path_buf(),
                    Err(_) => exe.with_extension("missing"),
                };
                let mut command = std::process::Command::new(&program);
                command.args(std::env::args_os().skip(1));
                // What comes from here to the successor's handlers waits for
                // them: no thread of this image takes it.
                reload::hold_signals(&mut command);
                // The exec runs on the main thread, in the future `run`
                // drives with `block_on`, but the hold does not need that:
                // what ended the process on macOS was another thread taking
                // a signal during the exec, and with the signals held on
                // every thread none does, whichever thread execs. Checked
                // on macOS: 80 execs from a tokio worker under SIGUSR1
                // every 20 ms, and the reload signal tests, all survived.
                let err = match reload::hold_everywhere() {
                    Ok(()) => {
                        // A stop that came since the last read of the events
                        // waits, pending, for the successor too.
                        reload::raise_stop();
                        let err = match crate::fail::point("reload-exec") {
                            Ok(()) => command.exec(),
                            Err(err) => std::io::Error::other(err.to_string()),
                        };
                        // First thing: `exec` left SIGPIPE at its default.
                        reload::ignore_sigpipe();
                        anyhow::Error::new(err).context(format!("exec {}", program.display()))
                    }
                    Err(err) => err,
                };
                reload::release_everywhere();
                err
            }
            Err(err) => anyhow::Error::new(err).context("make descriptors inheritable"),
        };
        let _ = set_inheritable(false);
        let _ = std::fs::remove_file(file);
        err
    }

    fn finish_input_hello(&mut self, client_id: ClientId) -> Vec<ReceivedPacket> {
        let Some(client) = self.clients.get_mut(&client_id) else {
            return Vec::new();
        };
        if client
            .hello_pending
            .as_ref()
            .is_some_and(|pending| !pending.forwarding)
        {
            let pending = client.hello_pending.take().expect("pending hello");
            client.greeted = true;
            self.send(client_id, server_message::Msg::HelloAck(pending.ack));
            return pending.packets;
        }
        Vec::new()
    }

    /// A client's forwarding is ready: its `HelloAck`, with the seq base of its
    /// bus connection and what the holder applied of its input, then what it
    /// sent meanwhile. Without a holder up it goes without forwarding: its pane
    /// messages are answered with the refusal.
    async fn on_forwarded(&mut self, ready: bus::forward::Ready) {
        let Some(client) = self.clients.get_mut(&ready.client) else {
            return;
        };
        let Some(pending) = &mut client.hello_pending else {
            return;
        };
        pending.forwarding = false;
        if let Some(seq_base) = ready.seq_base {
            pending.ack.seq_base = seq_base;
        }
        pending.ack.applied_input = ready.applied;
        let packets = self.finish_input_hello(ready.client);
        self.replay_hello_packets(ready.client, packets).await;
    }

    /// The bus connection of a client's forwarding ended under it (superseded,
    /// the server stopping): the client goes too, and connects again.
    pub(crate) fn refuse_forwarded(&mut self, client_id: ClientId) {
        if self.clients.contains_key(&client_id) {
            self.refuse(client_id, "the connection to the pane provider ended");
        }
    }

    async fn replay_hello_packets(&mut self, client_id: ClientId, packets: Vec<ReceivedPacket>) {
        for (packet, received) in packets {
            self.on_client_packet(client_id, packet, received).await;
        }
    }

    async fn on_client_packet(&mut self, client_id: ClientId, packet: Bytes, received: Instant) {
        // A client the supervisor has dropped may still have packets on the
        // way. Acting on them would subscribe a client nobody will ever
        // remove again.
        let Some(client) = self.clients.get_mut(&client_id) else {
            return;
        };
        let envelope = match tilr_proto::decode::<ClientMessage>(&packet) {
            Ok(envelope) => envelope,
            Err(err) => return self.send_error(client_id, &format!("bad packet: {err}")),
        };
        if let Some(pending) = &mut client.hello_pending {
            // Unknown message types do not consume queue space.
            if envelope.msg.is_none() {
                return;
            }
            if pending.packets.len() >= HELLO_QUEUE_PACKETS
                || packet.len() > HELLO_QUEUE_BYTES - pending.queued_bytes
            {
                return self.refuse(client_id, "too much data before HelloAck");
            }
            pending.queued_bytes += packet.len();
            pending.packets.push((packet, received));
            return;
        }
        let greeted = client.greeted;
        // The holder of `pane` stamps the client's input identity into what
        // it passes to a pane process: a packet that would not fit then is
        // refused here, as when the core passed it on.
        let stamp = tilr_proto::PaneCommand {
            input_identity: client.input_identity.clone(),
            ..Default::default()
        };
        if prost::Message::encoded_len(&envelope) + prost::Message::encoded_len(&stamp)
            > tilr_proto::MAX_BODY
        {
            return self.send_error(client_id, "bad packet: stamped packet body exceeds limit");
        }
        let input_seq = envelope.input_seq;
        let Some(msg) = envelope.msg else {
            // A message type this server does not know; see tilr.proto.
            return;
        };
        // A client speaking another version of the protocol would be
        // misunderstood in ways nobody notices; it is turned away instead.
        match &msg {
            Msg::Hello(hello) if hello.protocol_version != PROTOCOL_VERSION => {
                return self.refuse(
                    client_id,
                    &format!(
                        "unsupported protocol version {}: this server speaks {PROTOCOL_VERSION}",
                        hello.protocol_version
                    ),
                );
            }
            // The Unix socket is this user's alone: no token there.
            Msg::Hello(_)
                if self
                    .clients
                    .get(&client_id)
                    .is_some_and(|client| client.local) => {}
            Msg::Hello(hello) => match &self.token {
                Some(_) if hello.token.is_empty() => {
                    return self.refuse(client_id, "this server asks for its access token");
                }
                Some(token) if !auth::matches(token, &hello.token) => {
                    return self.refuse(client_id, "wrong access token");
                }
                _ => {}
            },
            _ if !greeted => return self.refuse(client_id, "expected Hello first"),
            _ => {}
        }
        // A `Ping` goes the way of the pane messages: its `Pong` follows their
        // answers, as it did from the core.
        if (bus::forward::is_pane_message(&msg) || matches!(msg, Msg::Ping(_)))
            && self
                .clients
                .get(&client_id)
                .is_some_and(|client| client.forward.is_some())
        {
            let message = ClientMessage {
                msg: Some(msg),
                seq: envelope.seq,
                input_seq,
            };
            return bus::forward::route(self, client_id, message);
        }
        match msg {
            Msg::Hello(hello) => {
                self.supersede(client_id, &hello.client_id, &hello.token);
                if let Some(client) = self.clients.get_mut(&client_id) {
                    client.greeted = false;
                    // Length-prefix each identity component before hashing: neither
                    // the token nor another transport's identity reaches a pane.
                    use sha2::{Digest, Sha256};
                    client.input_identity.clear();
                    if !hello.client_id.is_empty() {
                        let mut digest = Sha256::new();
                        digest.update([u8::from(client.local)]);
                        digest.update((hello.token.len() as u64).to_le_bytes());
                        digest.update(hello.token.as_bytes());
                        digest.update(hello.client_id.as_bytes());
                        client.input_identity = digest
                            .finalize()
                            .iter()
                            .map(|byte| format!("{byte:02x}"))
                            .collect();
                    }
                    client.host_events = hello.features.iter().any(|f| f == FEATURE_HOST_EVENTS);
                    client.agent = hello.features.iter().any(|f| f == FEATURE_AGENT);
                    client.clipboard_write =
                        hello.features.iter().any(|f| f == FEATURE_CLIPBOARD_WRITE);
                    tracing::info!(
                        client = client_id,
                        client_id = hello.client_id,
                        name = hello.client_name,
                        addr = %client.addr,
                        "client said hello"
                    );
                    client.client_id = hello.client_id;
                    client.name = hello.client_name;
                    client.token = hello.token;
                }
                let clipboard_max_bytes =
                    self.clipboard.as_ref().map(clipboard::Receiver::max_bytes);
                let fs_max_bytes = self.files.as_ref().map(files::Files::max_bytes);
                let features = [
                    (FEATURE_CLIPBOARD, clipboard_max_bytes.is_some()),
                    (FEATURE_FILES, fs_max_bytes.is_some()),
                    (FEATURE_HOST_EVENTS, self.host_events),
                    (FEATURE_AGENT, self.agent.is_some()),
                    (FEATURE_EXEC, self.exec),
                ];
                let ack = HelloAck {
                    protocol_version: PROTOCOL_VERSION,
                    server_version: crate::VERSION.into(),
                    update_channel: self.update_channel.as_str().into(),
                    features: features
                        .into_iter()
                        .filter(|(_, on)| *on)
                        .map(|(name, _)| name.to_owned())
                        .collect(),
                    clipboard_max_bytes: clipboard_max_bytes.unwrap_or(0),
                    server_id: self.server_id.to_string(),
                    fs_max_bytes: fs_max_bytes.unwrap_or(0),
                    seq_base: seq_base(client_id),
                    applied_input: Vec::new(),
                };
                let identity = self.clients[&client_id].input_identity.clone();
                {
                    let client = &self.clients[&client_id];
                    let id = bus::forward::bus_client_id(&client.client_id, &identity);
                    let name = client.name.clone();
                    // A second `Hello` on the connection supersedes its forwarding too.
                    let this = self.clients.get_mut(&client_id).expect("connected");
                    let mut superseded = std::mem::take(&mut this.superseded);
                    superseded.extend(this.forward.take().map(bus::forward::Forward::superseded));
                    let forward = bus::forward::start(self, client_id, &id, &name, superseded);
                    let client = self.clients.get_mut(&client_id).expect("connected");
                    client.forward = Some(forward);
                    client.hello_pending = Some(PendingHello {
                        ack,
                        forwarding: true,
                        packets: Vec::new(),
                        queued_bytes: 0,
                    });
                }
            }
            // Pane messages go to the holder of `pane`, through the client's
            // forwarding, which every greeted client has.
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
            | Msg::FinalizeInput(_) => {
                tracing::debug!(client = client_id, "a pane message without forwarding");
            }
            Msg::ClipboardPut(put) => self.on_clipboard_put(client_id, put),
            Msg::Ping(ping) => {
                self.send(
                    client_id,
                    server_message::Msg::Pong(Pong { nonce: ping.nonce }),
                );
            }
            msg @ (Msg::FsList(_)
            | Msg::FsStat(_)
            | Msg::FsRead(_)
            | Msg::FsWrite(_)
            | Msg::FsMkdir(_)
            | Msg::FsRename(_)
            | Msg::FsDelete(_)
            | Msg::FsWatch(_)
            | Msg::FsUnwatch(_)) => match &mut self.files {
                Some(files) => {
                    if let Some(client) = self.clients.get(&client_id) {
                        files.on_message(client_id, &client.tx, msg);
                    }
                }
                // Not offered, so not asked for by a client that listens.
                None => tracing::debug!(client = client_id, "files request while files are off"),
            },
            Msg::StreamData(data) => match &mut self.agent {
                Some(agent) => {
                    if let Some(reply) = agent.on_data(client_id, data) {
                        self.send(client_id, reply);
                    }
                }
                None => tracing::debug!(client = client_id, "stream data while the agent is off"),
            },
            Msg::StreamClose(close) => match &mut self.agent {
                Some(agent) => agent.on_close(client_id, close),
                None => tracing::debug!(client = client_id, "stream close while the agent is off"),
            },
            Msg::ExecStart(start) if start.server_command => {
                let local = self
                    .clients
                    .get(&client_id)
                    .is_some_and(|client| client.local);
                let (Some(execs), Some(client), true) =
                    (&mut self.execs, self.clients.get(&client_id), local)
                else {
                    let refused = tilr_proto::ExecStarted {
                        request_id: start.request_id,
                        error: "server commands are taken on the Unix socket only".into(),
                        ..Default::default()
                    };
                    return self.send(client_id, server_message::Msg::ExecStarted(refused));
                };
                let config_path = exec::update_config(&start.argv, self.config_path.as_deref());
                let mut argv = vec![crate::exe().to_string_lossy().into_owned()];
                argv.extend(start.argv);
                let start = tilr_proto::ExecStart { argv, ..start };
                if let Some(reply) = execs.on_message(
                    client_id,
                    &client.client_id,
                    &client.tx,
                    Msg::ExecStart(start),
                    config_path,
                ) {
                    self.send(client_id, reply);
                }
            }
            Msg::ExecStart(start) if !self.exec => {
                tracing::debug!(client = client_id, "exec request while exec is off");
                let refused = tilr_proto::ExecStarted {
                    request_id: start.request_id,
                    error: "exec is turned off".into(),
                    ..Default::default()
                };
                self.send(client_id, server_message::Msg::ExecStarted(refused));
            }
            msg @ (Msg::ExecStart(_)
            | Msg::ExecInput(_)
            | Msg::ExecSignal(_)
            | Msg::ExecCancel(_)) => {
                let (Some(execs), Some(client)) = (&mut self.execs, self.clients.get(&client_id))
                else {
                    return tracing::debug!(client = client_id, "exec request while exec is off");
                };
                if let Some(reply) =
                    execs.on_message(client_id, &client.client_id, &client.tx, msg, None)
                {
                    self.send(client_id, reply);
                }
            }
        }
    }

    fn on_agent_output(&mut self, output: agent::Output) {
        let Some(agent) = &mut self.agent else {
            return;
        };
        match output {
            agent::Output::Connected { pane_id, stream } => {
                let clients = &self.clients;
                agent.connected(pane_id, stream, |client_id| {
                    clients
                        .get(&client_id)
                        .filter(|client| client.agent)
                        .map(|client| client.tx.clone())
                });
            }
            agent::Output::Ended { stream_id } => agent.ended(stream_id),
        }
    }

    fn on_files_output(&mut self, output: files::Output) {
        match output {
            files::Output::Send(client_id, msg) => self.send(client_id, msg),
            files::Output::Watching {
                client,
                request_id,
                path,
                watch,
            } => {
                // A client that left meanwhile: the watch is dropped here.
                if !self.clients.contains_key(&client) {
                    return;
                }
                if let Some(files) = &mut self.files {
                    let ack = files.add_watch(client, request_id, path, watch);
                    self.send(client, ack);
                }
            }
        }
    }

    /// Pass a program's request on to the clients watching its pane that
    /// announced "host-events" in their Hello. Returns how many those are.
    fn on_host_event(&mut self, request: host::Request) -> Result<usize, String> {
        let pane_id = request
            .pane_id
            .parse::<PaneId>()
            .ok()
            .filter(|id| self.forwarding.known.contains_key(id))
            .ok_or_else(|| format!("no such pane: {}", request.pane_id))?;
        let subscribers = self.watchers(pane_id);
        let packet = tilr_proto::encode(&ServerMessage::from(server_message::Msg::HostEvent(
            HostEvent {
                pane_id: pane_id.to_string(),
                name: request.name,
                kind: request.kind,
                path: request.path,
                args: request.args,
            },
        )));
        let mut delivered = 0;
        let mut stuck = Vec::new();
        for client_id in subscribers {
            let Some(client) = self.clients.get(&client_id) else {
                continue;
            };
            if !client.host_events {
                continue;
            }
            if client.tx.try_send(packet.clone().into()).is_ok() {
                delivered += 1;
            } else {
                stuck.push(client_id);
            }
        }
        for client_id in stuck {
            self.drop_stuck(client_id);
        }
        if delivered == 0 {
            return Err("no tilr client attached".into());
        }
        tracing::info!(pane = %pane_id, clients = delivered, "host event delivered");
        Ok(delivered)
    }

    /// The server's `xclip` or `wl-copy` in a pane put a copy in the store:
    /// it goes to the clients watching the pane; `reply` gets how many those
    /// are. A pane the core has not heard of yet (just created) is asked of
    /// the holder of `pane` first: the copy stays in the store meanwhile, and a
    /// pane the holder does not have is refused as before.
    fn on_shim_copy(
        &mut self,
        request: host::Request,
        reply: tokio::sync::oneshot::Sender<Result<usize, String>>,
    ) {
        if self.clipboard.is_none() {
            let _ = reply.send(Err("the clipboard is turned off on this server".into()));
            return;
        }
        let named = &request.pane_id;
        let no_such_pane = format!("no such pane: {named}");
        let Ok(pane_id) = named.parse::<PaneId>() else {
            let _ = reply.send(Err(no_such_pane));
            return;
        };
        let Some(inode) = request.copy_id else {
            let _ = reply.send(Err("clipboard-write needs the copy_id of the copy".into()));
            return;
        };
        let Some(sha256) = request.sha256.filter(|hash| !hash.is_empty()) else {
            let _ = reply.send(Err(
                "clipboard-write requires a SHA-256 digest (sha256)".into()
            ));
            return;
        };
        let Some(mime) = request.mime else {
            let _ = reply.send(Err("clipboard-write requires a MIME type (mime)".into()));
            return;
        };
        let copy_id = clipboard::CopyId {
            inode,
            mime,
            sha256,
        };
        if let Some(creator) = self.forwarding.known.get(&pane_id).cloned() {
            let _ = reply.send(self.shim_copy(pane_id, creator, copy_id));
            return;
        }
        let Some(asking) = bus::forward::ask_creator(self, pane_id) else {
            let _ = reply.send(Err(no_such_pane));
            return;
        };
        let events = self.events.clone();
        tokio::spawn(async move {
            let creator = asking.await;
            let _ = events.send(Event::Core(bus::CoreCmd::With(Box::new(move |s| {
                let answer = match creator {
                    Some(creator) => s.shim_copy(pane_id, creator, copy_id),
                    None => {
                        tracing::info!(pane = %pane_id, "clipboard: a copy for a pane the holder of pane does not have was dropped");
                        Err(no_such_pane)
                    }
                };
                let _ = reply.send(answer);
            }))));
        });
    }

    /// Copy `copy_id` of the store, made in `pane_id` created by `creator`.
    fn shim_copy(
        &mut self,
        pane_id: PaneId,
        creator: String,
        copy_id: clipboard::CopyId,
    ) -> Result<usize, String> {
        let Some(clipboard) = &self.clipboard else {
            return Err("the clipboard is turned off on this server".into());
        };
        let Some(content) = clipboard.take_copied(&copy_id)? else {
            // Replaced (or expired) before the server heard of it: what
            // replaced it goes its own way.
            return Ok(0);
        };
        Ok(self.send_copy(pane_id, creator, content.mime, content.data.into()))
    }

    /// Send a copy made in `pane_id` (created by `creator`) to each client
    /// watching it that takes copies, in chunks on its bulk lane, ending a copy
    /// still being sent to it. Returns how many clients it goes to.
    fn send_copy(&mut self, pane_id: PaneId, creator: String, mime: String, data: Bytes) -> usize {
        self.last_copy += 1;
        let transfer_id = self.last_copy;
        // Hook of `bus-core-services`: `pane.copied` and `clipboard.get`.
        bus::core::clipboard::copied(self, pane_id, creator, transfer_id, &mime, &data);
        self.copy_to_watchers(pane_id, transfer_id, mime, data)
    }

    /// The clients watching `pane_id`: those the `tilr.v1` forwarding knows.
    fn watchers(&self, pane_id: PaneId) -> Vec<ClientId> {
        self.forwarding.watchers(pane_id)
    }

    /// Send copy `transfer_id` made in `pane_id` to the clients watching it
    /// that take copies (`ClipboardWrite`); how many.
    pub(crate) fn copy_to_watchers(
        &mut self,
        pane_id: PaneId,
        transfer_id: u64,
        mime: String,
        data: Bytes,
    ) -> usize {
        let mut sent = 0;
        for client_id in self.watchers(pane_id) {
            let Some(client) = self.clients.get(&client_id) else {
                continue;
            };
            if !client.clipboard_write {
                continue;
            }
            // The older copy ends before the newer starts. A chunk of it
            // under way on another thread may still be queued after the
            // newer one's first: the client drops chunks of a transfer
            // older than the one it has.
            if let Some(older) = self.copies.remove(&client_id) {
                older.abort();
            }
            let to_client = client.tx.clone();
            let (pane_id, mime, data) = (pane_id.to_string(), mime.clone(), data.clone());
            let task = tokio::spawn(async move {
                let total_size = data.len() as u64;
                let mut offset = 0;
                loop {
                    let end = data.len().min(offset + files::CHUNK);
                    let last = end == data.len();
                    let chunk = ClipboardWrite {
                        transfer_id,
                        pane_id: pane_id.clone(),
                        mime: mime.clone(),
                        total_size,
                        data: data.slice(offset..end),
                        last,
                    };
                    let packet = tilr_proto::encode(&ServerMessage::from(
                        server_message::Msg::ClipboardWrite(chunk),
                    ));
                    if to_client.send_bulk(packet).await.is_err() || last {
                        return;
                    }
                    offset = end;
                }
            });
            self.copies.insert(client_id, task.abort_handle());
            sent += 1;
        }
        tracing::info!(pane = %pane_id, clients = sent, size = data.len(), "clipboard: copied in a pane");
        sent
    }

    fn on_clipboard_put(&mut self, client_id: ClientId, put: ClipboardPut) {
        let ack = match &mut self.clipboard {
            Some(clipboard) => clipboard.on_chunk(client_id, put),
            // Refuse once, on the chunk that opens the transfer.
            None => (!put.mime.is_empty()).then(|| ClipboardAck {
                transfer_id: put.transfer_id,
                ok: false,
                error: "the clipboard is turned off on this server".into(),
            }),
        };
        if let Some(ack) = ack {
            if !ack.ok {
                tracing::warn!(
                    client = client_id,
                    "clipboard upload refused: {}",
                    ack.error
                );
            }
            self.send(client_id, server_message::Msg::ClipboardAck(ack));
        }
    }

    /// Every tick: a connection that has not said `Hello` within
    /// [`HELLO_TIMEOUT`] of its WebSocket opening is closed, whatever the
    /// client timeout, so a connection without Hello is held at most that
    /// long plus one tick.
    fn close_ungreeted(&mut self) {
        let late: Vec<ClientId> = self
            .clients
            .iter()
            .filter(|(_, client)| {
                !client.greeted
                    && client.hello_pending.is_none()
                    && client.connected.elapsed() >= HELLO_TIMEOUT
            })
            .map(|(id, _)| *id)
            .collect();
        for id in late {
            self.drop_client(id, Gone::Dropped(ClientDrop::NoHello));
        }
    }

    /// Forget a client and end its connection, saying why.
    fn drop_client(&mut self, client_id: ClientId, why: Gone) {
        let Some(client) = self.clients.remove(&client_id) else {
            return;
        };
        let (id, addr) = (client.client_id.as_str(), client.addr);
        let closing = match why {
            Gone::Disconnected => {
                tracing::info!(client = client_id, client_id = id, %addr, "client disconnected");
                None
            }
            Gone::Refused => Some(Closing::Flush),
            Gone::Dropped(drop) => {
                self.metrics.count_drop(drop);
                let (code, reason) = match drop {
                    ClientDrop::Superseded => {
                        tracing::info!(
                            client = client_id,
                            client_id = id,
                            %addr,
                            "client superseded by a newer connection of the same client, dropping"
                        );
                        (close::SUPERSEDED, close::SUPERSEDED_REASON)
                    }
                    ClientDrop::TooSlow => {
                        tracing::warn!(client = client_id, client_id = id, %addr, "client too slow, dropping");
                        (close::TOO_SLOW, close::TOO_SLOW_REASON)
                    }
                    ClientDrop::Silent => {
                        tracing::warn!(client = client_id, client_id = id, %addr, "client went silent, dropping");
                        (close::TIMEOUT, close::TIMEOUT_REASON)
                    }
                    ClientDrop::NoPong => {
                        tracing::warn!(
                            client = client_id,
                            client_id = id,
                            %addr,
                            "client stopped answering pings, dropping"
                        );
                        (close::TIMEOUT, close::TIMEOUT_REASON)
                    }
                    ClientDrop::NoHello => {
                        tracing::warn!(
                            client = client_id,
                            %addr,
                            "client sent no Hello in {}s, dropping",
                            HELLO_TIMEOUT.as_secs()
                        );
                        (close::TIMEOUT, close::TIMEOUT_REASON)
                    }
                };
                Some(Closing::Now(code, reason))
            }
        };
        // The connection's writer closes it; whatever else still holds the
        // queue's sender (an agent stream) does not keep it open.
        if let Some(closing) = closing {
            let _ = client.close.send(closing);
        }
        if let Some(clipboard) = &mut self.clipboard {
            clipboard.drop_client(client_id);
        }
        if let Some(copy) = self.copies.remove(&client_id) {
            copy.abort();
        }
        if let Some(files) = &mut self.files {
            files.drop_client(client_id);
        }
        if let Some(agent) = &mut self.agent {
            agent.drop_client(client_id);
        }
        if let Some(execs) = &mut self.execs {
            execs.drop_client(client_id);
        }
        bus::forward::drop_client(self, client_id);
    }

    /// Drop a client whose queue took no more: too slow, unless its
    /// connection is already gone.
    fn drop_stuck(&mut self, client_id: ClientId) {
        let gone = self
            .clients
            .get(&client_id)
            .is_some_and(|client| client.tx.closed());
        let why = if gone {
            Gone::Disconnected
        } else {
            Gone::Dropped(ClientDrop::TooSlow)
        };
        self.drop_client(client_id, why);
    }

    /// A client says hello with `client_id`: close the connections it made
    /// before that are still open, under the same token. They are what a
    /// network the client left still holds (a half-open connection, a ghost
    /// viewer until the client timeout).
    fn supersede(&mut self, new: ClientId, client_id: &str, token: &str) {
        if client_id.is_empty() {
            return;
        }
        // A connection on the Unix socket supersedes only those, and one on
        // TCP only those: neither speaks for the other.
        let local = self.clients.get(&new).is_some_and(|client| client.local);
        let old: Vec<ClientId> = self
            .clients
            .iter()
            .filter(|&(&id, client)| {
                id != new
                    && (client.greeted || client.hello_pending.is_some())
                    && client.local == local
                    && client.client_id == client_id
                    && auth::matches(&client.token, token)
            })
            .map(|(&id, _)| id)
            .collect();
        for id in old {
            if let (Some(old), Some(by)) = (self.clients.get(&id), self.clients.get(&new)) {
                tracing::info!(
                    client = id,
                    client_id,
                    addr = %old.addr,
                    by = new,
                    by_addr = %by.addr,
                    "superseding the client's older connection"
                );
            }
            // Its forwarding goes on to the new client's: the holder of `pane`
            // learns that it was superseded, not that it ended.
            let forward = self.clients.get_mut(&id).and_then(|old| old.forward.take());
            self.drop_client(id, Gone::Dropped(ClientDrop::Superseded));
            if let (Some(forward), Some(by)) = (forward, self.clients.get_mut(&new)) {
                by.superseded.push(forward.superseded());
            }
        }
    }

    /// The counters `/metrics` reports; the pane families are the holder's.
    fn metrics_snapshot(&self) -> metrics::Snapshot {
        metrics::Snapshot {
            version: crate::VERSION.into(),
            server_id: self.server_id.to_string(),
            clients: self.clients.len(),
            panes: Vec::new(),
            holder: self.bus.broker().cloned(),
            instances: Vec::new(),
        }
    }

    /// Wait, up to [`FLUSH_TIMEOUT`], until everything queued for the
    /// clients is written out.
    async fn flush_clients(&self) {
        let deadline = tokio::time::Instant::now() + FLUSH_TIMEOUT;
        while tokio::time::Instant::now() < deadline
            && self
                .clients
                .values()
                .any(|client| !client.tx.closed() && !client.tx.idle())
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn send(&mut self, client_id: ClientId, msg: server_message::Msg) {
        let packet = tilr_proto::encode(&ServerMessage::from(msg));
        let stuck = self
            .clients
            .get(&client_id)
            .is_some_and(|client| client.tx.try_send(packet.into()).is_err());
        if stuck {
            self.drop_stuck(client_id);
        }
    }

    fn send_error(&mut self, client_id: ClientId, message: &str) {
        self.send(
            client_id,
            server_message::Msg::Error(ProtoError {
                message: message.to_owned(),
            }),
        );
    }

    /// Tell the client why and close its connection.
    fn refuse(&mut self, client_id: ClientId, reason: &str) {
        tracing::warn!(client = client_id, "refusing client: {reason}");
        self.send_error(client_id, reason);
        // The writer can send a liveness Ping before it receives the close signal.
        #[cfg(feature = "failpoints")]
        crate::fail::point("refusal-before-close").expect("refusal pause failed");
        // The writer sends what is queued, then closes.
        self.drop_client(client_id, Gone::Refused);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A supervisor with no listener, pane provider or features: the liveness of
    /// a `tilr.v1` connection needs none of them.
    fn test_supervisor(events: mpsc::UnboundedSender<Event>) -> Supervisor {
        Supervisor {
            events,
            listener: None,
            local: None,
            clients: HashMap::new(),
            server_id: Uuid::new_v4(),
            update_channel: crate::update::Channel::default(),
            config_path: None,
            token: None,
            tunnel: cloud::Tunnel::off(),
            clipboard: None,
            files: None,
            host_events: false,
            agent: None,
            execs: None,
            exec: false,
            metrics: Arc::default(),
            next_client_id: Arc::new(AtomicU64::new(3)),
            copies: HashMap::new(),
            last_copy: 0,
            bus: bus::core::CoreState::default(),
            forwarding: bus::forward::Table::default(),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_still_sends_but_no_longer_hears_the_server_is_dropped() {
        check_unread_client(10, ClientDrop::NoPong).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_whose_ping_sender_stalls_is_dropped_as_silent() {
        check_unread_client(1, ClientDrop::Silent).await;
    }

    async fn check_unread_client(pings: u32, expected: ClientDrop) {
        use tokio::time::{advance, timeout};
        use tokio_tungstenite::{WebSocketStream, tungstenite::protocol::Role};
        use tracing::instrument::WithSubscriber;

        let client_timeout = Duration::from_secs(1);
        let ping_interval = Duration::from_millis(100);
        let wait_limit = Duration::from_secs(2);
        let (events, mut incoming) = mpsc::unbounded_channel();
        let mut supervisor = test_supervisor(events.clone());
        let (client_io, server_io) = tokio::io::duplex(8192);
        let mut client = WebSocketStream::from_raw_socket(client_io, Role::Client, None).await;
        let server = WebSocketStream::from_raw_socket(server_io, Role::Server, None).await;
        let connection = tokio::spawn(serve_main_websocket(
            Connection {
                id: 2,
                peer: Peer::Unix(None),
                local: true,
                socket: -1,
            },
            server,
            Some(client_timeout),
            Arc::clone(&supervisor.metrics),
            events,
        ));
        let connected = timeout(wait_limit, incoming.recv()).await.unwrap().unwrap();
        assert!(matches!(connected, Event::ClientConnected { id: 2, .. }));
        supervisor.on_event(connected).await;
        supervisor.clients.get_mut(&2).unwrap().greeted = true;

        // A stall is one Ping followed by a full second without traffic.
        // Otherwise each receipt proves that the reader updated its last-heard
        // time before the test advances again. The client never reads or pongs.
        for nonce in 0..pings {
            let packet = tilr_proto::encode(&ClientMessage::from(Msg::Ping(tilr_proto::Ping {
                nonce: u64::from(nonce),
            })));
            let event = timeout(wait_limit, async {
                client.send(Message::Binary(packet.clone())).await.unwrap();
                incoming.recv().await.unwrap()
            })
            .await
            .expect("client Ping did not reach the server");
            assert!(
                matches!(&event, Event::ClientPacket { id: 2, packet: got, .. } if *got == packet)
            );
            supervisor.on_event(event).await;
            if nonce + 1 < pings {
                advance(ping_interval).await;
            }
        }
        advance(client_timeout - ping_interval * (pings - 1)).await;
        let gone = timeout(wait_limit, incoming.recv())
            .await
            .expect("client was not dropped")
            .unwrap();
        match gone {
            Event::ClientGone { id: 2, why } => assert_eq!(why, Some(expected)),
            _ => panic!("expected client 2 to be dropped"),
        }
        let log = LivenessLog::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        supervisor.on_event(gone).with_subscriber(subscriber).await;
        let entries = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        assert_eq!(
            entries.contains("client stopped answering pings"),
            expected == ClientDrop::NoPong
        );
        assert_eq!(
            entries.contains("client went silent"),
            expected == ClientDrop::Silent
        );

        assert!(
            !supervisor.clients.contains_key(&2),
            "client 2 is still listed"
        );

        // Observe the close only after the outcome is fixed. No read can
        // answer a server Ping while liveness is still being decided.
        timeout(wait_limit, async {
            loop {
                match client.next().await.unwrap().unwrap() {
                    Message::Close(Some(frame)) => {
                        assert_eq!(u16::from(frame.code), close::TIMEOUT);
                        assert_eq!(frame.reason, close::TIMEOUT_REASON);
                        client.flush().await.unwrap();
                        break;
                    }
                    Message::Ping(_) | Message::Binary(_) => {}
                    other => panic!("unexpected message before timeout close: {other:?}"),
                }
            }
            connection.await.unwrap();
        })
        .await
        .expect("timeout close handshake did not finish");
    }

    #[derive(Clone, Default)]
    struct LivenessLog(Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for LivenessLog {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().write(bytes)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_client_is_judged_silent_or_deaf_by_what_it_sends_and_answers() {
        let timeout = Duration::from_secs(30);
        let now = tokio::time::Instant::now();
        let ago = |secs| now - Duration::from_secs(secs);
        // Answers, talks: look again when the first of the two runs out.
        assert_eq!(judge(ago(1), ago(5), timeout), Ok(ago(5) + timeout));
        // Nothing heard for the timeout.
        assert_eq!(judge(ago(31), ago(31), timeout), Err(ClientDrop::Silent));
        // Still talking, no pong for the timeout: the way to it is gone.
        assert_eq!(judge(ago(1), ago(31), timeout), Err(ClientDrop::NoPong));
        // Quiet for a while and no pong: the rest of its timeout as silent.
        assert_eq!(judge(ago(20), ago(31), timeout), Ok(ago(20) + timeout));
    }

    #[test]
    fn metrics_without_a_token_are_for_this_machine_only() {
        for host in [
            "localhost",
            "LOCALHOST:7890",
            "127.0.0.1",
            "127.0.0.1:7890",
            "[::1]",
            "[::1]:7890",
            "10.0.0.5:7890",
        ] {
            assert!(host_allowed(host, "10.0.0.5"), "{host}");
        }
        for host in [
            "",
            "evil.example",
            "evil.example:7890",
            "localhost.evil.example",
            "127.0.0.2",
            "[::2]:7890",
            "[::1",
            "[::1]x",
            "10.0.0.5:7890",
        ] {
            assert!(!host_allowed(host, ""), "{host}");
        }
    }
}
