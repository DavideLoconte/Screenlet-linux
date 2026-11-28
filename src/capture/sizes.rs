//! The display's size and refresh rate, from the tablet's panel.

pub type Size = (i32, i32);

const WIDTHS: [i32; 7] = [3840, 2560, 2304, 1920, 1680, 1440, 1280];

pub const HIDPI_WIDTH: i32 = 2560; // from this width, the display is HiDPI
pub const MAX_FPS: u32 = 120;

/// Samsung tablets by their panel (landscape): their names, and the width
/// Automatic uses over Wi-Fi, where the densest panels need more bandwidth
/// than most networks give.
const TABLETS: [(Size, &str, i32); 7] = [
    ((1340, 800), "Galaxy Tab A7 Lite, Tab A9", 1340),
    ((1920, 1200), "Galaxy Tab A8, Tab A9+", 1920),
    ((2000, 1200), "Galaxy Tab S6 Lite, Tab A7", 2000),
    ((2304, 1440), "Galaxy Tab S9 FE, Tab S10 FE", 1920),
    ((2560, 1600), "Galaxy Tab S6, S7, S7 FE, S8, S9, S9 FE+, S11", 1920),
    ((2800, 1752), "Galaxy Tab S7+, S8+, S9+, S10+", 1920),
    ((2960, 1848), "Galaxy Tab S8 Ultra, S9 Ultra, S10 Ultra, S11 Ultra", 1920),
];

fn landscape(screen: Size) -> Size {
    (screen.0.max(screen.1), screen.0.min(screen.1))
}

/// The native size first, then the usual widths below it at the panel's proportions.
pub fn all(screen: Size) -> Vec<Size> {
    let (width, height) = landscape(screen);
    let ratio = width as f64 / height as f64;

    let mut found = vec![(width, height)];
    for w in WIDTHS.into_iter().filter(|&w| w < width) {
        let h = ((w as f64 * height as f64 / width as f64 / 2.0).round() as i32) * 2;
        if (w as f64 / h as f64 - ratio).abs() < 0.005 * ratio {
            found.push((w, h));
        }
    }

    found
}

pub fn models(screen: Size) -> Option<&'static str> {
    let key = landscape(screen);
    TABLETS.iter().find(|t| t.0 == key).map(|t| t.1)
}

/// Native over the cable. Over Wi-Fi, the width set for a known tablet, else
/// the size nearest 1920x1200.
pub fn auto(screen: Size, wifi: bool) -> Size {
    let sizes = all(screen);
    if !wifi {
        return sizes[0];
    }

    if let Some(known) = TABLETS.iter().find(|t| t.0 == sizes[0]) {
        if let Some(&size) = sizes.iter().find(|s| s.0 <= known.2) {
            return size;
        }
    }

    const REFERENCE: i64 = 1920 * 1200;
    *sizes.iter().min_by_key(|s| (s.0 as i64 * s.1 as i64 - REFERENCE).abs()).unwrap()
}

/// `"auto"`, `"tablet"` (native) or `"WxH"`; a size the panel does not have means Automatic.
pub fn choose(resolution: &str, screen: Size, wifi: bool) -> Size {
    let sizes = all(screen);
    if resolution == "tablet" {
        return sizes[0];
    }

    let asked: Vec<i32> = resolution.split('x').filter_map(|n| n.parse().ok()).collect();
    sizes.into_iter().find(|s| asked == [s.0, s.1]).unwrap_or_else(|| auto(screen, wifi))
}

/// A mirrored monitor's size, scaled down to fit the tablet in either
/// orientation, even, never up: the app letterboxes it.
pub fn fit(size: Size, screen: Size) -> Size {
    let (long, short) = landscape(screen);
    let tablet = if size.0 >= size.1 { (long, short) } else { (short, long) };
    let scale = 1f64.min(tablet.0 as f64 / size.0 as f64).min(tablet.1 as f64 / size.1 as f64);

    (((size.0 as f64 * scale / 2.0) as i32) * 2, ((size.1 as f64 * scale / 2.0) as i32) * 2)
}

pub fn scale(size: Size) -> f64 {
    if size.0 >= HIDPI_WIDTH {
        2.0
    } else {
        1.0
    }
}

/// The panel's refresh rate (60 if unknown, 120 at most), lowered to what
/// the decoder keeps up with, but not below 60.
pub fn fps(refresh: Option<f64>, decoder: Option<u32>) -> u32 {
    let mut fps = match refresh {
        Some(r) if r >= 30.0 => MAX_FPS.min(r.round() as u32),
        _ => 60,
    };

    if let Some(d) = decoder.filter(|&d| d < fps) {
        fps = d.max(60);
    }

    fps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_at_the_tablets_proportions() {
        assert_eq!(all((2000, 1200)), vec![(2000, 1200), (1920, 1152), (1680, 1008), (1440, 864), (1280, 768)]);
        assert_eq!(auto((2000, 1200), false), (2000, 1200));
        assert_eq!(auto((2800, 1752), true), (1920, 1202));
        assert_eq!(auto((2560, 1600), true), (1920, 1200));
        assert_eq!(auto((2400, 1500), true), (1920, 1200));
    }

    #[test]
    fn chosen_and_mirrored_sizes() {
        assert_eq!(choose("tablet", (2000, 1200), true), (2000, 1200));
        assert_eq!(choose("1440x864", (2000, 1200), true), (1440, 864));
        assert_eq!(choose("1440x900", (2000, 1200), true), (2000, 1200));
        assert_eq!(fit((2880, 1800), (2000, 1200)), (1920, 1200));
        assert_eq!(fit((1440, 900), (1200, 2000)), (1440, 900));
    }

    #[test]
    fn the_rate_follows_the_panel_and_the_decoder() {
        assert_eq!(fps(None, None), 60);
        assert_eq!(fps(Some(120.0), None), 120);
        assert_eq!(fps(Some(144.0), Some(90)), 90);
        assert_eq!(fps(Some(120.0), Some(30)), 60);
    }
}
