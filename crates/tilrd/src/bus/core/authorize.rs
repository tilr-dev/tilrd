//! `bus.authorize` (design D5 of the change `panes-out-of-core`): the holder of a
//! namespace (`bus.toml` `[namespaces]`) asks the broker whether the caller of a call
//! it handles may do what the call asks, decided with the pane rights of the core's
//! authorizer ([`BrokerHandle::authorize_call`]).

use bytes::Bytes;
use serde_json::{Value, json};
use tilr_bus::BusError;
use tilr_bus::bus::{
    AuthorizeReply, AuthorizeRequest, PaneAccessCheck, PaneCreateCheck, authorize_request,
};

use super::json::{self, Fields, Json};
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
        None => {
            return Err(BusError::bad_request(
                "bus.authorize: say what to check (pane_create or pane_access)",
            ));
        }
    };
    broker.authorize_call(ctx.principal.connection_id, request.call_id, &check)?;
    Ok(json::reply(ctx, &AuthorizeReply {}))
}

impl Json for AuthorizeRequest {
    fn to_json(&self) -> Value {
        let mut value = json!({ "callId": json::int64(self.call_id) });
        match &self.request {
            Some(authorize_request::Request::PaneCreate(check)) => {
                value["paneCreate"] = check.to_json();
            }
            Some(authorize_request::Request::PaneAccess(check)) => {
                value["paneAccess"] = check.to_json();
            }
            None => {}
        }
        value
    }

    fn from_json(value: &Value) -> Result<Self, String> {
        let fields = Fields::of(value)?;
        let create = fields.message::<PaneCreateCheck>("paneCreate", "pane_create")?;
        let access = fields.message::<PaneAccessCheck>("paneAccess", "pane_access")?;
        let request = match (create, access) {
            (Some(_), Some(_)) => return Err("paneCreate and paneAccess: one of them".into()),
            (Some(check), None) => Some(authorize_request::Request::PaneCreate(check)),
            (None, Some(check)) => Some(authorize_request::Request::PaneAccess(check)),
            (None, None) => None,
        };
        Ok(Self {
            call_id: fields.u64("callId", "call_id")?,
            request,
        })
    }
}

impl Json for PaneCreateCheck {
    fn to_json(&self) -> Value {
        json!({ "profile": self.profile, "overrides": self.overrides })
    }

    fn from_json(value: &Value) -> Result<Self, String> {
        let fields = Fields::of(value)?;
        Ok(Self {
            profile: fields.string("profile", "profile")?,
            overrides: fields.bool("overrides", "overrides")?,
        })
    }
}

impl Json for PaneAccessCheck {
    fn to_json(&self) -> Value {
        json!({ "paneId": self.pane_id, "creator": self.creator })
    }

    fn from_json(value: &Value) -> Result<Self, String> {
        let fields = Fields::of(value)?;
        Ok(Self {
            pane_id: fields.string("paneId", "pane_id")?,
            creator: fields.string("creator", "creator")?,
        })
    }
}

impl Json for AuthorizeReply {
    fn to_json(&self) -> Value {
        json!({})
    }

    fn from_json(value: &Value) -> Result<Self, String> {
        Fields::of(value)?;
        Ok(Self {})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_reads_back_from_its_json() {
        for request in [
            AuthorizeRequest {
                call_id: 7,
                request: Some(authorize_request::Request::PaneCreate(PaneCreateCheck {
                    profile: "dev".into(),
                    overrides: true,
                })),
            },
            AuthorizeRequest {
                call_id: u64::MAX,
                request: Some(authorize_request::Request::PaneAccess(PaneAccessCheck {
                    pane_id: "p".into(),
                    creator: "token:web".into(),
                })),
            },
        ] {
            assert_eq!(
                AuthorizeRequest::from_json(&request.to_json()).unwrap(),
                request
            );
        }
        assert!(AuthorizeRequest::from_json(&json!({"paneCreate": {}, "paneAccess": {}})).is_err());
    }
}
