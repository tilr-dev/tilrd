//! Attached to a pane: the terminal shows its frames and sends it the keys,
//! the mouse (when the program in the pane asks for it), pastes and the
//! terminal's size.
//!
//! The terminal is in raw mode on the alternate screen. Ctrl+] is the
//! prefix: Ctrl+] d detaches, Ctrl+] Ctrl+] sends Ctrl+] itself; any other
//! key after it is sent as usual.
//!
//! A connection that drops (the network, the server reloading) is made
//! again with the same client id; meanwhile the bottom row says so, and
//! input is buffered until acknowledged, and Ctrl+] d still detaches. A
//! local server that is gone for good (its socket nobody's) ends the attach,
//! as does a close as superseded (4000): another connection says `Hello`
//! with this client's id, and reconnecting would take the pane back from it
//! in a loop.
//!
//! Text a program in the pane copies to the clipboard (`pane.copied`) is
//! written to the terminal as OSC 52, so the user's terminal puts it on the
//! clipboard of their machine, as it decides for a program over ssh.
//!
//! SIGTERM, SIGHUP and SIGINT restore the terminal, then end the process.

use std::collections::VecDeque;
use std::io::Write;
use std::time::Duration;

use anyhow::Result;
use base64::Engine;
use bytes::Bytes;
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event,
    EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton as TermButton,
    MouseEvent, MouseEventKind,
};
use crossterm::style::{
    Attribute, Color as TermColor, Print, SetAttribute, SetBackgroundColor, SetForegroundColor,
    SetUnderlineColor,
};
use crossterm::terminal::{
    BeginSynchronizedUpdate, Clear, ClearType, DisableLineWrap, EnableLineWrap,
    EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen,
};
use crossterm::{cursor, execute, queue, terminal};
use futures_util::{FutureExt, StreamExt, future::BoxFuture, stream::FuturesOrdered};
use pane::{
    Color, CursorShape, Frame, KeyAction, KeyInput, MouseAction, MouseButton, MouseInput, NamedKey,
    Paste, Scroll, Style, Underline, attrs, color, input_request::Input as Msg, mods,
};
use prost::Message;
use tilr_bus::{
    Bus, BusError, ChunkStream, StreamOptions, Subscription, clipboard, close, codes, limits,
    methods, pane,
};
use tokio::time::Instant;

use crate::conn::{Conn, ConnectError};
use crate::daemon;
use crate::target::Target;

const WHEEL_SCROLL_ROWS: i32 = 3;
/// How often a connection is pinged, and how long it may stay silent.
const PING_EVERY: Duration = Duration::from_secs(5);
const SILENT_FOR: Duration = Duration::from_secs(15);
/// Waits between reconnect attempts: from the first to the last, doubling.
const RETRY_FIRST: Duration = Duration::from_millis(100);
const RETRY_LAST: Duration = Duration::from_secs(2);
/// Give already sent input a brief chance to finish without delaying detach.
const DETACH_TIMEOUT: Duration = Duration::from_millis(250);

/// How an attach ended.
pub enum Exit {
    Detached,
    PaneExited(i32),
    /// The pane was closed elsewhere, or was gone after a reconnect.
    PaneGone,
    /// The local server stopped.
    ServerGone,
    /// The server closed the connection as superseded by a newer one of
    /// this client id.
    Superseded,
}

/// Attach to `pane_id` over `conn` until detached or the pane ends.
pub async fn run(conn: Conn, target: &Target, client_id: &str, pane_id: &str) -> Result<Exit> {
    let guard = TerminalGuard::enter()?;
    let mut attach = Attach {
        target,
        client_id,
        pane_id,
        mouse_captured: false,
        prefix: false,
    };
    let outcome = attach.event_loop(conn).await;
    drop(guard);
    outcome
}

struct Attach<'a> {
    target: &'a Target,
    client_id: &'a str,
    pane_id: &'a str,
    /// The outer terminal reports the mouse: the pane's program wants it.
    mouse_captured: bool,
    /// Ctrl+] was pressed: the next key is a command.
    prefix: bool,
}

/// Fetch only the text of the announced copy, and only after its successful End.
async fn fetch_copy(bus: Bus, copy: pane::Copied) -> Result<Option<Vec<u8>>, BusError> {
    if !copy
        .mime
        .get(..5)
        .is_some_and(|kind| kind.eq_ignore_ascii_case("text/"))
    {
        return Ok(None);
    }
    let request = clipboard::GetRequest {
        transfer_id: copy.transfer_id,
    };
    let mut stream = bus
        .stream(
            methods::CLIPBOARD_GET.name,
            request.encode_to_vec(),
            StreamOptions::default(),
        )
        .await?;
    let mut data = Vec::new();
    let mut first = true;
    while let Some(chunk) = stream.next().await {
        let chunk: clipboard::ClipboardData = chunk?.decode()?;
        if chunk.transfer_id != copy.transfer_id
            || (first
                && (chunk.pane_id != copy.pane_id
                    || chunk.mime != copy.mime
                    || chunk.total_size != copy.total_size))
            || data.len() as u64 + chunk.data.len() as u64 > copy.total_size
        {
            return Ok(None);
        }
        first = false;
        data.extend_from_slice(&chunk.data);
    }
    Ok((!first && data.len() as u64 == copy.total_size).then(|| osc_52(&data)))
}

