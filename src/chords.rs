//! Chord quality and tension of the held notes, shared by the sketches.

use crate::midi::NoteState;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Chord {
    Major,
    Minor,
    Diminished,
    Augmented,
    Dom7th,
    Other,
}

impl Chord {
    pub fn name(self) -> &'static str {
        match self {
            Self::Major => "maj",
            Self::Minor => "min",
            Self::Diminished => "dim",
            Self::Augmented => "aug",
            Self::Dom7th => "dom7",
            Self::Other => "",
        }
    }

    /// The chord's colour, or `base` when it isn't one we know.
    pub fn hue(self, base: f32) -> f32 {
        match self {
            Self::Major => 0.10,      // warm gold
            Self::Minor => 0.65,      // blue-violet
            Self::Diminished => 0.80, // deep magenta
            Self::Augmented => 0.48,  // alien cyan
            Self::Dom7th => 0.98,     // blood red: craves resolution
            Self::Other => base,
        }
    }

    /// How many-fold the kaleidoscope and mandala are for this chord.
    pub fn symmetry(self) -> usize {
        match self {
            Self::Major      =>  8,
            Self::Minor      =>  6,
            Self::Diminished => 12,
            Self::Augmented  =>  4,
            Self::Dom7th     => 16,
            Self::Other      =>  5,
        }
    }

    /// Name and fold count, for the HUD.
    pub fn label(self) -> &'static str {
        match self {
            Self::Major      => "Maj  8×",
            Self::Minor      => "Min  6×",
            Self::Diminished => "Dim 12×",
            Self::Augmented  => "Aug  4×",
            Self::Dom7th     => "Dom7 16×",
            Self::Other      => "—",
        }
    }

    /// The quality of the held notes, in any key and inversion.
    ///
    /// A seventh chord contains a diminished triad, so it is looked for on
    /// every root first. After that the bass note is the likeliest root:
    /// it decides between readings such as C6 and Am7.
    pub fn detect(notes: &[NoteState; 128]) -> Self {
        let mut classes = 0u16;
        let mut bass = None;
        for n in held(notes) {
            classes |= 1 << (n % 12);
            bass.get_or_insert(n % 12);
        }
        let Some(bass) = bass.filter(|_| classes.count_ones() >= 3) else { return Self::Other };
        let on = |root: u8, interval: u8| classes & (1 << ((root + interval) % 12)) != 0;
        let roots = || (0..12).map(|i| (bass + i) % 12).filter(|&r| on(r, 0));

        if roots().any(|r| on(r, 4) && on(r, 7) && on(r, 10)) {
            return Self::Dom7th;
        }
        for r in roots() {
            if on(r, 3) && on(r, 6) { return Self::Diminished; }
            if on(r, 4) && on(r, 8) { return Self::Augmented; }
            if on(r, 4) && on(r, 7) { return Self::Major; }
            if on(r, 3) && on(r, 7) { return Self::Minor; }
        }
        Self::Other
    }
}

/// How dissonant the harshest held interval is, 0 (or fewer than two notes) to 1.
pub fn tension(notes: &[NoteState; 128]) -> f32 {
    let mut min = 1.0f32;
    for a in held(notes) {
        for b in held(notes).filter(|&b| b > a) {
            min = min.min(consonance(b - a));
        }
    }
    1.0 - min
}

fn consonance(semitones: u8) -> f32 {
    match semitones % 12 {
        0 => 1.00,  // unison, octave
        7 => 0.85,  // perfect 5th
        5 => 0.80,  // perfect 4th
        4 => 0.70,  // major 3rd
        3 => 0.65,  // minor 3rd
        9 => 0.60,  // major 6th
        8 => 0.55,  // minor 6th
        2 => 0.35,  // major 2nd
        10 => 0.30, // minor 7th
        11 => 0.15, // major 7th
        1 => 0.10,  // minor 2nd
        _ => 0.00,  // tritone
    }
}

fn held(notes: &[NoteState; 128]) -> impl Iterator<Item = u8> + '_ {
    (0..128u8).filter(|&n| notes[n as usize].on)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(held: &[u8]) -> [NoteState; 128] {
        let mut notes = [NoteState::default(); 128];
        for &n in held {
            notes[n as usize].on = true;
        }
        notes
    }

    #[test]
    fn finds_every_quality_in_every_key_and_inversion() {
        let shapes: [(&[u8], Chord); 5] = [
            (&[0, 4, 7], Chord::Major),
            (&[0, 3, 7], Chord::Minor),
            (&[0, 3, 6], Chord::Diminished),
            (&[0, 4, 8], Chord::Augmented),
            (&[0, 4, 7, 10], Chord::Dom7th),
        ];
        for (shape, want) in shapes {
            for root in 48..60 {
                for inversion in 0..shape.len() {
                    let chord: Vec<u8> = shape
                        .iter()
                        .enumerate()
                        .map(|(i, s)| root + s + if i < inversion { 12 } else { 0 })
                        .collect();
                    assert_eq!(Chord::detect(&keys(&chord)), want, "{chord:?}");
                }
            }
        }
    }

    #[test]
    fn bass_note_decides_ambiguous_chords() {
        assert_eq!(Chord::detect(&keys(&[48, 52, 55, 57])), Chord::Major); // C6
        assert_eq!(Chord::detect(&keys(&[45, 48, 52, 55])), Chord::Minor); // Am7
    }

    #[test]
    fn needs_three_different_notes() {
        assert_eq!(Chord::detect(&keys(&[])), Chord::Other);
        assert_eq!(Chord::detect(&keys(&[48, 60, 55])), Chord::Other);
        assert_eq!(Chord::detect(&keys(&[48, 50, 53])), Chord::Other);
    }

    #[test]
    fn tension_is_set_by_the_harshest_interval() {
        assert_eq!(tension(&keys(&[60])), 0.0);
        assert!((tension(&keys(&[60, 67])) - 0.15).abs() < 1e-6);
        assert_eq!(tension(&keys(&[60, 66, 67])), 1.0);
    }
}
