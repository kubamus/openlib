//! How a column of any waveform is painted: the deck overview, table rows and the zoomed view.

use slint::{Rgba8Pixel, SharedPixelBuffer};

/// Colours of the low, mid and high band.
pub(super) type Layers = [[u8; 3]; 3];

/// Opacity of the part of an overview that has not played yet.
const UNPLAYED_ALPHA: f32 = 0.34;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Style {
    /// The envelope, then the share of the mid and high bands, then the high band.
    #[default]
    Layers,
    /// One colour for each moment, mixed from its bands.
    Blend,
    /// The same colours in separate bars.
    Bars,
    /// A line around a faint shape.
    Outline,
}

impl Style {
    pub(super) const ALL: [Self; 4] = [Self::Layers, Self::Blend, Self::Bars, Self::Outline];
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Look {
    pub style: Style,
    /// Stands on the bottom edge instead of being mirrored around the middle.
    pub upright: bool,
}

/// What one column shows, in samples between -1 and 1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Column {
    pub top: f32,
    pub bottom: f32,
    /// Low, mid and high.
    pub bands: [f32; 3],
}

impl Column {
    fn mirrored([peak, low, mid, high]: [f32; 4]) -> Self {
        let peak = peak.clamp(0.0, 1.0);
        Self {
            top: peak,
            bottom: -peak,
            bands: [low, mid, high],
        }
    }

    /// The loudest of several columns.
    pub(super) fn merge(self, other: Self) -> Self {
        Self {
            top: self.top.max(other.top),
            bottom: self.bottom.min(other.bottom),
            bands: std::array::from_fn(|band| self.bands[band].max(other.bands[band])),
        }
    }
}

pub(super) struct Canvas<'a> {
    pub pixels: &'a mut [Rgba8Pixel],
    pub width: usize,
    pub height: usize,
}

impl Canvas<'_> {
    /// Paints one column between two heights, softening the partly covered pixels at its ends.
    fn fill(&mut self, x: usize, top: f32, bottom: f32, [r, g, b]: [u8; 3], opacity: f32) {
        let last = (bottom.max(0.0).ceil() as usize).min(self.height);
        for y in top.max(0.0).floor() as usize..last {
            let covered = (bottom.min((y + 1) as f32) - top.max(y as f32)).clamp(0.0, 1.0);
            let coverage = covered * opacity;
            let under = &mut self.pixels[y * self.width + x];
            if coverage >= 1.0 {
                *under = Rgba8Pixel::new(r, g, b, 255);
                continue;
            }
            if coverage <= 0.0 {
                continue;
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
        }
    }
}

pub(super) struct Brush {
    pub look: Look,
    pub colors: Layers,
    pub opacity: f32,
    /// How far `Layers` has turned into one mixed colour, for the wave itself, which is
    /// too thin for layers.
    pub mixed: f32,
    /// The part of the height that a full-scale peak takes.
    pub scale: f32,
    /// The least thickness of a shape, and of the outline, in pixels.
    pub line: f32,
}

impl Brush {
    /// The band colours by loudness, squared so that the loudest band stands out.
    fn mixture(&self, bands: [f32; 3]) -> [u8; 3] {
        let weights = bands.map(|band| band * band);
        let total: f32 = weights.iter().sum();
        if total <= 0.0 {
            return self.colors[0];
        }
        std::array::from_fn(|channel| {
            let sum: f32 = self
                .colors
                .iter()
                .zip(weights)
                .map(|(color, weight)| f32::from(color[channel]) * weight)
                .sum();
            (sum / total).round() as u8
        })
    }

    /// The top and bottom edge of a column in pixels.
    fn edges(&self, column: Column, height: usize) -> (f32, f32) {
        let height = height as f32;
        if self.look.upright {
            let peak = column.top.max(-column.bottom);
            return (height - (peak * height * self.scale).max(self.line), height);
        }
        let reach = height / 2.0 * self.scale;
        let middle = height / 2.0 - (column.top + column.bottom) / 2.0 * reach;
        let half = ((column.top - column.bottom) / 2.0 * reach).max(self.line / 2.0);
        (middle - half, middle + half)
    }

