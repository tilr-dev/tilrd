use std::path::{Path, PathBuf};
use std::process::Command;

/// Hold both ends so the test can release a launcher before it opens the FIFO.
pub fn fifo_in(dir: &Path, name: &str) -> (PathBuf, std::fs::File) {
    let fifo = dir.join(name);
    assert!(
        Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let release = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&fifo)
        .unwrap();
    (fifo, release)
}

/// Block the launcher until the stand writes a line. EOF cancels the launch.
pub fn held_launcher(program: &Path, real: &Path) -> std::fs::File {
    let (path, gate) = fifo_in(program.parent().unwrap(), "launch-gate");
    let quote = |path: &Path| path.to_str().unwrap().replace('\'', "'\\''");
    let script = format!(
        "#!/bin/sh\nread -r word < '{}' || exit 1\nexec '{}' \"$@\"\n",
        quote(&path),
        quote(real)
    );
    // A concurrent fork in the test process must not inherit a writer to
    // the executable, which would make exec fail with ETXTBSY on Linux.
    let output = Command::new("/bin/sh")
        .args([
            "-c",
            "printf '%s' \"$1\" > \"$2\" && chmod 755 \"$2\"",
            "sh",
        ])
        .arg(script)
        .arg(program)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    gate
}
