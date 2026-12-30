use crate::platform;
use anyhow::{Context, Result, bail};
use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
};

const INSTALL_HINT: &str = "KeyMyna is not installed. Run the KeyMyna setup from OpenLib Settings.";

fn model_directory() -> Option<PathBuf> {
    if let Some(path) = env::var_os("OPENLIB_KEYMYNA_DIR").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(path));
    }

    #[cfg(target_os = "macos")]
    let data = PathBuf::from(env::var_os("HOME")?).join("Library/Application Support");
    #[cfg(windows)]
    let data = crate::platform::data_folder()?;
    #[cfg(not(any(target_os = "macos", windows)))]
    let data = if let Some(path) = env::var_os("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
        PathBuf::from(path)
    } else {
        PathBuf::from(env::var_os("HOME")?).join(".local/share")
    };

    Some(data.join("OpenLib").join("KeyMyna"))
}

fn detector() -> Option<Command> {
    if let Some(executable) =
        env::var_os("OPENLIB_KEYMYNA_COMMAND").filter(|value| !value.is_empty())
    {
        let executable = PathBuf::from(executable);
        return (executable.is_absolute() && executable.is_file())
            .then(|| platform::command(executable));
    }

    let folder = model_directory()?;
    let python = folder.join(if cfg!(windows) {
        r"venv\Scripts\python.exe"
    } else {
        "venv/bin/python"
    });
    let script = folder.join("keymyna.py");
    if !python.is_file()
        || !script.is_file()
        || [
            "keymyna-bb.pth",
            "myna-vertical/config.json",
            "myna-vertical/myna.py",
            "myna-vertical/model.safetensors",
        ]
        .iter()
        .any(|file| !folder.join(file).is_file())
    {
        return None;
    }
    let mut command = platform::command(python);
    command.arg("-B").arg(script).arg("--");
    Some(command)
}

pub(crate) fn available() -> bool {
    detector().is_some()
}

pub(crate) fn detect(path: &Path) -> Result<Option<String>> {
    let output = detector()
        .context(INSTALL_HINT)?
        .arg(path)
        .output()
        .context("Could not start KeyMyna")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.lines().last().unwrap_or_default().trim();
        if detail.is_empty() {
            bail!("KeyMyna exited with {}", output.status);
        }
        bail!(
            "KeyMyna failed: {}",
            detail.chars().take(400).collect::<String>()
        );
    }
    let response = String::from_utf8(output.stdout).context("KeyMyna returned invalid text")?;
    let Some(key) = response.lines().rfind(|line| !line.trim().is_empty()) else {
        return Ok(None);
    };
    let (tonic, scale) = key
        .trim()
        .split_once(' ')
        .context("KeyMyna returned an unexpected key")?;
    let pitches = [
        "C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B",
    ];
    let root = pitches
        .iter()
        .find(|pitch| pitch.eq_ignore_ascii_case(tonic))
        .context("KeyMyna returned an unexpected key")?;
    let scale = scale.to_ascii_lowercase();
    if !matches!(scale.as_str(), "major" | "minor") {
        bail!("KeyMyna returned an unexpected key");
    }
    Ok(Some(format!("{root} {scale}")))
}
