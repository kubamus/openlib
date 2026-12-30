//! A track opened for the deck, read piece by piece. Its frames are those of `Region`, so
//! what is heard lies where the analysis and the waveform have it.

use super::{
    MAX_ANALYSIS_SECONDS, Region, compatibility,
    region::{ENDED, Source},
};
use anyhow::{Context, Result, ensure};
use std::path::{Path, PathBuf};
use symphonia::core::{errors::Error as DecodeError, formats::TrackType};
use tempfile::TempDir;

pub struct Playable {
    path: PathBuf,
    /// Seconds, as the file tells it. Zero if nobody knows it yet.
    pub duration: f64,
    /// Whether the file tells its length. If not, `duration` is a guess, and `length` finds out.
    pub exact: bool,
    /// Whether FFmpeg has to decode it first.
    foreign: bool,
    converted: Option<TempDir>,
    /// How far `length` has counted: where it reads on, and the ticks up to there.
    counting: Option<(Source, u64)>,
}

impl Playable {
    /// Reads no more than the beginning of the file. `known` is a length from elsewhere, for a
    /// format that only FFmpeg can read.
    pub fn open(path: &Path, known: impl FnOnce() -> Option<f64>) -> Result<Self> {
        let usable = |duration: &f64| duration.is_finite() && *duration > 0.0;
        let (duration, exact, foreign) = match Source::open(path) {
            Ok(source) => {
                let told = told_duration(&source).filter(usable);
                let duration = told
                    .or_else(|| super::metadata(path)["duration"].as_f64().filter(usable))
                    .context("The file has no playable audio.")?;
                (duration, told.is_some(), false)
            }
            Err(error) if matches!(error.downcast_ref(), Some(DecodeError::Unsupported(_))) => {
                ensure!(
                    compatibility::available(),
                    "This audio format needs FFmpeg to play. Install it and try again."
                );
                (known().filter(usable).unwrap_or(0.0), false, true)
            }
            Err(error) => return Err(error).context("This audio file could not be opened."),
        };
        Ok(Self {
            path: path.into(),
            duration,
            exact,
            foreign,
            converted: None,
            counting: None,
        })
    }

