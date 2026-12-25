use std::{
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
};

use slint::{Color, Image, Rgba8Pixel, SharedPixelBuffer};

use openlib::DetailWave;

use super::super::{
    BeatSegment, GridLabel, RulerTick, WaveBin, WavePalette,
    tint::Tint,
    wave_image::{self, Brush, Canvas, Column, Look, Style},
};

#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub low: [u8; 3],
    pub mid: [u8; 3],
    pub high: [u8; 3],
}

impl Palette {
    pub(super) fn layers(self) -> wave_image::Layers {
        [self.low, self.mid, self.high]
    }
}

const PALETTES: [Palette; 6] = [
    // 0: Red, amber, ice
    Palette {
        low: [232, 86, 62],
        mid: [246, 174, 72],
        high: [176, 224, 255],
    },
    // 1: Red, green, blue
    Palette {
        low: [232, 74, 66],
        mid: [76, 206, 124],
        high: [92, 168, 250],
    },
    // 2: Blue, orange, white
    Palette {
        low: [72, 146, 250],
        mid: [246, 156, 70],
        high: [242, 244, 248],
    },
    // 3: Lilac, cyan, white
    Palette {
        low: [176, 124, 248],
        mid: [82, 214, 224],
        high: [240, 244, 252],
    },
    // 4: Blue
    Palette {
        low: [96, 170, 250],
        mid: [96, 170, 250],
        high: [96, 170, 250],
    },
    // 5: Monochrome (OpenLib warm amber)
    Palette {
        low: [247, 181, 143],
        mid: [247, 181, 143],
        high: [247, 181, 143],
    },
];

/// The palette choice after the fixed ones, and the default: colours of the track's key.
pub(super) const MATCH_KEY: usize = PALETTES.len();

pub(super) fn palette(mode: usize, tint: &Tint) -> Palette {
    PALETTES.get(mode).copied().unwrap_or(Palette {
        low: tint.wave_low,
        mid: tint.wave_mid,
        high: tint.wave_high,
    })
}

/// Every palette with its name, in the order of their numbers.
pub(super) fn choices(tint: &Tint) -> Vec<WavePalette> {
    [
        "Red, amber, ice",
        "Red, green, blue",
        "Blue, orange, white",
        "Lilac, cyan, white",
        "Blue",
        "Amber",
        "Match the key",
    ]
    .into_iter()
    .enumerate()
    .map(|(mode, name)| {
        let [low, mid, high] = palette(mode, tint)
            .layers()
            .map(|[r, g, b]| Color::from_rgb_u8(r, g, b));
        WavePalette {
            name: name.into(),
            low,
            mid,
            high,
        }
    })
    .collect()
}

/// A few seconds of the loaded track, or of a made-up beat, in every style.
pub(super) fn previews(bins: &[WaveBin], palette: Palette, upright: bool) -> Vec<Image> {
    const LENGTH: usize = 400;
    let start = bins.len() * 2 / 5;
    let levels: Vec<[f32; 4]> = match bins.get(start..start + LENGTH) {
        Some(bins) => bins
            .iter()
            .map(|bin| [bin.peak, bin.low, bin.mid, bin.high])
            .collect(),
        None => (0..LENGTH)
            .map(|index| {
                let fade = |period: usize, offset: usize, speed: f32| {
                    (-(((index + offset) % period) as f32) / speed).exp()
                };
                let kick = fade(50, 0, 14.0);
                let snare = fade(100, 50, 9.0) * 0.8;
                let hat = fade(25, 12, 4.0) * 0.5;
                [
                    kick.max(snare).max(hat).max(0.12),
                    kick + 0.1,
                    snare + 0.15,
                    hat,
                ]
            })
            .collect(),
    };
    Style::ALL
        .into_iter()
        .map(|style| {
            let look = Look { style, upright };
            Image::from_rgba8(wave_image::render(&levels, 560, 76, palette.layers(), look))
        })
        .collect()
}

