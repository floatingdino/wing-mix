//! M075 end to end through the control socket: setup feedback on the embedded sim (degraded scene) against a
//! reference separated by the stdlib mock stem sidecar (band-split "stems", no weights). Covers `setup_get`
//! (stems availability), `setup_compute` (capture → measure → report), `setup_dismiss` (persisted), `setup_apply`
//! (a direct actuator move + `undo`), `setup_separate`'s install hint and the show (`setup_show`, M081). Skipped
//! without `python3`.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use mix_sim::scenes::FixturePair;
use mix_sim::synth::{SongSpec, TRACKS};
use mix_sim::TapPoint;
use serde_json::{json, Value};

const SR: u32 = 48_000;
const SECONDS: f64 = 6.0;

struct Daemon {
    child: Child,
    dir: PathBuf,
    sock: PathBuf,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Daemon {
    fn start(dir: &Path, mock: Option<&str>) -> Daemon {
        let state = dir.join("state");
        let mut c = Command::new(env!("CARGO_BIN_EXE_wing-mixd"));
        c.arg("--state-dir")
            .arg(&state)
            .env("WINGSIM_STATE_DIR", dir.join("no-wingsim"))
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
        if let Some(profile) = mock {
            c.env(
                wing_mixd::setup::MOCK_ENV,
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/stems"),
            )
            .env(wing_mixd::setup::MOCK_PROFILE_ENV, profile);
        }
        let child = c.spawn().expect("spawn wing-mixd");
        let sock = state.join("control.sock");
        let t0 = Instant::now();
        while wing_mixd::server::request(&sock, "ping", Duration::from_secs(2)).is_err() {
            assert!(
                t0.elapsed() < Duration::from_secs(20),
                "daemon did not come up"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        Daemon {
            child,
            dir: dir.to_path_buf(),
            sock,
        }
    }

    fn try_req(&self, v: Value) -> Result<Value, String> {
        wing_mixd::server::request(&self.sock, &v.to_string(), Duration::from_secs(120))
    }

    fn req(&self, v: Value) -> Value {
        self.try_req(v.clone())
            .unwrap_or_else(|e| panic!("{v}: {e}"))
    }
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("wingmixd-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn python_ok() -> bool {
    Command::new("python3").arg("--version").output().is_ok()
}

fn write_fixture(dir: &Path) -> (PathBuf, PathBuf) {
    let pair = FixturePair::generate(&SongSpec {
        seed: 7,
        seconds: SECONDS,
        sample_rate: SR,
    });
    let n = pair.song.tracks.len();
    let mut mt = vec![0f32; pair.song.frames() * n];
    for (c, t) in pair.song.tracks.iter().enumerate() {
        for (i, x) in t.audio.iter().enumerate() {
            mt[i * n + c] = *x;
        }
    }
    let mt_path = dir.join("multitrack.wav");
    std::fs::write(&mt_path, mix_capture::wav::encode_f32(SR, n, &mt)).unwrap();
    let sim = pair.console(&pair.reference).unwrap();
    sim.seek(0);
    let r = sim.render(SECONDS, &[TapPoint::Main(1)]);
    let m = r.tap(TapPoint::Main(1)).unwrap();
    let st: Vec<f32> = m
        .left
        .iter()
        .zip(&m.right)
        .flat_map(|(&l, &r)| [l, r])
        .collect();
    let ref_path = dir.join("reference.wav");
    std::fs::write(&ref_path, mix_capture::wav::encode_f32(SR, 2, &st)).unwrap();
    (mt_path, ref_path)
}

fn items(report: &Value) -> Vec<Value> {
    let mut v: Vec<Value> = report["channels"]
        .as_array()
        .unwrap()
        .iter()
        .chain(report["fx"].as_array().unwrap())
        .flat_map(|c| c["items"].as_array().unwrap().clone())
        .collect();
    v.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    v
}

/// Fast variant: the 4-stem (coarse) mock sidecar.
#[test]
fn setup_feedback_with_coarse_stems_through_the_socket() {
    if !python_ok() {
        eprintln!("skipping: python3 not found");
        return;
    }
    setup_flow(Some("coarse"));
}

/// No stems at all: reference-free gain staging only, said in the notes.
#[test]
fn setup_feedback_without_stems_says_so() {
    let dir = tmp("setup-none");
    let (mt, reference) = write_fixture(&dir);
    let d = Daemon::start(&dir, None);
    d.req(json!({"cmd": "connect_console", "console": "sim",
        "sim": {"multitrack": mt, "names": TRACKS, "scene": "degraded", "speed": 0}}));
    d.req(json!({"cmd": "select_input", "source": "sim"}));
    d.req(json!({"cmd": "load_reference", "path": reference, "wait": true}));
    let rep = d.req(json!({"cmd": "setup_compute", "capture_s": 3, "wait": true}));
    assert_eq!(rep["depth"], "none");
    assert!(rep["channels"].as_array().unwrap().len() >= 8);
    assert!(
        rep["channels"][0]["source"].is_string(),
        "roles are classified from the names"
    );
    assert!(
        rep["notes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n.as_str().unwrap().contains("stem")),
        "{}",
        rep["notes"]
    );
    // M081: every compute adds its song to the show (the same reference replaces its song)
    let sh = d.req(json!({"cmd": "setup_show"}));
    assert_eq!(sh["songs"].as_array().unwrap().len(), 1, "{}", sh["songs"]);
    let label = sh["songs"][0]["label"].as_str().unwrap().to_string();
    let show = &sh["report"];
    assert_eq!(show["show"]["songs"].as_array().unwrap().len(), 1);
    assert_eq!(
        show["channels"].as_array().unwrap().len(),
        rep["channels"].as_array().unwrap().len()
    );
    // strip taps are post-fader (processed): no whole-show trim, the spreads list is there
    assert!(show["show"]["spreads"].is_array());
    d.req(json!({"cmd": "setup_compute", "capture_s": 2, "wait": true}));
    assert_eq!(
        d.req(json!({"cmd": "setup_show"}))["songs"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(d
        .try_req(json!({"cmd": "setup_show", "remove": "nope"}))
        .is_err());
    let sh = d.req(json!({"cmd": "setup_show", "remove": label}));
    assert!(sh["songs"].as_array().unwrap().is_empty() && sh["report"].is_null());
    assert!(d
        .try_req(json!({"cmd": "setup_apply", "ids": ["x"], "show": true}))
        .unwrap_err()
        .contains("no songs"));
    d.req(json!({"cmd": "quit"}));
}

/// The fine cascade through the mock sidecar (~15 s in dev).
#[test]
#[ignore = "slow: run with make check-full"]
fn setup_feedback_with_fine_stems_through_the_socket() {
    if !python_ok() {
        eprintln!("skipping: python3 not found");
        return;
    }
    setup_flow(Some("fine"));
}

fn setup_flow(stems: Option<&str>) {
    let dir = tmp(&format!("setup-{}", stems.unwrap_or("none")));
    let (mt, reference) = write_fixture(&dir);
    let d = Daemon::start(&dir, stems);

    // before anything: idle, stems available (mock), no report; compute needs a console and an input
    let g = d.req(json!({"cmd": "setup_get"}));
    assert_eq!(g["state"], "idle");
    assert_eq!(g["stems"]["installed"], stems.is_some());
    assert!(g["report"].is_null());
    assert!(d.try_req(json!({"cmd": "setup_compute"})).is_err());
    assert!(d
        .try_req(json!({"cmd": "setup_apply", "ids": ["x"]}))
        .is_err());

    d.req(json!({"cmd": "connect_console", "console": "sim",
        "sim": {"multitrack": mt, "names": TRACKS, "scene": "degraded", "speed": 0}}));
    assert!(
        d.try_req(json!({"cmd": "setup_compute"})).is_err(),
        "no input yet"
    );
    d.req(json!({"cmd": "select_input", "source": "sim"}));
    assert!(d
        .try_req(json!({"cmd": "setup_compute", "capture_s": 0.5}))
        .is_err());
    let t = d.req(
        json!({"cmd": "load_reference", "path": reference, "stems": stems.is_some(), "wait": true}),
    );
    assert_eq!(t["info"]["has_stem_targets"], true, "{t}");

    let g = d.req(json!({"cmd": "setup_get"}));
    let tree = g["stem_tree"]["stems"].as_array().unwrap();
    assert_eq!(g["stem_tree"]["depth"], stems.unwrap());
    assert!(tree.len() >= 4, "{tree:?}");
    assert!(
        tree.iter()
            .all(|s| s["measured"] == true && s["confidence"].is_number()),
        "{tree:?}"
    );
    if stems == Some("fine") {
        assert!(
            tree.iter()
                .any(|s| s["stem"] == "Kick" && s["parent"] == "Drums"),
            "{tree:?}"
        );
    }
    let rep = d.req(json!({"cmd": "setup_compute", "capture_s": 4, "wait": true}));
    assert!(rep["channels"].as_array().unwrap().len() >= 8, "{rep}");
    assert_eq!(rep["depth"], stems.unwrap(), "{}", rep["depth"]);
    assert!(rep["reference"].as_str().unwrap().contains("reference.wav"));
    let all = items(&rep);
    for i in &all {
        let id = i["id"].as_str().unwrap();
        assert!(id.starts_with("setup:"), "{id}");
        assert_eq!(i["dismissed"], false);
    }
    let counts = &rep["counts"];
    assert_eq!(counts["items"].as_u64().unwrap() as usize, all.len());
    eprintln!(
        "{} items ({} actuatable), depth {}",
        all.len(),
        counts["actuatable"],
        rep["depth"]
    );
    let st = d.req(json!({"cmd": "status"}));
    assert_eq!(st["setup"]["state"], "done", "{}", st["setup"]);
    assert_eq!(st["setup"]["counts"]["items"], counts["items"]);

    // dismiss one item (persisted), then show it again
    assert!(
        !all.is_empty(),
        "the degraded scene should have something to say: {rep}"
    );
    let first = all[0]["id"].as_str().unwrap().to_string();
    let r = d.req(json!({"cmd": "setup_dismiss", "item": first}));
    assert_eq!(r["counts"]["dismissed"], 1);
    let g = d.req(json!({"cmd": "setup_get"}));
    assert!(items(&g["report"])
        .iter()
        .any(|i| i["id"] == first.as_str() && i["dismissed"] == true));
    assert!(
        std::fs::read_to_string(d.sock.with_file_name("setup-dismissed.json"))
            .unwrap()
            .contains(&first)
    );
    d.req(json!({"cmd": "setup_dismiss", "item": first, "dismissed": false}));
    assert!(d
        .try_req(json!({"cmd": "setup_dismiss", "item": "setup:nope:x"}))
        .is_err());

    roles_flow(&d);
    // roles_flow measured again: pick from the current report
    let all = items(&d.req(json!({"cmd": "setup_get"}))["report"]);

    // apply an actuatable, confirmation-free item directly (observe mode): written, journaled, undoable
    let pick = all.iter().find(|i| {
        i["actuation"]["type"] == "actuatable"
            && i["actuation"]["needs_confirmation"]
                .as_array()
                .unwrap()
                .is_empty()
    });
    let Some(pick) = pick else {
        eprintln!("no actuatable item in this report: apply path not exercised");
        return;
    };
    let id = pick["id"].as_str().unwrap();
    let changes = pick["actuation"]["action"]["changes"]
        .as_array()
        .unwrap()
        .clone();
    let ids: Vec<Value> = changes.iter().map(|c| c["param"].clone()).collect();
    let before = d.req(json!({"cmd": "params", "ids": ids}));
    let r = d.req(json!({"cmd": "setup_apply", "ids": [id]}));
    assert_eq!(r["applied"], true, "{r}");
    assert_eq!(r["path"], "direct");
    assert_eq!(r["queued"][0], id);
    let t0 = Instant::now();
    loop {
        let now = d.req(json!({"cmd": "params", "ids": ids}));
        if now != before {
            break;
        }
        if t0.elapsed() > Duration::from_secs(30) {
            let log =
                std::fs::read_to_string(d.sock.with_file_name("events.jsonl")).unwrap_or_default();
            let tail: Vec<&str> = log
                .lines()
                .rev()
                .filter(|l| l.contains("actuator"))
                .take(12)
                .collect();
            panic!(
                "item not applied: {r}\nbefore {before}\nnow {now}\n{}",
                tail.join("\n")
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let g = d.req(json!({"cmd": "setup_get"}));
    assert!(items(&g["report"])
        .iter()
        .any(|i| i["id"] == id && i["applied"] == true));
    // advisory ids are skipped, not applied
    if let Some(adv) = all.iter().find(|i| i["actuation"]["type"] == "advisory") {
        let e = d
            .try_req(json!({"cmd": "setup_apply", "ids": [adv["id"]]}))
            .unwrap_err();
        assert!(e.contains("advisory"), "{e}");
    }
    d.req(json!({"cmd": "undo"}));
    d.req(json!({"cmd": "quit"}));
}

/// M079: role overrides through the socket: listed, set (re-assembled at once when the measurement is unchanged,
/// else at the next compute), persisted per console + scene, cleared, and used by the next measurement.
fn roles_flow(d: &Daemon) {
    let r = d.req(json!({"cmd": "setup_roles"}));
    let measured = r["measured"].as_array().unwrap().clone();
    assert!(measured.len() >= 8, "{r}");
    assert!(r["role_ids"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x == "keys_synth"));
    assert!(measured
        .iter()
        .all(|m| m["confidence"].is_number() || m["role"].is_null()));
    assert_eq!(r["overrides"], json!({}));
    let vox = measured
        .iter()
        .find(|m| m["name"] == "VOX")
        .expect("VOX measured");
    let vox_id = vox["strip"].as_str().unwrap().to_string();
    // lead -> backing measures the same way: the report follows at once
    let s = d.req(json!({"cmd": "setup_set_role", "strip": vox_id, "role": "backing_vocal"}));
    assert_eq!(s["applies"], "now", "{s}");
    assert_eq!(s["previous"], Value::Null);
    let g = d.req(json!({"cmd": "setup_get"}));
    let ch = g["report"]["channels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["strip"] == vox_id.as_str())
        .unwrap();
    assert_eq!(ch["source"], "backing_vocal", "{ch}");
    assert!(g["report"]["measured"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["strip"] == vox_id.as_str() && m["overridden"] == true));
    assert_eq!(g["roles_stale"], false);
    // a role that measures differently waits for the next compute
    let keys = measured
        .iter()
        .find(|m| m["name"] == "KEYS L")
        .expect("KEYS L measured");
    let keys_id = keys["strip"].as_str().unwrap().to_string();
    let s = d.req(json!({"cmd": "setup_set_role", "strip": keys_id, "role": "kick"}));
    assert_eq!(s["applies"], "next_compute", "{s}");
    assert_eq!(d.req(json!({"cmd": "setup_get"}))["roles_stale"], true);
    let file = d.sock.with_file_name("setup-roles.json");
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(
        saved.contains("backing_vocal") && saved.contains("kick"),
        "{saved}"
    );
    // clear it again (`previous` undoes); bad input changes nothing
    let s = d.req(json!({"cmd": "setup_set_role", "strip": keys_id, "role": null}));
    assert_eq!(s["previous"], "kick");
    assert!(d
        .try_req(json!({"cmd": "setup_set_role", "strip": keys_id, "role": "kazoo"}))
        .unwrap_err()
        .contains("unknown role"));
    assert!(d
        .try_req(json!({"cmd": "setup_set_role", "strip": "nope", "role": "kick"}))
        .is_err());
    let r = d.req(json!({"cmd": "setup_roles"}));
    assert_eq!(
        r["overrides"],
        json!({vox_id.clone(): "backing_vocal"}),
        "{r}"
    );
    // the next measurement uses the override
    let rep = d.req(json!({"cmd": "setup_compute", "capture_s": 2, "wait": true}));
    let m = rep["measured"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["strip"] == vox_id.as_str())
        .unwrap()
        .clone();
    assert_eq!(m["role"], "backing_vocal", "{m}");
    assert_eq!(m["overridden"], true);
    assert_eq!(m["confidence"], 1.0);
    assert_eq!(d.req(json!({"cmd": "setup_get"}))["roles_stale"], false);
}

#[test]
fn separate_explains_the_install_when_no_stems_are_installed() {
    let dir = tmp("sepinfo");
    let d = Daemon::start(&dir, None);
    let g = d.req(json!({"cmd": "setup_get"}));
    assert_eq!(g["stems"]["installed"], false);
    assert!(g["stems"]["hint"]
        .as_str()
        .unwrap()
        .contains("--profile fine"));
    let e = d.try_req(json!({"cmd": "setup_separate"})).unwrap_err();
    assert!(
        e.contains("tools/stems/install.sh --profile fine --approved"),
        "{e}"
    );
    d.req(json!({"cmd": "quit"}));
}
