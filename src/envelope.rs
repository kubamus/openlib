/// Downsamples `len` waveform bins of `[peak, low, mid, high]` levels into `columns`.
///
/// Each column is `0.4 * max + 0.6 * mean` of its bins, so single transients do not
/// flatten the shape of a track. Levels are scaled so the loudest peak column is 1.
pub fn envelope(len: usize, columns: usize, bin: impl Fn(usize) -> [f32; 4]) -> Vec<[f32; 4]> {
    if len == 0 || columns == 0 {
        return Vec::new();
    }
    let mut levels: Vec<[f32; 4]> = (0..columns)
        .map(|column| {
            let start = column * len / columns;
            let end = ((column + 1) * len / columns).clamp(start + 1, len);
            blend(start..end, &bin)
        })
        .collect();
    let loudest = levels.iter().fold(0.0_f32, |top, level| top.max(level[0]));
    if loudest > 0.0 {
        for level in levels.iter_mut().flatten() {
            *level = (*level / loudest).clamp(0.0, 1.0);
        }
    }
    levels
}

/// One column of an envelope, not scaled. Silent without bins.
pub fn blend(bins: std::ops::Range<usize>, bin: impl Fn(usize) -> [f32; 4]) -> [f32; 4] {
    let count = bins.len().max(1) as f32;
    let mut max = [0.0_f32; 4];
    let mut sum = [0.0_f32; 4];
    for index in bins {
        let level = bin(index);
        for band in 0..4 {
            max[band] = max[band].max(level[band]);
            sum[band] += level[band];
        }
    }
    std::array::from_fn(|band| 0.4 * max[band] + 0.6 * sum[band] / count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_blend_max_and_mean_and_normalise_to_the_track() {
        let peaks = [0.5, 0.1, 0.2, 0.2];
        let levels = envelope(peaks.len(), 2, |i| [peaks[i], peaks[i] / 2.0, 0.0, 0.0]);
        // 0.4 * 0.5 + 0.6 * 0.3 = 0.38 is the loudest column.
        assert!((levels[0][0] - 1.0).abs() < 1e-6);
        assert!((levels[0][1] - 0.5).abs() < 1e-6);
        assert!((levels[1][0] - 0.2 / 0.38).abs() < 1e-6);
        // Fewer bins than columns repeats them.
        assert_eq!(envelope(1, 3, |_| [0.5; 4]), vec![[1.0; 4]; 3]);
        assert!(envelope(0, 3, |_| [0.0; 4]).is_empty());
    }
}
