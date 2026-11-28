//! Harmonic Key & Camelot Wheel Auto-Key-Sync logic.
//!
//! Implements circular shortest-path semitone shifting with relative major/minor
//! awareness (`8A` A minor <-> `8B` C major = `0 st`), formant preservation flags
//! on vocals, and `> ±3 st` amber distance warnings.

use crate::types::StemType;

/// Complete list of all 24 valid Camelot wheel codes.
pub const ALL_CAMELOT_KEYS: [&str; 24] = [
    "1A", "2A", "3A", "4A", "5A", "6A", "7A", "8A", "9A", "10A", "11A", "12A", "1B", "2B", "3B",
    "4B", "5B", "6B", "7B", "8B", "9B", "10B", "11B", "12B",
];

/// Pitch-shift decision returned by Auto-Key-Sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PitchDecision {
    /// Automatic shift from Camelot harmonic matching (`-6..=+6`).
    pub auto_semitones: i32,
    /// Total applied semitones (`auto + manual_override`, clamped `-24..=+24`).
    pub total_semitones: i32,
    /// Highlight pill in amber when automatic shift exceeds `±3` semitones.
    pub amber_warning: bool,
    /// Enable formant preservation on vocal stems.
    pub preserve_formants: bool,
}

/// Convert Camelot hour (1..=12) to its shared pitch-collection major root pitch class (C=0..B=11).
///
/// Relative major (`nB`) and relative minor (`nA`) share the exact same diatonic pitch set,
/// so both map to the same hour and require `0` semitones to match harmonically.
pub fn camelot_hour_to_pitch_class(camelot: &str) -> Option<i32> {
    let trimmed = camelot.trim().to_ascii_uppercase();
    if trimmed.len() < 2 || trimmed.len() > 3 {
        return None;
    }
    let mode = trimmed.as_bytes()[trimmed.len() - 1] as char;
    if mode != 'A' && mode != 'B' {
        return None;
    }
    let hour: u8 = trimmed[..trimmed.len() - 1].parse().ok()?;
    let pc = match hour {
        1 => 11,  // B major / Ab minor
        2 => 6,   // F# major / Eb minor
        3 => 1,   // C# major / Bb minor
        4 => 8,   // Ab major / F minor
        5 => 3,   // Eb major / C minor
        6 => 10,  // Bb major / G minor
        7 => 5,   // F major / D minor
        8 => 0,   // C major / A minor
        9 => 7,   // G major / E minor
        10 => 2,  // D major / B minor
        11 => 9,  // A major / F# minor
        12 => 4,  // E major / C# minor
        _ => return None,
    };
    Some(pc)
}

/// Human-readable musical key name for a Camelot code (e.g. `"8A"` -> `"A minor"`).
pub fn camelot_to_musical_key(camelot: &str) -> Option<&'static str> {
    match camelot.trim().to_ascii_uppercase().as_str() {
        "1A" => Some("Ab minor"),
        "2A" => Some("Eb minor"),
        "3A" => Some("Bb minor"),
        "4A" => Some("F minor"),
        "5A" => Some("C minor"),
        "6A" => Some("G minor"),
        "7A" => Some("D minor"),
        "8A" => Some("A minor"),
        "9A" => Some("E minor"),
        "10A" => Some("B minor"),
        "11A" => Some("F# minor"),
        "12A" => Some("C# minor"),
        "1B" => Some("B major"),
        "2B" => Some("F# major"),
        "3B" => Some("C# major"),
        "4B" => Some("Ab major"),
        "5B" => Some("Eb major"),
        "6B" => Some("Bb major"),
        "7B" => Some("F major"),
        "8B" => Some("C major"),
        "9B" => Some("G major"),
        "10B" => Some("D major"),
        "11B" => Some("A major"),
        "12B" => Some("E major"),
        _ => None,
    }
}

/// Shortest circular semitone shift (`-6..=+6`) from `src_camelot` to `dst_camelot`.
///
/// Relative keys (`8A` <-> `8B`) return `0`.
pub fn semitone_distance(src_camelot: &str, dst_camelot: &str) -> Option<i32> {
    let src_pc = camelot_hour_to_pitch_class(src_camelot)?;
    let dst_pc = camelot_hour_to_pitch_class(dst_camelot)?;
    let mut diff = (dst_pc - src_pc).rem_euclid(12);
    if diff > 6 {
        diff -= 12;
    }
    Some(diff)
}

/// Compute Auto-Key-Sync decision for a loop stem against the global Master Key.
pub fn compute_key_sync(
    stem_type: StemType,
    loop_camelot: Option<&str>,
    master_camelot: &str,
    auto_key_sync: bool,
    manual_override: i32,
) -> PitchDecision {
    if !stem_type.is_pitched() {
        // Drums are NEVER pitch-shifted (time-stretch only)
        return PitchDecision {
            auto_semitones: 0,
            total_semitones: 0,
            amber_warning: false,
            preserve_formants: false,
        };
    }

    let auto_semitones = if auto_key_sync {
        loop_camelot
            .and_then(|src| semitone_distance(src, master_camelot))
            .unwrap_or(0)
    } else {
        0
    };

    let total_semitones = (auto_semitones + manual_override).clamp(-24, 24);
    PitchDecision {
        auto_semitones,
        total_semitones,
        amber_warning: auto_semitones.abs() > 3,
        preserve_formants: stem_type.preserve_formants(),
    }
}

