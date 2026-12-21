//! `wing-mix-cli setup-report <reference> --multitrack <dir> [--scene <snap>] [--format md|json]` (M075): setup
//! feedback offline. The reference (an audio file, separated with the installed stem profile, or a saved profile
//! `.json`) is compared with a multitrack recording of the show (a directory of WAVs, one per channel, or one
//! multichannel WAV) as it was recorded (pre-processing taps); `--scene` supplies the console state (`.snap`,
//! `factory`, `reference`, `degraded`) the advice is checked against. `--role STRIP=ROLE` (repeatable, M079) sets a
//! channel's role (`--role 28=keys_synth --role "VOX 2=lead_vocal"`) where detection is wrong or unsure.

use std::path::{Path, PathBuf};

use mix_core::StemTargets;
use mix_knowledge::KnowledgeBase;
use wing_mixd::setup;

pub const USAGE: &str = "usage: setup-report <reference.wav|profile.json> --multitrack <dir|file.wav> \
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

pub fn run(args: &[String]) -> i32 {
    let Some(reference) = args.first().filter(|a| !a.starts_with("--")) else {
        eprintln!("{USAGE}");
        return 2;
    };
    let Some(multitrack) = flag(args, "--multitrack") else {
        eprintln!("error: --multitrack is required\n{USAGE}");
        return 2;
    };
    let format = flag(args, "--format").unwrap_or_else(|| "md".into());
    if !["md", "json"].contains(&format.as_str()) {
        eprintln!("error: --format is md or json\n{USAGE}");
        return 2;
    }
    let scrutiny = match flag(args, "--scrutiny").map(|v| v.parse::<f32>()) {
        None => 1.0,
        Some(Ok(v)) if (0.5..=1.5).contains(&v) => v,
        _ => {
            eprintln!("error: --scrutiny takes a number from 0.5 to 1.5\n{USAGE}");
            return 2;
        }
    };
    let state = flag(args, "--state-dir")
        .map(PathBuf::from)
        .unwrap_or_else(mix_stems::default_state_dir);
    let cache = flag(args, "--cache-dir").map(PathBuf::from);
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
