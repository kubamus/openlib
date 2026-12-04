use std::{
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
};

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

use super::super::{BeatSegment, GridLabel, RulerTick, WaveBin};

#[derive(Clone, Copy)]
struct Palette {
    low: [u8; 3],
    mid: [u8; 3],
    high: [u8; 3],
    mono: bool,
}

const PALETTES: [Palette; 6] = [
    // 0: Red, amber, ice
    Palette {
        low: [232, 86, 62],
        mid: [246, 174, 72],
        high: [176, 224, 255],
        mono: false,
    },
    // 1: Red, green, blue
    Palette {
        low: [232, 74, 66],
        mid: [76, 206, 124],
        high: [92, 168, 250],
        mono: false,
    },
    // 2: Blue, orange, white
    Palette {
        low: [72, 146, 250],
        mid: [246, 156, 70],
        high: [242, 244, 248],
        mono: false,
    },
    // 3: Lilac, cyan, white
    Palette {
        low: [176, 124, 248],
        mid: [82, 214, 224],
        high: [240, 244, 252],
        mono: false,
    },
    // 4: Blue
    Palette {
        low: [96, 170, 250],
        mid: [96, 170, 250],
        high: [152, 204, 255],
        mono: true,
    },
    // 5: Monochrome (OpenLib warm amber)
    Palette {
        low: [247, 181, 143],
        mid: [247, 181, 143],
        high: [255, 220, 196],
        mono: true,
    },
];

fn palette(mode: usize) -> Palette {
    PALETTES[mode.min(PALETTES.len() - 1)]
}

fn dim(rgb: [u8; 3], factor: f32) -> [u8; 3] {
    [
        (f32::from(rgb[0]) * factor).round().clamp(0.0, 255.0) as u8,
        (f32::from(rgb[1]) * factor).round().clamp(0.0, 255.0) as u8,
        (f32::from(rgb[2]) * factor).round().clamp(0.0, 255.0) as u8,
    ]
}

fn mix3(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        (f32::from(a[0]) + (f32::from(b[0]) - f32::from(a[0])) * t).round() as u8,
        (f32::from(a[1]) + (f32::from(b[1]) - f32::from(a[1])) * t).round() as u8,
        (f32::from(a[2]) + (f32::from(b[2]) - f32::from(a[2])) * t).round() as u8,
    ]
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

