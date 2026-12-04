use serde_json::{Value, json};

const SEARCH_SECONDS: f64 = 0.045;
const MAX_SHIFT: f64 = 0.018;

/// Refine a straight grid only when percussion agrees on a small global shift.
/// The neural grid supplies the beat number, tempo and bar phase.
pub(super) fn refine(grid: &mut Value, audio: &[f32], rate: f64) {
    let Some([marker]) = grid.as_array_mut().map(Vec::as_mut_slice) else {
        return;
    };
    let Some(anchor) = marker["time"].as_f64() else {
        return;
    };
    let Some(bpm) = marker["bpm"].as_f64().filter(|bpm| *bpm > 0.0) else {
        return;
    };
    if let Some(shift) = phase_shift(audio, rate, anchor, 60.0 / bpm) {
        marker["time"] = json!((anchor + shift).max(0.0));
    }
}

fn phase_shift(audio: &[f32], rate: f64, anchor: f64, period: f64) -> Option<f64> {
    let stride = (rate * 0.002).round() as usize;
    if stride < 2 || period <= SEARCH_SECONDS * 2.0 {
        return None;
    }
    let hop = stride as f64 / rate;
    let width = (SEARCH_SECONDS / hop).round() as usize;
    let alpha = (1.0 - (-std::f64::consts::TAU * 130.0 / rate).exp()) as f32;
    let mut low = 0.0;
    let mut previous = 0.0;
    let onset: Vec<_> = audio
        .chunks_exact(stride)
        .map(|samples| {
            let power = samples
                .iter()
                .map(|&sample| {
                    low += alpha * (sample - low);
                    low * low
                })
                .sum::<f32>()
                / stride as f32;
            let strength = (power - previous).max(0.0);
            previous += 0.35 * (power - previous);
            strength
        })
        .collect();
    let span = onset.len() as f64 * hop;
    if span < 20.0 {
        return None;
    }
    let first = ((SEARCH_SECONDS - anchor) / period).ceil() as i64;
    let last = ((span - SEARCH_SECONDS - hop - anchor) / period).floor() as i64;
    let mut peaks = Vec::new();
    for beat in first..=last {
        let time = (beat as f64).mul_add(period, anchor);
        let center = (time / hop).round() as usize;
        if center < width || center + width >= onset.len() {
            continue;
        }
        let start = center - width;
        let window = &onset[start..=center + width];
        let (index, &peak) = window
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))?;
        let mean = window.iter().sum::<f32>() / window.len() as f32;
        if peak > 1e-7 && peak > 2.5 * mean {
            peaks.push((time, (start + index) as f64 * hop + hop / 2.0 - time, peak));
        }
    }
    if peaks.len() < 16 {
        return None;
    }
    // Discard the faint half of detected attacks so pads and tails do not
    // count equally with clear percussion when calculating phase agreement.
    let mut strengths: Vec<_> = peaks.iter().map(|entry| entry.2).collect();
    let middle = strengths.len() / 2;
    let floor = *strengths.select_nth_unstable_by(middle, f32::total_cmp).1;
    peaks.retain(|entry| entry.2 >= floor);
    let mut offsets: Vec<_> = peaks.iter().map(|entry| entry.1).collect();
    let middle = offsets.len() / 2;
    let shift = *offsets.select_nth_unstable_by(middle, f64::total_cmp).1;
    if shift.abs() > MAX_SHIFT {
        return None;
    }
    let agrees = |entry: &&(f64, f64, f32)| (entry.1 - shift).abs() <= 0.012;
    let mut supporters = peaks.iter().filter(agrees);
    let first = supporters.next()?.0;
    let last = supporters.next_back()?.0;
    ((last - first) >= 16.0 && 4 * peaks.iter().filter(agrees).count() >= 3 * peaks.len())
        .then_some(shift)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shifts_toward_repeating_kicks_but_ignores_offbeat_fill() {
        let rate = 8_000.0;
        let mut audio = vec![0.0; 24 * rate as usize];
        for beat in 0..47 {
            let start = (rate * (f64::from(beat) * 0.5 + 0.11)) as usize;
            for index in 0..180 {
                audio[start + index] = (index as f32 * 0.077).sin();
            }
        }
        let found = phase_shift(&audio, rate, 0.10, 0.5).expect("coherent kicks");
        assert!((0.006..=0.018).contains(&found), "{found}");
        assert!(phase_shift(&audio, rate, 0.35, 0.5).is_none());
    }
}
