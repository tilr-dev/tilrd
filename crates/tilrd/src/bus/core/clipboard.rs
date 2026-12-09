//! `clipboard.*` (T2, T6), feature `clipboard`: `clipboard.put` (one call per
//! chunk), `clipboard.get` (a bulk stream), and the event `pane.copied`.
//!
//! Owner: `bus-core-services`.
//!
//! An upload goes to the server's clipboard store as `tilr.v1`'s
//! `ClipboardPut` does (`crate::clipboard::Receiver`), each chunk answered; the
//! last once the panes' `xclip` and `wl-paste` read it. A copy made in a pane
//! (OSC 52, or `xclip`/`wl-copy` there) is told by the supervisor's hook
//! [`copied`] (in `Supervisor::send_copy`, beside the `tilr.v1`
//! `ClipboardWrite`s): it is kept here as the latest copy and announced as
//! `pane.copied {pane_id, transfer_id, mime, total_size}` with scope
//! `pane:<id>`; `clipboard.get {transfer_id}` streams it, to a caller that may
//! access the pane, until a newer copy replaces it, then answers `not_found`
//! (as it does to one that may not).
//!
//! The pane provider (change `panes-out-of-core`, D7) hands a copy made in one of
//! its panes with `clipboard.offer` (one call per chunk, only from the holder of
//! `pane`): kept and told as above, with the pane's creator as the event's owner;
//! `clipboard.get` then checks access to the pane with that creator.

use bytes::Bytes;
use prost::Message;
use tilr_bus::bus::Lane;
use tilr_bus::clipboard::{
    ClipboardData, GetRequest, OfferReply, OfferRequest, PutReply, PutRequest,
};
use tilr_bus::pane::Copied;
use tilr_bus::{BusError, codes, methods};

use super::common::{asked, conn_of, on_connection_end, queue, refused, room, split, unary};
use super::json;
use super::{Core, Registry, SupervisorHandle};
use crate::bus::authz::{AuthzRequest, ForCall};
use crate::bus::broker::{BrokerHandle, NamespaceRule};
use crate::bus::identity::{CallCtx, Identity};
use crate::bus::streams::{Chunk, NativeMethod, StreamOut};
use crate::clipboard::{Put, Taken};
use crate::supervisor::{PaneId, Supervisor};

/// The event of a copy made in a pane.
pub const PANE_COPIED: &str = "pane.copied";

/// The latest copy made in a pane (`CoreState::slot`).
#[derive(Default)]
struct Latest(Option<PaneCopy>);

#[derive(Clone)]
struct PaneCopy {
    transfer_id: u64,
    pane_id: String,
    /// The pane's creator, for a copy the pane provider offered; `None` for a pane
    /// of the core's.
    creator: Option<String>,
    mime: String,
    data: Bytes,
}

/// The largest copy `clipboard.offer` takes when the clipboard is off (with it on,
/// its `max_bytes`).
const OFFER_MAX: u64 = 64 << 20;

/// Offers in progress (`CoreState::slot`), by connection and `offer_id`.
#[derive(Default)]
struct Offers(std::collections::HashMap<(u64, u64), Offer>);

struct Offer {
    pane_id: String,
    creator: String,
    mime: String,
    total_size: u64,
    data: Vec<u8>,
}

/// Hook of `bus-core-services` (`Supervisor::send_copy`): a copy made in
/// `pane_id`, `transfer_id` larger than those before. Kept for
/// `clipboard.get` and told as `pane.copied`, with scope `pane:<id>`.
pub(crate) fn copied(
    s: &mut Supervisor,
    pane_id: PaneId,
    transfer_id: u64,
    mime: &str,
    data: &Bytes,
) {
    let Some(broker) = s.bus.broker().cloned() else {
        return;
    };
    let event = Copied {
        pane_id: pane_id.to_string(),
        transfer_id,
        mime: mime.to_owned(),
        total_size: data.len() as u64,
    };
    s.bus.slot::<Latest>().0 = Some(PaneCopy {
        transfer_id,
        pane_id: event.pane_id.clone(),
        creator: None,
        mime: event.mime.clone(),
        data: data.clone(),
    });
    broker.emit(
        Identity::Tilrd,
        PANE_COPIED,
        event.encode_to_vec().into(),
        Some(format!("pane:{pane_id}")),
    );
}