    /// Up to `count` frames from `first` on. Fewer where the track ends, `None` past it.
    /// The first call may take a while. Fails soon after `wanted` turns false.
    pub fn read(
        &mut self,
        first: u64,
        count: u32,
        wanted: &(dyn Fn() -> bool + Sync),
    ) -> Result<Option<Region>> {
        let path = self.readable(wanted)?;
        let rate = f64::from(Region::RATE);
        let (start, end) = (first as f64 / rate, (first + u64::from(count)) as f64 / rate);
        match super::read_region(&path, start, end, wanted) {
            Ok(region) => Ok(Some(region)),
            Err(error) if error.to_string() == ENDED => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Seconds up to the real end. Converts or reads the whole file, so it may take a while.
    /// `None` soon after `wanted` turns false; another call goes on from there.
    pub fn length(&mut self, wanted: &(dyn Fn() -> bool + Sync)) -> Result<Option<f64>> {
        let (mut source, mut ticks) = match self.counting.take() {
            Some(counting) => counting,
            None => {
                let source = Source::open(&self.readable(wanted)?)?;
                if let Some(told) = told_duration(&source) {
                    return Ok(Some(told));
                }
                (source, 0)
            }
        };
        let length = source.counted_duration(&mut ticks, wanted)?;
        if length.is_none() {
            self.counting = Some((source, ticks));
        }
        Ok(length)
    }

    /// The file itself, or what FFmpeg made of it.
    fn readable(&mut self, wanted: &dyn Fn() -> bool) -> Result<PathBuf> {
        if !self.foreign {
            return Ok(self.path.clone());
        }
        if self.converted.is_none() {
            let folder = tempfile::tempdir()?;
            // Only against files without an end. The length in the library may be too short.
            let seconds = MAX_ANALYSIS_SECONDS.max(self.duration.ceil() as u32 + 1);
            let wave = folder.path().join(WAVE);
            compatibility::convert_while(&self.path, &wave, seconds, compatibility::FULL, wanted)?;
            self.converted = Some(folder);
        }
        let folder = self.converted.as_ref().context("There is no converted audio.")?;
        Ok(folder.path().join(WAVE))
    }
}

const WAVE: &str = "track.wav";

fn told_duration(source: &Source) -> Option<f64> {
    let track = source.container.default_track(TrackType::Audio)?;
    if let (Some(base), Some(ticks)) = (track.time_base, track.duration) {
        return Some(ticks.get() as f64 * f64::from(base.numer.get()) / f64::from(base.denom.get()));
    }
    let rate = track.codec_params.as_ref()?.audio()?.sample_rate?;
    Some(track.num_frames? as f64 / f64::from(rate))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    /// Pieces of a track at another rate than the deck's, put together again.
    #[test]
    fn pieces_join_without_a_seam_and_stop_at_the_end() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("tone.wav");
        write_tone(&path, 48_000, 3)?;
        let mut track = Playable::open(&path, || None)?;
        assert!(track.exact && (track.duration - 3.0).abs() < 1e-6);
        let whole = track.read(0, 44_100 * 4, &|| true)?.context("no audio")?;
        assert_eq!(whole.left.len(), 44_100 * 3);
        let mut joined = Vec::new();
        while let Some(piece) = track.read(joined.len() as u64, 20_000, &|| true)? {
            joined.extend(piece.left);
        }
        assert_eq!(joined, whole.left);
        assert!(track.read(0, 100, &|| false).is_err());
        assert!(Playable::open(&folder.path().join("none.wav"), || None).is_err());
        Ok(())
    }

    #[test]
    fn a_format_of_ffmpeg_is_converted_once() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let (wave, opus) = (folder.path().join("tone.wav"), folder.path().join("tone.opus"));
        write_tone(&wave, 48_000, 3)?;
        let made = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&wave)
            .args(["-c:a", "libopus"])
            .arg(&opus)
            .status();
        if !made.is_ok_and(|status| status.success()) {
            eprintln!("Skipped: FFmpeg cannot write Opus.");
            return Ok(());
        }
        // Nothing that takes long happens while it opens: the length comes later.
        let mut track = Playable::open(&opus, || Some(2.5))?;
        assert_eq!((track.duration, track.exact), (2.5, false));
        let length = track.length(&|| true)?.context("no length")?;
        assert!((length - 3.0).abs() < 0.05, "{length}");
        assert_eq!(track.read(44_100, 100, &|| true)?.context("no audio")?.left.len(), 100);
        std::fs::remove_file(&opus)?;
        assert!(track.read(88_200, 100, &|| true)?.is_some());
        assert!(track.read(44_100 * 5, 100, &|| true)?.is_none());
        Ok(())
    }

    #[test]
    fn an_mp3_without_a_length_is_read_to_its_end() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let Some(path) = headerless_mp3(folder.path())? else {
            return Ok(());
        };
        let mut track = Playable::open(&path, || None)?;
        assert!(!track.exact && (track.duration - 30.0).abs() > 3.0, "{}", track.duration);
        let length = track.length(&|| true)?.context("no length")?;
        assert!((length - 30.0).abs() < 0.1, "{length}");
        // The noise at the very end, by the way of the transition preview too.
        let tail = track.read(44_100 * 29, 44_100, &|| true)?.context("no tail")?;
        assert!(tail.left.len() > 40_000, "{}", tail.left.len());
        assert!(tail.left.iter().any(|sample| sample.abs() > 0.05));
        // The analysis and the waveform have to cover the same time.
        let analyzed = super::super::fingerprint_samples(&path)?.2;
        assert!((analyzed - length).abs() < 0.1, "{analyzed}");
        // Counted in pieces of a hundred packets, it is the same and starts over nowhere.
        let mut pieces = 0;
        let again = loop {
            let packets = std::sync::atomic::AtomicU32::new(0);
            let few = || packets.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 100;
            pieces += 1;
            assert!(pieces < 20, "the count starts over");
            if let Some(length) = track.length(&few)? {
                break length;
            }
        };
        assert!(pieces > 5, "{pieces}");
        assert_eq!(again, length);
        Ok(())
    }

    /// 30 seconds with a variable bitrate and no word about the length: silence, then noise. `None`
    /// without FFmpeg.
    fn headerless_mp3(folder: &Path) -> Result<Option<PathBuf>> {
        let path = folder.join("variable.mp3");
        let made = Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i"])
            .arg("anoisesrc=d=10:a=0.5:r=44100,adelay=20000|20000")
            .args(["-c:a", "libmp3lame", "-q:a", "2", "-write_xing", "0"])
            .arg(&path)
            .status();
        if made.is_ok_and(|status| status.success()) {
            return Ok(Some(path));
        }
        eprintln!("Skipped: FFmpeg cannot write MP3.");
        Ok(None)
    }

    fn write_tone(path: &Path, rate: u32, seconds: u32) -> Result<()> {
        let bytes = rate * seconds * 2;
        let mut file = Vec::with_capacity(bytes as usize + 44);
        file.extend(b"RIFF");
        file.extend((bytes + 36).to_le_bytes());
        file.extend(b"WAVEfmt ");
        for field in [16, 0x1_0001, rate, rate * 2, 0x10_0002] {
            file.extend(field.to_le_bytes());
        }
        file.extend(b"data");
        file.extend(bytes.to_le_bytes());
        for index in 0..rate * seconds {
            let turn = f64::from(index) / f64::from(rate) * 440.0 * std::f64::consts::TAU;
            file.extend(((turn.sin() * 9000.0) as i16).to_le_bytes());
        }
        Ok(std::fs::write(path, file)?)
    }
}