/// The OSC 52 sequence that puts `data` on the terminal's clipboard.
fn osc_52(data: &[u8]) -> Vec<u8> {
    let mut out = b"\x1b]52;c;".to_vec();
    out.extend(
        base64::engine::general_purpose::STANDARD
            .encode(data)
            .bytes(),
    );
    out.extend(b"\x1b\\");
    out
}

/// What one key does.
enum Keyed {
    Send(Msg),
    Resize(u16, u16),
    Detach,
    Nothing,
}

/// One pane and one client_id for the life of this outbox. Store the wire
/// payload, so replay uses exactly the same sequence and data.
#[derive(Clone)]
struct Packet {
    method: &'static str,
    payload: Bytes,
    seq: u64,
}

impl Packet {
    async fn send(self, bus: Bus) -> Result<u64, BusError> {
        let ack: pane::InputAck = bus
            .call(self.method, self.payload, Default::default())
            .await?
            .decode()?;
        if ack.seq < self.seq {
            return Err(BusError::bad_reply("pane input was not acknowledged"));
        }
        Ok(ack.seq)
    }
}

#[derive(Default)]
struct Delivery {
    pending: VecDeque<Packet>,
    bytes: usize,
    last: u64,
}

impl Delivery {
    fn push(&mut self, pane_id: &str, action: Keyed) -> Result<Packet, &'static str> {
        let seq = self.last.checked_add(1).ok_or("input sequence exhausted")?;
        let (method, payload) = match action {
            Keyed::Send(input) => (
                methods::PANE_INPUT.name,
                pane::InputRequest {
                    pane_id: pane_id.into(),
                    input: Some(input),
                    input_seq: seq,
                    ..Default::default()
                }
                .encode_to_vec(),
            ),
            Keyed::Resize(cols, rows) => (
                methods::PANE_RESIZE.name,
                resize(pane_id, cols, rows, seq).encode_to_vec(),
            ),
            _ => unreachable!("only input goes into the outbox"),
        };
        if self.pending.len() == 4096 || payload.len() > (4 << 20) - self.bytes {
            return Err("input buffer full: input was not accepted");
        }
        let packet = Packet {
            method,
            payload: payload.into(),
            seq,
        };
        self.bytes += packet.payload.len();
        self.last = seq;
        self.pending.push_back(packet.clone());
        Ok(packet)
    }

    fn acknowledge(&mut self, seq: u64) {
        while let Some(packet) = self.pending.pop_front_if(|p| p.seq <= seq) {
            self.bytes -= packet.payload.len();
        }
    }
}

type Replies = FuturesOrdered<BoxFuture<'static, Result<u64, BusError>>>;

struct Session {
    bus: Bus,
    output: ChunkStream,
    copies: Option<Subscription>,
    replies: Replies,
}

impl Session {
    /// Reconcile the snapshot taken at disconnect. Input typed during the
    /// handshake stays in the outbox until the new session is ready.
    async fn open(
        bus: &Bus,
        pane_id: &str,
        replay: Option<VecDeque<Packet>>,
    ) -> Result<Self, BusError> {
        // A cut can also happen before the output stream opens, while
        // waiting for the subscription, applied counters or replay replies.
        tokio::select! {
            result = Self::prepare(bus, pane_id, replay) => result,
            info = bus.watch_websocket(PING_EVERY, SILENT_FOR) => {
                Err(info.error.unwrap_or_else(|| BusError::unavailable(info.reason)))
            }
        }
    }

    async fn prepare(
        bus: &Bus,
        pane_id: &str,
        replay: Option<VecDeque<Packet>>,
    ) -> Result<Self, BusError> {
        let copies = match bus.subscribe(methods::events::PANE_COPIED).await {
            Ok(sub) => Some(sub),
            Err(err) if err.code() == codes::DENIED => None,
            Err(err) => return Err(err),
        };
        let mut replies = Replies::new();
        if let Some(replay) = replay {
            let counters: pane::AppliedReply = bus
                .call_typed(
                    methods::PANE_APPLIED.name,
                    &pane::AppliedRequest::default(),
                    Default::default(),
                )
                .await?;
            let applied = counters
                .applied
                .into_iter()
                .find(|ack| ack.pane_id == pane_id)
                .map_or(0, |ack| ack.seq);
            for packet in replay.into_iter().filter(|p| p.seq > applied) {
                replies.push_back(packet.send(bus.clone()).boxed());
            }
            while let Some(ack) = replies.next().await {
                ack?;
            }
        }
        // Refresh after replay, so an older queued resize cannot win.
        let (cols, rows) = crate::size();
        let _: pane::InputAck = bus
            .call_typed(
                methods::PANE_RESIZE.name,
                &resize(pane_id, cols, rows, 0),
                Default::default(),
            )
            .await?;
        let request = pane::OutputRequest {
            pane_id: pane_id.into(),
            ..Default::default()
        };
        let output = bus
            .stream(
                methods::PANE_OUTPUT.name,
                request.encode_to_vec(),
                StreamOptions::default().window(limits::PANE_OUTPUT_WINDOW),
            )
            .await?;
        Ok(Self {
            bus: bus.clone(),
            copies,
            output,
            replies,
        })
    }

