//! Is the sidecar installed? (`tools/stems/install.sh` writes `<state>/stems/installed.json`.)

use std::path::{Path, PathBuf};

/// State directory: `$WINGMIX_STATE_DIR`, else `~/Library/Application Support/WingMix` (macOS) or
/// `$XDG_STATE_HOME/wingmix` / `~/.local/state/wingmix`.
pub fn default_state_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("WINGMIX_STATE_DIR") {
        return d.into();
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/WingMix")
    } else if let Some(x) = std::env::var_os("XDG_STATE_HOME") {
        PathBuf::from(x).join("wingmix")
    } else {
        home.join(".local/state/wingmix")
    }
}

/// `Some(model)` when install.sh completed for `state_dir` (the model whose weights were fetched).
pub fn installed_model(state_dir: &Path) -> Option<String> {
    let v: serde_json::Value =
        serde_json::from_slice(&std::fs::read(state_dir.join("stems/installed.json")).ok()?)
            .ok()?;
    v.get("model")?.as_str().map(str::to_string)
}

/// Install profile written by install.sh (`"profile"` in installed.json; absent before M072 = coarse).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    Coarse,
    Fine,
}

/// What install.sh installed: profile and model (coarse) or cascade name (fine).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallInfo {
    pub profile: Profile,
    pub model: String,
}

/// `Some(info)` when install.sh completed for `state_dir`.
pub fn installed_info(state_dir: &Path) -> Option<InstallInfo> {
    let v: serde_json::Value =
        serde_json::from_slice(&std::fs::read(state_dir.join("stems/installed.json")).ok()?)
            .ok()?;
    let profile = match v.get("profile").and_then(|p| p.as_str()) {
        Some("fine") => Profile::Fine,
        _ => Profile::Coarse,
    };
    let key = if profile == Profile::Fine && v.get("cascade").is_some() {
        "cascade"
    } else {
        "model"
    };
    Some(InstallInfo {
        profile,
        model: v.get(key)?.as_str()?.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_old_and_fine_markers() {
        let d = std::env::temp_dir().join(format!("mix-stems-install-{}", std::process::id()));
        std::fs::create_dir_all(d.join("stems")).unwrap();
        let m = d.join("stems/installed.json");
        std::fs::write(&m, r#"{"model":"htdemucs","installed_at":"x"}"#).unwrap();
        assert_eq!(
            installed_info(&d),
            Some(InstallInfo {
                profile: Profile::Coarse,
                model: "htdemucs".into()
            })
        );
        assert_eq!(installed_model(&d).as_deref(), Some("htdemucs"));
        std::fs::write(
            &m,
            r#"{"profile":"fine","model":"fine","cascade":"fine-demucs"}"#,
        )
        .unwrap();
        assert_eq!(
            installed_info(&d),
            Some(InstallInfo {
                profile: Profile::Fine,
                model: "fine-demucs".into()
            })
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}
