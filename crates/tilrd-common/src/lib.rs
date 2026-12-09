//! What the tilrd server and its pane processes share: private state files and
//! the reload of a process into the executable on disk ([`reload`]), where their
//! files are ([`paths`]), the JSON mapping of the bus payloads ([`json`]), the
//! measurement clock ([`time`]) and the failpoints of the tests ([`fail`]).

pub mod fail;
pub mod json;
pub mod paths;
pub mod reload;
pub mod time;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Path this process was started from. Asked once at startup: on Linux the
/// answer goes stale as soon as the file is replaced, which is exactly when
/// a reload needs it.
pub fn exe() -> &'static Path {
    static EXE: OnceLock<PathBuf> = OnceLock::new();
    EXE.get_or_init(|| std::env::current_exe().expect("locate own executable"))
}