    fn send(&mut self, packet: Packet) {
        self.replies
            .push_back(packet.send(self.bus.clone()).boxed());
    }

    async fn detach(&mut self) -> Exit {
        // Only finalize once every admitted input has been acknowledged.
        let _ = tokio::time::timeout(DETACH_TIMEOUT, async {
            while let Some(ack) = self.replies.next().await {
                ack?;
            }
            self.bus
                .call_typed::<_, pane::InputFinalizeReply>(
                    methods::PANE_INPUT_FINALIZE.name,
                    &pane::InputFinalizeRequest {},
                    Default::default(),
                )
                .await
        })
        .await;
        Exit::Detached
    }
}

impl Attach<'_> {
    fn input_event(&mut self, event: Event) -> Keyed {
        let message = match event {
            Event::Key(key) => return self.key(&key),
            Event::Mouse(mouse) => mouse_message(&mouse, self.mouse_captured),
            Event::Paste(text) => Some(Msg::Paste(Paste { text })),
            Event::Resize(cols, rows) if cols > 0 && rows > 0 => return Keyed::Resize(cols, rows),
            _ => None,
        };
        message.map_or(Keyed::Nothing, Keyed::Send)
    }

    async fn event_loop(&mut self, conn: Conn) -> Result<Exit> {
        let mut input = EventStream::new();
        let mut delivery = Delivery::default();
        let (mut session, mut next_attempt) =
            match Session::open(&conn.bus, self.pane_id, None).await {
                Ok(session) => (Some(session), Instant::now()),
                Err(err) => {
                    if let Some(exit) = exit_on_loss(&conn.bus, &err).await? {
                        return Ok(exit);
                    }
                    disconnected(&err.to_string(), None)?;
                    (None, Instant::now() + RETRY_FIRST)
                }
            };
        drop(conn);
        let mut backoff = Backoff::default();
        let mut served = true;
        loop {
            let Some(live) = &mut session else {
                let (target, client_id, pane_id) = (self.target, self.client_id, self.pane_id);
                let snapshot = delivery.pending.clone();
                let last = delivery.last;
                let wait = next_attempt;
                let mut pending = std::pin::pin!(async move {
                    tokio::time::sleep_until(wait).await;
                    reconnect(target, client_id, pane_id, snapshot).await
                });
                let outcome = loop {
                    tokio::select! {
                        outcome = &mut pending => break outcome,
                        event = input.next() => {
                            let Some(event) = event else { return Ok(Exit::Detached) };
                            match self.input_event(event?) {
                                Keyed::Detach => return Ok(Exit::Detached),
                                Keyed::Nothing => {}
                                action => if let Err(err) = delivery.push(pane_id, action) { status(err)?; }
                            }
                        }
                    }
                };
                backoff.attempts += 1;
                match outcome {
                    Attempt::Connected(mut fresh) => {
                        delivery.acknowledge(last);
                        for packet in &delivery.pending {
                            fresh.send(packet.clone());
                        }
                        session = Some(fresh);
                        served = false;
                    }
                    Attempt::PaneGone => return Ok(Exit::PaneGone),
                    Attempt::ServerGone => return Ok(Exit::ServerGone),
                    Attempt::Superseded => return Ok(Exit::Superseded),
                    Attempt::Untrusted(err) => return Err(err),
                    Attempt::Failed(err) => next_attempt = backoff.failed(&err)?,
                }
                continue;
            };
            let bus = live.bus.clone();
            let mut heartbeat = std::pin::pin!(bus.watch_websocket(PING_EVERY, SILENT_FOR));
            let mut copy = None;
            let lost = loop {
                tokio::select! {
                    info = &mut heartbeat => {
                        if info.code == Some(close::SUPERSEDED) { return Ok(Exit::Superseded); }
                        break info.error.unwrap_or_else(|| BusError::unavailable(info.reason));
                    }
                    Some(ack) = live.replies.next(), if !live.replies.is_empty() => match ack {
                        Ok(seq) => delivery.acknowledge(seq),
                        Err(err) => break err,
                    },
                    chunk = live.output.next() => match chunk {
                        Some(Ok(chunk)) => {
                            let output: pane::PaneOutput = chunk.decode()?;
                            if let Some(pane::pane_output::Output::Frame(frame)) = output.output
                                && frame.pane_id == self.pane_id {
                                if !std::mem::replace(&mut served, true) {
                                    backoff = Backoff::default();
                                }
                                self.capture_mouse(frame.mouse_tracking)?;
                                draw(&frame)?;
                            }
                        }
                        Some(Err(err)) => break err,
                        None => {
                            if let Some(end) = live.output.end_payload() {
                                let exited = pane::PaneExited::decode(end.clone())?;
                                if exited.pane_id == self.pane_id {
                                    return Ok(Exit::PaneExited(exited.exit_code));
                                }
                            }
                            break BusError::unavailable("pane output ended");
                        }
                    },
                    Some(event) = async { live.copies.as_mut()?.next().await }, if live.copies.is_some() => {
                        let offer: pane::Copied = event.decode()?;
                        if offer.pane_id == self.pane_id {
                            copy = Some(fetch_copy(bus.clone(), offer).boxed());
                        }
                    }
                    result = async { copy.as_mut().unwrap().await }, if copy.is_some() => {
                        copy = None;
                        if let Ok(Some(osc)) = result {
                            let mut out = std::io::stdout().lock();
                            out.write_all(&osc)?;
                            out.flush()?;
                        }
                    }
                    event = input.next() => {
                        let Some(event) = event else { return Ok(live.detach().await) };
                        match self.input_event(event?) {
                            Keyed::Detach => return Ok(live.detach().await),
                            Keyed::Nothing => {}
                            action => match delivery.push(self.pane_id, action) {
                                Ok(packet) => live.send(packet),
                                Err(err) => status(err)?,
                            }
                        }
                    }
                }
            };
            if let Some(exit) = exit_on_loss(&bus, &lost).await? {
                return Ok(exit);
            }
            session = None;
            next_attempt = if served {
                disconnected(&lost.to_string(), None)?;
                Instant::now() + RETRY_FIRST
            } else {
                backoff.failed(&lost.to_string())?
            };
        }
    }

    fn capture_mouse(&mut self, wanted: bool) -> Result<()> {
        if wanted != self.mouse_captured {
            if wanted {
                execute!(std::io::stdout(), EnableMouseCapture)?;
            } else {
                execute!(std::io::stdout(), DisableMouseCapture)?;
            }
            self.mouse_captured = wanted;
        }
        Ok(())
    }

    /// A key: the prefix and its commands, or input for the pane.
    fn key(&mut self, key: &KeyEvent) -> Keyed {
        if key.kind == KeyEventKind::Release {
            return Keyed::Nothing;
        }
        if std::mem::take(&mut self.prefix) {
            if is_prefix(key) {
                return key_message(key).map_or(Keyed::Nothing, Keyed::Send);
            }
            if key.code == KeyCode::Char('d')
                && key.modifiers.difference(KeyModifiers::SHIFT).is_empty()
            {
                return Keyed::Detach;
            }
        } else if is_prefix(key) {
            self.prefix = true;
            return Keyed::Nothing;
        }
        key_message(key).map_or(Keyed::Nothing, Keyed::Send)
    }
}

