//! Panes of tilrd: the pane process (`tilrd pane`: the pty, the shell and the
//! screen model, [`pane`]), the link to it ([`link`]), launch profiles
//! ([`profile`]), the sandbox of a pane ([`sandbox`]) and the pane provider
//! (`tilrd panes`: the pane table and `pane.*` on the bus, [`provider`]).

pub mod link;
pub mod pane;
pub mod profile;
pub mod provider;
pub mod pty;
pub mod sandbox;
pub mod shell;
pub mod title;
