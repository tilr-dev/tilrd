fn main() {
    println!("cargo:rerun-if-changed=proto/tilr.proto");
    prost_build::Config::new()
        .bytes([
            ".tilr.v1.RawInput.data",
            ".tilr.v1.ClipboardPut.data",
            ".tilr.v1.ClipboardWrite.data",
            ".tilr.v1.Image.png",
            ".tilr.v1.FsWrite.data",
            ".tilr.v1.FsData.data",
            ".tilr.v1.StreamData.data",
            ".tilr.v1.ExecInput.data",
            ".tilr.v1.ExecOutput.data",
        ])
        .compile_protos(&["proto/tilr.proto"], &["proto"])
        .expect("failed to compile tilr.proto");
    if !cfg!(feature = "internal") {
        return;
    }
    println!("cargo:rerun-if-changed=../tilrd/proto/internal.proto");
    prost_build::Config::new()
        .extern_path(".tilr.v1", "crate")
        .compile_protos(
            &["../tilrd/proto/internal.proto"],
            &["../tilrd/proto", "proto"],
        )
        .expect("failed to compile internal.proto");
}
