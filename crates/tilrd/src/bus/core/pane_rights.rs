//! Second-stage Biscuit authorization for pane creation, access and events.

/// Any token can access the caller's own panes. Only an explicit grant extends
/// that access to other creators.
pub(crate) const POLICIES: &str = r#"
pane_creation_granted(true) <- pane_profile_requested(""), pane_unrestricted(true);
pane_creation_granted(true) <- pane_profile_requested($p), $p != "", pane_profile($p);
pane_creation_granted(true) <- pane_profile_requested($p), $p != "", pane_profile_any(true);
allow if kind("pane"), pane_creation_granted(true), pane_overrides(false);
allow if kind("pane"), pane_creation_granted(true), pane_overrides(true), pane_override(true);
allow if kind("pane"), pane($id), pane_access("any");
allow if kind("pane"), pane($id), pane_creator($c), caller($c);
allow if kind("event"), scope($s), $s.starts_with("pane:") == false;
allow if kind("event"), scope($s), $s.starts_with("pane:"), pane_access("any");
allow if kind("event"), scope($s), $s.starts_with("pane:"), pane_creator($c), caller($c);
deny if true;
"#;
