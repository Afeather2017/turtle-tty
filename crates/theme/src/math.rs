//! Colour maths: WCAG relative luminance, contrast ratios, alpha blending
//! and a minimal contrast repair.
//!
//! All functions are pure and take `0x00RRGGBB` packed values (the same form
//! the rest of the crate uses). They never panic and never return NaN.

/// The WCAG 2.x relative luminance of a `0x00RRGGBB` colour, in `0.0..=1.0`.
///
/// Each 8-bit channel `c` is normalised to `0.0..=1.0` (`s = c / 255`) and
/// linearised (`s / 12.92` for `s <= 0.04045`, else
/// `((s + 0.055) / 1.055)^2.4`), then combined with the ITU-R BT.709
/// weights: `L = 0.2126*R + 0.7152*G + 0.0722*B`.
pub fn relative_luminance(rgb: u32) -> f32 {
    fn channel(c: u8) -> f32 {
        let s = f32::from(c) / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    let r = channel((rgb >> 16) as u8);
    let g = channel((rgb >> 8) as u8);
    let b = channel(rgb as u8);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// The WCAG contrast ratio between two `0x00RRGGBB` colours, in `1.0..=21.0`.
///
/// `(L_lighter + 0.05) / (L_darker + 0.05)` where `L` is
/// [`relative_luminance`]. Symmetric: `contrast_ratio(a, b) ==
/// contrast_ratio(b, a)`.
pub fn contrast_ratio(a: u32, b: u32) -> f32 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Blends `fg` over `bg` with coverage `alpha` (`0.0` = background,
/// `1.0` = foreground), per 8-bit channel, rounded to nearest.
pub fn blend(fg: u32, bg: u32, alpha: f32) -> u32 {
    let alpha = alpha.clamp(0.0, 1.0);
    fn mix(f: u8, b: u8, a: f32) -> u32 {
        let v = f32::from(f) * a + f32::from(b) * (1.0 - a);
        v.round().clamp(0.0, 255.0) as u32
    }
    (mix((fg >> 16) as u8, (bg >> 16) as u8, alpha) << 16)
        | (mix((fg >> 8) as u8, (bg >> 8) as u8, alpha) << 8)
        | mix(fg as u8, bg as u8, alpha)
}

/// Returns `fg` shifted by the smallest luminance change that makes
/// `contrast_ratio(fg, bg) >= min_ratio`.
///
/// The shift moves the foreground towards white when it is lighter than the
/// background and towards black otherwise, preserving its hue (each channel
/// moves proportionally). Binary search over the shift factor keeps the
/// change minimal. If the ratio is already met, or `min_ratio <= 1.0`
/// (which every pair satisfies), `fg` is returned unchanged. If even a
/// fully white / fully black foreground cannot reach the ratio (background
/// is itself white / black), the extreme value is returned.
pub fn adjust_for_contrast(fg: u32, bg: u32, min_ratio: f32) -> u32 {
    if !min_ratio.is_finite() || min_ratio <= 1.0 {
        return fg;
    }
    if contrast_ratio(fg, bg) >= min_ratio {
        return fg;
    }
    let towards_white = pick_direction(fg, bg, min_ratio);
    // shift(t): t in 0.0..=1.0 pulls fg towards the extreme colour.
    let shift = |t: f32| -> u32 {
        let mut out = 0u32;
        for i in 0..3 {
            let c = ((fg >> (i * 8)) & 0xFF) as f32;
            let v = if towards_white {
                c + (255.0 - c) * t
            } else {
                c * (1.0 - t)
            };
            out |= (v.round().clamp(0.0, 255.0) as u32) << (i * 8);
        }
        out
    };
    if contrast_ratio(shift(1.0), bg) < min_ratio {
        // Even the extreme colour cannot reach the ratio (e.g. white on
        // white); return it — nothing darker/lighter exists.
        return shift(1.0);
    }
    // Binary search for the smallest t that satisfies the ratio.
    let mut lo = 0.0f32;
    let mut hi = 1.0f32;
    for _ in 0..24 {
        let mid = (lo + hi) / 2.0;
        if contrast_ratio(shift(mid), bg) >= min_ratio {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    shift(hi)
}

/// Chooses whether to pull the foreground towards white (`true`) or black.
///
/// The chosen extreme must actually be able to reach the ratio; if both can,
/// the foreground stays on its current side of the background (less visible
/// movement). If neither extreme can reach (background mid-grey, ratio
/// above 21), the foreground keeps its side.
fn pick_direction(fg: u32, bg: u32, min_ratio: f32) -> bool {
    let prefer_white = relative_luminance(fg) >= relative_luminance(bg);
    let white_works = contrast_ratio(0xFFFFFF, bg) >= min_ratio;
    let black_works = contrast_ratio(0x000000, bg) >= min_ratio;
    match (prefer_white, white_works, black_works) {
        (true, true, _) => true,
        (true, false, true) => false, // bg is near-white: cross to dark
        (false, _, true) => false,    // already darker; black can work
        (false, true, false) => true, // bg is near-black: cross to light
        // Neither extreme reaches the ratio: keep the current side.
        (true, false, false) => true,
        (false, false, false) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn luminance_endpoints_and_grey() {
        assert!(close(relative_luminance(0x000000), 0.0));
        assert!(close(relative_luminance(0xFFFFFF), 1.0));
        // Mid grey, from the WCAG published example (#808080 -> 0.2158).
        assert!(close(relative_luminance(0x808080), 0.21586));
        // Green dominates luminance: #00FF00 > #FF0000.
        assert!(relative_luminance(0x00FF00) > relative_luminance(0xFF0000));
    }

    #[test]
    fn contrast_ratio_bounds_and_symmetry() {
        assert!(close(contrast_ratio(0x000000, 0xFFFFFF), 21.0));
        assert!(close(contrast_ratio(0xFFFFFF, 0x000000), 21.0));
        assert!(close(contrast_ratio(0x123456, 0x123456), 1.0));
        assert!(close(
            contrast_ratio(0x1E1E2E, 0xCDD6F4),
            contrast_ratio(0xCDD6F4, 0x1E1E2E)
        ));
    }

    #[test]
    fn blend_channels() {
        assert_eq!(blend(0xFFFFFF, 0x000000, 0.0), 0x000000);
        assert_eq!(blend(0xFFFFFF, 0x000000, 1.0), 0xFFFFFF);
        assert_eq!(blend(0xFFFFFF, 0x000000, 0.3), 0x4D4D4D);
        assert_eq!(blend(0x102030, 0x102030, 0.7), 0x102030);
        // 0.5 blend of black over white is exactly 128 (rounds up).
        assert_eq!(blend(0x000000, 0xFFFFFF, 0.5), 0x808080);
    }

    #[test]
    fn adjust_is_minimal_and_monotone() {
        // Already fine: unchanged.
        assert_eq!(adjust_for_contrast(0xFFFFFF, 0x000000, 4.5), 0xFFFFFF);
        // Disabled: unchanged even for invisible text.
        assert_eq!(adjust_for_contrast(0x232627, 0x232627, 1.0), 0x232627);
        assert_eq!(adjust_for_contrast(0x232627, 0x232627, 0.5), 0x232627);

        // Minimality means: the shift factor t is the smallest that works,
        // so half the shift must fail the ratio (the shift is monotone).
        let half_shift_fails = |fg: u32, bg: u32, min: f32| {
            let fixed = adjust_for_contrast(fg, bg, min);
            assert!(contrast_ratio(fixed, bg) >= min, "ratio not reached");
            let half = blend(fixed, fg, 0.5);
            assert!(
                contrast_ratio(half, bg) < min,
                "not minimal: {fixed:06x} but {half:06x} already reaches {min}"
            );
            fixed
        };

        // Black on black at 1.5 must move *upwards* minimally.
        let fixed = half_shift_fails(0x000000, 0x000000, 1.5);
        // For a pure grey input the result must be the smallest integer
        // grey that satisfies the ratio.
        let smallest_grey = (0..=255u32)
            .find(|&v| contrast_ratio((v << 16) | (v << 8) | v, 0x000000) >= 1.5)
            .expect("some grey reaches 1.5");
        assert_eq!(
            fixed,
            (smallest_grey << 16) | (smallest_grey << 8) | smallest_grey
        );

        // Invisible dark text on the Breeze dark background gets lifted.
        let bg = 0x232627;
        let fg = 0x35383A;
        assert!(contrast_ratio(fg, bg) < 1.5);
        let fixed = half_shift_fails(fg, bg, 1.5);
        // The result stays in the same hue family: still darker than white.
        assert!(fixed < 0xFFFFFF);

        // Higher requirement lifts further (monotone).
        let more = adjust_for_contrast(fg, bg, 3.0);
        assert!(contrast_ratio(more, bg) >= 3.0);
        assert!(relative_luminance(more) > relative_luminance(fixed));
    }

    #[test]
    fn adjust_direction_towards_dark_when_fg_is_lighter() {
        // White text on white background must move *downwards* — and only
        // as far as the ratio demands (minimal shift).
        let fixed = adjust_for_contrast(0xFFFFFF, 0xFFFFFF, 1.5);
        assert!(contrast_ratio(fixed, 0xFFFFFF) >= 1.5);
        assert!(
            fixed > 0x000000,
            "minimal shift, not full black: {fixed:06x}"
        );
        let half = blend(fixed, 0xFFFFFF, 0.5);
        assert!(contrast_ratio(half, 0xFFFFFF) < 1.5, "not minimal");

        let bg = 0xFCFCFC;
        let fixed = adjust_for_contrast(0xFFFFFF, bg, 1.5);
        assert!(contrast_ratio(fixed, bg) >= 1.5);
        assert!(fixed < bg);
    }
}