fn put_pixel(
    buf: &mut [Rgba8Pixel],
    width: usize,
    height: usize,
    x: usize,
    y: usize,
    rgb: [u8; 3],
    alpha: u8,
) {
    if x < width && y < height {
        let dst = &mut buf[y * width + x];
        if alpha == 255 || dst.a == 0 {
            *dst = Rgba8Pixel::new(rgb[0], rgb[1], rgb[2], alpha);
        } else {
            let a = f32::from(alpha) / 255.0;
            let inv = 1.0 - a;
            *dst = Rgba8Pixel::new(
                (f32::from(rgb[0]) * a + f32::from(dst.r) * inv).round() as u8,
                (f32::from(rgb[1]) * a + f32::from(dst.g) * inv).round() as u8,
                (f32::from(rgb[2]) * a + f32::from(dst.b) * inv).round() as u8,
                dst.a.max(alpha),
            );
        }
    }
}

fn fill_rect(
    buf: &mut [Rgba8Pixel],
    width: usize,
    height: usize,
    x0: usize,
    y0: usize,
    w: usize,
    h: usize,
    rgb: [u8; 3],
    alpha: u8,
) {
    let x1 = (x0 + w).min(width);
    let y1 = (y0 + h).min(height);
    for y in y0.min(height)..y1 {
        for x in x0.min(width)..x1 {
            put_pixel(buf, width, height, x, y, rgb, alpha);
        }
    }
}

/// Renders (played, unplayed) images of the whole track for the overview and for the
/// loaded track's table row. Slint clips one over the other, so playback costs nothing.
pub(super) fn render_overview_pair(
    peaks: &[f32],
    detail_bins: &[WaveBin],
    palette: Palette,
    look: Look,
    width: u32,
    height: u32,
) -> (Image, Image) {
    let levels = if detail_bins.is_empty() {
        openlib::envelope(peaks.len(), width as usize, |index| {
            [peaks[index], peaks[index], 0.0, 0.0]
        })
    } else {
        openlib::envelope(detail_bins.len(), width as usize, |index| {
            let bin = &detail_bins[index];
            [bin.peak, bin.low, bin.mid, bin.high]
        })
    };
    if levels.is_empty() {
        return (Image::default(), Image::default());
    }
    let colors = palette.layers();
    let played = wave_image::render(&levels, width, height, colors, look);
    let unplayed = wave_image::render_unplayed(&levels, width, height, colors, look);
    (Image::from_rgba8(played), Image::from_rgba8(unplayed))
}

pub(super) struct DetailRender {
    pub pixels: SharedPixelBuffer<Rgba8Pixel>,
    pub grid_labels: Vec<GridLabel>,
    pub ruler_ticks: Vec<RulerTick>,
}

/// The part of the track on screen. A column is one physical pixel and the span of time
/// `[column / rate, (column + 1) / rate)`, counted from the start of the track. The same
/// column of the same zoom therefore always gets the same pixels.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct DetailView {
    pub left: i64,
    pub columns: usize,
    /// Columns per second, exactly as the interface computed it.
    pub rate: f32,
    pub rows: usize,
    pub show_grid: bool,
}

/// The largest texture every Mac takes.
const MAX_COLUMNS: usize = 16_384;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct DetailWindow {
    pub start: i64,
    width: usize,
    pub view: DetailView,
    revision: u64,
}

impl DetailWindow {
    pub(super) fn around(view: DetailView, duration: f64, revision: u64) -> Self {
        let whole = view.columns as f64 >= duration * f64::from(view.rate) - 1.0;
        let padding = if whole {
            0
        } else {
            (view.columns / 2).min(MAX_COLUMNS.saturating_sub(view.columns) / 2)
        };
        Self {
            start: view.left - padding as i64,
            width: view.columns + padding * 2,
            view,
            revision,
        }
    }

    fn end(self) -> i64 {
        self.start + self.width as i64
    }

    pub(super) fn covers(self, desired: Self, refill: bool) -> bool {
        let view = desired.view;
        let margin = if refill {
            (self.width - self.view.columns) as i64 / 4
        } else {
            0
        };
        self.matches(desired)
            && view.left >= self.start + margin
            && view.left + view.columns as i64 <= self.end() - margin
    }

    fn matches(self, other: Self) -> bool {
        self.revision == other.revision
            && DetailView {
                left: other.view.left,
                ..self.view
            } == other.view
    }

