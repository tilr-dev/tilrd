//! A copy made in a pane (OSC 52) for the server's clipboard: `clipboard.offer`
//! (design D7 of `panes-out-of-core`), one call per chunk. The server keeps the
//! content and tells the copy as `pane.copied`, scoped to the pane and owned by its
//! creator.

use tilr_bus::Bus;
use tilr_bus::CallOptions;
use tilr_bus::clipboard::{OfferReply, OfferRequest};
use tilr_proto::ClipboardWrite;

use super::host::PaneId;

/// The largest chunk of one call.
const CHUNK: usize = 256 * 1024;

/// Hand `copy`, made in `pane_id` created by `creator`, to the clipboard as offer
/// `offer_id`. A refusal (no clipboard, over its limit) is logged: the copy is
/// lost, as one over the limit is today.
pub async fn offer(bus: &Bus, pane_id: PaneId, creator: &str, offer_id: u64, copy: ClipboardWrite) {
    let total_size = copy.data.len() as u64;
    let data = copy.data;
    let mut start = 0;
    loop {
        let end = (start + CHUNK).min(data.len());
        let first = start == 0;
        let last = end == data.len();
        let request = OfferRequest {
            offer_id,
            pane_id: if first {
                pane_id.to_string()
            } else {
                String::new()
            },
            creator: if first {
                creator.to_owned()
            } else {
                String::new()
            },
            mime: if first {
                copy.mime.clone()
            } else {
                String::new()
            },
            total_size: if first { total_size } else { 0 },
            data: data.slice(start..end),
            last,
        };
        let answered = bus
            .call_typed::<_, OfferReply>("clipboard.offer", &request, CallOptions::default())
            .await;
        if let Err(err) = answered {
            tracing::warn!(pane = %pane_id, "a copy in the pane is lost: clipboard.offer: {err}");
            return;
        }
        if last {
            return;
        }
        start = end;
    }
}