/// Renders a cached pair of HiDPI (played, unplayed) overview/compact waveform images.
/// Using two static images lets Slint clip the played overlay at 60+ fps with zero CPU cost.
pub(super) fn render_overview_pair(
    peaks: &[f32],
    detail_bins: &[WaveBin],
    duration: f64,
    segments: &[BeatSegment],
    mode: usize,
) -> (Image, Image) {
    let width: usize = 1200;
    let height: usize = 96;
    if peaks.is_empty() && detail_bins.is_empty() {
        return (Image::default(), Image::default());
    }
    let pal = palette(mode);
    let mut played_buf = SharedPixelBuffer::<Rgba8Pixel>::new(width as u32, height as u32);
    let mut unplayed_buf = SharedPixelBuffer::<Rgba8Pixel>::new(width as u32, height as u32);
    let played = played_buf.make_mut_slice();
    let unplayed = unplayed_buf.make_mut_slice();

    let center_y = height / 2;
    let max_half = (height as f32 * 0.44).max(2.0);
    // Crisp 2px bars with 1px gap (400 bars across 1200px).
    let step = 3;
    let bar_w = 2;
    let cols = width / step;

    for col in 0..cols {
        let x = col * step;
        let (peak, low, mid, high) = if !detail_bins.is_empty() {
            let start = col * detail_bins.len() / cols;
            let end = ((col + 1) * detail_bins.len() / cols).max(start + 1).min(detail_bins.len());
            let mut p = 0.0_f32;
            let mut l = 0.0_f32;
            let mut m = 0.0_f32;
            let mut h = 0.0_f32;
            for bin in &detail_bins[start..end] {
                p = p.max(bin.peak);
                l = l.max(bin.low);
                m = m.max(bin.mid);
                h = h.max(bin.high);
            }
            (p, l, m, h)
        } else {
            let start = col * peaks.len() / cols;
            let end = ((col + 1) * peaks.len() / cols).max(start + 1).min(peaks.len());
            let mut p = 0.0_f32;
            for &v in &peaks[start..end] {
                p = p.max(v);
            }
            (p, p, 0.0, 0.0)
        };

        let half = (peak.clamp(0.0, 1.0) * max_half).round().max(1.0) as usize;
        let y0 = center_y.saturating_sub(half);
        let h_px = (half * 2).max(2).min(height - y0);

        if pal.mono || detail_bins.is_empty() {
            fill_rect(played, width, height, x, y0, bar_w, h_px, pal.low, 255);
            fill_rect(unplayed, width, height, x, y0, bar_w, h_px, dim(pal.low, 0.56), 255);
        } else {
            let sum = (low + mid + high).max(0.001);
            let low_frac = low / sum;
            let mid_frac = (low + mid) / sum;
            // Outer tip: high, middle: mid, inner core: low (legacy overview 3-band mix).
            let blended = mix3(mix3(pal.low, pal.mid, mid / (low + mid).max(0.001)), pal.high, high / sum);
            fill_rect(played, width, height, x, y0, bar_w, h_px, blended, 255);
            fill_rect(unplayed, width, height, x, y0, bar_w, h_px, dim(blended, 0.56), 255);

            let mid_half = (half as f32 * mid_frac).round() as usize;
            if mid_half > 0 {
                let my0 = center_y.saturating_sub(mid_half);
                let mh = (mid_half * 2).min(height - my0);
                fill_rect(played, width, height, x, my0, bar_w, mh, pal.mid, 220);
                fill_rect(unplayed, width, height, x, my0, bar_w, mh, dim(pal.mid, 0.56), 220);
            }
            let low_half = (half as f32 * low_frac).round() as usize;
            if low_half > 0 {
                let ly0 = center_y.saturating_sub(low_half);
                let lh = (low_half * 2).min(height - ly0);
                fill_rect(played, width, height, x, ly0, bar_w, lh, pal.low, 240);
                fill_rect(unplayed, width, height, x, ly0, bar_w, lh, dim(pal.low, 0.56), 240);
            }
        }
    }

    // Subtle compact beatgrid anchor ticks along the bottom (legacy parity: app.js:3379-3384).
    if duration > 0.0 && !segments.is_empty() {
        for seg in segments {
            let x = ((f64::from(seg.anchor) / duration) * width as f64).round() as usize;
            if x < width {
                fill_rect(played, width, height, x, height - 10, 2, 10, [247, 181, 143], 220);
                fill_rect(unplayed, width, height, x, height - 10, 2, 10, [247, 181, 143], 150);
            }
        }
    }

    (
        Image::from_rgba8(played_buf),
        Image::from_rgba8(unplayed_buf),
    )
}

pub(super) struct DetailRender {
    pub pixels: SharedPixelBuffer<Rgba8Pixel>,
    pub grid_labels: Vec<GridLabel>,
    pub ruler_ticks: Vec<RulerTick>,
}

const DETAIL_VIEWPORT_WIDTH: usize = 2400;
const DETAIL_PADDING: usize = DETAIL_VIEWPORT_WIDTH / 4;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct DetailWindow {
    pub start: f64,
    pub span: f64,
    start_column: i64,
    width: usize,
    viewport_start: f64,
    viewport_span: f64,
    revision: u64,
    show_grid: bool,
}