    /// How many columns of the desired view this window holds.
    pub(super) fn coverage(self, desired: Self) -> i64 {
        if !self.matches(desired) {
            return 0;
        }
        let view = desired.view;
        let end = self.end().min(view.left + view.columns as i64);
        (end - self.start.max(view.left)).max(0)
    }
}

pub(super) struct DetailRequest {
    pub window: DetailWindow,
    pub peaks: Arc<[f32]>,
    pub bins: Arc<[WaveBin]>,
    pub bins_per_second: f32,
    /// Replaces the saved waveform once the file has been decoded.
    pub wave: Option<Arc<DetailWave>>,
    pub duration: f64,
    pub segments: Arc<[BeatSegment]>,
    pub palette: Palette,
    pub look: Look,
    /// Close up, keep the envelope instead of showing the wave itself.
    pub smooth: bool,
}

pub(super) struct DetailRenderer {
    latest: Arc<Mutex<Option<DetailRequest>>>,
    wake: Option<mpsc::SyncSender<()>>,
    worker: Option<JoinHandle<()>>,
}

impl DetailRenderer {
    pub(super) fn start(publish: impl Fn(DetailWindow, DetailRender) + Send + 'static) -> Self {
        let (wake, requests) = mpsc::sync_channel(1);
        let latest = Arc::new(Mutex::new(None::<DetailRequest>));
        let mailbox = Arc::clone(&latest);
        let worker = thread::Builder::new()
            .name("openlib-detail-waveform".into())
            .spawn(move || {
                while requests.recv().is_ok() {
                    let request = mailbox.lock().expect("detail waveform mailbox").take();
                    if let Some(request) = request {
                        publish(request.window, render_detail_window(&request));
                    }
                }
            })
            .map_err(|error| eprintln!("Could not start detail waveform renderer. {error}"))
            .ok();
        Self {
            latest,
            wake: Some(wake),
            worker,
        }
    }

    pub(super) fn submit(&self, request: DetailRequest) -> bool {
        let Some(wake) = &self.wake else { return false };
        *self.latest.lock().expect("detail waveform mailbox") = Some(request);
        match wake.try_send(()) {
            Ok(()) | Err(mpsc::TrySendError::Full(())) => true,
            Err(mpsc::TrySendError::Disconnected(())) => false,
        }
    }
}

