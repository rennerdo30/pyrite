//! Regenerates `include/pyrite.h` from the `extern "C"` surface.

fn main() {
    let crate_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let out = std::path::Path::new(&crate_dir).join("../../include/pyrite.h");
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=../pyrite-core/src");
    println!("cargo:rerun-if-changed=cbindgen.toml");
    cbindgen::Builder::new()
        .with_crate(&crate_dir)
        .with_config(cbindgen::Config::from_file(format!("{crate_dir}/cbindgen.toml")).unwrap())
        .generate()
        .expect("cbindgen failed")
        .write_to_file(out);
}
