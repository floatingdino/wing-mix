//! `wing-mix-cli setup-report <reference> --multitrack <dir> [--scene <snap>] [--format md|json]` (M075): setup
//! feedback offline. The reference (an audio file, separated with the installed stem profile, or a saved profile
//! `.json`) is compared with a multitrack recording of the show (a directory of WAVs, one per channel, or one
//! multichannel WAV) as it was recorded (pre-processing taps); `--scene` supplies the console state (`.snap`,
//! `factory`, `reference`, `degraded`) the advice is checked against. `--role STRIP=ROLE` (repeatable, M079) sets a
//! channel's role (`--role 28=keys_synth --role "VOX 2=lead_vocal"`) where detection is wrong or unsure.
//!
//! **A show** (M081): several references, each with its own `--multitrack` (in the same order: the recording of
//! that song), give one report for the show (`mix_engine::setup::show`: whole-show trims, the songs' median for
//! tuning / damping / drive, the other items where the songs agree, a note where they disagree), each song's own
//! report and the per-aspect spreads (`show` in the JSON, an "Across the songs" table in markdown).

use std::path::{Path, PathBuf};

use mix_core::StemTargets;
use mix_knowledge::KnowledgeBase;
use wing_mixd::setup;

pub const USAGE: &str = "usage: setup-report <reference.wav|profile.json> [<reference 2> ...] --multitrack <dir|file.wav> [--multitrack <dir 2> ...] \
[--scene <file.snap|factory|reference|degraded>] [--format md|json] [--state-dir DIR] [--cache-dir DIR] [--scrutiny 0.5..1.5] [--out FILE] [--measurements FILE] \
[--role STRIP=ROLE ...] (STRIP: name, number or input.N; ROLE: kick, snare_top, bass_di, keys_synth, piano, electric_guitar, lead_vocal, backing_vocal, ... or auto)";

/// Every value of a repeatable flag.
fn flags(args: &[String], name: &str) -> Vec<String> {
    args.windows(2)
        .filter(|w| w[0] == name)
        .map(|w| w[1].clone())
        .collect()
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

/// The reference's stem targets (and a label), separating the audio with the installed profile when needed.
fn reference_stems(
    file: &Path,
    state: &Path,
    cache: Option<&Path>,
) -> Result<(Option<StemTargets>, String), String> {
    if file
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("json"))
    {
        let s = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
        let p =
            mix_reference::profile_from_json(&s).map_err(|e| format!("{}: {e}", file.display()))?;
        return Ok((p.stems, file.display().to_string()));
    }
    let cache = mix_reference::ProfileCache::new(
        cache.map_or_else(|| state.join("profiles"), Path::to_path_buf),
    );
    let sep = setup::stem_config(state).map(|c| {
        mix_stems::StemSeparator::new(c).with_progress(|p| eprintln!("stems: {:.0}%", p * 100.0))
    });
    let (p, status) = mix_stems::profile_with_stems(file, None, Some(&cache), sep)
        .map_err(|e| format!("{}: {e}", file.display()))?;
    let info = setup::stems_info(state);
    if info["stale"] == true {
        eprintln!("stems: {}", info["hint"].as_str().unwrap_or(""));
    }
    match &status {
        mix_stems::StemsStatus::Used { model } => eprintln!("stems: {model}"),
        mix_stems::StemsStatus::Partial { model, failed } => {
            eprintln!("stems: {model} (partial: {failed:?})")
        }
        mix_stems::StemsStatus::Unavailable(why) => {
            eprintln!("no stems: {why}");
            eprintln!(
                "to separate the reference finely (kick, snare, toms, cymbals, lead/backing vocals, guitar, \
                 piano...) install the fine profile: `{}` (about 1.3 GB, see docs/research/stems-fine.md)",
                setup::FINE_INSTALL
            );
        }
        mix_stems::StemsStatus::Failed(why) => eprintln!("stems failed: {why}"),
    }
    Ok((p.stems, file.display().to_string()))
}

/// Positional arguments (every flag takes a value).
fn positionals(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i].starts_with("--") {
            i += 2;
        } else {
            out.push(args[i].clone());
            i += 1;
        }
    }
    out
}