    /// Paints `column`. The outline joins it to `previous`, the column before it.
    pub(super) fn paint(&self, canvas: &mut Canvas<'_>, x: usize, column: Column, previous: Column) {
        let (top, bottom) = self.edges(column, canvas.height);
        let mixture = self.mixture(column.bands);
        match self.look.style {
            Style::Layers if self.mixed < 1.0 => {
                let [low, mid, high] = column.bands;
                let sum = (low + mid + high).max(f32::EPSILON);
                let shares = [1.0, (mid + high) / sum, high / sum];
                for (share, color) in shares.into_iter().zip(self.colors) {
                    let color = std::array::from_fn(|channel| {
                        let [from, to] = [color[channel], mixture[channel]].map(f32::from);
                        (from + (to - from) * self.mixed).round() as u8
                    });
                    let inset = (bottom - top) * (1.0 - share);
                    if self.look.upright {
                        canvas.fill(x, top + inset, bottom, color, self.opacity);
                    } else {
                        let half = inset / 2.0;
                        canvas.fill(x, top + half, bottom - half, color, self.opacity);
                    }
                }
            }
            Style::Layers | Style::Blend | Style::Bars => {
                canvas.fill(x, top, bottom, mixture, self.opacity);
            }
            Style::Outline => {
                canvas.fill(x, top, bottom, mixture, self.opacity * 0.2);
                let (last_top, last_bottom) = self.edges(previous, canvas.height);
                let upper = (top.min(last_top), (top.max(last_top) + self.line).min(bottom));
                canvas.fill(x, upper.0, upper.1, mixture, self.opacity);
                if !self.look.upright {
                    let lower = ((bottom.min(last_bottom) - self.line).max(top), bottom.max(last_bottom));
                    canvas.fill(x, lower.0.max(upper.1), lower.1, mixture, self.opacity);
                }
            }
        }
    }
}

/// Draws `[peak, low, mid, high]` envelope columns.
pub(super) fn render(
    levels: &[[f32; 4]],
    width: u32,
    height: u32,
    colors: Layers,
    look: Look,
) -> SharedPixelBuffer<Rgba8Pixel> {
    render_with(levels, width, height, colors, look, 1.0)
}

/// The part that has not played yet: every layer is translucent, so the inner ones gain
/// strength from the ones behind them and keep their hue.
pub(super) fn render_unplayed(
    levels: &[[f32; 4]],
    width: u32,
    height: u32,
    colors: Layers,
    look: Look,
) -> SharedPixelBuffer<Rgba8Pixel> {
    render_with(levels, width, height, colors, look, UNPLAYED_ALPHA)
}

fn render_with(
    levels: &[[f32; 4]],
    width: u32,
    height: u32,
    colors: Layers,
    look: Look,
    opacity: f32,
) -> SharedPixelBuffer<Rgba8Pixel> {
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    if levels.is_empty() {
        return buffer;
    }
    let mut canvas = Canvas {
        pixels: buffer.make_mut_slice(),
        width: width as usize,
        height: height as usize,
    };
    let half = height as f32 / 2.0;
    let brush = Brush {
        look,
        colors,
        opacity,
        mixed: 0.0,
        scale: ((half - 1.0) / half).max(0.0),
        line: match look.style {
            Style::Outline => 2.0,
            _ => 1.0,
        },
    };
    let width = canvas.width;
    let column = |x: usize| Column::mirrored(levels[x * levels.len() / width]);
    // These images are stretched to the size on screen, which a table row makes about
    // four times smaller than its image. Bars and the outline group columns to suit.
    let pitch = if width > 1000 { 8 } else { 14 };
    let group = |index: usize| {
        (index * pitch..((index + 1) * pitch).min(width))
            .map(column)
            .reduce(Column::merge)
            .unwrap_or_default()
    };
    match look.style {
        Style::Layers | Style::Blend => {
            for x in 0..width {
                let column = column(x);
                brush.paint(&mut canvas, x, column, column);
            }
        }
        Style::Bars => {
            for index in 0..width.div_ceil(pitch) {
                let bar = group(index);
                let start = index * pitch;
                for x in start..(start + pitch * 5 / 8).min(width) {
                    brush.paint(&mut canvas, x, bar, bar);
                }
            }
        }
        Style::Outline => {
            // Straight lines between the peaks of neighbouring groups.
            let groups: Vec<Column> = (0..=width.div_ceil(pitch)).map(group).collect();
            let at = |x: usize| {
                let (from, to) = (groups[x / pitch], groups[x / pitch + 1]);
                let share = (x % pitch) as f32 / pitch as f32;
                let mix = |from: f32, to: f32| from + (to - from) * share;
                Column {
                    top: mix(from.top, to.top),
                    bottom: mix(from.bottom, to.bottom),
                    bands: std::array::from_fn(|band| mix(from.bands[band], to.bands[band])),
                }
            };
            for x in 0..width {
                brush.paint(&mut canvas, x, at(x), at(x.saturating_sub(1)));
            }
        }
    }
    buffer
}

