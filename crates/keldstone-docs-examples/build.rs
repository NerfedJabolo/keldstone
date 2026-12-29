//! Generate the checked-in client contract into OUT_DIR for compile checking.

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set"));
    let manifest_path = manifest_dir.join("contracts/items-manifest-v6.json");
    println!("cargo:rerun-if-changed={}", manifest_path.display());
    let manifest =
        fs::read_to_string(&manifest_path).expect("read the checked-in manifest v6 fixture");
    let generated = keldstone_client_gen::generate_manifest_v6(&manifest)
        .expect("generate the client from the checked-in manifest");
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR is set by Cargo"));
    fs::write(out_dir.join("generated_client.rs"), generated.source())
        .expect("write the generated client module");
}