/// Reconnect attempts since the server last served the subscription, and
/// the wait before the next one.
struct Backoff {
    attempts: u32,
    retry: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Self {
            attempts: 0,
            retry: RETRY_FIRST,
        }
    }
}

impl Backoff {
    /// The current attempt failed: show why on the status line and return
    /// when to try again, doubling the wait up to [`RETRY_LAST`].
    fn failed(&mut self, why: &str) -> Result<Instant> {
        disconnected(why, Some(self.attempts))?;
        let next = Instant::now() + self.retry;
        self.retry = (self.retry * 2).min(RETRY_LAST);
        Ok(next)
    }
}

/// How one reconnect attempt went.
enum Attempt {
    Connected(Session),
    PaneGone,
    ServerGone,
    Superseded,
    /// Another user's socket now: nothing to wait for.
    Untrusted(anyhow::Error),
    /// Worth another attempt: the reason, for the status line.
    Failed(String),
}

/// Connect again and check the pane is still there. A
/// connection lost or a request unanswered on the way is a failed attempt,
/// as a refused connect is.
async fn reconnect(
    target: &Target,
    client_id: &str,
    pane_id: &str,
    replay: VecDeque<Packet>,
) -> Attempt {
    let fresh = match Conn::connect(target, client_id).await {
        Ok(fresh) => fresh,
        Err(ConnectError::NoServer(_)) if matches!(target, Target::Local(path) if daemon::stopped(path)) =>
        {
            return Attempt::ServerGone;
        }
        Err(ConnectError::Untrusted(err)) => return Attempt::Untrusted(err),
        Err(err) => return Attempt::Failed(err.to_string()),
    };
    match fresh.list_panes().await {
        Ok(panes) if !panes.iter().any(|pane| pane.pane_id == pane_id) => return Attempt::PaneGone,
        Ok(_) => {}
        Err(_) if superseded(&fresh.bus).await => return Attempt::Superseded,
        Err(err) => return Attempt::Failed(format!("{err:#}")),
    }
    match Session::open(&fresh.bus, pane_id, Some(replay)).await {
        Ok(session) => Attempt::Connected(session),
        Err(_) if superseded(&fresh.bus).await => Attempt::Superseded,
        Err(err) if err.code() == codes::NOT_FOUND => Attempt::PaneGone,
        Err(err) => Attempt::Failed(err.to_string()),
    }
}

/// A connection can end before the first frame, even during the initial resize.
async fn exit_on_loss(bus: &Bus, err: &BusError) -> Result<Option<Exit>> {
    if superseded(bus).await {
        return Ok(Some(Exit::Superseded));
    }
    match err.code() {
        codes::NOT_FOUND => Ok(Some(Exit::PaneGone)),
        codes::UNAVAILABLE | codes::TIMEOUT | codes::BUSY => Ok(None),
        _ => Err(err.clone().into()),
    }
}

