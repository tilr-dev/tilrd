//! The proto3 canonical JSON mapping of the core's payloads (B9): a request with
//! `application/json` is answered in JSON. The mapping itself is
//! `tilrd_common::json`, shared with the pane provider; here the core reads it off
//! the call.

use prost::Message;
use tilr_bus::{BusError, Reply};

pub use tilrd_common::json::*;

use crate::bus::identity::CallCtx;

/// The request of a call: JSON when the caller sent `application/json`, else
/// protobuf (`tilrd_common::json::decode`).
pub fn decode<T: Message + Default + Json>(ctx: &CallCtx, payload: &[u8]) -> Result<T, BusError> {
    tilrd_common::json::decode(ctx.wants_json(), &ctx.method, payload)
}

/// The reply to a call: in the encoding of its request.
pub fn reply<T: Message + Json>(ctx: &CallCtx, message: &T) -> Reply {
    tilrd_common::json::reply(ctx.wants_json(), message)
}
