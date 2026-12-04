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

fn put_pixel(buf: &mut [Rgba8Pixel], width: usize, height: usize, x: usize, y: usize, rgb: [u8; 3], alpha: u8) {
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

#[derive(Clone, Copy, PartialEq)]
pub(super) struct DetailWindow {
    pub start: f64,
    pub span: f64,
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
        let padding = if span >= duration { 0.0 } else { span * 0.25 };
        Self {
            start: left - padding,
            span: span + padding * 2.0,
            viewport_span: span,
            revision,
            show_grid,
        }
    }

    pub(super) fn covers(self, desired: Self, refill: bool) -> bool {
        let left = desired.start + (desired.span - desired.viewport_span) * 0.5;
        let margin = if refill {
            (self.span - self.viewport_span) * 0.25
        } else {
            0.0
        };
        self.revision == desired.revision
            && self.show_grid == desired.show_grid
            && self.viewport_span == desired.viewport_span
            && left >= self.start + margin - 1e-6
            && left + desired.viewport_span <= self.start + self.span - margin + 1e-6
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
    let width = (1200.0 * span / window.viewport_span).round() as usize;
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

    let max_half = (height as f32 * 0.40).max(4.0);
    let has_detail = !detail_bins.is_empty() && detail_resolution > 0.0;
    let has_peaks = !peaks.is_empty() && duration > 0.0;

    if has_detail || has_peaks {
        let step = 2; // 600 crisp columns across 1200px
        let bar_w = 2;
        let cols = width / step;
        for col in 0..cols {
            let x = col * step;
            let t0 = window_start + (col as f64 / cols as f64) * span;
            let t1 = window_start + ((col + 1) as f64 / cols as f64) * span;
            if t1 < 0.0 || t0 > duration {
                continue;
            }
            let t0c = t0.clamp(0.0, duration);
            let t1c = t1.clamp(0.0, duration);
            let (peak, low, mid, high) = if has_detail {
                let first = (t0c * f64::from(detail_resolution)).floor().max(0.0) as usize;
                let last = (t1c * f64::from(detail_resolution)).ceil().max(0.0) as usize;
                let first = first.min(detail_bins.len() - 1);
                let last = last.max(first + 1).min(detail_bins.len());
                let mut p = 0.0_f32;
                let mut l = 0.0_f32;
                let mut m = 0.0_f32;
                let mut h = 0.0_f32;
                for bin in &detail_bins[first..last] {
                    p = p.max(bin.peak);
                    l = l.max(bin.low);
                    m = m.max(bin.mid);
                    h = h.max(bin.high);
                }
                (p, l, m, h)
            } else {
                let first = ((t0c / duration) * peaks.len() as f64).floor().max(0.0) as usize;
                let last = ((t1c / duration) * peaks.len() as f64).ceil().max(0.0) as usize;
                let first = first.min(peaks.len() - 1);
                let last = last.max(first + 1).min(peaks.len());
                let mut p = 0.0_f32;
                for &v in &peaks[first..last] {
                    p = p.max(v);
                }
                (p, p, 0.0, 0.0)
            };

            if pal.mono || !has_detail {
                let half = (peak.clamp(0.0, 1.0) * max_half).round().max(1.0) as usize;
                let y0 = center_y.saturating_sub(half);
                fill_rect(
                    pixels,
                    width,
                    height,
                    x,
                    y0,
                    bar_w,
                    (half * 2).max(2).min(height - y0),
                    pal.low,
                    255,
                );
            } else {
                // Legacy DJ overlap-layered 3-band formula (precision.js:72-86):
                // Draw stronger of low vs mid*0.85 behind, weaker in front, then high*0.5 core.
                let peak_h = (peak.clamp(0.0, 1.0) * max_half).round() as usize;
                if peak_h > 0 {
                    let py0 = center_y.saturating_sub(peak_h);
                    fill_rect(
                        pixels,
                        width,
                        height,
                        x,
                        py0,
                        bar_w,
                        (peak_h * 2).min(height - py0),
                        dim(pal.low, 0.45),
                        180,
                    );
                }
                let low_h = (low.clamp(0.0, 1.0) * max_half).round() as usize;
                let mid_h = ((mid * 0.88).clamp(0.0, 1.0) * max_half).round() as usize;
                let high_h = ((high * 0.54).clamp(0.0, 1.0) * max_half).round() as usize;

                let (back_h, back_col, front_h, front_col) = if low_h >= mid_h {
                    (low_h, pal.low, mid_h, pal.mid)
                } else {
                    (mid_h, pal.mid, low_h, pal.low)
                };
                if back_h > 0 {
                    let y0 = center_y.saturating_sub(back_h);
                    fill_rect(
                        pixels,
                        width,
                        height,
                        x,
                        y0,
                        bar_w,
                        (back_h * 2).min(height - y0),
                        back_col,
                        245,
                    );
                }
                if front_h > 0 {
                    let y0 = center_y.saturating_sub(front_h);
                    fill_rect(
                        pixels,
                        width,
                        height,
                        x,
                        y0,
                        bar_w,
                        (front_h * 2).min(height - y0),
                        front_col,
                        235,
                    );
                }
                if high_h > 0 {
                    let y0 = center_y.saturating_sub(high_h);
                    fill_rect(
                        pixels,
                        width,
                        height,
                        x,
                        y0,
                        bar_w,
                        (high_h * 2).min(height - y0),
                        pal.high,
                        255,
                    );
                }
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
            let beat_px = (period / span) * (width as f64 * 0.5); // logical px ~ width/2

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
                                    2,
                                    height - 42,
                                    [247, 181, 143],
                                    185,
                                );
                                // Downbeat top & bottom caps (precision.js:165-172)
                                fill_rect(
                                    pixels,
                                    width,
                                    height,
                                    x.saturating_sub(2),
                                    20,
                                    6,
                                    4,
                                    [247, 181, 143],
                                    240,
                                );
                                fill_rect(
                                    pixels,
                                    width,
                                    height,
                                    x.saturating_sub(2),
                                    height - 18,
                                    6,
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
                                    1,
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
                1,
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
}
