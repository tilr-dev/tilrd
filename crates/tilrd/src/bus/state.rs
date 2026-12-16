//! Broker state carried by the supervisor across exec. Only token identifiers
//! and deadlines travel here. The successor loads its key from the state directory.

use std::collections::HashMap;

use tilr_proto::BusState;

use crate::reload::BUS_STATE_FORMAT;

#[derive(Default)]
pub(super) struct Revoked {
    /// Revocation id → Unix ms until which it is kept: it ends every token it is
    /// one of the `Parsed::ending_ids` of.
    pub(super) ids: HashMap<String, u64>,
    /// The authority revocation ids of renewed tokens → Unix ms until which each is
    /// kept: it ends that token (and those attenuated from it) only, not its family
    /// or the tokens its holder minted.
    pub(super) renewed: HashMap<String, u64>,
    /// The file could not be read: every token is refused, and the file is never
    /// written (so it stays broken, and refused, after a restart) until the
    /// operator fixes or removes it.
    pub(super) broken: Option<String>,
}

impl Revoked {
    pub(super) fn snapshot(&self) -> BusState {
        BusState {
            format: BUS_STATE_FORMAT,
            revoked: self.ids.clone(),
            renewed: self.renewed.clone(),
        }
    }

    /// The file may contain newer entries, or lag behind a failed write.
    /// Keep a broken file's fail-closed status and never shorten a deadline.
    pub(super) fn restore(&mut self, snapshot: BusState, now: u64) {
        for (current, carried) in [
            (&mut self.ids, snapshot.revoked),
            (&mut self.renewed, snapshot.renewed),
        ] {
            for (id, until) in carried {
                if until >= now {
                    let kept = current.entry(id).or_default();
                    *kept = (*kept).max(until);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message;

    #[test]
    fn reload_keeps_each_deadline_and_a_disk_failure() {
        let old = Revoked {
            ids: HashMap::from([("a".into(), 11), ("b".into(), 9)]),
            renewed: HashMap::from([("a".into(), 12), ("c".into(), 10)]),
            broken: None,
        };
        let mut new = Revoked {
            ids: HashMap::from([("a".into(), 10), ("d".into(), 13)]),
            renewed: HashMap::from([("a".into(), 14)]),
            broken: Some("unreadable".into()),
        };
        let snapshot = BusState::decode(old.snapshot().encode_to_vec().as_slice()).unwrap();
        assert_eq!(snapshot.format, BUS_STATE_FORMAT);
        new.restore(snapshot, 10);
        assert_eq!(new.ids, HashMap::from([("a".into(), 11), ("d".into(), 13)]));
        assert_eq!(
            new.renewed,
            HashMap::from([("a".into(), 14), ("c".into(), 10)])
        );
        assert_eq!(new.broken.as_deref(), Some("unreadable"));
    }
}
