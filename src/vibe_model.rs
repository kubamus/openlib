//! The model file behind vibes: LAION CLAP's audio encoder, fetched when the user asks.
//! The download goes through the system's curl, and nothing is installed unless its size and
//! SHA-256 are the ones written here.

use anyhow::{Context, Result, anyhow, bail, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Child, ExitStatus, Stdio},
    thread,
    time::Duration,
};

/// Bytes.
pub const SIZE: u64 = 281_749_092;
pub const SHA256: &str = "3ecc72d27740e2a09ced20cf22fd6244122e5e506008763a0f368b3b4ff6eac8";

const URL: &str = "https://huggingface.co/Xenova/larger_clap_music_and_speech/resolve/\
                   e9fd5ac1dbf3280936a7fc3ec8a020453ff184db/onnx/audio_model.onnx";
const NAME: &str = "clap-music-1.onnx";
const PARTIAL: &str = "clap-music-1.onnx.partial-";
/// Left free on the disk besides the file.
const SPARE: u64 = 100 * 1024 * 1024;
const DAMAGED: &str = "The downloaded file is damaged. Try again.";

pub struct VibeModel {
    folder: PathBuf,
    // Fields so that tests can stand in a small file and a stub for curl.
    curl: PathBuf,
    size: u64,
    sha256: String,
}

impl VibeModel {
    pub fn new(data: &Path) -> Self {
        Self {
            folder: data.join("Models"),
            #[cfg(not(windows))]
            curl: PathBuf::from("/usr/bin/curl"),
            #[cfg(windows)]
            curl: crate::platform::system_folder().join("curl.exe"),
            size: SIZE,
            sha256: SHA256.into(),
        }
    }

    pub fn path(&self) -> PathBuf {
        self.folder.join(NAME)
    }

    /// Cheap: looks at the size only. The content is checked before it is run.
    pub fn installed(&self) -> bool {
        fs::metadata(self.path()).is_ok_and(|file| file.is_file() && file.len() == self.size)
    }

    /// Fetches the file unless a good one is there. `Ok(false)` if `wanted` turned false.
    /// `progress` is told the bytes received and the bytes expected.
    pub fn download(&self, wanted: &dyn Fn() -> bool, progress: &dyn Fn(u64, u64)) -> Result<bool> {
        fs::create_dir_all(&self.folder).context("Could not create the folder for the model.")?;
        // A crash leaves its partial file behind.
        self.remove_partials()?;
        if self.installed() && self.intact(&self.path(), wanted)? {
            return Ok(true);
        }
        if !wanted() {
            return Ok(false);
        }
        self.check_space(free_space(&self.folder))?;

        // Readable by its owner only, and deleted unless it is renamed into place.
        let partial = tempfile::Builder::new()
            .prefix(PARTIAL)
            .tempfile_in(&self.folder)
            .context("Could not write into the folder for the model.")?;
        if !self.fetch(partial.as_file(), wanted, progress)? {
            return Ok(false);
        }
        let length = partial.as_file().metadata()?.len();
        ensure!(length == self.size, DAMAGED);
        let intact = self.intact(partial.path(), wanted)?;
        if !wanted() {
            return Ok(false);
        }
        ensure!(intact, DAMAGED);
        partial
            .as_file()
            .sync_all()
            .context("Could not save the model.")?;
        partial
            .persist(self.path())
            .context("Could not save the model.")?;
        Ok(true)
    }

