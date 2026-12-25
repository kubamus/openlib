//! Continuous, mirrored waveforms of three nested layers: the deck overview and table rows.

use slint::{Rgba8Pixel, SharedPixelBuffer};

pub(super) type Layers = [[u8; 3]; 3];

/// Opacity of the part of an overview that has not played yet.
const UNPLAYED_ALPHA: f32 = 0.34;

/// Draws `[peak, low, mid, high]` envelope columns, outer layer first. The outer layer is
/// the whole envelope; the mid and high layers take their share of the three bands, so
/// the middle grows to fill the shape when the bass drops out.
pub(super) fn render(
    levels: &[[f32; 4]],
    width: u32,
    height: u32,
    colors: Layers,
) -> SharedPixelBuffer<Rgba8Pixel> {
    render_with(levels, width, height, colors, 1.0)
}

/// The part that has not played yet: every layer is translucent, so the inner ones gain
/// strength from the ones behind them and keep their hue.
pub(super) fn render_unplayed(
    levels: &[[f32; 4]],
    width: u32,
    height: u32,
    colors: Layers,
) -> SharedPixelBuffer<Rgba8Pixel> {
    render_with(levels, width, height, colors, UNPLAYED_ALPHA)
}

fn render_with(
    levels: &[[f32; 4]],
    width: u32,
    height: u32,
    colors: Layers,
    opacity: f32,
) -> SharedPixelBuffer<Rgba8Pixel> {
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    if levels.is_empty() {
        return buffer;
    }
    let pixels = buffer.make_mut_slice();
    let (width, height) = (width as usize, height as usize);
    let max_half = (height / 2).saturating_sub(1) as f32;
    for x in 0..width {
        let [peak, low, mid, high] = levels[x * levels.len() / width];
        let sum = (low + mid + high).max(f32::EPSILON);
        let outer = (peak.clamp(0.0, 1.0) * max_half).max(0.5);
        let halves = [outer, outer * (mid + high) / sum, outer * high / sum];
        for (half, color) in halves.into_iter().zip(colors) {
            column(pixels, width, height / 2, x, half.min(max_half), color, opacity);
        }
    }
    buffer
}

fn column(
    pixels: &mut [Rgba8Pixel],
    width: usize,
    center: usize,
    x: usize,
    half: f32,
    [r, g, b]: [u8; 3],
    opacity: f32,
) {
    let whole = half.floor() as usize;
    let mut paint = |y: usize, coverage: f32| {
        let under = &mut pixels[y * width + x];
        if coverage >= 1.0 {
            *under = Rgba8Pixel::new(r, g, b, 255);
            return;
        }
        let below = f32::from(under.a) / 255.0 * (1.0 - coverage);
        let alpha = coverage + below;
        let blend = |over: u8, under: u8| {
            ((f32::from(over) * coverage + f32::from(under) * below) / alpha).round() as u8
        };
        *under = Rgba8Pixel::new(
            blend(r, under.r),
            blend(g, under.g),
            blend(b, under.b),
            (alpha * 255.0).round() as u8,
        );
    };
    for y in center - whole..center + whole {
        paint(y, opacity);
    }
    // The partial pixel at each tip.
    let coverage = half.fract() * opacity;
    if coverage > 0.0 {
        paint(center - whole - 1, coverage);
        paint(center + whole, coverage);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COLORS: Layers = [[10, 0, 0], [0, 20, 0], [0, 0, 30]];

    #[test]
    fn layers_are_nested_mirrored_and_antialiased() {
        let image = render(&[[1.0, 0.5, 0.25, 0.25]], 1, 20, COLORS);
        let pixels = image.as_slice();
        // half = 9: mid 4.5, high 2.25 around the centre row 10.
        assert_eq!(pixels[0].a, 0);
        assert_eq!(pixels[1], Rgba8Pixel::new(10, 0, 0, 255));
        assert_eq!(pixels[6], Rgba8Pixel::new(0, 20, 0, 255));
        assert_eq!(pixels[9], Rgba8Pixel::new(0, 0, 30, 255));
        assert_eq!(pixels[5], Rgba8Pixel::new(5, 10, 0, 255));
        for y in 0..10 {
            assert_eq!(pixels[y], pixels[19 - y]);
        }
        let unplayed = render_unplayed(&[[1.0, 0.5, 0.25, 0.25]], 1, 20, COLORS);
        assert_eq!(unplayed.as_slice()[1], Rgba8Pixel::new(10, 0, 0, 87));
        // Three layers of 34% on top of each other.
        assert_eq!(unplayed.as_slice()[9].a, 182);
    }

    #[test]
    fn without_bass_the_mid_layer_fills_the_shape_and_peaks_stay_one_colour() {
        let bassless = render(&[[1.0, 0.0, 0.8, 0.2]], 1, 20, COLORS);
        assert_eq!(bassless.as_slice()[1], Rgba8Pixel::new(0, 20, 0, 255));
        let peaks = render(&[[1.0, 1.0, 0.0, 0.0]], 1, 20, COLORS);
        assert!(peaks.as_slice()[1..19].iter().all(|p| *p == Rgba8Pixel::new(10, 0, 0, 255)));
    }

    #[test]
    #[ignore = "timing; run with --release -- --ignored --nocapture"]
    fn overview_render_time() {
        let levels: Vec<[f32; 4]> = (0..36_000)
            .map(|i| [0.9, 0.6, 0.4, (i % 7) as f32 / 10.0])
            .collect();
        let start = std::time::Instant::now();
        for _ in 0..20 {
            let columns = openlib::envelope(levels.len(), 2400, |i| levels[i]);
            std::hint::black_box(render(&columns, 2400, 148, COLORS));
            std::hint::black_box(render_unplayed(&columns, 2400, 148, COLORS));
            let row = openlib::envelope(levels.len(), 640, |i| levels[i]);
            std::hint::black_box(render(&row, 640, 52, COLORS));
            std::hint::black_box(render_unplayed(&row, 640, 52, COLORS));
        }
        println!("overview + row pairs: {:?} each", start.elapsed() / 20);
    }
}
