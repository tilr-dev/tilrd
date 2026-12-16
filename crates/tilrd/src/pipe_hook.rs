//! Test builds on macOS only (feature `failpoints`): this executable's own
//! `pipe`, which the standard library's calls bind to, so a test can hold a
//! start between the moment a pipe is made and the moment it is marked
//! close-on-exec (`fail::spawn_pipe`). macOS has no `pipe2`: the standard
//! library makes each pipe of a child it starts (its stdio, then the one that
//! reports a failed exec) with `pipe` and marks it close-on-exec after.

use std::ffi::c_int;
use std::sync::OnceLock;

type Pipe = unsafe extern "C" fn(*mut c_int) -> c_int;

/// The system's `pipe`, the next definition after this one.
fn system_pipe() -> Pipe {
    static PIPE: OnceLock<usize> = OnceLock::new();
    let address = *PIPE.get_or_init(|| {
        // SAFETY: dlsym with a valid NUL-terminated name has no other preconditions.
        let found = unsafe { libc::dlsym(libc::RTLD_NEXT, c"pipe".as_ptr()) };
        assert!(!found.is_null(), "no system pipe");
        found as usize
    });
    // SAFETY: the address is the system's `pipe`, of this signature.
    unsafe { std::mem::transmute::<usize, Pipe>(address) }
}

/// # Safety
///
/// As `pipe(2)`: `fds` points to room for two descriptors.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pipe(fds: *mut c_int) -> c_int {
    // SAFETY: the caller's contract is the system pipe's.
    let made = unsafe { system_pipe()(fds) };
    if made == 0 {
        // A pause the controller fails ends the hold; the pipe stays made.
        let _ = tilrd_common::fail::spawn_pipe();
    }
    made
}
