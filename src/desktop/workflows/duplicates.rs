use std::{
    collections::{BTreeSet, HashSet},
    sync::Mutex,
};

use super::*;

pub(super) type Skipped = Arc<Mutex<HashSet<String>>>;

#[derive(Clone)]
struct Scan {
    groups: Arc<Vec<Value>>,
    skipped: Skipped,
}

pub(super) fn setup(skipped: Skipped) -> Screen {
    let mut screen = Screen::new(Page::Duplicates);
    add_scan_actions(&mut screen, &skipped);
    screen
}

fn add_scan_actions(screen: &mut Screen, skipped: &Skipped) {
    for (audio, label) in [
        (false, "Scan files and tags"),
        (true, "Scan audio signatures"),
    ] {
        let skipped = skipped.clone();
        screen.actions.push(Action::run(label, !audio, move |_| {
            let skipped = skipped.clone();
            Ok(reload(move |backend| {
                let groups = backend.run("duplicateGroups", json!({"audio": audio}))?;
                Scan {
                    groups: Arc::new(groups.as_array().cloned().unwrap_or_default()),
                    skipped,
                }
                .results(backend, "")
            }))
        }));
    }
}

// Both the version ID and its path identify a review decision. A separate copy
// added or relinked later must be compared again.
fn group_key(group: &Value) -> String {
    let mut versions: Vec<_> = array(&group["tracks"])
        .iter()
        .map(|track| (id(track), text(&track["path"])))
        .collect();
    versions.sort_unstable();
    serde_json::to_string(&versions).expect("duplicate identity contains only strings")
}

impl Scan {
    fn results(&self, backend: &Backend, status: &str) -> Result<Screen> {
        let kept = backend.kept_duplicate_groups()?.unwrap_or_default();
        let skipped = self.skipped.lock().unwrap();
        let mut hidden = Vec::new();
        let mut screen = Screen::titled(
            "Duplicate scan",
            "Review versions, audition alternate files, and choose which version stays in the library.",
        );
        for (index, group) in self.groups.iter().enumerate() {
            let key = group_key(group);
            if kept.contains(&key) || skipped.contains(&key) {
                hidden.push(key);
                continue;
            }
            let tracks = array(&group["tracks"]);
            let Some(first) = tracks.first() else {
                continue;
            };
            let scan = self.clone();
            screen.rows.push(
                Row::info(
                    track_name(first),
                    format!("{} versions · {}", tracks.len(), text(&group["reason"])),
                )
                .action(Action::run("Review versions", false, move |_| {
                    let scan = scan.clone();
                    Ok(work(move |backend| scan.review(backend, index)))
                })),
            );
        }
        drop(skipped);
        screen.status = if status.is_empty() {
            format!(
                "{} groups to review · {} kept or skipped",
                screen.rows.len(),
                hidden.len()
            )
        } else {
            status.to_owned()
        };
        if screen.rows.is_empty() {
            screen.description.clear();
            screen.heading =
                if hidden.is_empty() { "No duplicates found" } else { "No duplicates left to review" };
            if hidden.is_empty() && status.is_empty() {
                screen.status = "Every track in this scan is there only once.".into();
            }
        }
        if !hidden.is_empty() {
            let scan = self.clone();
            screen
                .actions
                .push(Action::run("Show kept and skipped", false, move |_| {
                    let scan = scan.clone();
                    let hidden = hidden.clone();
                    Ok(reload(move |backend| {
                        let mut kept = backend.kept_duplicate_groups()?.unwrap_or_default();
                        for key in &hidden {
                            kept.remove(key);
                        }
                        backend.save_kept_duplicate_groups(&kept)?;
                        let mut skipped = scan.skipped.lock().unwrap();
                        for key in hidden {
                            skipped.remove(&key);
                        }
                        drop(skipped);
                        scan.results(
                            backend,
                            "Kept and skipped groups are back in the review queue.",
                        )
                    }))
                }));
        }
        add_scan_actions(&mut screen, &self.skipped);
        Ok(screen)
    }

    fn next_review(&self, backend: &Backend, start: usize, status: &str) -> Result<Screen> {
        let kept = backend.kept_duplicate_groups()?.unwrap_or_default();
        let skipped = self.skipped.lock().unwrap();
        let len = self.groups.len();
        let next = (start..len)
            .chain(0..start.min(len))
            .find(|&i| {
                let group = &self.groups[i];
                let key = group_key(group);
                !kept.contains(&key)
                    && !skipped.contains(&key)
                    && array(&group["tracks"]).len() > 1
            });
        drop(skipped);
        if let Some(index) = next {
            let mut screen = self.review(backend, index)?;
            if !status.is_empty() {
                screen.status = status.to_owned();
            }
            Ok(screen)
        } else {
            self.results(backend, status)
        }
    }

