//! End-to-end tests against the real `wingmix_stems` protocol loop with its stdlib mock backend (band-split
//! "stems"; no torch, no downloads). Skipped when `python3` is not on PATH.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mix_core::{StemKind, TargetProfile};
use mix_reference::{profile_file, ProfileOptions};
use mix_stems::*;

const SR: u32 = 48_000;
const SECS: f64 = 8.0;
/// Fine-cascade tests analyse ~15 stems: a shorter song keeps them well under 10 s in dev.
const FINE_SECS: f64 = 4.5;

fn python_ok() -> bool {
    std::process::Command::new("python3")
        .arg("--version")
        .output()
        .is_ok()
}

fn tools_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/stems")
}

fn mock_cmd(mode: &str) -> SidecarCommand {
    SidecarCommand::custom("python3", vec!["-m".into(), "wingmix_stems".into()])
        .with_cwd(tools_dir())
        .with_env("WINGMIX_STEMS_BACKEND", "mock")
        .with_env("WINGMIX_STEMS_MOCK_MODE", mode)
}

struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("mix-stems-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Stereo test "song": 60 Hz bass (steady), 1 kHz vocal-ish tone, and 8 kHz noise bursts; louder second half.
fn write_song(path: &Path) {
    write_song_secs(path, SECS)
}

fn write_song_secs(path: &Path, secs: f64) {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: SR,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).unwrap();
    let mut rng = 0x2545F4914F6CDD1Du64;
    let n = (secs * SR as f64) as usize;
    let mut hp = 0.0f32;
    for i in 0..n {
        let t = i as f32 / SR as f32;
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        let white = ((rng >> 40) as f32 / (1u64 << 23) as f32) - 1.0;
        let hf = white - hp; // crude high-pass
        hp += 0.2 * hf;
        let burst = if (t * 4.0).fract() < 0.1 { 1.0 } else { 0.05 };
        let gain = if t > secs as f32 / 2.0 { 1.0 } else { 0.5 };
        let bass = (2.0 * std::f32::consts::PI * 60.0 * t).sin() * 0.25;
        let voc = (2.0 * std::f32::consts::PI * 1000.0 * t).sin() * 0.12;
        let x = (bass + voc + hf * 0.3 * burst) * gain;
        let s = (x * 30000.0) as i16;
        w.write_sample(s).unwrap();
        w.write_sample(s).unwrap();
    }
    w.finalize().unwrap();
}

fn config(cache: &Path, mode: &str) -> StemConfig {
    StemConfig {
        command: mock_cmd(mode),
        cache_dir: cache.to_path_buf(),
        model: "htdemucs".into(),
        version: "mock-1".into(),
        device: "auto".into(),
        timeout: Some(Duration::from_secs(60)),
        depth: StemDepth::Coarse,
        cascade: None,
        setup: true,
        max_memory_gb: None,
    }
}

/// The real `fine` cascade spec run by the mock backend (which reports version "mock-1" for every pass).
fn fine_config(cache: &Path, cmd: SidecarCommand) -> StemConfig {
    let mut c = StemConfig::fine(cmd, cache, "fine").unwrap();
    c.version = "mock-1".into();
    c.timeout = Some(Duration::from_secs(120));
    c
}

