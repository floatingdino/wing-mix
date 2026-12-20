//! `wing-mix-cli setup-report` (M075) end to end: a multitrack recording of mix-sim's synthetic song (one WAV per
//! channel, named like the tracks) against a reference WAV separated by the stdlib mock stem sidecar (4-stem
//! "coarse" profile: fast, no weights). Skipped without `python3`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use mix_sim::scenes::FixturePair;
use mix_sim::synth::SongSpec;
use mix_sim::TapPoint;

const SR: u32 = 48_000;

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("wingmix-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// (multitrack dir, reference wav)
fn fixture(root: &Path) -> (PathBuf, PathBuf) {
    let pair = FixturePair::generate(&SongSpec {
        seed: 7,
        seconds: 6.0,
        sample_rate: SR,
    });
    let mt = root.join("multitrack");
    std::fs::create_dir_all(&mt).unwrap();
    for (i, t) in pair.song.tracks.iter().enumerate() {
        std::fs::write(
            mt.join(format!("{:02} {}.wav", i + 1, t.name)),
            mix_capture::wav::encode_f32(SR, 1, &t.audio),
        )
        .unwrap();
    }
    let sim = pair.console(&pair.reference).unwrap();
    sim.seek(0);
    let r = sim.render(6.0, &[TapPoint::Main(1)]);
    let m = r.tap(TapPoint::Main(1)).unwrap();
    let st: Vec<f32> = m
        .left
        .iter()
        .zip(&m.right)
        .flat_map(|(&l, &r)| [l, r])
        .collect();
    let reference = root.join("reference.wav");
    std::fs::write(&reference, mix_capture::wav::encode_f32(SR, 2, &st)).unwrap();
    (mt, reference)
}

fn run(root: &Path, args: &[&str], mock: bool) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_wing-mix-cli"));
    c.arg("setup-report")
        .args(args)
        .arg("--state-dir")
        .arg(root.join("state"))
        .env("WINGSIM_STATE_DIR", root.join("no-wingsim"));
    if mock {
        c.env(
            wing_mixd::setup::MOCK_ENV,
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/stems"),
        )
        .env(wing_mixd::setup::MOCK_PROFILE_ENV, "coarse");
    }
    c.output().unwrap()
}

fn python_ok() -> bool {
    Command::new("python3").arg("--version").output().is_ok()
}

#[test]
fn setup_report_markdown_and_json_with_mock_stems() {
    if !python_ok() {
        eprintln!("skipping: python3 not found");
        return;
    }
    let root = dir("setup-report");
    let (mt, reference) = fixture(&root);
    let (mt, reference) = (mt.to_str().unwrap(), reference.to_str().unwrap());

    let md = run(
        &root,
        &[reference, "--multitrack", mt, "--scene", "degraded"],
        true,
    );
    assert!(
        md.status.success(),
        "{}",
        String::from_utf8_lossy(&md.stderr)
    );
    let text = String::from_utf8_lossy(&md.stdout);
    assert!(text.starts_with("# Setup feedback"), "{text}");
    assert!(text.contains("coarse stems"), "{text}");
    assert!(
        text.contains("## VOX") || text.contains("lead_vocal"),
        "{text}"
    );
    assert!(text.contains("can be applied"), "{text}");
    eprintln!("{}", text.lines().take(30).collect::<Vec<_>>().join("\n"));

    let js = run(
        &root,
        &[
            reference,
            "--multitrack",
            mt,
            "--scene",
            "degraded",
            "--format",
            "json",
        ],
        true,
    );
    assert!(
        js.status.success(),
        "{}",
        String::from_utf8_lossy(&js.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&js.stdout).unwrap();
    assert_eq!(v["depth"], "coarse");
    assert!(v["channels"].as_array().unwrap().len() >= 8);
    assert!(v["counts"]["items"].as_u64().unwrap() > 0);
    assert!(v["measured"][0]["role"].is_string());
    // the item ids are the stable ones the daemon and GUI use
    let first = &v["channels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| !c["items"].as_array().unwrap().is_empty())
        .unwrap()["items"][0];
    assert!(first["id"].as_str().unwrap().starts_with("setup:input."));
}

#[test]
fn setup_report_without_stems_explains_the_install_and_usage_errors_exit_2() {
    let root = dir("setup-report-nostems");
    let (mt, reference) = fixture(&root);
    let out = run(
        &root,
        &[
            reference.to_str().unwrap(),
            "--multitrack",
            mt.to_str().unwrap(),
        ],
        false,
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("tools/stems/install.sh --profile fine --approved"),
        "{err}"
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("no stems (gain staging only)"));

    let no_mt = run(&root, &[reference.to_str().unwrap()], false);
    assert_eq!(no_mt.status.code(), Some(2));
    let bad = run(
        &root,
        &[
            reference.to_str().unwrap(),
            "--multitrack",
            mt.to_str().unwrap(),
            "--format",
            "xml",
        ],
        false,
    );
    assert_eq!(bad.status.code(), Some(2));
    let missing = run(
        &root,
        &["/nonexistent.wav", "--multitrack", mt.to_str().unwrap()],
        false,
    );
    assert_eq!(missing.status.code(), Some(1));
}