    fn review(&self, backend: &Backend, index: usize) -> Result<Screen> {
        let group = &self.groups[index];
        let tracks = array(&group["tracks"]);
        let timing = group["method"] == "file";
        let audio = group["method"] == "audio";
        let reason = match text(&group["method"]) {
            "file" => "File contents are identical.",
            "audio" => "Decoded audio is similar. Audition both versions before choosing.",
            _ => "Artist and title match. The audio may be different.",
        };
        let mut screen = Screen::titled(track_name(&tracks[0]), reason);
        screen.reviewing_duplicates = true;

        let catalog = request(backend, "workspaceState")?;
        let playlists = array(&catalog["playlists"]);
        let member_names = |track: &Value| {
            playlists
                .iter()
                .filter(|playlist| {
                    playlist["isFolder"] != true
                        && array(&playlist["smartRules"]).is_empty()
                        && array(&playlist["trackIds"]).contains(&track["id"])
                })
                .map(|playlist| text(&playlist["name"]).to_owned())
                .collect::<BTreeSet<_>>()
        };
        let mut specs = serde_json::Map::new();
        let playable: Vec<_> = tracks
            .iter()
            .filter(|track| track["missing"] != true)
            .map(id)
            .collect();
        for ids in playable.chunks(16) {
            if let Ok(Value::Object(result)) =
                backend.run("trackAudioSpecsBatch", json!({"ids": ids}))
            {
                specs.extend(result);
            }
        }

        let mut choices = vec![("Choose a version…".to_owned(), json!(""))];
        let mut effects = Vec::new();
        for (ordinal, track) in tracks.iter().enumerate() {
            let key = track["id"].clone();
            let label = format!("Version {} · {}", ordinal + 1, track_name(track));
            choices.push((label.clone(), key.clone()));
            let names = member_names(track);
            let mut details = vec![version_details(track), text(&track["path"]).to_owned()];
            if track["missing"] != true {
                details.push(specs_text(specs.get(id(track))));
            }
            let tags = array(&track["tags"])
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>();
            if !tags.is_empty() {
                details.push(format!("Tags: {}", tags.join(" · ")));
            }
            if !names.is_empty() {
                details.push(format!(
                    "Playlists: {}",
                    names.into_iter().collect::<Vec<_>>().join(", ")
                ));
            }

            let mut row = Row::info(label, details.join("\n"));
            if track["missing"] != true {
                let id = id(track).to_owned();
                row.audition_id = id.clone();
                row.action = Some(Action::run("Audition", false, move |_| {
                    Ok(CommandResult::AuditionVersion(id.clone()))
                }));
            }
            screen.rows.push(row);

            let affected: BTreeSet<_> = tracks
                .iter()
                .filter(|other| other["id"] != key)
                .flat_map(member_names)
                .collect();
            let mut effect = format!(
                "Archive {} other {}. Audio files stay on disk.",
                tracks.len() - 1,
                if tracks.len() == 2 {
                    "version"
                } else {
                    "versions"
                }
            );
            if track["missing"] == true {
                effect.insert_str(0, "The selected version has missing audio. ");
            }
            if !affected.is_empty() {
                effect.push_str(&format!(
                    " These playlists will point to the keeper: {}.",
                    affected.into_iter().collect::<Vec<_>>().join(", ")
                ));
            }
            effects.push((key, effect));
        }
        screen.choice_effect = Some(ChoiceEffect {
            key: "keeper",
            choices: effects,
            placeholder: "Choose the version to keep. Switching auditions keeps the playhead at the same time.".into(),
        });
        screen.fields.extend([
            Field::select("keeper", "Version to keep", Choices::new(choices)),
            Field::toggle(
                "metadata",
                if timing {
                    "Keep all tags and fill missing rating, cues, and beatgrid"
                } else {
                    "Keep all tags and fill a missing rating"
                },
                true,
            ),
        ]);

        let scan = self.clone();
        let ids: Vec<_> = tracks.iter().map(|track| track["id"].clone()).collect();
        screen.actions.push(
            Action::run("Archive other versions", true, move |screen| {
                let keeper = screen.option("keeper");
                ensure!(
                    !text(keeper).is_empty(),
                    "Choose the version to keep first."
                );
                let archived: Vec<_> = ids.iter().filter(|id| *id != keeper).cloned().collect();
                let payload = json!({"keeperId": keeper, "duplicateIds": archived,
                "copyMetadata": screen.checked("metadata"), "copyTiming": timing,
                "audio": audio, "confirmed": true});
                let scan = scan.clone();
                Ok(finish_review(true, move |backend| {
                    let result = backend.run("reconcileDuplicates", payload)?;
                    let groups = scan
                        .groups
                        .iter()
                        .cloned()
                        .filter_map(|mut group| {
                            let tracks = group["tracks"].as_array_mut()?;
                            tracks.retain(|track| !archived.contains(&track["id"]));
                            (tracks.len() > 1).then_some(group)
                        })
                        .collect();
                    Scan {
                        groups: Arc::new(groups),
                        skipped: scan.skipped,
                    }
                    .next_review(
                        backend,
                        index,
                        &format!(
                            "{} tracks archived · {} playlists updated · Undo available",
                            result["archived"], result["playlists"]
                        ),
                    )
                }))
            })
            .requires_choice("keeper"),
        );

        for (keep, label) in [(true, "Keep all versions"), (false, "Skip for now")] {
            let scan = self.clone();
            let key = group_key(group);
            screen.actions.push(Action::run(label, false, move |_| {
                let scan = scan.clone();
                let key = key.clone();
                Ok(finish_review(false, move |backend| {
                    let status = if keep {
                        let mut kept = backend.kept_duplicate_groups()?.unwrap_or_default();
                        kept.insert(key);
                        backend.save_kept_duplicate_groups(&kept)?;
                        "All versions kept."
                    } else {
                        scan.skipped.lock().unwrap().insert(key);
                        "Group skipped for this session."
                    };
                    scan.next_review(backend, index + 1, status)
                }))
            }));
        }
        Ok(screen)
    }
}