/// A copy the pane provider offered, whole: kept for `clipboard.get` and told as
/// `pane.copied`, scoped to the pane and owned by its creator. Answers its
/// `transfer_id`.
fn offered(s: &mut Supervisor, offer: Offer) -> u64 {
    s.last_copy += 1;
    let transfer_id = s.last_copy;
    let data = Bytes::from(offer.data);
    let event = Copied {
        pane_id: offer.pane_id.clone(),
        transfer_id,
        mime: offer.mime.clone(),
        total_size: data.len() as u64,
    };
    tracing::info!(pane = %offer.pane_id, size = data.len(), "clipboard: copied in a pane of the pane provider");
    // As a copy in a pane of the core's: with the clipboard on and within its
    // limit, it is the server's clipboard (what the shims paste) and goes to the
    // `tilr.v1` clients watching the pane.
    let to_clients = match &s.clipboard {
        Some(clipboard) if data.len() as u64 > clipboard.max_bytes() => {
            tracing::warn!(pane = %offer.pane_id, size = data.len(), "clipboard: a copy over the limit was dropped");
            false
        }
        Some(clipboard) => {
            if let Err(err) = clipboard.publish(&offer.mime, &data) {
                tracing::warn!(pane = %offer.pane_id, "clipboard: store a copy: {err}");
            }
            true
        }
        None => false,
    };
    s.bus.slot::<Latest>().0 = Some(PaneCopy {
        transfer_id,
        pane_id: offer.pane_id.clone(),
        creator: Some(offer.creator.clone()),
        mime: offer.mime.clone(),
        data: data.clone(),
    });
    if let Some(broker) = s.bus.broker() {
        broker.emit_owned(
            Identity::Tilrd,
            PANE_COPIED,
            event.encode_to_vec().into(),
            format!("pane:{}", offer.pane_id),
            offer.creator,
        );
    }
    // `tilr.v1` clients watching the pane through the forwarding.
    if to_clients && let Ok(pane_id) = offer.pane_id.parse() {
        s.copy_to_watchers(pane_id, transfer_id, offer.mime, data);
    }
    transfer_id
}

/// `clipboard.offer` is the holder's of `pane` alone.
fn may_offer(broker: &BrokerHandle, ctx: &CallCtx) -> Result<(), BusError> {
    match broker.namespace_rule(tilr_bus::methods::PANE_CREATE.name) {
        NamespaceRule::Held(holder) if holder == ctx.from.to_string() => Ok(()),
        _ => Err(BusError::new(
            codes::DENIED,
            format!(
                "{}: only the holder of the namespace pane offers copies",
                methods::CLIPBOARD_OFFER.name
            ),
        )),
    }
}

/// One chunk of an offer of connection `conn`; the copy once `last` came.
fn offer_chunk(
    s: &mut Supervisor,
    conn: u64,
    request: OfferRequest,
) -> Result<Option<u64>, BusError> {
    let max = s.clipboard.as_ref().map_or(OFFER_MAX, |c| c.max_bytes());
    let key = (conn, request.offer_id);
    let offers = &mut s.bus.slot::<Offers>().0;
    let offer = match offers.remove(&key) {
        Some(offer) => offer,
        None => {
            if request.total_size > max {
                tracing::warn!(pane = %request.pane_id, size = request.total_size, "clipboard: a copy over the limit was dropped");
                return Err(refused(format!(
                    "a copy of {} bytes is over the limit of {max}",
                    request.total_size
                )));
            }
            Offer {
                pane_id: request.pane_id,
                creator: request.creator,
                mime: request.mime,
                total_size: request.total_size,
                data: Vec::with_capacity(request.total_size.min(max) as usize),
            }
        }
    };
    let mut offer = offer;
    if (offer.data.len() + request.data.len()) as u64 > offer.total_size {
        return Err(BusError::bad_request(format!(
            "offer {}: more data than its total_size {}",
            request.offer_id, offer.total_size
        )));
    }
    offer.data.extend_from_slice(&request.data);
    if !request.last {
        offers.insert(key, offer);
        return Ok(None);
    }
    if offer.pane_id.is_empty() {
        return Err(BusError::bad_request(
            "offer: the first chunk names no pane_id",
        ));
    }
    Ok(Some(offered(s, offer)))
}

/// The offers of an ended connection are void.
fn forget_offers(s: &mut Supervisor, conn: u64) {
    s.bus.slot::<Offers>().0.retain(|(of, _), _| *of != conn);
}

/// Add `clipboard.offer`, which the pane provider calls whether the clipboard is on
/// or not (a copy is told as `pane.copied` either way).
pub fn register_offer(registry: &mut Registry, core: &Core) {
    let supervisor = core.supervisor.clone();
    let broker = core.broker.clone();
    registry.add(unary(
        methods::CLIPBOARD_OFFER.name,
        move |ctx: &CallCtx, request: OfferRequest| {
            let allowed = may_offer(&broker, ctx);
            let conn = conn_of(ctx);
            let offer_id = request.offer_id;
            let taken = allowed.and_then(|()| {
                queue(&supervisor, move |s| {
                    if !on_connection_end(s, "clipboard-offer", conn, forget_offers) {
                        return Err(BusError::unavailable("the connection ended"));
                    }
                    offer_chunk(s, conn, request)
                })
            });
            async move {
                let transfer_id = asked(taken?).await??.unwrap_or_default();
                Ok(OfferReply {
                    offer_id,
                    transfer_id,
                })
            }
        },
    ));
}

