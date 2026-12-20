//! Note names for measured pitches (A4 = 440 Hz, equal temperament): `55 Hz → A1 +0 c`.

const NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// A pitch as the nearest equal-tempered note plus the deviation in cents.
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    /// e.g. "A1", "F#2".
    pub name: String,
    /// Nearest MIDI note number.
    pub midi: i32,
    /// Deviation from that note, -50..+50 cents.
    pub cents: f32,
}

/// Fractional MIDI note number of `hz`.
pub fn midi_of(hz: f32) -> f32 {
    69.0 + 12.0 * (hz.max(1e-3) / 440.0).log2()
}

/// Nearest note of `hz`.
pub fn note_of(hz: f32) -> Note {
    let m = midi_of(hz);
    let n = m.round() as i32;
    let pc = n.rem_euclid(12) as usize;
    let octave = n.div_euclid(12) - 1;
    Note {
        name: format!("{}{}", NAMES[pc], octave),
        midi: n,
        cents: (m - n as f32) * 100.0,
    }
}

/// Interval from `a` to `b` in semitones (positive when `b` is higher).
pub fn semitones(a_hz: f32, b_hz: f32) -> f32 {
    12.0 * (b_hz / a_hz).log2()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_cents() {
        let a = note_of(55.0);
        assert_eq!(a.name, "A1");
        assert!(a.cents.abs() < 1e-3);
        let c = note_of(261.63);
        assert_eq!(c.name, "C4");
        let s = note_of(440.0 * 2f32.powf(0.3 / 12.0));
        assert_eq!(s.name, "A4");
        assert!((s.cents - 30.0).abs() < 0.1);
        assert!((semitones(100.0, 200.0) - 12.0).abs() < 1e-4);
    }
}
