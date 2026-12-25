use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Sender},
    },
    thread::{self, JoinHandle},
};

use openlib::DetailWave;

/// Decodes the loaded track in the background for the zoomed-in waveform. Asking for
/// another track stops the one being decoded.
pub(super) struct WaveLoader {
    wanted: Arc<AtomicU64>,
    jobs: Option<Sender<(u64, PathBuf)>>,
    worker: Option<JoinHandle<()>>,
}

impl WaveLoader {
    pub(super) fn start(publish: impl Fn(u64, DetailWave) + Send + 'static) -> Self {
        let wanted = Arc::new(AtomicU64::new(0));
        let (jobs, inbox) = mpsc::channel::<(u64, PathBuf)>();
        let current = Arc::clone(&wanted);
        let worker = thread::Builder::new()
            .name("openlib-detail-decoder".into())
            .spawn(move || {
                for (generation, path) in inbox {
                    let wanted = || current.load(Ordering::Relaxed) == generation;
                    if !wanted() {
                        continue;
                    }
                    match DetailWave::read(&path, &wanted) {
                        Ok(Some(wave)) if wanted() => publish(generation, wave),
                        Ok(_) => {}
                        // The saved waveform stays in place.
                        Err(error) => eprintln!("Could not read the detailed waveform. {error:#}"),
                    }
                }
            })
            .map_err(|error| eprintln!("Could not start the waveform decoder. {error}"))
            .ok();
        Self {
            wanted,
            jobs: Some(jobs),
            worker,
        }
    }

    pub(super) fn load(&self, generation: u64, path: PathBuf) {
        self.wanted.store(generation, Ordering::Relaxed);
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send((generation, path));
        }
    }

    pub(super) fn cancel(&self) {
        self.wanted.store(u64::MAX, Ordering::Relaxed);
    }
}

impl Drop for WaveLoader {
    fn drop(&mut self) {
        self.cancel();
        self.jobs.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn silence(seconds: u32) -> anyhow::Result<tempfile::NamedTempFile> {
        use std::io::Write;
        let bytes = seconds * 88_200;
        let mut file = tempfile::Builder::new().suffix(".wav").tempfile()?;
        file.write_all(b"RIFF")?;
        file.write_all(&(bytes + 36).to_le_bytes())?;
        file.write_all(b"WAVEfmt ")?;
        for field in [16, 0x1_0001, 44_100, 88_200, 0x10_0002_u32] {
            file.write_all(&field.to_le_bytes())?;
        }
        file.write_all(b"data")?;
        file.write_all(&bytes.to_le_bytes())?;
        file.write_all(&vec![0; bytes as usize])?;
        Ok(file)
    }

    #[test]
    fn only_the_last_track_asked_for_is_published() -> anyhow::Result<()> {
        let (publish, published) = mpsc::channel();
        let loader = WaveLoader::start(move |generation, wave| {
            let _ = publish.send((generation, wave.extremes().len()));
        });
        let (long, short) = (silence(600)?, silence(1)?);
        loader.load(1, long.path().into());
        loader.load(2, long.path().into());
        loader.load(3, short.path().into());
        assert_eq!(published.recv_timeout(Duration::from_secs(20))?, (3, 4000));
        loader.load(4, long.path().into());
        loader.cancel();
        drop(loader);
        assert!(published.recv().is_err());
        Ok(())
    }
}
