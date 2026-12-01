fn main() {
    // Windows: Microsoft's C runtime libraries point at debug files (.pdb) that aren't shipped, so
    // the linker warns once per object (LNK4099). Harmless; silence it.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/IGNORE:4099");
    }
    tauri_build::build()
}
