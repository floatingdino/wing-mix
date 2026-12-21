//! Content hash of the `wingmix_stems` sidecar sources (M085), computed identically by `tools/stems/srchash.py`
//! (run by install.sh, recorded as `sources_hash` in installed.json) and by this crate's build.rs (compiled into the
//! binary as [`BUILT_SOURCES_HASH`]), so the daemon can tell an installed sidecar is older than its own code.
//!
//! Definition: FNV-1a 64 (offset 0xcbf29ce484222325, prime 0x100000001b3) over, for every `*.py` file and
//! `cascades.json` under the directory (recursive, any `__pycache__` skipped), sorted by relative path (forward
//! slashes, byte order): `relative path bytes, 0x00, file bytes, 0x00`. Printed as 16 lowercase hex digits.
//! The algorithm lives in `srchash_algo.rs`, which build.rs also includes (std-only).

pub use crate::srchash_algo::hash_dir;

/// Hash compiled in by build.rs; `"unknown"` when the sources were not next to the crate at build time.
pub const BUILT_SOURCES_HASH: &str = env!("WINGMIX_STEMS_SRC_HASH");

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn pkg() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/stems/wingmix_stems")
    }

    #[test]
    fn built_in_hash_matches_the_sources() {
        assert_eq!(BUILT_SOURCES_HASH, hash_dir(&pkg()).unwrap());
    }

    #[test]
    fn ignores_pycache_and_other_files_and_sees_changes() {
        let d = std::env::temp_dir().join(format!("mix-stems-srchash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("__pycache__")).unwrap();
        std::fs::write(d.join("a.py"), "x=1\n").unwrap();
        let h = hash_dir(&d).unwrap();
        std::fs::write(d.join("__pycache__/a.pyc"), "junk").unwrap();
        std::fs::write(d.join("notes.txt"), "junk").unwrap();
        assert_eq!(hash_dir(&d).unwrap(), h);
        std::fs::write(d.join("a.py"), "x=2\n").unwrap();
        assert_ne!(hash_dir(&d).unwrap(), h);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The Python side (install.sh) must produce the same hash. Skipped without python3.
    #[test]
    fn python_script_agrees() {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/stems/srchash.py");
        let Ok(out) = std::process::Command::new("python3")
            .arg("-I")
            .arg(&script)
            .arg(pkg())
            .output()
        else {
            eprintln!("python3 not available: skipped");
            return;
        };
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            hash_dir(&pkg()).unwrap()
        );
    }
}
