//! The JSON mapping of the messages of tilrd's services (`server`, `fs`, `exec`,
//! `clipboard`, `bus.authorize`), from their fields ([`crate::json_message`]).

mod clipboard {
    use tilr_bus::clipboard::*;

    crate::json_message!(PutRequest {
        transfer_id: u64 "transferId",
        mime: string "mime",
        total_size: u64 "totalSize",
        data: bytes "data",
        last: bool "last",
    });
    crate::json_message!(PutReply {
        transfer_id: u64 "transferId",
    });
    crate::json_message!(GetRequest {
        transfer_id: u64 "transferId",
    });
    crate::json_message!(OfferRequest {
        offer_id: u64 "offerId",
        pane_id: string "paneId",
        creator: string "creator",
        mime: string "mime",
        total_size: u64 "totalSize",
        data: bytes "data",
        last: bool "last",
    });
    crate::json_message!(OfferReply {
        offer_id: u64 "offerId",
        transfer_id: u64 "transferId",
    });
}

mod fs {
    use tilr_bus::fs::*;

    crate::json_message!(ListRequest {
        path: string "path",
        path_bytes: bytes "pathBytes",
    });
    crate::json_message!(StatRequest {
        path: string "path",
        path_bytes: bytes "pathBytes",
    });
    crate::json_message!(ReadRequest {
        path: string "path",
        offset: u64 "offset",
        length: u64 "length",
        path_bytes: bytes "pathBytes",
    });
    crate::json_message!(WriteRequest {
        transfer_id: u64 "transferId",
        path: string "path",
        total_size: u64 "totalSize",
        create: bool "create",
        truncate: bool "truncate",
        data: bytes "data",
        last: bool "last",
        path_bytes: bytes "pathBytes",
    });
    crate::json_message!(MkdirRequest {
        path: string "path",
        path_bytes: bytes "pathBytes",
    });
    crate::json_message!(RenameRequest {
        from: string "from",
        to: string "to",
        from_bytes: bytes "fromBytes",
        to_bytes: bytes "toBytes",
    });
    crate::json_message!(DeleteRequest {
        path: string "path",
        recursive: bool "recursive",
        path_bytes: bytes "pathBytes",
    });
    crate::json_message!(WatchRequest {
        path: string "path",
        path_bytes: bytes "pathBytes",
    });
    crate::json_message!(WatchReply {
        watch_id: u64 "watchId",
    });
    crate::json_message!(UnwatchRequest {
        watch_id: u64 "watchId",
    });
    crate::json_message!(FsAck {});
    crate::json_message!(FsEntry {
        name: string "name",
        kind: enumeration(FileKind) "kind",
        size: u64 "size",
        mtime_ms: u64 "mtimeMs",
        mode: u32 "mode",
        target: enumeration(FileKind) "target",
        name_bytes: bytes "nameBytes",
    });
    crate::json_message!(FsEntries {
        path: string "path",
        entries: messages(FsEntry) "entries",
        path_bytes: bytes "pathBytes",
    });
    crate::json_message!(FsInfo {
        path: string "path",
        entry: message(FsEntry) "entry",
        path_bytes: bytes "pathBytes",
    });
}

mod exec {
    use tilr_bus::exec::*;

    crate::json_message!(RunRequest {
        argv: strings "argv",
        cwd: string "cwd",
        env: strings "env",
        stdin: bool "stdin",
        timeout_ms: u32 "timeoutMs",
    });
    crate::json_message!(InputRequest {
        exec_id: u64 "execId",
        data: bytes "data",
        eof: bool "eof",
    });
    crate::json_message!(InputReply {
        exec_id: u64 "execId",
        taken: u64 "taken",
    });
    crate::json_message!(SignalRequest {
        exec_id: u64 "execId",
        signal: i32 "signal",
    });
    crate::json_message!(SignalReply {});
}

mod server {
    use tilr_bus::server::*;

    crate::json_message!(InfoRequest {});
    crate::json_message!(InfoReply {
        server_version: string "serverVersion",
        features: strings "features",
        clipboard_max_bytes: u64 "clipboardMaxBytes",
        server_id: string "serverId",
        fs_max_bytes: u64 "fsMaxBytes",
        update_channel: string "updateChannel",
    });
    crate::json_message!(ReloadRequest {});
    crate::json_message!(ReloadReply {});
    crate::json_message!(UpdateRequest {});
    crate::json_message!(CommandRequest {
        argv: strings "argv",
        cwd: string "cwd",
        env: strings "env",
        stdin: bool "stdin",
        timeout_ms: u32 "timeoutMs",
    });
}

mod bus {
    use serde_json::{Value, json};
    use tilr_bus::bus::{
        AuthorizeReply, AuthorizeRequest, PaneAccessCheck, PaneCreateCheck, authorize_request,
    };

    use crate::json::{self, Fields, Json};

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
                Some(authorize_request::Request::PaneClose(check)) => {
                    value["paneClose"] = check.to_json();
                }
                None => {}
            }
            value
        }

        fn from_json(value: &Value) -> Result<Self, String> {
            let fields = Fields::of(value)?;
            let create = fields.message::<PaneCreateCheck>("paneCreate", "pane_create")?;
            let access = fields.message::<PaneAccessCheck>("paneAccess", "pane_access")?;
            let close = fields.message::<PaneAccessCheck>("paneClose", "pane_close")?;
            let request = match (create, access, close) {
                (Some(check), None, None) => Some(authorize_request::Request::PaneCreate(check)),
                (None, Some(check), None) => Some(authorize_request::Request::PaneAccess(check)),
                (None, None, Some(check)) => Some(authorize_request::Request::PaneClose(check)),
                (None, None, None) => None,
                _ => return Err("paneCreate, paneAccess and paneClose: one of them".into()),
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
        use crate::json::Json;
        use serde_json::json;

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
                AuthorizeRequest {
                    call_id: 8,
                    request: Some(authorize_request::Request::PaneClose(PaneAccessCheck {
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
            assert!(
                AuthorizeRequest::from_json(&json!({"paneCreate": {}, "paneAccess": {}})).is_err()
            );
        }
    }
}