fn version_details(track: &Value) -> String {
    let mut parts = Vec::new();
    if track["missing"] == true {
        parts.push("Missing audio".into());
    } else if let Some(duration) = track["duration"].as_f64().filter(|value| *value > 0.0) {
        let seconds = duration.round() as u64;
        parts.push(format!("{}:{:02}", seconds / 60, seconds % 60));
    }
    if let Some(bpm) = track["bpm"].as_f64().filter(|value| *value > 0.0) {
        parts.push(format!("{bpm:.2} BPM"));
    }
    if let Some(rating) = track["rating"].as_f64().filter(|value| *value > 0.0) {
        parts.push(format!("{rating:.0}/5 stars"));
    } else {
        parts.push("Unrated".into());
    }
    parts.push(format!("{} cues", array(&track["cues"]).len()));
    if !array(&track["grid"]).is_empty() {
        parts.push("Has beatgrid".into());
    }
    parts.join(" · ")
}

fn specs_text(specs: Option<&Value>) -> String {
    let Some(specs) = specs else {
        return "Audio specs unavailable".into();
    };
    let mut parts = Vec::new();
    if let Some(codec) = specs["codec"].as_str().filter(|value| !value.is_empty()) {
        parts.push(codec.to_owned());
    }
    if let Some(sample_rate) = specs["sampleRate"].as_f64() {
        parts.push(format!("{} kHz", sample_rate / 1000.0));
    }
    if let Some(bit_depth) = specs["bitDepth"].as_u64() {
        parts.push(format!("{bit_depth}-bit"));
    }
    if let Some(bitrate) = specs["bitrateKbps"].as_u64() {
        parts.push(format!("{bitrate} kbps"));
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_versions_survive_reopening_and_hidden_groups_can_be_restored() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("library.sqlite");
        let backend = Backend::open(&path)?;
        let kept = json!({"tracks": [{"id": "a", "path": "/test/a.wav"}, {"id": "b", "path": "/test/b.wav"}]});
        let skipped = json!({"tracks": [{"id": "c", "path": "/test/c.wav"}, {"id": "d", "path": "/test/d.wav"}]});
        let kept_key = group_key(&kept);
        let skipped_key = group_key(&skipped);
        backend.save_kept_duplicate_groups(&BTreeSet::from([kept_key.clone()]))?;
        drop(backend);

        let backend = Backend::open(&path)?;
        assert!(
            backend
                .kept_duplicate_groups()?
                .unwrap_or_default()
                .contains(&kept_key)
        );
        let scan = Scan {
            groups: Arc::new(vec![kept, skipped]),
            skipped: Arc::new(Mutex::new(HashSet::from([skipped_key]))),
        };
        let hidden = scan.results(&backend, "")?;
        assert!(hidden.rows.is_empty());
        let Some(command) = hidden
            .actions
            .iter()
            .find(|action| action.label == "Show kept and skipped")
            .map(|action| &action.command)
        else {
            anyhow::bail!("The restore-reviewed action is missing");
        };
        let Command::Handler(restore) = command else {
            anyhow::bail!("Expected a restore-reviewed handler");
        };
        let CommandResult::Work { task, .. } = restore(&hidden)? else {
            anyhow::bail!("Restore-reviewed should update the catalog");
        };
        let visible = task(&backend)?;
        assert_eq!(visible.rows.len(), 2);
        assert_eq!(backend.kept_duplicate_groups()?, Some(BTreeSet::new()));
        assert!(scan.skipped.lock().unwrap().is_empty());
        Ok(())
    }
}
