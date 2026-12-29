/// The middle value, the higher one of two.
pub(crate) fn median(mut values: Vec<f64>) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    values.get(values.len() / 2).copied()
}

/// The starts of all bars, and `duration` as the end of the last one. Bars that the beat
/// detector missed, in the middle or at the ends of the song, are filled in evenly.
pub(crate) fn bars(downbeats: &[f64], duration: f64) -> Vec<f64> {
    let mut found = downbeats.to_vec();
    found.retain(|time| *time < duration - 0.3);
    found.dedup_by(|time, previous| *time - *previous < 0.4);
    let Some(bar) = median(found.windows(2).map(|pair| pair[1] - pair[0]).collect()) else {
        return vec![0.0, duration];
    };
    while found[0] > bar * 0.75 {
        let time = found[0] - bar;
        found.insert(0, time.max(0.0));
    }
    let mut all = vec![found[0]];
    for &time in &found[1..] {
        let last = all[all.len() - 1];
        let missing = ((time - last) / bar).round();
        for step in 1..missing as usize {
            all.push(last + (time - last) * step as f64 / missing);
        }
        all.push(time);
    }
    while all[all.len() - 1] + bar < duration - 0.3 {
        all.push(all[all.len() - 1] + bar);
    }
    all.push(duration);
    all
}
