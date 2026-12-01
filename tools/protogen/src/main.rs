//! `cargo run -p protogen` regenerates `core/src/proto/mm.v1.rs` from `proto/`. The output is
//! committed, so normal builds need neither this tool nor `protoc` (ADR 0004).

fn main() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    // SAFETY: single-threaded, before anything else runs.
    unsafe {
        std::env::set_var(
            "PROTOC",
            protoc_bin_vendored::protoc_bin_path().expect("bundled protoc"),
        )
    };
    prost_build::Config::new()
        .out_dir(root.join("core/src/proto"))
        .compile_protos(&[root.join("proto/mm/v1/mm.proto")], &[root.join("proto")])
        .expect("protoc failed");
    println!("regenerated core/src/proto/mm.v1.rs");
}