pub fn run(args: &[String]) -> i32 {
    let refs = positionals(args);
    let Some(reference) = refs.first() else {
        eprintln!("{USAGE}");
        return 2;
    };
    let multitracks = flags(args, "--multitrack");
    let Some(multitrack) = multitracks.first().cloned() else {
        eprintln!("error: --multitrack is required\n{USAGE}");
        return 2;
    };
    if refs.len() > 1 || multitracks.len() > 1 {
        if refs.len() != multitracks.len() {
            eprintln!(
                "error: {} references and {} --multitrack: give one recording per reference, in the same order\n{USAGE}",
                refs.len(),
                multitracks.len()
            );
            return 2;
        }
        return run_show(args, &refs, &multitracks);
    }
    let (format, scrutiny, state, cache) = match common(args) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let (stems, label) = match reference_stems(Path::new(reference), &state, cache.as_deref()) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };
    let kb = KnowledgeBase::embedded();
    let res = setup::offline_report(
        kb,
        stems.as_ref(),
        Path::new(&multitrack),
        flag(args, "--scene").as_deref(),
        scrutiny,
        &flags(args, "--role"),
        |p| eprint!("\rmeasuring channels: {:.0}%", p * 100.0),
    );
    eprintln!();
    let (captures, mut computed) = match res {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };
    computed.reference = Some(label.clone());
    if let Some(m) = flag(args, "--measurements") {
        // Every measured channel's summary (role, gain, tone, dynamics, drum tuning, drive, space): the raw numbers
        // behind the report, for evaluation (M076).
        let v = serde_json::to_string_pretty(&captures).unwrap_or_default();
        if let Err(e) = std::fs::write(&m, v) {
            eprintln!("error: {m}: {e}");
            return 1;
        }
    }
    let text = if format == "json" {
        let v = setup::report_json(&computed, &Default::default());
        serde_json::to_string_pretty(&v).unwrap_or_default()
    } else {
        setup::markdown(&computed, &label)
    };
    write_out(args, text)
}

/// Common flags: (format, scrutiny, state dir, cache dir); `Err(exit code)` after printing the problem.
fn common(args: &[String]) -> Result<(String, f32, PathBuf, Option<PathBuf>), i32> {
    let format = flag(args, "--format").unwrap_or_else(|| "md".into());
    if !["md", "json"].contains(&format.as_str()) {
        eprintln!("error: --format is md or json\n{USAGE}");
        return Err(2);
    }
    let scrutiny = match flag(args, "--scrutiny").map(|v| v.parse::<f32>()) {
        None => 1.0,
        Some(Ok(v)) if (0.5..=1.5).contains(&v) => v,
        _ => {
            eprintln!("error: --scrutiny takes a number from 0.5 to 1.5\n{USAGE}");
            return Err(2);
        }
    };
    let state = flag(args, "--state-dir")
        .map(PathBuf::from)
        .unwrap_or_else(mix_stems::default_state_dir);
    let cache = flag(args, "--cache-dir").map(PathBuf::from);
    Ok((format, scrutiny, state, cache))
}

fn write_out(args: &[String], text: String) -> i32 {
    match flag(args, "--out") {
        Some(out) => match std::fs::write(&out, text) {
            Ok(()) => {
                eprintln!("setup report -> {out}");
                0
            }
            Err(e) => {
                eprintln!("error: {out}: {e}");
                1
            }
        },
        None => {
            println!("{text}");
            0
        }
    }
}

/// Several references, one multitrack each: the show report (M081).
fn run_show(args: &[String], refs: &[String], multitracks: &[String]) -> i32 {
    let (format, scrutiny, state, cache) = match common(args) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let mut songs = Vec::new();
    for (r, m) in refs.iter().zip(multitracks) {
        let (stems, _) = match reference_stems(Path::new(r), &state, cache.as_deref()) {
            Ok(x) => x,
            Err(e) => {
                eprintln!("error: {e}");
                return 1;
            }
        };
        let label = Path::new(r)
            .file_stem()
            .map_or_else(|| r.clone(), |s| s.to_string_lossy().into_owned());
        songs.push(setup::OfflineSong {
            label,
            reference: stems,
            multitrack: PathBuf::from(m),
        });
    }
    let n = songs.len();
    let res = setup::offline_show_report(
        KnowledgeBase::embedded(),
        &songs,
        flag(args, "--scene").as_deref(),
        scrutiny,
        &flags(args, "--role"),
        |si, p| eprint!("\rmeasuring song {}/{n}: {:.0}%", si + 1, p * 100.0),
    );
    eprintln!();
    let (captures, computed) = match res {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };
    if let Some(m) = flag(args, "--measurements") {
        // per song: {label, channels} (the channels as a single-reference run writes them)
        let v: Vec<serde_json::Value> = songs
            .iter()
            .zip(&captures)
            .map(|(s, c)| serde_json::json!({"label": s.label, "channels": c}))
            .collect();
        if let Err(e) = std::fs::write(&m, serde_json::to_string_pretty(&v).unwrap_or_default()) {
            eprintln!("error: {m}: {e}");
            return 1;
        }
    }
    let text = if format == "json" {
        serde_json::to_string_pretty(&setup::show_json(&computed, &Default::default()))
            .unwrap_or_default()
    } else {
        setup::show_markdown(&computed)
    };
    write_out(args, text)
}
