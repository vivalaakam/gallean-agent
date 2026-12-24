use std::{env, path::PathBuf};

fn main() -> std::io::Result<()> {
    println!("cargo:rerun-if-env-changed=GALLEAN_PROTOCOL_DIR");
    let directory = env::var_os("GALLEAN_PROTOCOL_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("../Gallean/protocol"));
    let schema = directory.join("gallean.proto");
    println!("cargo:rerun-if-changed={}", schema.display());
    tonic_build::configure().compile_protos(&[schema], &[directory])
}