#[cfg(test)]
mod tests {
    use super::*;

    const COLORS: Layers = [[10, 0, 0], [0, 20, 0], [0, 0, 30]];

    #[test]
    fn layers_are_nested_mirrored_and_antialiased() {
        let image = render(&[[1.0, 0.5, 0.25, 0.25]], 1, 20, COLORS, Look::default());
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
        let unplayed = render_unplayed(&[[1.0, 0.5, 0.25, 0.25]], 1, 20, COLORS, Look::default());
        assert_eq!(unplayed.as_slice()[1], Rgba8Pixel::new(10, 0, 0, 87));
        // Three layers of 34% on top of each other.
        assert_eq!(unplayed.as_slice()[9].a, 182);
    }

    #[test]
    fn without_bass_the_mid_layer_fills_the_shape_and_peaks_stay_one_colour() {
        let bassless = render(&[[1.0, 0.0, 0.8, 0.2]], 1, 20, COLORS, Look::default());
        assert_eq!(bassless.as_slice()[1], Rgba8Pixel::new(0, 20, 0, 255));
        let peaks = render(&[[1.0, 1.0, 0.0, 0.0]], 1, 20, COLORS, Look::default());
        assert!(peaks.as_slice()[1..19].iter().all(|p| *p == Rgba8Pixel::new(10, 0, 0, 255)));
    }

    #[test]
    fn every_style_shows_the_peak_and_can_stand_on_the_bottom_edge() {
        let levels = [[1.0, 0.5, 0.25, 0.25]; 40];
        for style in Style::ALL {
            for upright in [false, true] {
                let image = render(&levels, 40, 20, COLORS, Look { style, upright });
                // The first column is inside a bar.
                let column: Vec<u8> = image.as_slice().iter().step_by(40).map(|p| p.a).collect();
                let name = format!("{style:?} {upright} {column:?}");
                if upright {
                    assert_eq!((column[1], column[2]), (0, 255), "{name}");
                    assert!(column[19] > 0, "{name}");
                } else {
                    assert_eq!((column[0], column[1], column[18], column[19]), (0, 255, 255, 0), "{name}");
                }
                // Only the outline lets the background through.
                assert_eq!(column[10] < 255, style == Style::Outline, "{name}");
                // Only bars leave gaps.
                let gap = (0..20).all(|y| image.as_slice()[y * 40 + 13].a == 0);
                assert_eq!(gap, style == Style::Bars, "{name}");
            }
        }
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
            std::hint::black_box(render(&columns, 2400, 148, COLORS, Look::default()));
            std::hint::black_box(render_unplayed(&columns, 2400, 148, COLORS, Look::default()));
            let row = openlib::envelope(levels.len(), 640, |i| levels[i]);
            std::hint::black_box(render(&row, 640, 52, COLORS, Look::default()));
            std::hint::black_box(render_unplayed(&row, 640, 52, COLORS, Look::default()));
        }
        println!("overview + row pairs: {:?} each", start.elapsed() / 20);
    }
}