async fn superseded(bus: &Bus) -> bool {
    bus.is_closed() && bus.closed().await.code == Some(close::SUPERSEDED)
}

/// Ctrl+]. Terminals without the kitty keyboard protocol send it as the
/// control code 0x1D, which crossterm reads as Ctrl+5.
fn is_prefix(key: &KeyEvent) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char(']' | '5'))
}

fn resize(pane_id: &str, cols: u16, rows: u16, input_seq: u64) -> pane::ResizeRequest {
    pane::ResizeRequest {
        pane_id: pane_id.to_owned(),
        cols: u32::from(cols),
        rows: u32::from(rows),
        input_seq,
        ..Default::default()
    }
}

/// Keep the attempt number and detach hint visible even for long socket errors.
fn disconnected(why: &str, attempt: Option<u32>) -> Result<()> {
    let prefix = "tilr: disconnected (";
    let count = attempt.map_or_else(String::new, |n| format!("attempt {n}; "));
    let suffix = format!("), reconnecting… ({count}Ctrl+] d detaches)");
    let width = usize::from(crate::size().0).saturating_sub(prefix.len() + suffix.chars().count());
    let reason: String = why.chars().take(width).collect();
    status(&format!("{prefix}{reason}{suffix}"))
}

/// A line on the bottom row, over the pane's screen, until the next frame
/// draws that row.
fn status(text: &str) -> Result<()> {
    let (cols, rows) = crate::size();
    let text: String = text.chars().take(usize::from(cols)).collect();
    let mut out = std::io::stdout().lock();
    queue!(
        out,
        cursor::SavePosition,
        cursor::MoveTo(0, rows.saturating_sub(1)),
        SetAttribute(Attribute::Reset),
        SetAttribute(Attribute::Reverse),
        Print(text),
        Clear(ClearType::UntilNewLine),
        SetAttribute(Attribute::Reset),
        cursor::RestorePosition,
    )?;
    out.flush()?;
    Ok(())
}

/// Restores the terminal on drop, including on error paths, and on
/// SIGTERM, SIGHUP or SIGINT before the process ends by it.
struct TerminalGuard {
    /// What those signals did before.
    previous: Vec<(libc::c_int, libc::sigaction)>,
}

/// The signals that end an attached `tilr` once the terminal is restored.
const ENDING_SIGNALS: [libc::c_int; 3] = [libc::SIGTERM, libc::SIGHUP, libc::SIGINT];

/// The terminal's modes before raw mode, for the signal handler.
static COOKED: std::sync::OnceLock<libc::termios> = std::sync::OnceLock::new();

/// What [`TerminalGuard`]'s drop writes, as bytes the signal handler can
/// write: the end of a frame being drawn, bracketed paste and mouse capture
/// off, line wrap on, attributes reset, the default cursor shown, the main
/// screen.
const RESTORE: &[u8] = b"\x1b[?2026l\x1b[?2004l\x1b[?1006l\x1b[?1015l\x1b[?1003l\x1b[?1002l\x1b[?1000l\x1b[?7h\x1b[0m\x1b[0 q\x1b[?25h\x1b[?1049l";

/// SIGTERM, SIGHUP or SIGINT while attached. It runs whatever the event
/// loop is doing, even blocked writing to a terminal that does not read:
/// only async-signal-safe calls, the terminal written without blocking.
extern "C" fn on_ending_signal(signal: libc::c_int) {
    // SAFETY: fcntl, write, tcsetattr, signal and raise are
    // async-signal-safe; COOKED is set before this handler is installed and
    // never changes.
    unsafe {
        let flags = libc::fcntl(1, libc::F_GETFL);
        if flags != -1 {
            libc::fcntl(1, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
        libc::write(1, RESTORE.as_ptr().cast(), RESTORE.len());
        if flags != -1 {
            // The descriptor is shared with the shell that started tilr.
            libc::fcntl(1, libc::F_SETFL, flags);
        }
        if let Some(cooked) = COOKED.get() {
            libc::tcsetattr(0, libc::TCSANOW, cooked);
        }
        // Ends the process once this handler returns and the signal is
        // unblocked again.
        libc::signal(signal, libc::SIG_DFL);
        libc::raise(signal);
    }
}

impl TerminalGuard {
    fn enter() -> Result<Self> {
        // SAFETY: tcgetattr writes the termios it is given.
        let mut cooked: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(0, &raw mut cooked) } == 0 {
            let _ = COOKED.set(cooked);
        }
        let mut previous = Vec::new();
        for signal in ENDING_SIGNALS {
            // SAFETY: sigaction with a handler that only makes
            // async-signal-safe calls; the old action is kept to put back.
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = on_ending_signal as extern "C" fn(libc::c_int) as usize;
                libc::sigemptyset(&raw mut action.sa_mask);
                let mut old: libc::sigaction = std::mem::zeroed();
                if libc::sigaction(signal, &raw const action, &raw mut old) == 0 {
                    previous.push((signal, old));
                }
            }
        }
        let guard = Self { previous };
        terminal::enable_raw_mode()?;
        execute!(
            std::io::stdout(),
            EnterAlternateScreen,
            DisableLineWrap,
            EnableBracketedPaste,
        )?;
        Ok(guard)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = execute!(
            std::io::stdout(),
            DisableBracketedPaste,
            DisableMouseCapture,
            EnableLineWrap,
            SetAttribute(Attribute::Reset),
            cursor::SetCursorStyle::DefaultUserShape,
            cursor::Show,
            LeaveAlternateScreen,
        );
        let _ = terminal::disable_raw_mode();
        for (signal, old) in &self.previous {
            // SAFETY: putting back the action sigaction gave us.
            unsafe { libc::sigaction(*signal, old, std::ptr::null_mut()) };
        }
    }
}

