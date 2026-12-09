//! `bus.authorize` (design D5 of the change `panes-out-of-core`): the holder of a
//! namespace (`bus.toml` `[namespaces]`) asks the broker whether the caller of a call
//! it handles may do what the call asks, decided with the pane rights of the core's
//! authorizer ([`BrokerHandle::authorize_call`]).

use bytes::Bytes;
use tilr_bus::BusError;
use tilr_bus::bus::{AuthorizeReply, AuthorizeRequest, authorize_request};

use super::json;
use super::{Core, Registry};
use crate::bus::broker::{BrokerHandle, CallCheck};
use crate::bus::identity::CallCtx;
use crate::bus::streams::NativeMethod;

/// Add `bus.authorize`.
pub fn register(registry: &mut Registry, core: &Core) {
    let broker = core.broker.clone();
    registry.add(NativeMethod::unary(
        tilr_bus::methods::BUS_AUTHORIZE.name,
        move |ctx, payload| {
            let broker = broker.clone();
            async move { authorize(&broker, &ctx, &payload) }
        },
    ));
}

fn authorize(
    broker: &BrokerHandle,
    ctx: &CallCtx,
    payload: &Bytes,
) -> Result<tilr_bus::Reply, BusError> {
    let request: AuthorizeRequest = json::decode(ctx, payload)?;
    let check = match request.request {
        Some(authorize_request::Request::PaneCreate(check)) => CallCheck::PaneCreate {
            profile: check.profile,
            overrides: check.overrides,
        },
        Some(authorize_request::Request::PaneAccess(check)) => CallCheck::PaneAccess {
            pane_id: check.pane_id,
            creator: check.creator,
        },
        Some(authorize_request::Request::PaneClose(check)) => CallCheck::CloseAfterProbe {
            pane_id: check.pane_id,
            creator: check.creator,
        },
        None => {
            return Err(BusError::bad_request(
                "bus.authorize: say what to check (pane_create, pane_access or pane_close)",
            ));
        }
    };
    broker.authorize_call(ctx.principal.connection_id, request.call_id, &check)?;
    Ok(json::reply(ctx, &AuthorizeReply {}))
}