    pub fn remove(&self) -> Result<()> {
        crate::audio::vibe::release();
        match fs::remove_file(self.path()) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                Err(error).context("Could not remove the model.")
            }
            _ => self.remove_partials(),
        }
    }

    fn remove_partials(&self) -> Result<()> {
        let entries = match fs::read_dir(&self.folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            entries => entries.context("Could not look into the folder for the model.")?,
        };
        for entry in entries {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with(PARTIAL) {
                fs::remove_file(entry.path())
                    .context("Could not remove an unfinished download.")?;
            }
        }
        Ok(())
    }

    /// Where the free space cannot be learned, a full disk still stops the download.
    fn check_space(&self, free: Option<u64>) -> Result<()> {
        let needed = self.size + SPARE;
        if let Some(free) = free.filter(|free| *free < needed) {
            bail!(
                "Not enough free space for the model: {} MB are needed and {} MB are free. \
                 Free some space and try again.",
                needed.div_ceil(1_000_000),
                free / 1_000_000
            );
        }
        Ok(())
    }

    /// Whether `path` holds the expected content. False also when no longer wanted.
    fn intact(&self, path: &Path, wanted: &dyn Fn() -> bool) -> Result<bool> {
        let mut file = File::open(path).context("Could not read the model file.")?;
        let mut hash = Sha256::new();
        let mut chunk = vec![0; 1 << 20];
        loop {
            if !wanted() {
                return Ok(false);
            }
            let read = file
                .read(&mut chunk)
                .context("Could not read the model file.")?;
            if read == 0 {
                return Ok(format!("{:x}", hash.finalize()) == self.sha256);
            }
            hash.update(&chunk[..read]);
        }
    }

    /// Runs curl into `target`. `Ok(false)` if cancelled.
    fn fetch(
        &self,
        target: &File,
        wanted: &dyn Fn() -> bool,
        progress: &dyn Fn(u64, u64),
    ) -> Result<bool> {
        let child = crate::platform::command(&self.curl)
            // First, so that no curlrc is read.
            .arg("-q")
            .args(["--silent", "--fail", "--location", "--max-redirs", "5"])
            .args(["--proto", "=https", "--proto-redir", "=https"])
            .args(["--connect-timeout", "30"])
            // Under 1 kB/s for a minute is a stall.
            .args(["--speed-limit", "1024", "--speed-time", "60"])
            .args(["--max-filesize", &self.size.to_string()])
            .args(["--user-agent", "OpenLib", URL])
            .stdin(Stdio::null())
            .stdout(target.try_clone()?)
            .stderr(Stdio::null())
            .spawn()
            .context("Could not start the download.")?;
        let mut child = Reaped(child);
        loop {
            let status = child.0.try_wait().context("The download stopped.")?;
            if !wanted() {
                return Ok(false);
            }
            let received = target.metadata()?.len();
            // curl's own cap needs the server to say the size beforehand.
            ensure!(received <= self.size, DAMAGED);
            progress(received, self.size);
            match status {
                Some(status) if status.success() => return Ok(true),
                Some(status) => return Err(failure(status)),
                None => thread::sleep(Duration::from_millis(50)),
            }
        }
    }
}

