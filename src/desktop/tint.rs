//! The one colour in the interface: the musical key of the loaded track.

use openlib::{wheel_code, wheel_position};
use slint::Color;

use super::Theme;

/// sRGB bytes for an OKLCH colour. Chroma is reduced until the colour fits the gamut,
/// which keeps its lightness and hue.
pub(super) fn oklch(lightness: f32, chroma: f32, hue: f32) -> [u8; 3] {
    let linear = |chroma: f32| {
        let (sin, cos) = hue.to_radians().sin_cos();
        let (a, b) = (chroma * cos, chroma * sin);
        let l = (lightness + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
        let m = (lightness - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
        let s = (lightness - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
        [
            4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
            -1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s,
            -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
        ]
    };
    let fits = |rgb: &[f32; 3]| rgb.iter().all(|c| (-1e-4..=1.0 + 1e-4).contains(c));
    let mut rgb = linear(chroma);
    if !fits(&rgb) {
        let (mut low, mut high) = (0.0, chroma);
        for _ in 0..16 {
            let middle = (low + high) / 2.0;
            if fits(&linear(middle)) {
                low = middle;
            } else {
                high = middle;
            }
        }
        rgb = linear(low);
    }
    rgb.map(|c| {
        let c = c.clamp(0.0, 1.0);
        let encoded = if c <= 0.003_130_8 {
            12.92 * c
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        };
        (encoded * 255.0).round() as u8
    })
}

/// Hue of a wheel position; neighbours that mix are neighbouring colours.
pub(super) fn key_hue(number: i32) -> f32 {
    ((number - 1) * 30 + 30) as f32
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Tint {
    pub stage_top: Color,
    pub stage_mid: Color,
    pub stage_low: Color,
    pub key_line: Color,
    pub key_text: Color,
    pub key_fill: Color,
    pub key_row: Color,
    pub key_ink: Color,
    pub wave_low: [u8; 3],
    pub wave_mid: [u8; 3],
    pub wave_high: [u8; 3],
}

impl Default for Tint {
    fn default() -> Self {
        Self::new(None)
    }
}

impl Tint {
    /// `key` is a wheel position; `None` gives the near-neutral look.
    pub(super) fn new(key: Option<(i32, bool)>) -> Self {
        let hue = key.map(|(number, _)| key_hue(number));
        let line = hue.unwrap_or(275.0);
        // Warm hues turn towards red behind the stage, or they read as mud.
        let warm = hue.is_some_and(|hue| hue < 150.0);
        let stage = if warm { line - 34.0 } else { line };
        let color = |lightness, chroma: f32, hue, alpha| {
            let chroma = if key.is_some() { chroma } else { 0.015 };
            let [r, g, b] = oklch(lightness, chroma, hue);
            Color::from_argb_u8(alpha, r, g, b)
        };
        let (wave_low, wave_mid) = match hue {
            None => ([0x6b, 0x6e, 0x82], [0xa9, 0xac, 0xbd]),
            Some(h) if warm => (oklch(0.62, 0.20, h - 36.0), oklch(0.83, 0.15, h - 4.0)),
            Some(h) => (oklch(0.56, 0.20, h), oklch(0.76, 0.15, h + 38.0)),
        };
        Self {
            stage_top: color(0.27, 0.085, stage, 255),
            stage_mid: color(0.19, 0.05, stage, 255),
            stage_low: color(0.165, 0.03, stage, 255),
            key_line: color(0.76, 0.15, line, 255),
            key_text: color(0.88, 0.07, line, 255),
            key_fill: color(0.72, 0.13, line, 51),
            key_row: color(0.72, 0.13, line, 28),
            key_ink: color(0.84, 0.13, line, 255),
            wave_low,
            wave_mid,
            wave_high: if key.is_some() {
                [0xff, 0xf4, 0xee]
            } else {
                [0xff, 0xff, 0xff]
            },
        }
    }

    pub(super) fn for_key(key: &str) -> Self {
        Self::new(wheel_position(key))
    }

    pub(super) fn publish(&self, theme: &Theme<'_>) {
        theme.set_stage_top(self.stage_top);
        theme.set_stage_mid(self.stage_mid);
        theme.set_stage_low(self.stage_low);
        theme.set_key_line(self.key_line);
        theme.set_key_text(self.key_text);
        theme.set_key_fill(self.key_fill);
        theme.set_key_row(self.key_row);
        theme.set_key_ink(self.key_ink);
    }
}

/// The key as its harmonic wheel code: "10A" stays, "B minor" and "Bm" become "10A".
/// Text that is not a key comes back unchanged.
pub(super) fn key_code(stored: &str) -> String {
    wheel_code(stored).unwrap_or_else(|| stored.to_owned())
}

/// The musical name of a key however it is stored: "10A" and "Bm" read as "B minor".
pub(super) fn key_name(stored: &str) -> String {
    const MINOR: [&str; 12] = [
        "A flat", "E flat", "B flat", "F", "C", "G", "D", "A", "E", "B", "F sharp", "D flat",
    ];
    const MAJOR: [&str; 12] = [
        "B", "F sharp", "D flat", "A flat", "E flat", "B flat", "F", "C", "G", "D", "A", "E",
    ];
    let Some((number, minor)) = wheel_position(stored) else {
        return String::new();
    };
    let names = if minor { &MINOR } else { &MAJOR };
    let mode = if minor { "minor" } else { "major" };
    format!("{} {mode}", names[(number - 1) as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oklch_maps_into_the_srgb_gamut() {
        assert_eq!(oklch(0.0, 0.0, 0.0), [0, 0, 0]);
        assert_eq!(oklch(1.0, 0.0, 0.0), [255, 255, 255]);
        // Reference value for sRGB red.
        let [r, g, b] = oklch(0.627_955, 0.257_683, 29.233_9);
        assert!(r >= 254 && g <= 1 && b <= 1, "{r} {g} {b}");
        // Far out of gamut: chroma gives way, so the hue and lightness stay plausible.
        for hue in (0..360).step_by(30) {
            let [r, g, b] = oklch(0.8, 0.4, hue as f32);
            let luma = (u32::from(r) * 2 + u32::from(g) * 7 + u32::from(b)) / 10;
            assert!((100..=240).contains(&luma), "hue {hue}: {r} {g} {b}");
        }
    }

    #[test]
    fn tracks_without_a_key_are_near_neutral() {
        let none = Tint::new(None);
        for color in [none.stage_top, none.key_line, none.key_text, none.key_ink] {
            let channels = [color.red(), color.green(), color.blue()];
            let spread = channels.iter().max().unwrap() - channels.iter().min().unwrap();
            assert!(spread <= 16, "{channels:?}");
        }
        assert_eq!(none.wave_low, [0x6b, 0x6e, 0x82]);
        assert_eq!(none.wave_high, [255; 3]);
        assert_eq!(Tint::for_key("not a key"), none);
        assert_eq!(Tint::for_key("10A"), Tint::for_key("Bm"));
        assert_ne!(Tint::for_key("10A"), none);
        assert_eq!(Tint::for_key("8A").key_fill.alpha(), 51);
    }

    #[test]
    fn slint_theme_defaults_are_the_no_key_tint() {
        let tokens = include_str!("../../ui/tokens.slint");
        let tint = Tint::new(None);
        for (name, color) in [
            ("stage-top", tint.stage_top),
            ("stage-mid", tint.stage_mid),
            ("stage-low", tint.stage_low),
            ("key-line", tint.key_line),
            ("key-text", tint.key_text),
            ("key-fill", tint.key_fill),
            ("key-row", tint.key_row),
            ("key-ink", tint.key_ink),
        ] {
            let mut hex = format!("#{:02x}{:02x}{:02x}", color.red(), color.green(), color.blue());
            if color.alpha() != 255 {
                hex.push_str(&format!("{:02x}", color.alpha()));
            }
            let declaration = format!("in property <color> {name}: {hex};");
            assert!(tokens.contains(&declaration), "expected `{declaration}`");
        }
    }

    #[test]
    fn keys_have_a_musical_name() {
        assert_eq!(key_name("10A"), "B minor");
        assert_eq!(key_name("1A"), "A flat minor");
        assert_eq!(key_name("2B"), "F sharp major");
        assert_eq!(key_name("8B"), "C major");
        assert_eq!(key_name("Bm"), "B minor");
        assert_eq!(key_name("C"), "C major");
        assert_eq!(key_name(""), "");
        assert_eq!(key_name("unknown"), "");
    }

    #[test]
    fn keys_show_as_wheel_codes() {
        for (stored, code) in [
            ("10A", "10A"),
            (" 3b", "3B"),
            ("D minor", "7A"),
            ("Bb minor", "3A"),
            ("F# major", "2B"),
            ("Bm", "10A"),
            ("C", "8B"),
            ("unknown", "unknown"),
            ("", ""),
        ] {
            assert_eq!(key_code(stored), code, "{stored}");
        }
    }
}
