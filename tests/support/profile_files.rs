//! Profile fixtures shared by the daemon and terminal client tests.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Make `dir` as a profiles directory is expected to be (owned, mode 0700).
pub fn make_dir(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
}

/// Write the profile `<name>.toml` in `dir` with mode `mode`.
pub fn write_in(dir: &Path, name: &str, text: &str, mode: u32) -> PathBuf {
    make_dir(dir);
    let file = dir.join(format!("{name}.toml"));
    std::fs::write(&file, text).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
    file
}