impl DetailWindow {
    pub(super) fn around(
        left: f64,
        span: f64,
        duration: f64,
        revision: u64,
        show_grid: bool,
    ) -> Self {
        let padding = if span >= duration { 0 } else { DETAIL_PADDING };
        let column_span = span / DETAIL_VIEWPORT_WIDTH as f64;
        // Every refill uses the same sampling grid for this zoom level.
        let start_column = (left / column_span).round() as i64 - padding as i64;
        let width = DETAIL_VIEWPORT_WIDTH + padding * 2;
        Self {
            start: start_column as f64 * column_span,
            span: width as f64 * column_span,
            start_column,
            width,
            viewport_start: left,
            viewport_span: span,
            revision,
            show_grid,
        }
    }

    pub(super) fn covers(self, desired: Self, refill: bool) -> bool {
        let left = desired.viewport_start;
        let margin = if refill {
            (self.span - self.viewport_span) * 0.25
        } else {
            0.0
        };
        self.matches(desired)
            && left >= self.start + margin - 1e-6
            && left + desired.viewport_span <= self.start + self.span - margin + 1e-6
    }

    fn matches(self, other: Self) -> bool {
        self.revision == other.revision
            && self.show_grid == other.show_grid
            && self.viewport_span == other.viewport_span
    }

    pub(super) fn coverage(self, desired: Self) -> f64 {
        if !self.matches(desired) {
            return 0.0;
        }
        let start = self.start.max(desired.viewport_start);
        let end = (self.start + self.span).min(desired.viewport_start + desired.viewport_span);
        (end - start).max(0.0)
    }
}