/// Add `clipboard.*` when `core.features.clipboard`.
pub fn register(registry: &mut Registry, core: &Core) {
    if !core.features.clipboard {
        return;
    }
    let supervisor = core.supervisor.clone();
    registry.add(unary(
        methods::CLIPBOARD_PUT.name,
        move |ctx: &CallCtx, request: PutRequest| {
            let conn = conn_of(ctx);
            let transfer_id = request.transfer_id;
            // Queued now: the chunks of one caller keep their order.
            let taken = queue(&supervisor, move |s| {
                if !on_connection_end(s, "clipboard", conn, forget_connection) {
                    return Taken::Refused("the connection ended".into());
                }
                let put = Put {
                    transfer_id: request.transfer_id,
                    mime: request.mime,
                    total_size: request.total_size,
                    data: request.data,
                    last: request.last,
                };
                match &mut s.clipboard {
                    Some(clipboard) => clipboard.put(conn, put),
                    None => Taken::Refused("the clipboard is turned off on this server".into()),
                }
            });
            async move {
                match asked(taken?).await? {
                    Taken::Partial | Taken::Done => Ok(PutReply { transfer_id }),
                    Taken::Refused(why) | Taken::StillRefused(why) => {
                        tracing::warn!(conn, "clipboard upload refused: {why}");
                        Err(refused(why))
                    }
                }
            }
        },
    ));
    let getter = core.supervisor.clone();
    registry.add(NativeMethod::stream(
        methods::CLIPBOARD_GET.name,
        Lane::Bulk,
        move |ctx, payload, out| get(getter.clone(), ctx, payload, out),
    ));
}

/// The caller's connection ended: its upload in progress is void.
fn forget_connection(s: &mut Supervisor, conn: u64) {
    if let Some(clipboard) = &mut s.clipboard {
        clipboard.drop_client(conn);
    }
}

/// `clipboard.get`: the copy's content in chunks of at most 256 KiB (split
/// further to the stream's window), `pane_id`, `mime` and `total_size` on the
/// first.
async fn get(supervisor: SupervisorHandle, ctx: CallCtx, payload: Bytes, out: StreamOut) {
    let result = async {
        let request = json::decode::<GetRequest>(&ctx, &payload)?;
        let caller = super::panes::Caller::of(&ctx);
        let principal = std::sync::Arc::clone(&ctx.principal);
        let credential = ctx.call_credential.clone();
        let (method, target) = (ctx.method.clone(), ctx.target.clone());
        let latest = queue(&supervisor, move |s| {
            let copy = s.bus.slot::<Latest>().0.clone()?;
            // A copy of a pane the caller may not access is answered as none.
            match &copy.creator {
                Some(creator) => {
                    // As `panes::may_access`: a test stands in for a refusing policy.
                    #[cfg(feature = "failpoints")]
                    if crate::fail::point("bus-pane-access").is_err() {
                        return None;
                    }
                    let broker = s.bus.broker()?;
                    broker
                        .authorizer()
                        .authorize(
                            &principal,
                            credential.as_deref(),
                            &AuthzRequest::PaneAccess {
                                pane_id: &copy.pane_id,
                                creator,
                                call: ForCall {
                                    method: &method,
                                    target: &target,
                                },
                            },
                        )
                        .ok()?;
                }
                None => {
                    let pane_id = copy.pane_id.parse().ok()?;
                    super::panes::may_access(s, &caller, pane_id).ok()?;
                }
            }
            Some(copy)
        })?;
        let copy = asked(latest)
            .await?
            .filter(|copy| copy.transfer_id == request.transfer_id)
            .ok_or_else(|| {
                BusError::new(
                    codes::NOT_FOUND,
                    format!(
                        "no copy {}: a newer one replaced it, or there was none",
                        request.transfer_id
                    ),
                )
            })?;
        let first = ClipboardData {
            transfer_id: copy.transfer_id,
            pane_id: copy.pane_id,
            mime: copy.mime,
            total_size: copy.data.len() as u64,
            data: Bytes::new(),
        };
        let first_room = room(out.window(), first.encoded_len());
        let mut pieces = Vec::new();
        let mut rest = copy.data;
        let head = rest.split_to(rest.len().min(first_room.min(crate::files::CHUNK)));
        pieces.push(ClipboardData {
            data: head,
            ..first.clone()
        });
        let later = ClipboardData {
            transfer_id: copy.transfer_id,
            ..ClipboardData::default()
        };
        let room = room(out.window(), later.encoded_len()).min(crate::files::CHUNK);
        if !rest.is_empty() {
            for data in split(rest, room) {
                pieces.push(ClipboardData {
                    data,
                    ..later.clone()
                });
            }
        }
        for piece in pieces {
            if out.send(Chunk::new(piece.encode_to_vec())).await.is_err() {
                return Ok(());
            }
        }
        Ok(())
    }
    .await;
    match result {
        Ok(()) => out.end(Bytes::new()),
        Err(err) => out.fail(err),
    }
}