fn draw(frame: &Frame) -> Result<()> {
    draw_to(frame, &mut std::io::stdout().lock())
}

fn draw_to(frame: &Frame, mut out: impl Write) -> Result<()> {
    queue!(out, BeginSynchronizedUpdate, cursor::Hide)?;
    if frame.full {
        queue!(out, SetAttribute(Attribute::Reset), Clear(ClearType::All))?;
    }
    for row in &frame.changed {
        queue!(out, cursor::MoveTo(0, row.y as u16))?;
        for run in &row.runs {
            let style = run
                .style
                .checked_sub(1)
                .and_then(|index| frame.styles.get(index as usize));
            apply_style(&mut out, style)?;
            let link = run
                .link
                .checked_sub(1)
                .and_then(|index| frame.links.get(index as usize));
            if let Some(uri) = link {
                write!(out, "\x1b]8;;{uri}\x1b\\")?;
            }
            queue!(out, Print(&run.text))?;
            if link.is_some() {
                write!(out, "\x1b]8;;\x1b\\")?;
            }
        }
        queue!(
            out,
            SetAttribute(Attribute::Reset),
            Clear(ClearType::UntilNewLine)
        )?;
    }
    if let Some(cursor) = &frame.cursor
        && cursor.visible
    {
        use cursor::SetCursorStyle as Shape;
        let shape = match (cursor.shape(), cursor.blinking) {
            (CursorShape::Bar, true) => Shape::BlinkingBar,
            (CursorShape::Bar, false) => Shape::SteadyBar,
            (CursorShape::Underline, true) => Shape::BlinkingUnderScore,
            (CursorShape::Underline, false) => Shape::SteadyUnderScore,
            (_, true) => Shape::BlinkingBlock,
            (_, false) => Shape::SteadyBlock,
        };
        queue!(
            out,
            cursor::MoveTo(cursor.x as u16, cursor.y as u16),
            shape,
            cursor::Show
        )?;
    }
    queue!(out, EndSynchronizedUpdate)?;
    out.flush()?;
    Ok(())
}

fn apply_style(out: &mut impl Write, style: Option<&Style>) -> Result<()> {
    queue!(out, SetAttribute(Attribute::Reset))?;
    let Some(style) = style else { return Ok(()) };

    if let Some(color) = term_color(style.fg.as_ref()) {
        queue!(out, SetForegroundColor(color))?;
    }
    if let Some(color) = term_color(style.bg.as_ref()) {
        queue!(out, SetBackgroundColor(color))?;
    }
    for (bit, attribute) in [
        (attrs::BOLD, Attribute::Bold),
        (attrs::ITALIC, Attribute::Italic),
        (attrs::FAINT, Attribute::Dim),
        (attrs::BLINK, Attribute::SlowBlink),
        (attrs::INVERSE, Attribute::Reverse),
        (attrs::INVISIBLE, Attribute::Hidden),
        (attrs::STRIKETHROUGH, Attribute::CrossedOut),
        (attrs::OVERLINE, Attribute::OverLined),
    ] {
        if style.attrs & bit != 0 {
            queue!(out, SetAttribute(attribute))?;
        }
    }
    let underline = match style.underline() {
        Underline::None => None,
        Underline::Single => Some(Attribute::Underlined),
        Underline::Double => Some(Attribute::DoubleUnderlined),
        Underline::Curly => Some(Attribute::Undercurled),
        Underline::Dotted => Some(Attribute::Underdotted),
        Underline::Dashed => Some(Attribute::Underdashed),
    };
    if let Some(attribute) = underline {
        queue!(out, SetAttribute(attribute))?;
        if let Some(color) = term_color(style.underline_color.as_ref()) {
            queue!(out, SetUnderlineColor(color))?;
        }
    }
    Ok(())
}

fn term_color(color: Option<&Color>) -> Option<TermColor> {
    match color?.value? {
        color::Value::Palette(index) => Some(TermColor::AnsiValue(index as u8)),
        color::Value::Rgb(rgb) => Some(TermColor::Rgb {
            r: (rgb >> 16) as u8,
            g: (rgb >> 8) as u8,
            b: rgb as u8,
        }),
    }
}

fn proto_mods(modifiers: KeyModifiers) -> u32 {
    let mut out = 0;
    for (modifier, bit) in [
        (KeyModifiers::SHIFT, mods::SHIFT),
        (KeyModifiers::ALT, mods::ALT),
        (KeyModifiers::CONTROL, mods::CTRL),
        (KeyModifiers::SUPER, mods::SUPER),
    ] {
        if modifiers.contains(modifier) {
            out |= bit;
        }
    }
    out
}

