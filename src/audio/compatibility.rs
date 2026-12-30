use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    env,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub(super) fn probe(path: &Path, metadata: &mut Value) -> Result<()> {
    let executable = tool("ffprobe").context("FFprobe is unavailable.")?;
    let mut output = tempfile::tempfile()?;
    run(
        crate::platform::command(executable)
            .args([
                "-v",
                "error",
                "-select_streams",
                "a:0",
                "-show_entries",
                "format=duration,bit_rate:format_tags:stream=duration,sample_rate:stream_tags",
                "-of",
                "json",
            ])
            .arg(path)
            .stdout(output.try_clone()?),
        Duration::from_secs(12),
        &|| true,
    )?;
    output.seek(SeekFrom::Start(0))?;
    let result: Value = serde_json::from_reader(output.take(1024 * 1024))?;
    let stream = &result["streams"][0];
    let container = &result["format"];
    let mut tags = HashMap::new();
    for source in [stream, container] {
        if let Some(fields) = source["tags"].as_object() {
            for (field, value) in fields {
                if let Some(value) = value.as_str() {
                    tags.insert(field.to_ascii_lowercase(), value);
                }
            }
        }
    }
    let tag = |name: &str| tags.get(name).copied().filter(|value| !value.is_empty());
    for (field, aliases) in [
        ("title", &["title"][..]),
        ("artist", &["artist"]),
        ("album", &["album"]),
        ("albumArtist", &["album_artist", "albumartist"]),
        ("genre", &["genre"]),
        ("comment", &["comment", "description"]),
        ("key", &["initialkey", "key"]),
        ("composer", &["composer"]),
        ("label", &["label", "publisher"]),
        ("remixer", &["remixer"]),
        ("grouping", &["grouping"]),
    ] {
        if let Some(value) = aliases.iter().find_map(|alias| tag(alias)) {
            metadata[field] = json!(value);
        }
    }
    for (field, number) in [
        (
            "duration",
            container["duration"]
                .as_str()
                .or_else(|| stream["duration"].as_str()),
        ),
        ("sampleRate", stream["sample_rate"].as_str()),
        ("bitrate", container["bit_rate"].as_str()),
        ("bpm", tag("bpm").or_else(|| tag("tbpm"))),
        (
            "trackNumber",
            tag("track").and_then(|value| value.split('/').next()),
        ),
        (
            "year",
            tag("date")
                .or_else(|| tag("year"))
                .and_then(|value| value.get(..4)),
        ),
    ] {
        if let Some(value) = number
            .and_then(|value| value.parse::<f64>().ok())
            .filter(|value| value.is_finite())
        {
            metadata[field] = json!(value);
        }
    }
    Ok(())
}

/// Channels and sample rate.
pub(super) type Format = [&'static str; 2];
pub(super) const NARROW: Format = ["1", "11025"];
pub(super) const WIDE: Format = ["2", "22050"];
pub(super) const FULL: Format = ["2", "44100"];

pub(super) fn convert(
    path: &Path,
    output: &Path,
    seconds: u32,
    format: Format,
) -> Result<()> {
    convert_while(path, output, seconds, format, &|| true)
}

/// Converts for as long as `wanted` says so.
pub(super) fn convert_while(
    path: &Path,
    output: &Path,
    seconds: u32,
    [channels, rate]: Format,
    wanted: &dyn Fn() -> bool,
) -> Result<()> {
    let executable = tool("ffmpeg")
        .context("This audio codec needs FFmpeg for analysis. Install it and try again.")?;
    run(
        crate::platform::command(executable)
            .args(["-v", "error", "-nostdin", "-y", "-i"])
            .arg(path)
            .args(["-map", "0:a:0", "-vn", "-t"])
            .arg(seconds.to_string())
            .args(["-ac", channels, "-ar", rate, "-c:a", "pcm_s16le", "-f", "wav"])
            .arg(output)
            .stdout(Stdio::null()),
        Duration::from_secs(120),
        wanted,
    )
}

/// Whether other formats can be converted here.
#[cfg(windows)]
pub(super) fn available() -> bool {
    tool("ffmpeg").is_some()
}

fn tool(name: &str) -> Option<PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    env::split_paths(&path)
        .chain([
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
        ])
        .map(|directory| directory.join(format!("{name}{}", env::consts::EXE_SUFFIX)))
        .find(|candidate| candidate.is_file())
}

fn run(command: &mut Command, timeout: Duration, wanted: &dyn Fn() -> bool) -> Result<()> {
    let mut child = command.stdin(Stdio::null()).stderr(Stdio::null()).spawn()?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                ensure!(status.success(), "The audio converter failed ({status}).");
                return Ok(());
            }
            Ok(None) if started.elapsed() < timeout && wanted() => thread::sleep(Duration::from_millis(10)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                result?;
                ensure!(wanted(), "The conversion was cancelled.");
                bail!("The audio converter timed out.");
            }
        }
    }
}