impl Drop for DetailRenderer {
    fn drop(&mut self) {
        self.wake.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// The bins that belong to a column, for `bins` bins in each column. Every bin goes to the
/// column in which it ends, so none is dropped or shown before it happened.
fn bins_of(column: i64, bins: f64, len: usize) -> std::ops::Range<usize> {
    let end = ((column + 1) as f64 * bins).floor();
    // A column narrower than a bin repeats the last one that ended.
    let start = (column as f64 * bins).floor().min(end - 1.0);
    let end = (end.max(0.0) as usize).min(len);
    (start.max(0.0) as usize).min(end)..end
}

fn loudest<const N: usize>(
    range: std::ops::Range<usize>,
    levels: impl Fn(usize) -> [f32; N],
) -> [f32; N] {
    let mut loudest = [0.0_f32; N];
    for index in range {
        for (peak, level) in loudest.iter_mut().zip(levels(index)) {
            *peak = peak.max(level);
        }
    }
    loudest
}

/// The saved waveform has 100 bins a second. Zoomed in further, it is interpolated.
fn saved_levels(
    column: i64,
    bins: f64,
    len: usize,
    levels: impl Fn(usize) -> [f32; 4],
) -> [f32; 4] {
    if bins > 1.0 {
        return loudest(bins_of(column, bins, len), levels);
    }
    // Bins describe intervals, so use their centers when interpolating.
    let last = (len - 1) as f64;
    let center = ((column as f64 + 0.5) * bins - 0.5).clamp(0.0, last);
    let first = center.floor() as usize;
    let fraction = center.fract() as f32;
    let a = levels(first);
    let b = levels((first + 1).min(len - 1));
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * fraction)
}

/// 0 draws the mirrored envelope, 1 the wave itself. The wave takes over while a column
/// shrinks from 2 to 1 ms. Wider columns would cut it into a flickering comb.
fn wave_share(rate: f32) -> f32 {
    let share = (rate / 500.0).log2().clamp(0.0, 1.0);
    share * share * (3.0 - 2.0 * share)
}

/// The envelope holds a peak this long, half a cycle of 50 Hz, so that bass is one solid
/// shape. It only looks back: nothing shows before it is heard.
const HOLD: f64 = 0.010;

fn wave_column(wave: &DetailWave, column: i64, rate: f32, share: f32) -> Column {
    let held = |per_second: u32, len: usize| {
        let range = bins_of(column, f64::from(per_second) / f64::from(rate), len);
        // Nothing is held past the end of the audio.
        let hold = if range.is_empty() {
            0
        } else {
            (HOLD * f64::from(per_second)) as usize
        };
        (range.start.saturating_sub(hold)..range.end, range)
    };
    let extremes = wave.extremes();
    let (hold, own) = held(DetailWave::EXTREMES_PER_SECOND, extremes.len());
    let reach = |range: std::ops::Range<usize>| {
        loudest(range, |index| {
            let [lowest, highest] =
                extremes[index].map(|value| f32::from(value) / f32::from(i16::MAX));
            [highest, -lowest]
        })
    };
    // Each side is filled from the center line.
    let [above, below] = reach(own);
    let [top, bottom] = reach(hold);
    let peak = top.max(bottom);
    let (hold, own) = held(DetailWave::BANDS_PER_SECOND, wave.band_count());
    let smooth = loudest(hold, |index| wave.bands(index));
    let sharp = loudest(own, |index| wave.bands(index));
    Column {
        top: peak + (above - peak) * share,
        bottom: -(peak + (below - peak) * share),
        bands: std::array::from_fn(|i| smooth[i] + (sharp[i] - smooth[i]) * share),
    }
}

/// The loudest peak ends this share of the half height from the center line.
const FULL_SCALE: f32 = 0.94;

/// Bars take this many columns, and leave two of them empty.
const BAR: i64 = 6;

/// Renders the zoomed waveform and the beatgrid lines. The time ruler is drawn separately
/// from the returned ticks, and so is the playhead: a moving view shifts this image by
/// whole pixels between renders.
fn render_detail_window(request: &DetailRequest) -> DetailRender {
    let DetailRequest {
        window,
        peaks,
        bins: detail_bins,
        bins_per_second,
        wave,
        duration,
        segments,
        palette,
        look,
        smooth,
    } = request;
    let duration = *duration;
    let view = window.view;
    let rate = f64::from(view.rate);
    let (width, height) = (window.width, view.rows);
    let window_start = window.start as f64 / rate;
    let span = width as f64 / rate;
    let viewport_span = view.columns as f64 / rate;
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(width as u32, height as u32);
    let pixels = buffer.make_mut_slice();

    // Subtle center baseline
    let baseline = if look.upright { height - 1 } else { height / 2 };
    fill_rect(
        pixels,
        width,
        height,
        0,
        baseline,
        width,
        1,
        [255, 255, 255],
        24,
    );

    let share = if wave.is_some() && !smooth {
        wave_share(view.rate)
    } else {
        0.0
    };
    let saved = |column: i64| {
        let [peak, low, mid, high] = if !detail_bins.is_empty() && *bins_per_second > 0.0 {
            let bins = f64::from(*bins_per_second) / rate;
            saved_levels(column, bins, detail_bins.len(), |index| {
                let bin = &detail_bins[index];
                [bin.peak, bin.low, bin.mid, bin.high]
            })
        } else if !peaks.is_empty() && duration > 0.0 {
            let bins = peaks.len() as f64 / duration / rate;
            saved_levels(column, bins, peaks.len(), |index| {
                [peaks[index], 0.0, 0.0, 0.0]
            })
        } else {
            return None;
        };
        let peak = peak.clamp(0.0, 1.0);
        Some(Column {
            top: peak,
            bottom: -peak,
            bands: [low, mid, high],
        })
    };
    let end = (duration * rate).ceil() as i64;
    let shape = |column: i64| {
        if !(0..end).contains(&column) {
            return Some(Column::default());
        }
        match wave {
            Some(wave) => Some(wave_column(wave, column, view.rate, share)),
            None => saved(column),
        }
    };
    let brush = Brush {
        look: *look,
        colors: palette.layers(),
        opacity: 1.0,
        mixed: share,
        scale: FULL_SCALE,
        // Never thinner than the line that silence leaves.
        line: 2.0,
    };
    let mut canvas = Canvas {
        pixels: &mut *pixels,
        width,
        height,
    };
    let first = window.start.max(0);
    let mut previous = shape(first - 1).unwrap_or_default();
    let mut bar = None;
    for column in first..window.end().min(end) {
        let x = (column - window.start) as usize;
        if look.style == Style::Bars {
            // Bars count from the start of the track too, or they would change with the view.
            let index = column.div_euclid(BAR);
            if column.rem_euclid(BAR) >= BAR - 2 {
                continue;
            }
            let levels = match bar {
                Some((current, levels)) if current == index => levels,
                _ => (index * BAR..(index + 1) * BAR)
                    .filter_map(shape)
                    .reduce(Column::merge),
            };
            bar = Some((index, levels));
            if let Some(levels) = levels {
                brush.paint(&mut canvas, x, levels, levels);
            }
        } else if let Some(levels) = shape(column) {
            brush.paint(&mut canvas, x, levels, previous);
            previous = levels;
        }
    }

    // Beatgrid lines, cumulative multi-tempo bar numbers & beat numbers.
    let mut grid_labels = Vec::new();
    if view.show_grid && !segments.is_empty() {
        let mut cumulative_beats: i64 = 0;
        let win_end = window_start + span;
        // A line is two columns wide, so one may begin just outside.
        let line_start = window_start - 2.0 / rate;
        for (seg_idx, seg) in segments.iter().enumerate() {
            let period = f64::from(seg.period);
            if period <= 0.001 {
                continue;
            }
            let seg_start = f64::from(seg.start);
            let seg_end = f64::from(seg.end);
            let anchor = f64::from(seg.anchor);
            let beat_offset = i64::from(seg.beat) - 1;

            // Compute cumulative bar offset from segment start
            let seg_first_index = ((seg_start - anchor) / period - 1e-7).ceil() as i64;
            let seg_last_index = ((seg_end - anchor) / period + 1e-7).floor() as i64;
            let beat_px = (period / viewport_span) * 600.0;

            // Align stride to multiples of 4 when zoomed out so downbeats stay true!
            let stride: i64 = if beat_px < 4.0 {
                16
            } else if beat_px < 8.0 {
                8
            } else if beat_px < 16.0 {
                4
            } else {
                1
            };

            let vis_start = seg_start.max(line_start);
            let vis_end = seg_end.min(win_end);
            if vis_end > vis_start {
                let first = ((vis_start - anchor) / period - 1e-7).ceil() as i64;
                let last = ((vis_end - anchor) / period + 1e-7).floor() as i64;
                let mut i = first;
                if stride > 1 {
                    // Align i so (i + beat_offset) % stride == 0
                    let rem = (i + beat_offset).rem_euclid(stride);
                    if rem != 0 {
                        i += stride - rem;
                    }
                }
                while i <= last {
                    let time = anchor + i as f64 * period;
                    if time >= seg_start - 1e-6 && time <= seg_end + 1e-6 {
                        // The interface places its own lines with the same rounding.
                        let column = (time * rate).round() as i64 - window.start;
                        let beat_in_bar = (i + beat_offset).rem_euclid(4);
                        let is_downbeat = beat_in_bar == 0;
                        let alpha = if is_downbeat { 143 } else { 43 };
                        for x in [column, column + 1] {
                            if let Ok(x) = usize::try_from(x) {
                                fill_rect(
                                    pixels,
                                    width,
                                    height,
                                    x,
                                    0,
                                    1,
                                    height,
                                    [255, 255, 255],
                                    alpha,
                                );
                            }
                        }
                        if (0..width as i64).contains(&column) && grid_labels.len() < width / 25 {
                            let global_beat = if seg_idx == 0 {
                                i + beat_offset
                            } else {
                                cumulative_beats + (i - seg_first_index) + beat_offset
                            };
                            if is_downbeat && (beat_px >= 14.0 || stride >= 4) {
                                let bar_num = global_beat.div_euclid(4) + 1;
                                if bar_num > 0 {
                                    grid_labels.push(GridLabel {
                                        label: bar_num.to_string().into(),
                                        time: time as f32,
                                        downbeat: true,
                                    });
                                }
                            } else if !is_downbeat && beat_px >= 70.0 {
                                grid_labels.push(GridLabel {
                                    label: (beat_in_bar + 1).to_string().into(),
                                    time: time as f32,
                                    downbeat: false,
                                });
                            }
                        }
                    }
                    i += stride;
                }
            }
            cumulative_beats += (seg_last_index - seg_first_index + 1).max(0);
        }
    }

    // Clean 1 / 2 / 5 / 10 × 10^n time ruler ticks (precision.js:118-138).
    let ruler_ticks = compute_ruler_ticks(window_start, span, viewport_span, duration);

    DetailRender {
        pixels: buffer,
        grid_labels,
        ruler_ticks,
    }
}

fn compute_ruler_ticks(
    window_start: f64,
    span: f64,
    viewport_span: f64,
    duration: f64,
) -> Vec<RulerTick> {
    if duration <= 0.0 || span <= 0.0 {
        return Vec::new();
    }
    let raw_step = viewport_span / 6.5;
    let mag = 10.0_f64.powf(raw_step.log10().floor());
    let norm = raw_step / mag;
    let step = if norm <= 1.0 {
        mag
    } else if norm <= 2.0 {
        2.0 * mag
    } else if norm <= 5.0 {
        5.0 * mag
    } else {
        10.0 * mag
    };
    let decimals = if step < 0.01 {
        3
    } else if step < 0.1 {
        2
    } else if step < 1.0 {
        1
    } else {
        0
    };
    let first = (window_start.max(0.0) / step).ceil() * step;
    let end = (window_start + span).min(duration);
    let mut ticks = Vec::new();
    let mut t = first;
    while t <= end + 1e-6 && ticks.len() < 40 {
        ticks.push(RulerTick {
            label: format_ruler_time(t, decimals).into(),
            time: t as f32,
        });
        t += step;
    }
    ticks
}

fn format_ruler_time(seconds: f64, decimals: usize) -> String {
    let clamped = seconds.max(0.0);
    let total_secs = clamped.floor() as u64;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    if decimals == 0 {
        format!("{mins}:{secs:02}")
    } else {
        let scale = 10_u64.pow(decimals as u32);
        let total = (clamped * scale as f64).round() as u64;
        let whole = total / scale;
        let frac = total % scale;
        format!(
            "{}:{:02}.{:0width$}",
            whole / 60,
            whole % 60,
            frac,
            width = decimals
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(left: i64, rate: f32) -> DetailView {
        DetailView {
            left,
            columns: 400,
            rate,
            rows: 100,
            show_grid: true,
        }
    }

    #[test]
    fn padded_detail_reuses_render_and_refills_before_exposing_an_edge() {
        let at = |left| DetailWindow::around(view(left, 100.0), 60.0, 0);
        let cached = at(1200);

        assert!(cached.covers(at(1300), true));
        assert!(!cached.covers(at(1301), true));
        assert!(cached.covers(at(1400), false));
        assert!(!cached.covers(at(1401), false));
        assert!(!cached.covers(at(999), false));
        assert_eq!(cached.coverage(at(1500)), 300);
        assert_eq!(cached.coverage(at(3000)), 0);
    }

    #[test]
    fn detail_cache_accounts_for_grid_zoom_size_and_waveform_changes() {
        let whole = view(0, 400.0 / 60.0);
        let cached = DetailWindow::around(whole, 60.0, 0);
        assert_eq!((cached.start, cached.width), (0, 400));
        assert!(cached.covers(cached, true));
        assert!(!cached.covers(DetailWindow::around(whole, 60.0, 1), false));
        for changed in [
            DetailView {
                show_grid: false,
                ..whole
            },
            DetailView {
                rate: 20.0,
                ..whole
            },
            DetailView { rows: 99, ..whole },
            DetailView {
                columns: 398,
                ..whole
            },
        ] {
            assert!(!cached.covers(DetailWindow::around(changed, 60.0, 0), false));
        }
    }

    fn request(view: DetailView, wave: Option<Arc<DetailWave>>) -> DetailRequest {
        let duration = 10.0;
        DetailRequest {
            window: DetailWindow::around(view, duration, 0),
            peaks: Arc::default(),
            bins: (0..1000)
                .map(|index| WaveBin {
                    peak: (index % 17) as f32 / 16.0,
                    low: (index % 7) as f32 / 8.0,
                    mid: (index % 11) as f32 / 12.0,
                    high: (index % 5) as f32 / 5.0,
                })
                .collect::<Vec<_>>()
                .into(),
            bins_per_second: 100.0,
            wave,
            duration,
            segments: Arc::new([BeatSegment {
                anchor: 0.113,
                start: 0.0,
                end: duration as f32,
                period: 0.4767,
                beat: 1,
            }]),
            palette: PALETTES[0],
            look: Look::default(),
            smooth: false,
        }
    }

    fn noise() -> Arc<DetailWave> {
        let samples = (0..441_000_u32).map(|index| {
            let value = index.wrapping_mul(2_654_435_761) >> 16;
            (value as f32 / 32_768.0 - 1.0) * (index % 9_000) as f32 / 9_000.0
        });
        Arc::new(DetailWave::from_samples(samples, 44_100))
    }

    #[test]
    fn a_column_looks_the_same_from_every_window() {
        let looks = Style::ALL
            .into_iter()
            .flat_map(|style| [false, true].map(|upright| Look { style, upright }));
        for look in looks {
            for wave in [None, Some(noise())] {
                // Awkward rates, on both sides of every switch in how columns are made.
                for rate in [41.3, 99.7, 187.77, 733.1, 2399.9, 5120.0] {
                    let render = |left| {
                        let mut request = request(view(left, rate), wave.clone());
                        request.look = look;
                        (request.window, render_detail_window(&request))
                    };
                    let left = (2.0 * rate) as i64;
                    let (window, first) = render(left);
                    for shift in [1, 137, 350] {
                        let (shifted, second) = render(left + shift);
                        let offset = (shifted.start - window.start) as usize;
                        let width = window.width;
                        for (a, b) in first
                            .pixels
                            .as_slice()
                            .chunks_exact(width)
                            .zip(second.pixels.as_slice().chunks_exact(width))
                        {
                            assert!(
                                a[offset..] == b[..width - offset],
                                "{look:?} {rate} {shift}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_smooth_shape_stays_an_envelope_close_up() {
        let mut request = request(view(5000, 2000.0), Some(noise()));
        let wave = render_detail_window(&request).pixels;
        request.smooth = true;
        let smooth = render_detail_window(&request).pixels;
        let (width, height) = (request.window.width, request.window.view.rows);
        let mirrored = |pixels: &SharedPixelBuffer<Rgba8Pixel>| {
            let at = |x: usize, y: usize| pixels.as_slice()[y * width + x].a == 255;
            (0..width).all(|x| (0..height / 2).all(|y| at(x, y) == at(x, height - 1 - y)))
        };
        assert!(mirrored(&smooth) && !mirrored(&wave));
    }

    #[test]
    fn zoomed_out_bass_is_one_solid_shape_and_close_up_shows_its_cycles() {
        let samples =
            (0..441_000).map(|i| (i as f32 / 44_100.0 * 55.0 * std::f32::consts::TAU).sin());
        let wave = DetailWave::from_samples(samples, 44_100);
        let heights = |rate: f32| {
            let first = (2.0 * rate) as i64;
            (first..first + rate as i64)
                .map(|column| wave_column(&wave, column, rate, wave_share(rate)))
                .collect::<Vec<_>>()
        };
        for rate in [60.0, 255.0, 500.0] {
            assert!(
                heights(rate)
                    .iter()
                    .all(|c| c.top > 0.99 && c.bottom < -0.99),
                "{rate}"
            );
        }
        // A file may claim to be longer than its audio, which here stops at full level.
        for rate in [60.0_f32, 255.0, 2040.0] {
            let past = wave_column(&wave, (10.1 * rate) as i64, rate, wave_share(rate));
            assert_eq!(past, Column::default(), "{rate}");
        }
        let close = heights(2040.0);
        assert!(close.iter().any(|c| c.top > 0.99 && c.bottom == 0.0));
        assert!(close.iter().any(|c| c.top == 0.0 && c.bottom < -0.99));
    }

    #[test]
    fn an_attack_shows_up_in_its_own_column_and_never_before() {
        let attack = 3.217_f64;
        let first = (attack * 44_100.0).ceil() as u32;
        let samples = (0..441_000_u32).map(|index| {
            if index < first {
                0.0
            } else {
                -0.8 * (f64::from(index - first) * 0.3).cos() as f32
            }
        });
        let wave = DetailWave::from_samples(samples, 44_100);
        for rate in [60.0_f32, 250.0, 1000.0, 2560.0, 6000.0] {
            let due = (attack * f64::from(rate)).floor() as i64;
            let share = wave_share(rate);
            for column in due - 50..due {
                let column = wave_column(&wave, column, rate, share);
                assert_eq!((column.top, column.bottom), (0.0, 0.0), "{rate}");
            }
            // At most a quarter of a millisecond and one column late.
            let late = (f64::from(rate) / 4000.0).ceil() as i64 + 1;
            assert!(
                (due..=due + late).any(|c| wave_column(&wave, c, rate, share).bottom < -0.7),
                "{rate}"
            );
        }
    }

    #[test]
    fn no_zoom_drops_a_peak() {
        // Single samples, each alone in its second.
        let spikes = [
            (20_011, 0.9_f32),
            (65_432, -0.7),
            (110_250, 0.5),
            (400_123, -1.0),
        ];
        let samples = (0..441_000).map(|index| {
            spikes
                .iter()
                .find(|spike| spike.0 == index)
                .map_or(0.0, |spike| spike.1)
        });
        let wave = DetailWave::from_samples(samples, 44_100);
        for rate in [3.7_f32, 40.0, 133.3, 187.77, 733.1, 2560.0, 7000.0] {
            for (index, height) in spikes {
                let column = (f64::from(index) / 44_100.0 * f64::from(rate)) as i64;
                let found = (column - 1..=column + 3)
                    .map(|column| wave_column(&wave, column.max(0), rate, wave_share(rate)))
                    .map(|column| column.top.max(-column.bottom))
                    .fold(0.0, f32::max);
                assert!(
                    (found - height.abs()).abs() < 0.001,
                    "{rate} {index}: {found}"
                );
            }
        }
    }

    #[test]
    fn the_wave_is_filled_from_the_center_to_its_lowest_and_highest_sample() {
        // A square wave from -0.25 to 0.75, far wider than a column.
        let samples = (0..441_000).map(|index| if index % 2 == 0 { 0.75 } else { -0.25 });
        let wave = DetailWave::from_samples(samples, 44_100);
        assert_eq!(wave_share(500.0), 0.0);
        assert_eq!(wave_share(1000.0), 1.0);
        let near = |a: f32, b: f32| (a - b).abs() < 0.001;
        let column = wave_column(&wave, 5000, 1000.0, wave_share(1000.0));
        assert!(near(column.top, 0.75) && near(column.bottom, -0.25));
        let column = wave_column(&wave, 500, 100.0, wave_share(100.0));
        assert!(near(column.top, 0.75) && near(column.bottom, -0.75));

        let paint = |pixels: &mut [Rgba8Pixel], column| {
            let brush = Brush {
                look: Look::default(),
                colors: PALETTES[0].layers(),
                opacity: 1.0,
                mixed: 1.0,
                scale: FULL_SCALE,
                line: 2.0,
            };
            let mut canvas = Canvas {
                pixels,
                width: 1,
                height: 100,
            };
            brush.paint(&mut canvas, 0, column, column);
        };
        let mut pixels = vec![Rgba8Pixel::default(); 100];
        let column = wave_column(&wave, 5000, 1000.0, 1.0);
        paint(&mut pixels, column);
        let filled = |y: usize| pixels[y].a == 255;
        // The center is row 50 and full scale 47 rows, so it spans 14.75 to 61.75.
        assert!(!filled(14) && filled(15) && filled(60) && !filled(61));
        // Even a full-scale peak leaves some room.
        let mut pixels = vec![Rgba8Pixel::default(); 100];
        let full = Column {
            top: 1.0,
            bottom: -1.0,
            bands: [1.0; 3],
        };
        paint(&mut pixels, full);
        assert!(
            pixels[..3]
                .iter()
                .chain(&pixels[97..])
                .all(|pixel| pixel.a == 0)
        );
    }
}