/// The key as `KeyInput`. The physical key (`code`) is sent for the keys a
/// terminal names (Enter, the arrows, F1…): those are the same key on any
/// layout. A character key arrives as the character the layout made, with
/// Ctrl folded in by the terminal (Ctrl+С on a Russian layout comes as ^C,
/// read as Ctrl+c), so its physical key is not known and `code` stays empty.
fn key_message(key: &KeyEvent) -> Option<Msg> {
    let mut mods = proto_mods(key.modifiers);
    let mut codepoint = 0;
    let mut text = String::new();
    let (named, code) = match key.code {
        KeyCode::Char(' ') => {
            text.push(' ');
            (NamedKey::Space, "Space")
        }
        KeyCode::Char(ch) => {
            // The produced character; the key itself is its lowercase form
            // for letters.
            codepoint = ch.to_lowercase().next().unwrap_or(ch) as u32;
            if ch.is_uppercase() {
                mods |= mods::SHIFT;
            }
            // 0x1C..0x1F come as Ctrl+4..7: they are Ctrl+\ ] ^ _.
            if key.modifiers.contains(KeyModifiers::CONTROL)
                && let Some(real) = match ch {
                    '4' => Some('\\'),
                    '5' => Some(']'),
                    '6' => Some('^'),
                    '7' => Some('_'),
                    _ => None,
                }
            {
                codepoint = real as u32;
            }
            text.push(ch);
            (NamedKey::Unspecified, "")
        }
        KeyCode::Enter => (NamedKey::Enter, "Enter"),
        KeyCode::Tab => (NamedKey::Tab, "Tab"),
        KeyCode::BackTab => {
            mods |= mods::SHIFT;
            (NamedKey::Tab, "Tab")
        }
        KeyCode::Backspace => (NamedKey::Backspace, "Backspace"),
        KeyCode::Esc => (NamedKey::Escape, "Escape"),
        KeyCode::Up => (NamedKey::Up, "ArrowUp"),
        KeyCode::Down => (NamedKey::Down, "ArrowDown"),
        KeyCode::Left => (NamedKey::Left, "ArrowLeft"),
        KeyCode::Right => (NamedKey::Right, "ArrowRight"),
        KeyCode::Home => (NamedKey::Home, "Home"),
        KeyCode::End => (NamedKey::End, "End"),
        KeyCode::PageUp => (NamedKey::PageUp, "PageUp"),
        KeyCode::PageDown => (NamedKey::PageDown, "PageDown"),
        KeyCode::Insert => (NamedKey::Insert, "Insert"),
        KeyCode::Delete => (NamedKey::Delete, "Delete"),
        KeyCode::F(n @ 1..=12) => (
            NamedKey::try_from(NamedKey::F1 as i32 + i32::from(n) - 1).ok()?,
            F_CODES[usize::from(n) - 1],
        ),
        _ => return None,
    };
    // With Ctrl held the character is a key name, not text to insert.
    if mods & mods::CTRL != 0 {
        text.clear();
    }
    Some(Msg::Key(KeyInput {
        action: match key.kind {
            KeyEventKind::Press => KeyAction::Press,
            KeyEventKind::Repeat => KeyAction::Repeat,
            KeyEventKind::Release => KeyAction::Release,
        } as i32,
        mods,
        named: named as i32,
        codepoint,
        text,
        code: code.to_owned(),
    }))
}

const F_CODES: [&str; 12] = [
    "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
];