fn pid_dead(pid: i32) -> bool {
    for _ in 0..40 {
        // SAFETY: signal 0 only probes for existence.
        if unsafe { libc::kill(pid, 0) } != 0 {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

fn tiny_request(dir: &Path) -> Request {
    let wav = dir.join("in.wav");
    write_song(&wav);
    Request {
        input_wav: wav,
        out_dir: dir.join("out"),
        model: "htdemucs".into(),
        device: "cpu".into(),
        cascade: None,
        max_memory_gb: None,
    }
}

fn plain(path: &Path, section: Option<usize>) -> TargetProfile {
    profile_file(
        path,
        &ProfileOptions {
            section,
            stems: None,
        },
        None,
    )
    .unwrap()
}

#[test]
fn timeout_formula() {
    assert_eq!(timeout_for(240.0), Duration::from_secs(780));
    assert_eq!(timeout_for(0.0), Duration::from_secs(60));
}

#[test]
fn per_stem_profiles_progress_and_cache() {
    if !python_ok() {
        eprintln!("python3 not found; skipping");
        return;
    }
    let d = Dir::new("flow");
    let song = d.0.join("song.wav");
    write_song(&song);
    let cache = d.0.join("cache");

    let seen = Arc::new(Mutex::new(Vec::<f32>::new()));
    let s2 = seen.clone();
    let sep =
        StemSeparator::new(config(&cache, "")).with_progress(move |p| s2.lock().unwrap().push(p));
    let (p, status) = profile_with_stems(&song, None, None, Ok(sep)).unwrap();
    assert_eq!(
        status,
        StemsStatus::Used {
            model: "htdemucs@mock-1".into()
        }
    );
    p.validate().unwrap();
    let st = p.stems.as_ref().expect("stems present");
    assert_eq!(st.stems.len(), 4);
    let prog = seen.lock().unwrap().clone();
    assert!(
        prog.len() >= 3 && prog.windows(2).all(|w| w[0] <= w[1]) && *prog.last().unwrap() == 1.0,
        "{prog:?}"
    );

    // spectra: power-weighted ERB centroid rises bass < vocals < drums (one-pole band split leaks, so no peaks)
    let centroid = |k: StemKind| {
        let e = &st.stems[&k].erb_rel_db;
        let w: Vec<f32> = e.iter().map(|s| 10f32.powf(s.p50 / 10.0)).collect();
        w.iter().enumerate().map(|(i, x)| i as f32 * x).sum::<f32>() / w.iter().sum::<f32>()
    };
    let (b, v, h) = (
        centroid(StemKind::Bass),
        centroid(StemKind::Vocals),
        centroid(StemKind::Drums),
    );
    eprintln!("centroid bands bass {b} vocals {v} drums {h}");
    assert!(b < v && v < h, "{b} {v} {h}");
    // the 60 Hz bass is the loudest stem
    let lvl = |k: StemKind| st.stems[&k].level_rel_mix_db.p50;
    assert!(
        lvl(StemKind::Bass) > lvl(StemKind::Vocals),
        "{} {}",
        lvl(StemKind::Bass),
        lvl(StemKind::Vocals)
    );
    assert!(lvl(StemKind::Bass) < 1.0 && lvl(StemKind::Bass) > -6.0);
    // top-level targets are untouched by stems
    let q = plain(&song, None);
    assert_eq!(
        TargetProfile {
            stems: None,
            ..p.clone()
        },
        q
    );
    // JSON round trip with stems
    let back =
        mix_reference::profile_from_json(&mix_reference::profile_to_json(&p).unwrap()).unwrap();
    assert_eq!(back, p);

    // second run: the sidecar command no longer exists, the stem cache serves it
    let mut cfg = config(&cache, "");
    cfg.command = SidecarCommand::custom("/nonexistent/sidecar", vec![]);
    let (p2, status2) = profile_with_stems(&song, None, None, Ok(StemSeparator::new(cfg))).unwrap();
    assert!(matches!(status2, StemsStatus::Used { .. }));
    assert_eq!(p2, p);
    // ... but a different model/version is a miss -> fails (no sidecar) and falls back
    let mut cfg = config(&cache, "");
    cfg.command = SidecarCommand::custom("/nonexistent/sidecar", vec![]);
    cfg.version = "mock-2".into();
    let (p3, status3) = profile_with_stems(&song, None, None, Ok(StemSeparator::new(cfg))).unwrap();
    assert!(matches!(status3, StemsStatus::Failed(_)), "{status3:?}");
    assert!(p3.stems.is_none());
}

#[test]
fn section_focus_selects_windows() {
    if !python_ok() {
        return;
    }
    use mix_reference::StemTargetProvider;
    let d = Dir::new("section");
    let song = d.0.join("song.wav");
    write_song(&song);
    let ing = mix_reference::ingest_file(&song).unwrap();
    let sep = StemSeparator::new(config(&d.0.join("cache"), ""));
    let run = |focus: Option<&mix_core::SectionRef>| {
        sep.stem_targets(&mix_reference::StemInput {
            audio: &ing.audio,
            blake3: &ing.blake3,
            sections: &ing.sections,
            focus,
            params: ing.analysis.params,
            analysis: &ing.analysis,
        })
        .unwrap()
        .unwrap()
    };
    let half = |i, a, b| mix_core::SectionRef {
        index: i,
        label: format!("h{i}"),
        start_s: a,
        end_s: b,
    };
    let whole = run(None);
    let (h1, h2) = (half(0, 0.0, 5.5), half(1, 5.5, SECS));
    let (a, b) = (run(Some(&h1)), run(Some(&h2)));
    // the stem set is the same, but the statistics come from different windows
    assert_eq!(a.stems.len(), 4);
    assert_ne!(a.stems[&StemKind::Drums], b.stems[&StemKind::Drums]);
    assert_ne!(a.stems[&StemKind::Drums], whole.stems[&StemKind::Drums]);
}

#[test]
fn works_identically_without_sidecar() {
    let d = Dir::new("absent");
    let song = d.0.join("song.wav");
    write_song(&song);
    let (p, status) = profile_with_stems(&song, None, None, Err("not installed".into())).unwrap();
    assert_eq!(status, StemsStatus::Unavailable("not installed".into()));
    assert!(p.stems.is_none());
    assert_eq!(p, plain(&song, None));
    // an install dir with no marker yields the "not installed" reason
    let e = StemConfig::from_state_dir(&d.0).err().unwrap();
    assert!(e.contains("not installed"), "{e}");
    // a configured-but-missing program fails gracefully
    let mut cfg = config(&d.0.join("c"), "");
    cfg.command = SidecarCommand::custom("/nonexistent/sidecar", vec![]);
    let (p, status) = profile_with_stems(&song, None, None, Ok(StemSeparator::new(cfg))).unwrap();
    assert!(matches!(status, StemsStatus::Failed(m) if m.contains("unavailable")));
    assert_eq!(p, plain(&song, None));
}

#[test]
fn sidecar_error_and_crash_fall_back() {
    if !python_ok() {
        return;
    }
    let d = Dir::new("fail");
    let song = d.0.join("song.wav");
    write_song(&song);
    for (mode, needle) in [("error", "mock failure"), ("crash", "crashed")] {
        let cache = d.0.join(format!("cache-{mode}"));
        let (p, status) = profile_with_stems(
            &song,
            None,
            None,
            Ok(StemSeparator::new(config(&cache, mode))),
        )
        .unwrap();
        assert!(
            matches!(&status, StemsStatus::Failed(m) if m.contains(needle)),
            "{mode}: {status:?}"
        );
        assert!(p.stems.is_none());
        // no half-written cache entry is left behind
        let leftovers = std::fs::read_dir(&cache).map(|r| r.count()).unwrap_or(0);
        assert_eq!(leftovers, 0, "{mode}");
    }
}

#[test]
fn timeout_kills_process_group() {
    if !python_ok() {
        return;
    }
    let d = Dir::new("timeout");
    let req = tiny_request(&d.0);
    let t0 = Instant::now();
    let r = run_sidecar(
        &mock_cmd("hang"),
        &req,
        Duration::from_secs(3),
        &mut |_| {},
        &AtomicBool::new(false),
    );
    assert!(matches!(r, Err(StemsError::Timeout(_))), "{r:?}");
    assert!(t0.elapsed() < Duration::from_secs(10));
    let pid: i32 = std::fs::read_to_string(req.out_dir.join("child.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(pid_dead(pid), "grandchild {pid} survived the kill");
}

#[test]
fn cancel_kills_process_group() {
    if !python_ok() {
        return;
    }
    let d = Dir::new("cancel");
    let req = tiny_request(&d.0);
    let cancel = Arc::new(AtomicBool::new(false));
    let c2 = cancel.clone();
    let pidfile = req.out_dir.join("child.pid");
    let h = std::thread::spawn(move || {
        while !pidfile.exists() {
            std::thread::sleep(Duration::from_millis(50));
        }
        c2.store(true, Ordering::Relaxed);
    });
    let r = run_sidecar(
        &mock_cmd("hang"),
        &req,
        Duration::from_secs(60),
        &mut |_| {},
        &cancel,
    );
    h.join().unwrap();
    assert!(matches!(r, Err(StemsError::Cancelled)), "{r:?}");
    let pid: i32 = std::fs::read_to_string(req.out_dir.join("child.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(pid_dead(pid));
}

fn centroid(e: &[mix_core::Stat]) -> f32 {
    let w: Vec<f32> = e.iter().map(|s| 10f32.powf(s.p50 / 10.0)).collect();
    w.iter().enumerate().map(|(i, x)| i as f32 * x).sum::<f32>() / w.iter().sum::<f32>()
}

#[test]
fn fine_cascade_tree_quality_and_cache() {
    if !python_ok() {
        return;
    }
    let d = Dir::new("fine");
    let song = d.0.join("song.wav");
    write_song_secs(&song, FINE_SECS);
    let cache = d.0.join("cache");
    let seen = Arc::new(Mutex::new(Vec::<f32>::new()));
    let s2 = seen.clone();
    let mut cfg = fine_config(&cache, mock_cmd(""));
    cfg.max_memory_gb = Some(3.5); // M087: sent as the request's max_memory_gb, reported per pass
    let sep = StemSeparator::new(cfg).with_progress(move |p| s2.lock().unwrap().push(p));
    let (p, status) = profile_with_stems(&song, None, None, Ok(sep)).unwrap();
    assert_eq!(
        status,
        StemsStatus::Used {
            model: "fine@mock-1".into()
        }
    );
    p.validate().unwrap();
    let st = p.stems.as_ref().unwrap();
    use StemKind::*;
    assert_eq!(
        st.stems.keys().copied().collect::<Vec<_>>(),
        [Vocals, Drums, Bass, Other]
    );
    assert_eq!(
        st.fine.keys().copied().collect::<Vec<_>>(),
        [
            Guitar,
            Piano,
            Kick,
            Snare,
            Toms,
            HiHat,
            Cymbals,
            LeadVocal,
            BackingVocal,
            OtherRest
        ]
    );
    assert_eq!(st.tree[&Drums], [Kick, Snare, Toms, HiHat, Cymbals]);
    assert_eq!(st.tree[&Vocals], [LeadVocal, BackingVocal]);
    assert_eq!(st.tree[&Other], [Guitar, Piano, OtherRest]);
    assert!(!st.tree.contains_key(&Bass));
    for (parent, kids) in &st.tree {
        assert!(kids.iter().all(|k| k.parent() == Some(*parent)));
    }
    assert!(st.failed.is_empty());
    // quality for every stem, in range; masking stays on the coarse layer
    assert_eq!(st.quality.len(), 14);
    for (k, q) in &st.quality {
        assert!((0.0..=1.0).contains(&q.confidence), "{k:?} {q:?}");
        assert!(q.bleed_db <= 0.0 && q.bleed_db >= -60.0, "{k:?} {q:?}");
    }
    assert!(st
        .masking
        .iter()
        .all(|m| st.stems.contains_key(&m.masked) && st.stems.contains_key(&m.masker)));
    // band-split mock: the kick sits below the cymbals; children are quieter than their parent
    let (k, c) = (
        centroid(&st.fine[&Kick].erb_rel_db),
        centroid(&st.fine[&Cymbals].erb_rel_db),
    );
    assert!(k < c, "{k} {c}");
    assert!(
        st.fine[&LeadVocal].level_rel_mix_db.p50 <= st.stems[&Vocals].level_rel_mix_db.p50 + 0.5
    );
    // M074: setup measurements for every coarse and fine stem, instrument per stem kind
    assert_eq!(st.setup.len(), 14);
    assert_eq!(st.setup[&Kick].summary.instrument, "kick");
    assert_eq!(st.setup[&LeadVocal].summary.instrument, "lead_vocal");
    assert_eq!(
        st.setup[&Kick].summary.tone.ltas_db.len(),
        mix_setup::tone::N_LTAS
    );
    let prog = seen.lock().unwrap().clone();
    assert!(
        prog.windows(2).all(|w| w[0] <= w[1]) && *prog.last().unwrap() == 1.0,
        "{prog:?}"
    );
    // JSON round trip
    let back =
        mix_reference::profile_from_json(&mix_reference::profile_to_json(&p).unwrap()).unwrap();
    assert_eq!(back, p);
    // the cache entry records the tree and per-pass timing
    let entries: Vec<_> = std::fs::read_dir(&cache).unwrap().flatten().collect();
    assert_eq!(entries.len(), 1);
    let meta: serde_json::Value =
        serde_json::from_slice(&std::fs::read(entries[0].path().join("meta.json")).unwrap())
            .unwrap();
    assert_eq!(meta["passes"].as_array().unwrap().len(), 3);
    // a short reference is separated in one piece (shorter than every pass's chunk floor); the memory budget
    // came from the request (M087)
    for p in meta["passes"].as_array().unwrap() {
        assert_eq!(p["chunks"], 1, "{p}");
        assert!(p["chunk_s"].as_f64().unwrap() > 0.0, "{p}");
        assert_eq!(p["budget_source"], "request", "{p}");
        assert_eq!(p["budget_gb"], 3.5, "{p}");
        assert!(p["estimate_gb"].as_f64().unwrap() > 3.0, "{p}");
    }
    assert!(meta["stems"]["drums/kick"]
        .as_str()
        .unwrap()
        .ends_with(".wav"));
}

/// Cache hit/miss on the stem level (no per-stem analysis, so it stays fast).
#[test]
fn fine_cache_keys_follow_spec() {
    if !python_ok() {
        return;
    }
    let d = Dir::new("fine-cache");
    let song = d.0.join("song.wav");
    write_song_secs(&song, FINE_SECS);
    let cache = d.0.join("cache");
    let ing = mix_reference::ingest_file(&song).unwrap();
    let sep = |c: StemConfig| StemSeparator::new(c).separate(&ing.audio, &ing.blake3);
    let first = sep(fine_config(&cache, mock_cmd(""))).unwrap();
    assert_eq!(first.meta.tree[""], ["bass", "drums", "other", "vocals"]);
    // hit: same spec, no sidecar needed
    let dead = || SidecarCommand::custom("/nonexistent/sidecar", vec![]);
    let hit = sep(fine_config(&cache, dead())).unwrap();
    assert_eq!(hit.dir, first.dir);
    // hit whatever the chunking (M087): another memory budget, memory model or chunk setting keeps the key
    let mut cfg = fine_config(&cache, dead());
    cfg.max_memory_gb = Some(2.0);
    let spec = cfg.cascade.as_mut().unwrap();
    spec["chunk"] = serde_json::json!({"seconds": 30, "overlap_s": 2});
    spec["passes"][0]["memory"] = serde_json::json!({"base_gb": 9.0, "mb_per_s": 99.0});
    spec["passes"][2]
        .as_object_mut()
        .unwrap()
        .remove("chunk");
    assert_eq!(sep(cfg).unwrap().dir, first.dir);
    // miss when the spec changes (another karaoke model) ...
    let mut cfg = fine_config(&cache, dead());
    cfg.cascade.as_mut().unwrap()["passes"][2]["model"] =
        "mel_band_roformer_karaoke_becruily.ckpt".into();
    assert!(matches!(sep(cfg), Err(StemsError::Unavailable(_))));
    // ... when the pinned version changes, or for a coarse request on the same cache
    let mut cfg = fine_config(&cache, dead());
    cfg.version = "mock-2".into();
    assert!(matches!(sep(cfg), Err(StemsError::Unavailable(_))));
    let mut cfg = config(&cache, "");
    cfg.command = dead();
    assert!(matches!(sep(cfg), Err(StemsError::Unavailable(_))));
}

#[test]
fn fine_child_failure_keeps_coarse_stem() {
    if !python_ok() {
        return;
    }
    let d = Dir::new("fine-partial");
    let song = d.0.join("song.wav");
    write_song_secs(&song, FINE_SECS);
    let cmd = mock_cmd("").with_env("WINGMIX_STEMS_MOCK_FAIL_PASS", "drums");
    let (p, status) = profile_with_stems(
        &song,
        None,
        None,
        Ok(StemSeparator::new(fine_config(&d.0.join("c"), cmd))),
    )
    .unwrap();
    match &status {
        StemsStatus::Partial { model, failed } => {
            assert_eq!(model, "fine@mock-1");
            assert_eq!(failed.len(), 1);
            assert!(
                failed[0].starts_with("drums: ") && failed[0].contains("mock pass failure"),
                "{failed:?}"
            );
        }
        s => panic!("{s:?}"),
    }
    let st = p.stems.unwrap();
    assert!(st.stems.contains_key(&StemKind::Drums));
    assert!(!st.tree.contains_key(&StemKind::Drums));
    assert!(st.fine.keys().all(|k| k.parent() != Some(StemKind::Drums)));
    assert!(st.fine.contains_key(&StemKind::LeadVocal));
    assert!(st.failed.contains_key("drums"));
}

#[test]
fn fine_root_failure_and_version_mismatch_fall_back() {
    if !python_ok() {
        return;
    }
    let d = Dir::new("fine-fail");
    let song = d.0.join("song.wav");
    write_song_secs(&song, FINE_SECS);
    let cmd = mock_cmd("").with_env("WINGMIX_STEMS_MOCK_FAIL_PASS", "root");
    let (p, status) = profile_with_stems(
        &song,
        None,
        None,
        Ok(StemSeparator::new(fine_config(&d.0.join("a"), cmd))),
    )
    .unwrap();
    assert!(
        matches!(&status, StemsStatus::Failed(m) if m.contains("mock pass failure")),
        "{status:?}"
    );
    assert!(p.stems.is_none());
    // the real spec pins audio-separator's version; the mock reports mock-1
    let mut cfg = fine_config(&d.0.join("b"), mock_cmd(""));
    cfg.version = StemConfig::fine(mock_cmd(""), "x", "fine").unwrap().version;
    let (_, status) = profile_with_stems(&song, None, None, Ok(StemSeparator::new(cfg))).unwrap();
    assert!(
        matches!(&status, StemsStatus::Failed(m) if m.contains("pinned")),
        "{status:?}"
    );
    assert!(StemConfig::fine(mock_cmd(""), "x", "nope").is_err());
}

#[test]
fn fine_config_from_state_dir_and_specs() {
    let d = Dir::new("fine-state");
    std::fs::create_dir_all(d.0.join("stems")).unwrap();
    std::fs::write(
        d.0.join("stems/installed.json"),
        r#"{"profile":"fine","model":"fine","cascade":"fine"}"#,
    )
    .unwrap();
    let c = StemConfig::from_state_dir(&d.0).unwrap();
    assert_eq!(c.depth, StemDepth::Fine);
    assert_eq!(c.model, "fine");
    assert_eq!(c.version, "0.49.1");
    assert!(c.cache_model().starts_with("fine+") && c.cache_model().len() == 17);
    // the key hashes the spec without its chunk / memory settings (M087)
    let spec = c.cascade.clone().unwrap();
    assert!(spec.get("chunk").is_some() && spec["passes"][0].get("memory").is_some());
    let stripped = cache_spec(&spec);
    assert!(stripped.get("chunk").is_none());
    for p in stripped["passes"].as_array().unwrap() {
        assert!(p.get("chunk").is_none() && p.get("memory").is_none(), "{p}");
        assert!(p.get("outputs").is_some() && p.get("model").is_some());
    }
    assert_eq!(stripped["passes"][1]["params"], spec["passes"][1]["params"]);
    assert_eq!(c.timeout_for(240.0), Duration::from_secs(1560));
    std::fs::write(d.0.join("stems/installed.json"), r#"{"model":"htdemucs"}"#).unwrap();
    let c = StemConfig::from_state_dir(&d.0).unwrap();
    assert_eq!(
        (c.depth, c.cache_model()),
        (StemDepth::Coarse, "htdemucs".to_string())
    );
    let mut names = cascade_names();
    names.sort();
    assert_eq!(names, ["fine", "fine-demucs"]);
    // every pass output maps onto a StemKind path
    for n in names {
        let spec = cascade_spec(&n).unwrap();
        for p in spec["passes"].as_array().unwrap() {
            for path in p["outputs"].as_object().unwrap().values() {
                assert!(
                    StemKind::from_path(path.as_str().unwrap()).is_some(),
                    "{n}: {path}"
                );
            }
        }
    }
}

/// The sidecar's stdlib unit tests (tools/stems/tests), so `make check` covers the Python side too.
#[test]
fn python_unit_tests() {
    if !python_ok() {
        return;
    }
    let out = std::process::Command::new("python3")
        .args(["-m", "unittest", "discover", "-s", "tests"])
        .current_dir(tools_dir())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
