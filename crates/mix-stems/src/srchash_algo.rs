//! FNV-1a sources hash algorithm (shared with build.rs via #[path]); see `srchash`.

use std::path::{Path, PathBuf};

fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> std::io::Result<()> {
    for e in std::fs::read_dir(dir)? {
        let p = e?.path();
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if p.is_dir() {
            if name != "__pycache__" {
                collect(root, &p, out)?;
            }
        } else if name.ends_with(".py") || name == "cascades.json" {
            let rel = p.strip_prefix(root).unwrap_or(&p);
            let rel: Vec<_> = rel.iter().map(|c| c.to_string_lossy()).collect();
            out.push((rel.join("/"), p.clone()));
        }
    }
    Ok(())
}

/// The sources hash of the sidecar package directory `dir` (see the module doc).
pub fn hash_dir(dir: &Path) -> std::io::Result<String> {
    let mut files = Vec::new();
    collect(dir, dir, &mut files)?;
    files.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for b in bytes {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    for (rel, path) in &files {
        feed(rel.as_bytes());
        feed(&[0]);
        feed(&std::fs::read(path)?);
        feed(&[0]);
    }
    Ok(format!("{h:016x}"))
}
