//! Per-tom reference (M082): the reference toms stem mixes every tom, so its clustered pitches
//! (`DrumSummary::toms`) are what each tom channel is compared with, not the stem's median.

use mix_core::setup::{DrumSummary, TomSummary};
use mix_core::{StemKind, StemTargets};
use mix_setup::drums::match_toms_weighted;
use mix_setup::Instrument;

use super::{ChannelCapture, Ctx};

/// A cluster within this of the reference snare's pitch (cents) is the snare's bleed in the toms stem.
const SNARE_BLEED_CENTS: f32 = 100.0;
/// Most toms a kit is matched against.
const MAX_TOMS: usize = 4;

/// What a tom channel is compared with.
pub(super) enum TomRef {
    /// No usable clusters: the stem-wide median pitch (the reference mixes every tom).
    Stem,
    /// This channel's own cluster.
    Cluster {
        tom: TomSummary,
        /// 1 = the lowest tom of the reference.
        rank: usize,
        of: usize,
    },
    /// The reference resolves fewer toms than the kit has and this one is left over.
    Unmatched { resolves: usize },
}

fn is_tom(c: &ChannelCapture) -> bool {
    matches!(
        Instrument::from_name(&c.summary.instrument),
        Instrument::Tom | Instrument::FloorTom
    )
}

/// The reference tom for channel `c` (a tom or floor tom with a drum measurement).
pub(super) fn reference(
    ctx: &Ctx<'_>,
    c: &ChannelCapture,
    t: &StemTargets,
    stem: &DrumSummary,
) -> TomRef {
    // the clusters, minus the snare's bleed (its pitch is the toms stem's loudest non-tom group), strongest four
    let snare = t
        .setup
        .get(&StemKind::Snare)
        .and_then(|s| s.summary.drum.as_ref())
        .map(|d| d.fundamental_hz);
    let mut clusters: Vec<&TomSummary> = stem
        .toms
        .iter()
        .filter(|k| {
            snare.is_none_or(|s| (1200.0 * (k.fundamental_hz / s).log2()).abs() > SNARE_BLEED_CENTS)
        })
        .collect();
    if clusters.len() > MAX_TOMS {
        clusters.sort_by_key(|k| std::cmp::Reverse(k.n_hits));
        clusters.truncate(MAX_TOMS);
    }
    clusters.sort_by(|a, b| a.fundamental_hz.total_cmp(&b.fundamental_hz));
    if clusters.is_empty() {
        return TomRef::Stem;
    }
    // the kit's toms that played (an idle mic only hears bleed)
    let peers: Vec<(&ChannelCapture, f32)> = ctx
        .input
        .channels
        .iter()
        .filter(|o| is_tom(o) && !super::channel::idle(o))
        .filter_map(|o| Some((o, o.summary.drum.as_ref()?.fundamental_hz)))
        .collect();
    let Some(me) = peers.iter().position(|(o, _)| o.strip == c.strip) else {
        return TomRef::Stem;
    };
    let yours: Vec<f32> = peers.iter().map(|p| p.1).collect();
    let reference: Vec<f32> = clusters.iter().map(|k| k.fundamental_hz).collect();
    let hits: Vec<usize> = clusters.iter().map(|k| k.n_hits).collect();
    match match_toms_weighted(&yours, &reference, &hits)[me] {
        Some(k) => TomRef::Cluster {
            tom: clusters[k].clone(),
            rank: k + 1,
            of: clusters.len(),
        },
        None => TomRef::Unmatched {
            resolves: clusters.len(),
        },
    }
}
