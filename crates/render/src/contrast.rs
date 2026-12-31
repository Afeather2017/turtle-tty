//! Colour maths: blending, WCAG contrast and the minimum-contrast adjustment
//! (the same idea kitty and Windows Terminal apply to unreadable colours).

/// Blends `fg` over `bg` with `alpha` (0.0 = bg, 1.0 = fg). Both inputs and
/// the result are `0x00RRGGBB`.
pub fn blend(fg: u32, bg: u32, alpha: f32) -> u32 {
    let alpha = alpha.clamp(0.0, 1.0);
    let mix = |f: u32, b: u32| -> u32 {
        let v = b as f32 + (f as f32 - b as f32) * alpha;
        v.round().clamp(0.0, 255.0) as u32
    };
    (mix((fg >> 16) & 0xFF, (bg >> 16) & 0xFF) << 16)
        | (mix((fg >> 8) & 0xFF, (bg >> 8) & 0xFF) << 8)
        | mix(fg & 0xFF, bg & 0xFF)
}

/// sRGB channel to linear light (the WCAG formula).
fn linear(channel: u32) -> f64 {
    let c = f64::from(channel & 0xFF) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Relative luminance of a `0x00RRGGBB` colour, in `0.0..=1.0`.
pub fn luminance(rgb: u32) -> f64 {
    0.2126 * linear(rgb >> 16) + 0.7152 * linear(rgb >> 8) + 0.0722 * linear(rgb)
}

/// WCAG 2.x contrast ratio between two `0x00RRGGBB` colours (1.0..=21.0).
pub fn contrast_ratio(a: u32, b: u32) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Shifts `fg` by the smallest luminance change that makes
/// `contrast_ratio(result, bg) >= minimum`, trying both directions (towards
/// white and towards black) and keeping the one that needs less blending.
/// Returns `fg` unchanged when it already qualifies or `minimum <= 1.0`.
pub fn ensure_contrast(fg: u32, bg: u32, minimum: f32) -> u32 {
    let minimum = f64::from(minimum.max(1.0));
    if minimum <= 1.0 || contrast_ratio(fg, bg) >= minimum {
        return fg;
    }
    let towards_white = blend_search(fg, bg, minimum, 0xFF_FFFF);
    let towards_black = blend_search(fg, bg, minimum, 0x00_0000);
    // The candidate that is closest to the original colour (smallest alpha).
    match (towards_white, towards_black) {
        (Some(w), Some(b)) => {
            if w.0 <= b.0 {
                w.1
            } else {
                b.1
            }
        }
        (Some(w), None) => w.1,
        (None, Some(b)) => b.1,
        // 21:1 is the maximum possible ratio, so the search cannot fail;
        // fall back to the plain opposite of the background just in case.
        (None, None) => {
            if luminance(bg) >= 0.5 {
                0x00_0000
            } else {
                0xFF_FFFF
            }
        }
    }
}

/// Binary search for the smallest `alpha` such that blending `fg` towards
/// `target` reaches `minimum` contrast against `bg`. Returns
/// `(alpha, colour)`; `None` only if even the pure target is not enough.
fn blend_search(fg: u32, bg: u32, minimum: f64, target: u32) -> Option<(f32, u32)> {
    if contrast_ratio(target, bg) < minimum {
        return None;
    }
    let mut lo = 0.0f32;
    let mut hi = 1.0f32;
    let mut steps = 0;
    while hi - lo > 1.0 / 512.0 && steps < 24 {
        steps += 1;
        let mid = (lo + hi) / 2.0;
        if contrast_ratio(blend(fg, target, mid), bg) >= minimum {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let alpha = hi;
    Some((alpha, blend(fg, target, alpha)))
}

/// The colour to draw decorations (underlines etc.) with: `fg`, unless that
/// would be invisible against `bg`, in which case black or white — whichever
/// contrasts more with `bg`.
pub fn contrasting(fg: u32, bg: u32) -> u32 {
    if fg == bg {
        if luminance(bg) >= 0.5 {
            0x00_0000
        } else {
            0xFF_FFFF
        }
    } else {
        fg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blend_endpoints_and_midpoint() {
        assert_eq!(blend(0xFF0000, 0x000000, 1.0), 0xFF0000);
        assert_eq!(blend(0xFF0000, 0x000000, 0.0), 0x000000);
        assert_eq!(blend(0xFFFFFF, 0x000000, 0.5), 0x808080);
        assert_eq!(blend(0x0000FF, 0x000000, 0.5), 0x000080);
    }

    #[test]
    fn contrast_ordering() {
        assert!(contrast_ratio(0x000000, 0xFFFFFF) > 20.0);
        assert!(contrast_ratio(0x808080, 0xFFFFFF) < contrast_ratio(0x000000, 0xFFFFFF));
        assert_eq!(contrast_ratio(0x404040, 0x404040), 1.0);
    }

    #[test]
    fn minimum_contrast_lifts_dark_on_dark() {
        let bg = 0x002B36;
        let fg = 0x1C3A44; // barely visible on the Solarized background
        assert!(contrast_ratio(fg, bg) < 1.5);
        let fixed = ensure_contrast(fg, bg, 2.0);
        assert!(contrast_ratio(fixed, bg) >= 2.0, "{fixed:06x}");
        assert_eq!(ensure_contrast(fg, bg, 1.0), fg, "disabled means unchanged");
        assert_eq!(
            ensure_contrast(0xFFFFFF, bg, 2.0),
            0xFFFFFF,
            "already enough"
        );
    }

    #[test]
    fn contrasting_picks_visible_colour() {
        assert_eq!(contrasting(0x404040, 0x404040), 0xFFFFFF);
        assert_eq!(contrasting(0xC0C0C0, 0xC0C0C0), 0x000000);
        assert_eq!(contrasting(0xFF0000, 0x404040), 0xFF0000);
    }
}