fn mouse_message(mouse: &MouseEvent, tracking: bool) -> Option<Msg> {
    let button = |button: TermButton| match button {
        TermButton::Left => MouseButton::Left,
        TermButton::Right => MouseButton::Right,
        TermButton::Middle => MouseButton::Middle,
    };
    let (action, button) = match mouse.kind {
        MouseEventKind::Down(b) => (MouseAction::Press, button(b)),
        MouseEventKind::Up(b) => (MouseAction::Release, button(b)),
        MouseEventKind::Drag(b) => (MouseAction::Motion, button(b)),
        MouseEventKind::Moved => (MouseAction::Motion, MouseButton::None),
        MouseEventKind::ScrollUp => (MouseAction::Press, MouseButton::WheelUp),
        MouseEventKind::ScrollDown => (MouseAction::Press, MouseButton::WheelDown),
        _ => return None,
    };
    if tracking {
        return Some(Msg::Mouse(MouseInput {
            action: action as i32,
            button: button as i32,
            mods: proto_mods(mouse.modifiers),
            x: u32::from(mouse.column),
            y: u32::from(mouse.row),
        }));
    }
    // The application does not want the mouse: the wheel scrolls history.
    let delta = match button {
        MouseButton::WheelUp => -WHEEL_SCROLL_ROWS,
        MouseButton::WheelDown => WHEEL_SCROLL_ROWS,
        _ => return None,
    };
    Some(Msg::Scroll(Scroll {
        delta,
        to_bottom: false,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_linked_run_is_drawn_inside_osc_8() {
        let frame = Frame {
            links: vec!["https://example.com/".into()],
            changed: vec![pane::Row {
                y: 0,
                runs: vec![
                    pane::Run {
                        text: "linked".into(),
                        link: 1,
                        ..Default::default()
                    },
                    pane::Run {
                        text: "plain".into(),
                        ..Default::default()
                    },
                    pane::Run {
                        text: "invalid".into(),
                        link: 2,
                        ..Default::default()
                    },
                ],
            }],
            ..Default::default()
        };
        let mut bytes = Vec::new();
        draw_to(&frame, &mut bytes).unwrap();
        let output = String::from_utf8(bytes).unwrap();
        assert!(output.contains("\x1b]8;;https://example.com/\x1b\\linked\x1b]8;;\x1b\\"));
        assert_eq!(output.matches("\x1b]8;;").count(), 2);
        assert!(output.contains("plain"));
        assert!(output.contains("invalid"));
    }

    fn press(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    fn attach() -> Attach<'static> {
        static TARGET: std::sync::LazyLock<Target> =
            std::sync::LazyLock::new(|| Target::Local("/nowhere".into()));
        Attach {
            target: &TARGET,
            client_id: "c",
            pane_id: "p",
            mouse_captured: false,
            prefix: false,
        }
    }

    #[test]
    fn copied_text_goes_to_the_terminal_as_osc_52() {
        assert_eq!(osc_52(b"hi"), b"\x1b]52;c;aGk=\x1b\\");
    }

    #[tokio::test]
    async fn a_silent_broker_cannot_stall_reattachment() {
        use crate::conn::peer;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = Target::Remote {
            url: format!("ws://{}", listener.local_addr().unwrap()),
            token: String::new(),
        };
        let (conn, _silent_peer) = tokio::join!(Conn::connect(&target, "client"), async {
            let mut broker = peer::Peer::accept_ws(&listener).await;
            broker.greet(peer::ack("owner")).await;
            broker
        });
        let conn = conn.unwrap();
        // Keep the socket open but answer neither the subscription nor pings.
        tokio::time::pause();
        let result = tokio::time::timeout(
            SILENT_FOR * 2,
            Session::open(&conn.bus, "p", Some(VecDeque::new())),
        )
        .await
        .expect("session setup did not detect silence");
        assert!(matches!(result, Err(err) if err.code() == codes::UNAVAILABLE));
    }

    #[test]
    fn outbox_overflow_does_not_consume_a_sequence() {
        let mut delivery = Delivery::default();
        let large = Keyed::Send(Msg::Paste(Paste {
            text: "x".repeat(4 << 20),
        }));
        assert!(delivery.push("p", large).is_err());
        for seq in 1..=4096 {
            assert_eq!(delivery.push("p", Keyed::Resize(80, 24)).unwrap().seq, seq);
        }
        assert!(delivery.push("p", Keyed::Resize(81, 24)).is_err());
        delivery.acknowledge(4095);
        assert_eq!(delivery.pending.front().unwrap().seq, 4096);
        assert_eq!(delivery.push("p", Keyed::Resize(81, 24)).unwrap().seq, 4097);
        delivery.acknowledge(4097);
        assert_eq!(delivery.bytes, 0);
    }

    #[test]
    fn ctrl_bracket_d_detaches_and_twice_sends_it() {
        let mut a = attach();
        let ctrl = KeyModifiers::CONTROL;
        assert!(matches!(
            a.key(&press(KeyCode::Char('5'), ctrl)),
            Keyed::Nothing
        ));
        assert!(matches!(
            a.key(&press(KeyCode::Char('d'), KeyModifiers::NONE)),
            Keyed::Detach
        ));

        assert!(matches!(
            a.key(&press(KeyCode::Char(']'), ctrl)),
            Keyed::Nothing
        ));
        let Keyed::Send(Msg::Key(key)) = a.key(&press(KeyCode::Char('5'), ctrl)) else {
            panic!("Ctrl+] twice sends one");
        };
        assert_eq!((key.codepoint, key.mods), (']' as u32, mods::CTRL));

        // Anything else after the prefix is just sent.
        assert!(matches!(
            a.key(&press(KeyCode::Char('5'), ctrl)),
            Keyed::Nothing
        ));
        let Keyed::Send(Msg::Key(key)) = a.key(&press(KeyCode::Char('x'), KeyModifiers::NONE))
        else {
            panic!("x is sent");
        };
        assert_eq!(key.text, "x");
        assert!(matches!(
            a.key(&press(KeyCode::Char('d'), KeyModifiers::NONE)),
            Keyed::Send(_)
        ));
    }

    #[test]
    fn named_keys_carry_their_physical_key() {
        let Some(Msg::Key(key)) = key_message(&press(KeyCode::Up, KeyModifiers::NONE)) else {
            panic!();
        };
        assert_eq!(key.code, "ArrowUp");
        let Some(Msg::Key(key)) = key_message(&press(KeyCode::F(5), KeyModifiers::NONE)) else {
            panic!();
        };
        assert_eq!((key.named, key.code.as_str()), (NamedKey::F5 as i32, "F5"));
        let Some(Msg::Key(key)) = key_message(&press(KeyCode::Char('c'), KeyModifiers::CONTROL))
        else {
            panic!();
        };
        assert_eq!(
            (key.codepoint, key.code.as_str(), key.text.as_str()),
            ('c' as u32, "", "")
        );
    }
}
