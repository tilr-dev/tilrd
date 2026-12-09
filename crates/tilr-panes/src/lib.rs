//! Panes of tilrd: the pane process (`tilrd pane`: the pty, the shell and the
//! screen model, [`pane`]), the link to it ([`link`]), launch profiles
//! ([`profile`]) and the sandbox of a pane ([`sandbox`]).

pub mod link;
pub mod pane;
pub mod profile;
pub mod pty;
pub mod sandbox;
pub mod shell;
pub mod title;
