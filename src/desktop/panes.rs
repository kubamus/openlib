use std::{fs, path::Path};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use slint::ComponentHandle;

use super::{MainWindow, Workspace, legacy_storage};

#[derive(Deserialize, Serialize)]
#[serde(default)]
struct PaneSizes {
    sidebar: f32,
    inspector: f32,
    sidebar_hidden: bool,
    panel_open: bool,
}

impl Default for PaneSizes {
    fn default() -> Self {
        Self {
            sidebar: 0.0,
            inspector: 0.0,
            sidebar_hidden: false,
            panel_open: true,
        }
    }
}

pub(super) fn bind(ui: &MainWindow, directory: &Path, import_legacy: bool) {
    let path = directory.join("slint-panes.json");
    let prefs = match fs::read(&path) {
        Ok(data) => serde_json::from_slice::<PaneSizes>(&data).unwrap_or_default(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && import_legacy => {
            let mut sizes = PaneSizes::default();
            for (key, value) in legacy_storage::read("openlib.pane.") {
                let Ok(width) = value.parse::<f32>() else {
                    continue;
                };
                match key.as_str() {
                    "openlib.pane.sidebar" => sizes.sidebar = width,
                    "openlib.pane.inspector" => sizes.inspector = width,
                    _ => {}
                }
            }
            if sizes.sidebar > 0.0 || sizes.inspector > 0.0 {
                save(&path, &sizes);
            }
            sizes
        }
        Err(_) => PaneSizes::default(),
    };

    let view = ui.global::<Workspace>();
    view.set_sidebar_size(sanitize(prefs.sidebar));
    view.set_inspector_size(sanitize(prefs.inspector));
    view.set_sidebar_hidden(prefs.sidebar_hidden);
    view.set_panel_open(prefs.panel_open);
    let weak = ui.as_weak();
    view.on_save_pane_sizes(move || {
        if let Some(ui) = weak.upgrade() {
            let view = ui.global::<Workspace>();
            save(
                &path,
                &PaneSizes {
                    sidebar: sanitize(view.get_sidebar_size()),
                    inspector: sanitize(view.get_inspector_size()),
                    sidebar_hidden: view.get_sidebar_hidden(),
                    panel_open: view.get_panel_open(),
                },
            );
        }
    });
}

fn sanitize(value: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

fn save(path: &Path, prefs: &PaneSizes) {
    let result = (|| -> Result<()> {
        let mut file =
            tempfile::NamedTempFile::new_in(path.parent().unwrap_or_else(|| Path::new(".")))?;
        serde_json::to_writer(file.as_file_mut(), prefs)?;
        file.persist(path)?;
        Ok(())
    })();
    if let Err(error) = result {
        openlib::log::failed(openlib::log::event::PANE_SIZES, &error);
    }
}