/// Stops the process and collects it, however the download ends.
struct Reaped(Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn failure(status: ExitStatus) -> anyhow::Error {
    // The exit codes are listed at the end of `man curl`.
    anyhow!(match status.code() {
        Some(5 | 6 | 7) => "Could not connect to the download server. Check your connection.",
        Some(18 | 28 | 52 | 55 | 56) => "The connection was lost or too slow. Try again.",
        Some(22 | 47) => "The download server refused the request. Try again later.",
        Some(23) => "Could not write the file. Check that the disk has free space.",
        Some(35 | 60) => "A secure connection to the download server could not be made.",
        Some(63) => DAMAGED,
        _ => "The download failed. Try again.",
    })
}

#[cfg(windows)]
use crate::platform::free_space;

/// Bytes free on the disk that holds `folder`.
#[cfg(not(windows))]
fn free_space(folder: &Path) -> Option<u64> {
    let output = std::process::Command::new("/bin/df")
        .args(["-P", "-k"])
        .arg(folder)
        .stdin(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    available(&String::from_utf8_lossy(&output.stdout))
}

/// The fourth column of `df -P -k`. Names with spaces come before it and after it, so it is
/// found by the percentage that follows.
#[cfg(not(windows))]
fn available(report: &str) -> Option<u64> {
    let fields: Vec<&str> = report.lines().nth(1)?.split_whitespace().collect();
    let capacity = fields.iter().position(|field| field.ends_with('%'))?;
    let kilobytes: u64 = fields.get(capacity.checked_sub(1)?)?.parse().ok()?;
    kilobytes.checked_mul(1024)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, time::Instant};

    const GOOD: &str = "a model";

    #[cfg(unix)]
    fn program(folder: &Path, script: &str) -> Result<PathBuf> {
        use std::os::unix::fs::PermissionsExt;

        let program = folder.join("curl");
        fs::write(&program, format!("#!/bin/sh\n{script}\n"))?;
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700))?;
        Ok(program)
    }

    /// The same few shell commands as a batch file.
    #[cfg(windows)]
    fn program(folder: &Path, script: &str) -> Result<PathBuf> {
        let mut lines = vec!["@echo off".to_owned()];
        for step in script.split("; ") {
            lines.push(if let Some(text) = step.strip_prefix("printf ") {
                format!("<nul set /p \"={}\"", text.trim_matches('\''))
            } else if let Some(seconds) = step.strip_prefix("exec sleep ") {
                format!("ping -n {seconds} 127.0.0.1 >nul")
            } else {
                let code = step.strip_prefix("exit ").context("There is no such step.")?;
                format!("exit /b {code}")
            });
        }
        // Without input `set` fails, although it has written its text.
        lines.push("exit /b 0".into());
        let program = folder.join("curl.cmd");
        fs::write(&program, lines.join("\r\n"))?;
        Ok(program)
    }

    /// A model of seven bytes, fetched by a script that stands in for curl.
    fn stub(folder: &Path, script: &str) -> Result<VibeModel> {
        let curl = program(folder, script)?;
        Ok(VibeModel {
            curl,
            size: GOOD.len() as u64,
            sha256: format!("{:x}", Sha256::digest(GOOD)),
            ..VibeModel::new(folder)
        })
    }

    fn files(model: &VibeModel) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&model.folder)
            .into_iter()
            .flatten()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn fails(script: &str) -> Result<String> {
        let folder = tempfile::tempdir()?;
        let model = stub(folder.path(), script)?;
        let error = model
            .download(&|| true, &|_, _| {})
            .err()
            .context("It was accepted.")?;
        assert!(!model.installed());
        assert!(files(&model).is_empty(), "{:?}", files(&model));
        Ok(error.to_string())
    }

    #[test]
    fn installs_a_good_file_and_clears_what_a_crash_left() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let model = stub(folder.path(), "printf 'a model'")?;
        fs::create_dir_all(&model.folder)?;
        fs::write(model.folder.join(format!("{PARTIAL}old")), "half")?;
        let seen = Cell::new((0, 0));
        assert!(model.download(&|| true, &|done, all| seen.set((done, all)))?);
        assert_eq!(seen.get(), (7, 7));
        assert!(model.installed());
        assert_eq!(fs::read_to_string(model.path())?, GOOD);
        assert_eq!(files(&model), [NAME]);
        model.remove()?;
        model.remove()?;
        assert!(!model.installed() && files(&model).is_empty());
        Ok(())
    }

    #[test]
    fn never_installs_what_does_not_match() -> Result<()> {
        assert_eq!(fails("printf 'a fraud'")?, DAMAGED);
        assert_eq!(fails("printf 'a mod'")?, DAMAGED);
        assert_eq!(fails("printf 'a model and more'")?, DAMAGED);
        // Too large while still arriving.
        assert_eq!(fails("printf 'a model and more'; exec sleep 30")?, DAMAGED);
        Ok(())
    }

    #[test]
    fn says_in_plain_words_why_curl_gave_up() -> Result<()> {
        assert!(fails("exit 6")?.starts_with("Could not connect"));
        assert!(fails("printf 'a m'; exit 56")?.starts_with("The connection was lost"));
        assert!(fails("exit 22")?.contains("refused"));
        assert!(fails("exit 23")?.contains("free space"));
        Ok(())
    }

    #[test]
    fn cancelling_stops_curl_and_deletes_the_partial_file() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let model = stub(folder.path(), "printf 'a m'; exec sleep 30")?;
        let cancel = Cell::new(false);
        let started = Instant::now();
        let done = model.download(&|| !cancel.get(), &|received, _| {
            cancel.set(received > 0);
        })?;
        assert!(!done && started.elapsed() < Duration::from_secs(10));
        assert!(files(&model).is_empty(), "{:?}", files(&model));
        Ok(())
    }

    #[test]
    fn a_good_file_is_left_alone_and_a_bad_one_stays_until_a_good_one_arrives() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let model = stub(folder.path(), "exit 6")?;
        fs::create_dir_all(&model.folder)?;
        fs::write(model.path(), GOOD)?;
        assert!(model.download(&|| true, &|_, _| {})?);
        assert_eq!(fs::read_to_string(model.path())?, GOOD);
        // The right size and the wrong content: fetched again, but kept if that fails.
        fs::write(model.path(), "a fraud")?;
        assert!(model.download(&|| true, &|_, _| {}).is_err());
        assert_eq!(fs::read_to_string(model.path())?, "a fraud");
        let model = stub(folder.path(), "printf 'a model'")?;
        assert!(model.download(&|| true, &|_, _| {})?);
        assert_eq!(fs::read_to_string(model.path())?, GOOD);
        Ok(())
    }

    #[test]
    fn says_when_the_disk_is_too_full() -> Result<()> {
        let model = VibeModel::new(Path::new("/nowhere"));
        let error = model.check_space(Some(200_000_000)).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("387 MB are needed and 200 MB are free"),
            "{error}"
        );
        model.check_space(Some(400_000_000))?;
        model.check_space(None)?;
        #[cfg(not(windows))]
        {
            let report = "Filesystem 1024-blocks Used Available Capacity Mounted on\n\
                          //me@server/My Music 1000 400 600 40% /Volumes/My Music\n";
            assert_eq!(available(report), Some(600 * 1024));
        }
        assert!(free_space(Path::new("/")).is_some_and(|free| free > 0));
        Ok(())
    }

    /// `cargo test --release --lib vibe_model::tests::really_downloads -- --ignored --nocapture`
    #[test]
    #[ignore = "network, 282 MB"]
    fn really_downloads() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let model = VibeModel::new(folder.path());
        let started = Instant::now();
        assert!(model.download(&|| true, &|_, _| {})?);
        println!("downloaded in {:.1} s", started.elapsed().as_secs_f64());
        assert!(model.installed());
        assert_eq!(files(&model), [NAME]);
        Ok(())
    }
}
