use std::io::{self, Read};
use std::path::{Path, PathBuf};

#[path = "runtime_build.rs"]
mod runtime_build;
use runtime_build::BUILD_ID;

const REBUILD: &str = "run `cargo build --locked -p tilr-bus --example test_runtime` with the same target directory and profile as the tests";

pub fn executable_name() -> String {
    format!("test_runtime{}", std::env::consts::EXE_SUFFIX)
}

pub fn checked_path(path: PathBuf) -> PathBuf {
    assert!(
        path.is_file(),
        "no regular test runtime executable at {}: {REBUILD}",
        path.display()
    );
    match has_build_id(&path) {
        Ok(true) => path,
        Ok(false) => panic!("stale test runtime at {}: {REBUILD}", path.display()),
        Err(error) => panic!(
            "cannot read test runtime at {}: {error}; {REBUILD}",
            path.display()
        ),
    }
}

pub fn missing_above(executable: &Path) -> ! {
    panic!(
        "no examples/{} above {}: {REBUILD}",
        executable_name(),
        executable.display()
    )
}

fn has_build_id(path: &Path) -> io::Result<bool> {
    let mut file = std::fs::File::open(path)?;
    let mut buffer = [0; 64 * 1024];
    let mut carried = 0;
    loop {
        let n = file.read(&mut buffer[carried..])?;
        if n == 0 {
            return Ok(false);
        }
        let bytes = &buffer[..carried + n];
        if bytes
            .windows(BUILD_ID.len())
            .any(|window| window == BUILD_ID)
        {
            return Ok(true);
        }
        // Keep enough bytes to match a marker split across two reads.
        carried = bytes.len().min(BUILD_ID.len() - 1);
        let start = bytes.len() - carried;
        buffer.copy_within(start..start + carried, 0);
    }
}