/// Returns `true` when `loop_camelot` is within `±max_semitones` (default `±2`) of `master_camelot`.
pub fn is_compatible(loop_camelot: &str, master_camelot: &str, max_semitones: i32) -> bool {
    semitone_distance(loop_camelot, master_camelot)
        .map(|d| d.abs() <= max_semitones)
        .unwrap_or(false)
}

/// Parse a raw key tag (Camelot like `"5A"`, Open Key like `"5m"`, or musical like `"Am"`, `"F#m"`, `"C major"`, `"Bbm"`)
/// into a canonical Camelot code (`"1A"`..`"12B"`).
pub fn parse_key_to_camelot(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let upper = trimmed.to_ascii_uppercase();
    // Direct Camelot code ("1A".."12B" or "05A")
    if let Some(last) = upper.chars().last() {
        if last == 'A' || last == 'B' {
            if let Ok(hour) = upper[..upper.len() - 1].trim().parse::<u8>() {
                if (1..=12).contains(&hour) {
                    return Some(format!("{hour}{last}"));
                }
            }
        }
    }

    // Standard musical notation: root + accidental + minor/major
    let lower = trimmed
        .to_ascii_lowercase()
        .replace('♯', "#")
        .replace('♭', "b")
        .replace("minor", "m")
        .replace("min", "m")
        .replace("major", "")
        .replace("maj", "");
    let compact: String = lower.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return None;
    }

    let is_minor = compact.ends_with('m');
    let root = if is_minor {
        &compact[..compact.len() - 1]
    } else {
        compact.as_str()
    };

    let code = match (root, is_minor) {
        ("ab" | "g#", true) => "1A",
        ("eb" | "d#", true) => "2A",
        ("bb" | "a#", true) => "3A",
        ("f", true) => "4A",
        ("c", true) => "5A",
        ("g", true) => "6A",
        ("d", true) => "7A",
        ("a", true) => "8A",
        ("e", true) => "9A",
        ("b" | "cb", true) => "10A",
        ("f#" | "gb", true) => "11A",
        ("c#" | "db", true) => "12A",

        ("b" | "cb", false) => "1B",
        ("f#" | "gb", false) => "2B",
        ("c#" | "db", false) => "3B",
        ("ab" | "g#", false) => "4B",
        ("eb" | "d#", false) => "5B",
        ("bb" | "a#", false) => "6B",
        ("f", false) => "7B",
        ("c", false) => "8B",
        ("g", false) => "9B",
        ("d", false) => "10B",
        ("a", false) => "11B",
        ("e", false) => "12B",
        _ => return None,
    };
    Some(code.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_keys_require_zero_semitones() {
        assert_eq!(semitone_distance("8A", "8B"), Some(0));
        assert_eq!(semitone_distance("8B", "8A"), Some(0));
        assert_eq!(semitone_distance("1A", "1B"), Some(0));
    }

    #[test]
    fn circular_shortest_path_shifts() {
        assert_eq!(semitone_distance("8A", "10A"), Some(2));
        assert_eq!(semitone_distance("8A", "6A"), Some(-2));
        assert_eq!(semitone_distance("8A", "3A"), Some(1));
        assert_eq!(semitone_distance("8A", "9A"), Some(-5));
    }

    #[test]
    fn drums_never_pitch_shift_and_vocals_preserve_formants() {
        let drums = compute_key_sync(StemType::Drums, Some("8A"), "9A", true, 5);
        assert_eq!(drums.total_semitones, 0);
        assert!(!drums.amber_warning);
        assert!(!drums.preserve_formants);

        let vocals = compute_key_sync(StemType::Vocals, Some("8A"), "9A", true, 0);
        assert_eq!(vocals.auto_semitones, -5);
        assert_eq!(vocals.total_semitones, -5);
        assert!(vocals.amber_warning); // | -5 | > 3 -> amber warning pill!
        assert!(vocals.preserve_formants);

        // Relative key + octave jump override
        let bass = compute_key_sync(StemType::Bass, Some("8A"), "8B", true, -12);
        assert_eq!(bass.auto_semitones, 0);
        assert_eq!(bass.total_semitones, -12);
        assert!(!bass.amber_warning);
    }

    #[test]
    fn parse_key_tags_to_camelot() {
        assert_eq!(parse_key_to_camelot("5A").as_deref(), Some("5A"));
        assert_eq!(parse_key_to_camelot("05a").as_deref(), Some("5A"));
        assert_eq!(parse_key_to_camelot("Am").as_deref(), Some("8A"));
        assert_eq!(parse_key_to_camelot("C minor").as_deref(), Some("5A"));
        assert_eq!(parse_key_to_camelot("F#m").as_deref(), Some("11A"));
        assert_eq!(parse_key_to_camelot("D major").as_deref(), Some("10B"));
        assert_eq!(parse_key_to_camelot("invalid"), None);
    }
}
