//! Build identity shared by the standalone example and the test harnesses.
//! The compiled identity also works when Dagger copies the binaries into a
//! separate container with no Cargo build cache.

const INPUTS: &[&[u8]] = &[
    include_bytes!("../examples/test_runtime.rs"),
    include_bytes!("../src/client.rs"),
    include_bytes!("../src/codec.rs"),
    include_bytes!("../src/lib.rs"),
    include_bytes!("../proto/bus.proto"),
];

const fn build_id() -> [u8; 40] {
    // FNV-1a is sufficient to detect a previously compiled test fixture.
    let mut hash = 0xcbf29ce484222325_u64;
    let mut input = 0;
    while input < INPUTS.len() {
        let bytes = INPUTS[input];
        let mut offset = 0;
        while offset < bytes.len() {
            hash = (hash ^ bytes[offset] as u64).wrapping_mul(0x100000001b3);
            offset += 1;
        }
        input += 1;
    }

    let mut marker = *b"tilr-test-runtime-build:0000000000000000";
    let mut offset = marker.len();
    let hex = b"0123456789abcdef";
    while offset > marker.len() - 16 {
        offset -= 1;
        marker[offset] = hex[(hash & 0xf) as usize];
        hash >>= 4;
    }
    marker
}

pub static BUILD_ID: [u8; 40] = build_id();
