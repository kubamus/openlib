use crate::library::Library;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::collections::HashSet;

mod fingerprint;
pub(crate) use fingerprint::groups as fingerprint_groups;

pub(crate) fn merge_metadata(keeper: &Value, discarded: &[Value], copy_timing: bool) -> Value {
    let mut result = keeper.clone();
    let mut tags = keeper["tags"].as_array().cloned().unwrap_or_default();
    for tag in discarded
        .iter()
        .filter_map(|track| track["tags"].as_array())
        .flatten()
    {
        if !tags.contains(tag) {
            tags.push(tag.clone());
        }
    }
    result["tags"] = Value::Array(tags);
    if keeper["rating"].as_f64().is_none_or(|rating| rating <= 0.0)
        && let Some(rating) = discarded
            .iter()
            .map(|track| &track["rating"])
            .filter_map(|value| {
                value
                    .as_f64()
                    .filter(|rating| *rating > 0.0)
                    .map(|rating| (rating, value))
            })
            .max_by(|left, right| left.0.total_cmp(&right.0))
            .map(|(_, value)| value)
    {
        result["rating"] = rating.clone();
    }
    if keeper["energyManual"].is_null()
        && let Some(level) = discarded
            .iter()
            .map(|track| &track["energyManual"])
            .find(|level| !level.is_null())
    {
        result["energyManual"] = level.clone();
    }
    if copy_timing {
        for field in ["cues", "grid"] {
            if result[field].as_array().is_none_or(Vec::is_empty)
                && let Some(value) = discarded
                    .iter()
                    .map(|track| &track[field])
                    .find(|value| value.as_array().is_some_and(|items| !items.is_empty()))
            {
                result[field] = value.clone();
            }
        }
    }
    result
}

pub(crate) fn merge_membership(
    members: &[Value],
    keeper: &str,
    discarded: &HashSet<&str>,
) -> Vec<Value> {
    if !members
        .iter()
        .any(|id| id.as_str().is_some_and(|id| discarded.contains(id)))
    {
        return members.to_vec();
    }

    let mut seen_keeper = false;
    members
        .iter()
        .filter_map(|value| {
            let id = value.as_str().unwrap_or_default();
            if id != keeper && !discarded.contains(id) {
                return Some(value.clone());
            }
            let first = !seen_keeper;
            seen_keeper = true;
            first.then(|| Value::from(keeper))
        })
        .collect()
}

pub fn dispatch(lib: &Library, action: &str, payload: &Value) -> Result<Value> {
    ensure!(
        action == "reconcileDuplicates",
        "Unknown duplicate action: {action}"
    );
    ensure!(
        payload["confirmed"] == true,
        "Confirm which duplicate tracks to archive."
    );
    let message = "Choose a keeper and at least one duplicate.";
    let keeper = payload["keeperId"].as_str().context(message)?;
    let duplicates = payload["duplicateIds"]
        .as_array()
        .filter(|ids| !ids.is_empty())
        .context(message)?;
    let duplicates: Vec<&str> = duplicates
        .iter()
        .map(|id| id.as_str().context("Invalid duplicate track identifiers."))
        .collect::<Result<_>>()?;
    let distinct: HashSet<_> = duplicates.iter().copied().collect();
    ensure!(
        !distinct.contains(keeper) && distinct.len() == duplicates.len(),
        "Choose a distinct keeper and duplicate tracks."
    );
    lib.reconcile_duplicate_review(
        keeper,
        &duplicates,
        payload["copyMetadata"] == true,
        payload["audio"] == true,
        payload["copyTiming"] != false,
    )
}
