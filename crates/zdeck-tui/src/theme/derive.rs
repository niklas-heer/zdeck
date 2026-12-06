//! Color math for the theme engine: WCAG luminance and contrast, blending,
//! contrast floors, and truecolor-to-256 downgrading.
//!
//! Everything here is pure and works on integer RGB channels. Floating point
//! appears only for luminance, converted from `u8` with `f64::from`, so no
//! lossy `as` casts are needed anywhere.

use ratatui::style::Color;

/// Minimum contrast for body text such as the command line and menu items.
pub const TEXT_CONTRAST: f64 = 4.5;
/// Minimum contrast for secondary text, syntax hues, descriptions, and borders.
pub const SECONDARY_CONTRAST: f64 = 3.0;

/// Pure white, the anchor that dark-background colors are lifted toward.
const WHITE: (u8, u8, u8) = (0xff, 0xff, 0xff);
/// Pure black, the anchor that light-background colors are pushed toward.
const BLACK: (u8, u8, u8) = (0x00, 0x00, 0x00);
/// Step, in percent, used while searching for a blend that meets a contrast floor.
const CONTRAST_STEP_PCT: u8 = 4;

/// Returns the RGB channels of a truecolor value, or `None` for ANSI and indexed colors.
#[must_use]
pub const fn rgb(color: Color) -> Option<(u8, u8, u8)> {
    match color {
        Color::Rgb(r, g, b) => Some((r, g, b)),
        _ => None,
    }
}

/// Converts one sRGB channel to linear light.
fn linear_channel(channel: u8) -> f64 {
    let srgb = f64::from(channel) / 255.0;
    if srgb <= 0.040_45 {
        srgb / 12.92
    } else {
        ((srgb + 0.055) / 1.055).powf(2.4)
    }
}

/// WCAG 2.x relative luminance of an RGB triple, from `0.0` (black) to `1.0` (white).
#[must_use]
pub fn luminance_rgb((r, g, b): (u8, u8, u8)) -> f64 {
    0.0722f64.mul_add(
        linear_channel(b),
        0.2126f64.mul_add(linear_channel(r), 0.7152 * linear_channel(g)),
    )
}

/// WCAG relative luminance of a truecolor value, or `None` for non-RGB colors.
#[must_use]
pub fn relative_luminance(color: Color) -> Option<f64> {
    rgb(color).map(luminance_rgb)
}

/// WCAG contrast ratio between two luminance values, from `1.0` to `21.0`.
fn ratio_from_luminance(a: f64, b: f64) -> f64 {
    let (light, dark) = if a >= b { (a, b) } else { (b, a) };
    (light + 0.05) / (dark + 0.05)
}

/// WCAG contrast ratio between two truecolor values, or `None` if either is not RGB.
#[must_use]
pub fn contrast_ratio(fg: Color, bg: Color) -> Option<f64> {
    let fg = relative_luminance(fg)?;
    let bg = relative_luminance(bg)?;
    Some(ratio_from_luminance(fg, bg))
}

/// Returns `true` when `color` is a light background (text on it should be dark).
///
/// Non-RGB colors are treated as dark, matching most terminal defaults.
#[must_use]
pub fn is_light_color(color: Color) -> bool {
    // 0.179 is the luminance where black and white text have equal contrast.
    relative_luminance(color).is_some_and(|lum| lum > 0.179)
}

/// Mixes two channels: `weight_a_pct` percent of `a` and the rest of `b`.
fn blend_channel(a: u8, b: u8, weight_a_pct: u8) -> u8 {
    let weight_a = u32::from(weight_a_pct.min(100));
    let weight_b = 100u32.saturating_sub(weight_a);
    let mixed = u32::from(a)
        .saturating_mul(weight_a)
        .saturating_add(u32::from(b).saturating_mul(weight_b))
        .saturating_add(50)
        .checked_div(100)
        .unwrap_or(0);
    u8::try_from(mixed).unwrap_or(u8::MAX)
}

/// Mixes two truecolor values: `weight_a_pct` percent of `a` and the rest of `b`.
///
/// If either color is not RGB, `a` is returned unchanged.
#[must_use]
pub fn blend_rgb(a: Color, b: Color, weight_a_pct: u8) -> Color {
    match (rgb(a), rgb(b)) {
        (Some((ar, ag, ab)), Some((br, bg, bb))) => Color::Rgb(
            blend_channel(ar, br, weight_a_pct),
            blend_channel(ag, bg, weight_a_pct),
            blend_channel(ab, bb, weight_a_pct),
        ),
        _ => a,
    }
}

