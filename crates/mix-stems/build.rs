//! Compiles the hash of `tools/stems/wingmix_stems` into the binary (M085: stale-sidecar detection).
#[path = "src/srchash_algo.rs"]
mod algo;

fn main() {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/stems/wingmix_stems");
    println!("cargo:rerun-if-changed={}", dir.display());
    let hash = algo::hash_dir(&dir).unwrap_or_else(|_| "unknown".into());
    println!("cargo:rustc-env=WINGMIX_STEMS_SRC_HASH={hash}");
}