pub(super) struct DetailRequest {
    pub window: DetailWindow,
    pub peaks: Arc<[f32]>,
    pub bins: Arc<[WaveBin]>,
    pub bins_per_second: f32,
    pub duration: f64,
    pub segments: Arc<[BeatSegment]>,
    pub palette: usize,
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

fn sample_levels(
    start: f64,
    span: f64,
    len: usize,
    levels: impl Fn(usize) -> [f32; 4],
) -> [f32; 4] {
    let last = (len - 1) as f64;
    if span <= 1.0 {
        // Bins describe intervals, so use their centers when interpolating.
        let center = (start + span * 0.5 - 0.5).clamp(0.0, last);
        let first = center.floor() as usize;
        let fraction = center.fract() as f32;
        let a = levels(first);
        let b = levels((first + 1).min(len - 1));
        return std::array::from_fn(|i| a[i] + (b[i] - a[i]) * fraction);
    }

    let first = start.floor().clamp(0.0, last) as usize;
    let end = ((start + span).ceil() as usize).clamp(first + 1, len);
    let mut peaks = levels(first);
    for index in first + 1..end {
        for (peak, level) in peaks.iter_mut().zip(levels(index)) {
            *peak = peak.max(level);
        }
    }
    peaks
}

fn draw_detail_band(
    pixels: &mut [Rgba8Pixel],
    width: usize,
    height: usize,
    x: usize,
    half: f32,
    color: [u8; 3],
    alpha: u8,
) {
    let center = height / 2;
    let whole = half.floor() as usize;
    if whole > 0 {
        fill_rect(
            pixels,
            width,
            height,
            x,
            center - whole,
            1,
            whole * 2,
            color,
            alpha,
        );
    }
    let edge_alpha = (half.fract() * f32::from(alpha)).round() as u8;
    if edge_alpha > 0 {
        put_pixel(
            pixels,
            width,
            height,
            x,
            center - whole - 1,
            color,
            edge_alpha,
        );
        put_pixel(pixels, width, height, x, center + whole, color, edge_alpha);
    }
}

/// Renders the zoomed precision waveform with true peak-max pooling, DJ overlap-layered
/// 3-band coloring, beatgrid lines and time ruler ticks. The playhead is drawn
/// separately, so a moving viewport can translate this image between renders.
fn render_detail_window(request: &DetailRequest) -> DetailRender {
    let DetailRequest {
        window,
        peaks,
        bins: detail_bins,
        bins_per_second: detail_resolution,
        duration,
        segments,
        palette: mode,
    } = request;
    let duration = *duration;
    let detail_resolution = *detail_resolution;
    let window_start = window.start;
    let span = window.span;
    let width = window.width;
    let height: usize = 220;
    let pal = palette(*mode);
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(width as u32, height as u32);
    let pixels = buffer.make_mut_slice();

    // Subtle center baseline
    let center_y = height / 2;
    fill_rect(
        pixels,
        width,
        height,
        0,
        center_y,
        width,
        1,
        [58, 56, 52],
        140,
    );

    let max_half = height as f32 * 0.40;
    let has_detail = !detail_bins.is_empty() && detail_resolution > 0.0;
    let has_peaks = !peaks.is_empty() && duration > 0.0;

    if has_detail || has_peaks {
        let column_span = window.viewport_span / DETAIL_VIEWPORT_WIDTH as f64;
        let bins_per_second = if has_detail {
            f64::from(detail_resolution)
        } else {
            peaks.len() as f64 / duration
        };
        let bin_span = column_span * bins_per_second;
        for x in 0..width {
            // Derive the sample from the absolute column index so overlapping
            // windows produce identical pixels, even at fractional bin boundaries.
            let column = window.start_column + x as i64;
            let time = column as f64 * column_span;
            if time + column_span <= 0.0 || time >= duration {
                continue;
            }
            let start_bin = column as f64 * bin_span;
            let [peak, low, mid, high] = if has_detail {
                sample_levels(start_bin, bin_span, detail_bins.len(), |index| {
                    let bin = &detail_bins[index];
                    [bin.peak, bin.low, bin.mid, bin.high]
                })
            } else {
                sample_levels(start_bin, bin_span, peaks.len(), |index| {
                    [peaks[index], 0.0, 0.0, 0.0]
                })
            };

            let peak_h = peak.clamp(0.0, 1.0) * max_half;
            if pal.mono || !has_detail {
                draw_detail_band(pixels, width, height, x, peak_h.max(1.0), pal.low, 255);
            } else {
                // Draw the stronger low/mid band behind the weaker band,
                // with the high band at the core.
                let low_h = low.clamp(0.0, 1.0) * max_half;
                let mid_h = (mid * 0.88).clamp(0.0, 1.0) * max_half;
                let high_h = (high * 0.54).clamp(0.0, 1.0) * max_half;
                let (back_h, back_color, front_h, front_color) = if low_h >= mid_h {
                    (low_h, pal.low, mid_h, pal.mid)
                } else {
                    (mid_h, pal.mid, low_h, pal.low)
                };
                draw_detail_band(pixels, width, height, x, peak_h, dim(pal.low, 0.45), 180);
                draw_detail_band(pixels, width, height, x, back_h, back_color, 245);
                draw_detail_band(pixels, width, height, x, front_h, front_color, 235);
                draw_detail_band(pixels, width, height, x, high_h, pal.high, 255);
            }
        }
    }

    // Beatgrid lines, downbeat caps, cumulative multi-tempo bar numbers & beat numbers.
    let mut grid_labels = Vec::new();
    if window.show_grid && !segments.is_empty() {
        let mut cumulative_beats: i64 = 0;
        let win_end = window_start + span;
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
            let beat_px = (period / window.viewport_span) * 600.0;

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

            let vis_start = seg_start.max(window_start);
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
                        let frac = ((time - window_start) / span) as f32;
                        let x = (frac * width as f32).round() as usize;
                        let beat_in_bar = (i + beat_offset).rem_euclid(4);
                        let is_downbeat = beat_in_bar == 0;
                        if x < width {
                            if is_downbeat {
                                fill_rect(
                                    pixels,
                                    width,
                                    height,
                                    x,
                                    24,
                                    4,
                                    height - 42,
                                    [247, 181, 143],
                                    185,
                                );
                                // Downbeat top & bottom caps (precision.js:165-172)
                                fill_rect(
                                    pixels,
                                    width,
                                    height,
                                    x.saturating_sub(4),
                                    20,
                                    12,
                                    4,
                                    [247, 181, 143],
                                    240,
                                );
                                fill_rect(
                                    pixels,
                                    width,
                                    height,
                                    x.saturating_sub(4),
                                    height - 18,
                                    12,
                                    4,
                                    [247, 181, 143],
                                    240,
                                );
                            } else {
                                fill_rect(
                                    pixels,
                                    width,
                                    height,
                                    x,
                                    28,
                                    2,
                                    height - 48,
                                    [245, 239, 229],
                                    72,
                                );
                            }
                        }
                        if (0.0..1.0).contains(&frac) && grid_labels.len() < width / 25 {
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
                                        fraction: frac,
                                        downbeat: true,
                                    });
                                }
                            } else if !is_downbeat && beat_px >= 32.0 {
                                grid_labels.push(GridLabel {
                                    label: (beat_in_bar + 1).to_string().into(),
                                    fraction: frac,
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
    let ruler_ticks = compute_ruler_ticks(window_start, span, window.viewport_span, duration);
    // Draw small ruler tick marks along bottom edge of waveform buffer.
    for tick in &ruler_ticks {
        let x = (tick.fraction * width as f32).round() as usize;
        if x < width {
            fill_rect(
                pixels,
                width,
                height,
                x,
                height - 14,
                2,
                14,
                [183, 175, 162],
                140,
            );
        }
    }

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
    while t <= end + 1e-6 && ticks.len() < 20 {
        let frac = ((t - window_start) / span) as f32;
        if (0.0..1.0).contains(&frac) {
            ticks.push(RulerTick {
                label: format_ruler_time(t, decimals).into(),
                fraction: frac,
            });
        }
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

    #[test]
    fn padded_detail_reuses_render_and_refills_before_exposing_an_edge() {
        let at = |left| DetailWindow::around(left, 4.0, 60.0, 0, true);
        let cached = at(12.0);

        assert!(cached.covers(at(12.5), true));
        assert!(!cached.covers(at(12.9), true));
        assert!(cached.covers(at(12.9), false));
        assert!(!cached.covers(at(13.1), false));
        assert!(!cached.covers(at(10.9), false));
    }

    #[test]
    fn detail_cache_accounts_for_grid_zoom_and_waveform_changes() {
        let cached = DetailWindow::around(0.0, 60.0, 60.0, 0, true);
        assert_eq!(cached.span, 60.0);
        assert!(cached.covers(cached, true));
        for request in [
            DetailWindow::around(0.0, 60.0, 60.0, 1, true),
            DetailWindow::around(0.0, 60.0, 60.0, 0, false),
            DetailWindow::around(0.0, 32.0, 60.0, 0, true),
        ] {
            assert!(!cached.covers(request, false));
        }
    }

    #[test]
    fn overlapping_detail_renders_keep_the_same_waveform_pixels() {
        let duration = 10.0;
        let bins = (0..1000)
            .map(|index| WaveBin {
                peak: (index % 17) as f32 / 16.0,
                low: (index % 7) as f32 / 8.0,
                mid: (index % 11) as f32 / 12.0,
                high: (index % 5) as f32 / 5.0,
            })
            .collect::<Vec<_>>()
            .into();
        let mut request = DetailRequest {
            window: DetailWindow::around(2.013, 2.0, duration, 0, false),
            peaks: Arc::default(),
            bins,
            bins_per_second: 100.0,
            duration,
            segments: Arc::default(),
            palette: 0,
        };
        let first = render_detail_window(&request);
        let first_window = request.window;
        request.window = DetailWindow::around(3.127, 2.0, duration, 0, false);
        let second = render_detail_window(&request);
        let width = first_window.width;
        let offset = (request.window.start_column - first_window.start_column) as usize;

        // Exclude the ruler, which is painted over the raster at its bottom edge.
        for (a, b) in first
            .pixels
            .as_slice()
            .chunks_exact(width)
            .zip(second.pixels.as_slice().chunks_exact(width))
            .take(first.pixels.height() as usize - 14)
        {
            assert_eq!(a[offset..], b[..width - offset]);
        }
    }
}