/// Returns `fg`, blended toward white (on dark `bg`) or black (on light `bg`) just
/// enough to reach `min_ratio` contrast against `bg`.
///
/// Colors that already meet the floor are returned unchanged, so well-designed
/// palettes keep their exact hues. Non-RGB colors are returned unchanged because
/// their final value depends on the terminal palette.
#[must_use]
pub fn ensure_contrast(fg: Color, bg: Color, min_ratio: f64) -> Color {
    let (Some(fg_rgb), Some(bg_rgb)) = (rgb(fg), rgb(bg)) else {
        return fg;
    };
    let bg_lum = luminance_rgb(bg_rgb);
    if ratio_from_luminance(luminance_rgb(fg_rgb), bg_lum) >= min_ratio {
        return fg;
    }
    let anchor = if bg_lum > 0.179 { BLACK } else { WHITE };
    let mut weight: u8 = 0;
    while weight < 100 {
        weight = weight.saturating_add(CONTRAST_STEP_PCT).min(100);
        let candidate = (
            blend_channel(anchor.0, fg_rgb.0, weight),
            blend_channel(anchor.1, fg_rgb.1, weight),
            blend_channel(anchor.2, fg_rgb.2, weight),
        );
        if ratio_from_luminance(luminance_rgb(candidate), bg_lum) >= min_ratio {
            return Color::Rgb(candidate.0, candidate.1, candidate.2);
        }
    }
    Color::Rgb(anchor.0, anchor.1, anchor.2)
}

/// Channel levels of the xterm 6x6x6 color cube (indices 16-231).
const CUBE_LEVELS: [u8; 6] = [0x00, 0x5f, 0x87, 0xaf, 0xd7, 0xff];

/// Squared Euclidean distance between two RGB triples.
fn distance_sq(a: (u8, u8, u8), b: (u8, u8, u8)) -> u32 {
    let d = |x: u8, y: u8| {
        let diff = u32::from(x.abs_diff(y));
        diff.saturating_mul(diff)
    };
    d(a.0, b.0)
        .saturating_add(d(a.1, b.1))
        .saturating_add(d(a.2, b.2))
}

/// Index (0-5) and level of the cube step nearest to `channel`.
fn nearest_cube_level(channel: u8) -> (u8, u8) {
    let mut best = (0u8, 0u8);
    let mut best_diff = u8::MAX;
    for (index, level) in (0u8..).zip(CUBE_LEVELS) {
        let diff = channel.abs_diff(level);
        if diff < best_diff {
            best = (index, level);
            best_diff = diff;
        }
    }
    best
}

/// Maps a truecolor value to the nearest xterm-256 indexed color.
///
/// Both the 6x6x6 cube and the 24-step grayscale ramp are considered. Non-RGB
/// colors are returned unchanged.
#[must_use]
pub fn downgrade_to_ansi256(color: Color) -> Color {
    let Some(target) = rgb(color) else {
        return color;
    };
    let (ri, rl) = nearest_cube_level(target.0);
    let (gi, gl) = nearest_cube_level(target.1);
    let (bi, bl) = nearest_cube_level(target.2);
    let cube_index = 16u8
        .saturating_add(ri.saturating_mul(36))
        .saturating_add(gi.saturating_mul(6))
        .saturating_add(bi);
    let mut best = (cube_index, distance_sq(target, (rl, gl, bl)));

    // Grayscale ramp: index 232 + i has level 8 + 10 * i for i in 0..24.
    for step in 0u8..24 {
        let level = 8u8.saturating_add(step.saturating_mul(10));
        let dist = distance_sq(target, (level, level, level));
        if dist < best.1 {
            best = (232u8.saturating_add(step), dist);
        }
    }
    Color::Indexed(best.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn black_on_white_is_21() {
        let ratio = contrast_ratio(Color::Rgb(0, 0, 0), Color::Rgb(255, 255, 255)).unwrap();
        assert!((ratio - 21.0).abs() < 0.01, "{ratio}");
    }

    #[test]
    fn blend_endpoints_are_exact() {
        let a = Color::Rgb(10, 20, 30);
        let b = Color::Rgb(200, 100, 0);
        assert_eq!(blend_rgb(a, b, 100), a);
        assert_eq!(blend_rgb(a, b, 0), b);
    }

    #[test]
    fn downgrade_maps_pure_colors_to_cube_corners() {
        assert_eq!(
            downgrade_to_ansi256(Color::Rgb(0, 0, 0)),
            Color::Indexed(16)
        );
        assert_eq!(
            downgrade_to_ansi256(Color::Rgb(255, 255, 255)),
            Color::Indexed(231)
        );
        assert_eq!(
            downgrade_to_ansi256(Color::Rgb(255, 0, 0)),
            Color::Indexed(196)
        );
        assert_eq!(downgrade_to_ansi256(Color::Red), Color::Red);
    }
}
