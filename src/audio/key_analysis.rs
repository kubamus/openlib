use super::{drone_key, myna_key};
use crate::library::Library;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::path::Path;

const SETTING: &str = "keyAnalysisMode";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Fast,
    Performance,
}

impl Mode {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "fast" => Some(Self::Fast),
            "performance" => Some(Self::Performance),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Fast => "fast",
            Self::Performance => "performance",
        }
    }

    pub(super) fn selected(library: &Library) -> Result<Self> {
        Ok(library
            .get_setting(SETTING)?
            .and_then(|value| Self::parse(value.as_str()?))
            .unwrap_or(Self::Fast))
    }

    pub(super) fn detect(self, path: &Path) -> Result<Option<String>> {
        match self {
            Self::Fast => {
                let audio = super::decode(path, super::DecodePurpose::Key)?;
                drone_key::detect(&audio.samples, audio.rate)
            }
            Self::Performance => myna_key::detect(path),
        }
    }
}

pub(super) fn settings(library: &Library, choice: Option<&Value>) -> Result<Value> {
    let available = myna_key::available();
    if let Some(choice) = choice {
        let mode = choice
            .as_str()
            .and_then(Mode::parse)
            .context("Choose a key analysis mode.")?;
        ensure!(
            mode != Mode::Performance || available,
            "Install the local KeyMyna runtime first."
        );
        library.set_setting(SETTING, &json!(mode.name()))?;
    }
    let setup_path = std::env::current_exe()
        .ok()
        .and_then(|binary| {
            Some(
                binary
                    .parent()?
                    .parent()?
                    .join("Resources/key-analysis/setup-keymyna.sh"),
            )
        })
        .filter(|path| path.is_file())
        .or_else(|| {
            let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/setup-keymyna.sh");
            path.is_file().then_some(path)
        });
    Ok(json!({
        "mode": Mode::selected(library)?.name(),
        "performanceAvailable": available,
        "setupPath": setup_path
    }))
}
