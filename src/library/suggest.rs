//! Suggestions for the slots of a set: loads what `crate::suggest` ranks, and keeps presets
//! and the choice to learn. Nothing here changes a set; `editSet` does.

use super::sets::{Contents, Set, Slot};
use super::*;
use crate::set_mix;
use crate::suggest::{
    Cell, Fact, Found, Options, Past, Place, Plan, PlaylistGone, Search, Similar, Who, credit,
    movable, reorder, tenth, whole,
};
use chrono::{DateTime, Local, NaiveDate, SecondsFormat, Utc};
use serde::Deserialize;

pub(super) const ACTIONS: &[&str] = &[
    "suggestSlot",
    "previewFill",
    "previewReorder",
    "suggestPresets",
    "saveSuggestPreset",
    "renameSuggestPreset",
    "deleteSuggestPreset",
    "rememberSuggestOptions",
    "suggestLearning",
    "setSuggestLearning",
    "resetSuggestLearning",
];

const PRESETS: &str = "suggestPresets.v1";
const LEARNING: &str = "suggestLearning.v1";
const MAX_PRESETS: usize = 50;
const MAX_PRESET_NAME: usize = 100;
const MAX_ROWS: u32 = 200;
/// How many of the best a surprise is drawn from.
const SURPRISES: usize = 10;

/// The fields of a stored track that suggestions use. Skipping the rest, waveforms above
/// all, is most of the speed.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Stored {
    title: Value,
    artist: Value,
    genre: Value,
    tags: Value,
    bpm: Value,
    key: Value,
    duration: Value,
    rating: Value,
    added_at: Value,
    archived: Value,
    incoming: Value,
    energy_manual: Value,
}

struct Facts {
    tracks: Vec<Fact>,
    by_id: HashMap<String, usize>,
    credits: HashMap<String, usize>,
    vibes: Arc<vibe::Known>,
}

/// The local day a track was added. Some imports only know a day.
fn added(value: &Value) -> Option<NaiveDate> {
    let text = value.as_str()?.trim();
    match DateTime::parse_from_rfc3339(text) {
        Ok(time) => Some(time.with_timezone(&Local).date_naive()),
        Err(_) => NaiveDate::parse_from_str(text.get(..10)?, "%Y-%m-%d").ok(),
    }
}

fn fact(id: String, path: String, data: &str, reader: &energy::Reader) -> Result<Fact> {
    let track: Stored = serde_json::from_str(data).context("A track could not be read.")?;
    // The one look at the file, for whether it is there and whether its estimate holds.
    let public =
        reader.public(json!({"id": id, "path": path, "energyManual": track.energy_manual}));
    let source = match public["energySource"].as_str() {
        Some("manual") => "manual",
        _ => "estimate",
    };
    Ok(Fact {
        title: text(&track.title),
        artist: text(&track.artist),
        genre: text(&track.genre),
        tags: track
            .tags
            .as_array()
            .into_iter()
            .flatten()
            .map(tag_name)
            .filter(|tag| !tag.is_empty())
            .collect(),
        key: text(&track.key),
        side: set_mix::Side {
            bpm: sets::positive(&track.bpm),
            key: track.key.as_str().and_then(crate::tools::wheel_position),
        },
        energy: public["energyLevel"]
            .as_u64()
            .and_then(|level| Some((u8::try_from(level).ok()?, source))),
        rating: sets::positive(&track.rating),
        duration: sets::positive(&track.duration),
        added: added(&track.added_at),
        sound: reader.vibes.published(&public),
        available: !truthy(&track.archived)
            && !truthy(&track.incoming)
            && public["missing"] == false,
        id,
        ..Fact::default()
    }
    .folded())
}

impl Facts {
    /// Every track, or only those named.
    fn load(db: &Connection, only: Option<&[&str]>) -> Result<Self> {
        let read = |row: &rusqlite::Row<'_>| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        };
        let (rows, reader) = match only {
            None => {
                let mut query = db.prepare("SELECT id, path, data FROM tracks")?;
                let rows = query
                    .query_map([], read)?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                (rows, energy::Reader::all(db)?)
            }
            Some(ids) => {
                let mut query = db.prepare("SELECT id, path, data FROM tracks WHERE id = ?")?;
                let (mut rows, mut seen) = (Vec::new(), HashSet::new());
                for &id in ids {
                    if seen.insert(id) {
                        rows.extend(query.query_row([id], read).optional()?);
                    }
                }
                (rows, energy::Reader::only(db, ids.iter().copied())?)
            }
        };
        let vibes = Arc::clone(&reader.vibes);
        let tracks = rows
            .into_par_iter()
            .map(|(id, path, data)| fact(id, path, &data, &reader))
            .collect::<Result<Vec<_>>>()?;
        let mut facts = Self {
            by_id: tracks
                .iter()
                .enumerate()
                .map(|(index, track)| (track.id.clone(), index))
                .collect(),
            tracks,
            credits: HashMap::new(),
            vibes,
        };
        for index in 0..facts.tracks.len() {
            facts.tracks[index].credit = facts.credit(&facts.tracks[index].artist.clone());
        }
        Ok(facts)
    }

    /// The same number for the same whole artist credit.
    fn credit(&mut self, artist: &str) -> Option<usize> {
        let name = credit(artist);
        let next = self.credits.len();
        (!name.is_empty()).then(|| *self.credits.entry(name).or_insert(next))
    }

    fn cell(&mut self, slot: &Slot) -> Cell {
        let Some(id) = &slot.track_id else {
            return Cell::EMPTY;
        };
        let (who, credit) = match self.by_id.get(id) {
            Some(&index) => (Who::Track(index), self.tracks[index].credit),
            // All that is left of a deleted track is what the slot says.
            None => (Who::Gone, self.credit(&slot.artist)),
        };
        Cell {
            who,
            credit,
            pinned: slot.pinned,
        }
    }

    fn plan<'a>(&mut self, contents: &'a Contents) -> Plan<'a> {
        Plan {
            cells: contents.slots.iter().map(|slot| self.cell(slot)).collect(),
            curve: contents.curve.as_ref(),
            overlap: contents.overlap_seconds.into(),
            length: contents.target_seconds.map(f64::from),
        }
    }

    fn mark(&self, ids: impl IntoIterator<Item = impl AsRef<str>>) -> Vec<bool> {
        let mut marks = vec![false; self.tracks.len()];
        for id in ids {
            if let Some(&index) = self.by_id.get(id.as_ref()) {
                marks[index] = true;
            }
        }
        marks
    }
}

/// What `Search` borrows.
struct Loaded {
    facts: Facts,
    sessions_ago: Vec<Option<u32>>,
    members: Option<Vec<bool>>,
    past: Vec<Past>,
}

impl Loaded {
    fn new(db: &Connection, set: &Set, options: &Options) -> Result<Self> {
        // First, so that a deleted playlist does not wait for the whole library.
        let members = match &options.filters.playlist {
            Some(id) => Some(playlist_members(db, id)?),
            None => None,
        };
        let facts = Facts::load(db, None)?;
        let mut sessions_ago = vec![None; facts.tracks.len()];
        if set.contents.rules.skip_sessions > 0 {
            let mut sessions = sets::sessions(db)?;
            // One still going on is no recent one: listening to a suggestion must not take
            // it off the list.
            let now = Utc::now().timestamp_millis();
            sessions.pop_if(|session| {
                session.last().is_some_and(|play| {
                    (0..=sets::SESSION_GAP_MS).contains(&now.saturating_sub(play.started_at))
                })
            });
            for (ago, session) in sessions.iter().rev().enumerate() {
                for play in session {
                    if let Some(&index) = facts.by_id.get(&play.track_id) {
                        sessions_ago[index].get_or_insert(ago as u32);
                    }
                }
            }
        }
        let learning = Learning::load(db)?;
        let mut past = Vec::new();
        if learning.on {
            past = vec![Past::default(); facts.tracks.len()];
            for (id, known) in learning.read(db, Some(&set.id))?.tracks {
                if let Some(&index) = facts.by_id.get(&id) {
                    past[index] = known;
                }
            }
        }
        Ok(Self {
            members: members.map(|members| facts.mark(members)),
            facts,
            sessions_ago,
            past,
        })
    }

    /// `anchors` are the tracks that others are to sound like.
    fn search<'a>(
        &'a self,
        set: &Set,
        options: &'a Options,
        anchors: HashSet<usize>,
    ) -> Search<'a> {
        Search::new(
            &self.facts.tracks,
            options,
            set.contents.rules,
            &self.sessions_ago,
            self.members.as_deref(),
            &self.past,
        )
        .hear(&self.facts.vibes.customs, anchors)
    }
}

fn playlist_members(db: &Connection, id: &str) -> Result<Vec<String>> {
    let mut playlist = one(db, Playlists, id)?.ok_or_else(|| PlaylistGone { id: id.to_owned() })?;
    ensure!(
        !truthy(&playlist["isFolder"]),
        "Choose a playlist to suggest from."
    );
    resolve_playlist_members(db, std::slice::from_mut(&mut playlist))?;
    Ok(playlist["trackIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|id| id.as_str().map(str::to_owned))
        .collect())
}

fn open(db: &Connection, payload: &Value) -> Result<Set> {
    let set = sets::require_set(db, &payload["id"])?;
    sets::check_revision(&set, payload)?;
    Ok(set)
}

/// The track in a slot, in short. `slots` has the slots of `plan`.
fn neighbour(facts: &Facts, plan: &Plan, slots: &[Slot], index: Option<usize>) -> Value {
    let Some((index, slot)) = index.and_then(|index| Some((index, slots.get(index)?))) else {
        return Value::Null;
    };
    let mut shown = json!({
        "slotId": slot.id, "slot": index + 1, "trackId": slot.track_id, "title": slot.title,
        "artist": slot.artist, "bpm": null, "key": null, "inLibrary": false,
    });
    match plan.cells[index].who {
        Who::Empty => return Value::Null,
        Who::Gone => {}
        Who::Track(track) => {
            let fact = &facts.tracks[track];
            shown["title"] = json!(fact.title);
            shown["artist"] = json!(fact.artist);
            shown["bpm"] = json!(fact.side.bpm);
            shown["key"] = json!(Some(&fact.key).filter(|key| !key.is_empty()));
            shown["inLibrary"] = json!(true);
        }
    }
    shown
}

fn shown_target(place: &Place) -> Value {
    place.target.map_or(Value::Null, tenth)
}

/// For a slot of a set, or with `afterTrackId` for what goes after a track outside of sets.
/// `draw` picks a number below the one it is given.
fn suggest_slot(
    db: &Connection,
    payload: &Value,
    draw: &dyn Fn(usize) -> Result<usize>,
) -> Result<Value> {
    let alone = payload["afterTrackId"].as_str();
    let mut set = match alone {
        Some(track) => Set::of_one(track),
        None => open(db, payload)?,
    };
    let options = Options::parse(&payload["options"])?;
    ensure!(
        alone.is_some() || payload["slotId"].is_null() != payload["at"].is_null(),
        "Choose either a position or a slot."
    );
    let limit = match &payload["limit"] {
        Value::Null => 50,
        limit => whole(limit, 1..=MAX_ROWS).context("Show 1 to 200 suggestions at a time.")?,
    } as usize;
    let offset = match &payload["offset"] {
        Value::Null => 0,
        offset => whole(offset, 0..=u32::MAX).context("The offset must be a whole number.")?,
    } as usize;
    let new = alone.is_some() || !payload["at"].is_null();
    let index = if !new {
        sets::position(&set.contents, &payload["slotId"])?
    } else {
        // Judged as the empty slot it will be. The end is where it is now, not where the
        // one who asks last saw it.
        let at = match &payload["at"] {
            at if alone.is_some() || at == "end" => set.contents.slots.len(),
            at => sets::insert_at(&set.contents, at)?,
        };
        ensure!(
            set.contents.slots.len() < sets::MAX_SLOTS,
            "A set can hold at most 1,000 slots."
        );
        set.contents.slots.insert(at, Slot::empty(""));
        at
    };
    let mut loaded = Loaded::new(db, &set, &options)?;
    if let Some(track) = alone {
        let index = loaded.facts.by_id.get(track);
        let index = *index.context("That track is no longer in your library.")?;
        // It does not go after itself, whatever is loosened.
        loaded.facts.tracks[index].available = false;
        if options.only_similar() {
            // Then nothing else may change the order, not even past choices.
            loaded.past.clear();
        }
    }
    let plan = loaded.facts.plan(&set.contents);
    let search = loaded.search(&set, &options, plan.anchors(Some(index)));
    let place = search.place(&plan, index);
    let Found {
        tracks,
        loosen,
        unknown,
    } = search.find(&place, &search.uses(&plan));
    let row = |&track: &usize| search.row(&plan, &place, track);
    let mut notes = search.notes(&place);
    if search.is_lonely(&place) {
        notes.push("There is no track on either side, so BPM and key are not compared.".into());
    }
    let near = |index| neighbour(&loaded.facts, &plan, &set.contents.slots, index);
    if alone.is_some() {
        // There are no slots to go by.
        for note in &mut notes {
            *note = note.replacen("Slot 1 ", "This track ", 1);
        }
    }
    let mut result = json!({
        "revision": alone.is_none().then_some(set.revision), "slotId": payload["slotId"],
        "afterTrackId": alone, "at": new.then_some(index), "slot": index + 1,
        "current": near(Some(index)),
        "previous": near(index.checked_sub(1)), "next": near(Some(index + 1)),
        "target": shown_target(&place), "options": options.show(), "rules": set.contents.rules,
        "total": tracks.len(), "offset": offset, "limit": limit,
        "rows": tracks.iter().skip(offset).take(limit).map(row).collect::<Vec<_>>(),
        "message": tracks.is_empty().then_some("No track fits these rules."),
        "loosen": loosen.single, "loosenPair": loosen.pair,
        "unknown": {"bpm": unknown.bpm, "key": unknown.key, "energy": unknown.energy, "vibe": unknown.vibe},
        "leftOut": unknown.tracks,
        "notes": notes,
    });
    if options.prefer.similar != Similar::Off {
        let compared = search.compared();
        result["comparedWith"] = json!(compared);
        if alone.is_some() && compared == 0 {
            result["code"] = json!("trackNotAnalyzed");
        }
    }
    if let Some(kept) = payload["keepTrackId"].as_str()
        && !tracks
            .iter()
            .any(|&track| loaded.facts.tracks[track].id == kept)
    {
        result["gone"] = json!(kept);
    }
    if payload["surprise"] == true {
        let mut best: Vec<_> = tracks.iter().take(SURPRISES).collect();
        if best.len() > 1
            && let Some(last) = payload["notTrackId"].as_str()
        {
            best.retain(|&&track| loaded.facts.tracks[track].id != last);
        }
        result["pick"] = match best.len() {
            0 => Value::Null,
            count => row(best[draw(count)?]),
        };
    }
    Ok(result)
}

fn random(below: usize) -> Result<usize> {
    // The remainder favours no number by more than one part in 10^18.
    let number = getrandom::u64().map_err(|error| anyhow::anyhow!("No random number: {error}"))?;
    Ok((number % below as u64) as usize)
}

fn preview_fill(db: &Connection, payload: &Value) -> Result<Value> {
    let set = open(db, payload)?;
    let options = Options::parse(&payload["options"])?;
    let slots = &set.contents.slots;
    let named = payload["includeNamed"] == true;
    let left_out: HashSet<_> = match &payload["skip"] {
        Value::Null => HashSet::new(),
        ids => sets::positions(&set.contents, ids)?.into_iter().collect(),
    };
    let mut loaded = Loaded::new(db, &set, &options)?;
    let mut plan = loaded.facts.plan(&set.contents);
    // The tracks there are now, for every slot: what is filled in must not pull the rest along.
    let search = loaded.search(&set, &options, plan.anchors(None));
    let before = plan.summary(search.facts);

    let (mut holes, mut skipped) = (Vec::new(), Vec::new());
    for (index, slot) in slots.iter().enumerate() {
        let reason = if slot.track_id.is_some() {
            continue;
        } else if left_out.contains(&index) {
            "You left this slot out."
        } else if !slot.title.trim().is_empty() && !named {
            "This line of your tracklist has no match yet."
        } else {
            holes.push(index);
            continue;
        };
        skipped.push(json!({
            "slotId": slot.id, "slot": index + 1, "title": slot.title, "reason": reason,
        }));
    }
    let chosen = search.fill(&mut plan, &holes);
    let uses = search.uses(&plan);
    let filled = chosen.iter().filter(|choice| choice.is_some()).count();
    let (mut shown, mut assignments) = (Vec::new(), Vec::new());
    let mut notes: Vec<String> = Vec::new();
    for (&index, choice) in holes.iter().zip(&chosen) {
        let slot = &slots[index];
        // Seen in the finished plan, with the tracks that came after it.
        let place = search.place(&plan, index);
        for note in search.notes(&place) {
            if !notes.contains(&note) {
                notes.push(note);
            }
        }
        let mut entry = json!({
            "slotId": slot.id, "slot": index + 1, "title": slot.title,
            "target": shown_target(&place), "row": null, "reason": null, "loosen": [],
            "loosenPair": null,
        });
        match choice {
            Some(track) => {
                entry["row"] = search.row(&plan, &place, *track);
                let track_id = &search.facts[*track].id;
                assignments.push(json!({"slotId": slot.id, "trackId": track_id}));
            }
            None => {
                // Counted on the finished plan, which may have used what would have fitted.
                let loosen = search.find(&place, &uses).loosen;
                entry["reason"] = json!(loosen.sentence());
                entry["loosen"] = json!(loosen.single);
                entry["loosenPair"] = json!(loosen.pair);
            }
        }
        shown.push(entry);
    }
    let message = match (holes.len(), skipped.len()) {
        (0, 0) => Some("This set has no empty slots."),
        (0, _) => Some("No empty slot is left to fill."),
        _ if filled == 0 => Some("No track fits any empty slot."),
        _ => None,
    };
    Ok(json!({
        "revision": set.revision, "slots": shown, "skipped": skipped,
        "assignments": assignments, "filled": filled, "left": holes.len() - filled,
        "before": before, "after": plan.summary(search.facts), "message": message,
        "notes": notes,
    }))
}

fn preview_reorder(db: &Connection, payload: &Value) -> Result<Value> {
    let set = open(db, payload)?;
    let slots = &set.contents.slots;
    let ids: Vec<_> = slots
        .iter()
        .filter_map(|slot| slot.track_id.as_deref())
        .collect();
    let mut facts = Facts::load(db, Some(&ids))?;
    let mut plan = facts.plan(&set.contents);
    let before = plan.summary(&facts.tracks);
    let order = reorder(&facts.tracks, &plan, set.contents.rules.artist_spacing);
    let better = order.is_some();
    let message = if better {
        None
    } else if before["weak"] == 0 {
        Some("This set has no weak transitions.")
    } else if movable(&plan) < 2 {
        Some("Fewer than two tracks can change places.")
    } else {
        Some("No order with fewer weak transitions was found.")
    };
    let order = order.unwrap_or_else(|| (0..slots.len()).collect());
    plan.cells = order.iter().map(|&index| plan.cells[index]).collect();
    let after = plan.summary(&facts.tracks);
    let mut notes = Vec::new();
    if let (Some(now), Some(then)) = (after["fitting"].as_u64(), before["fitting"].as_u64())
        && now < then
    {
        notes.push(format!(
            "Fewer tracks fit your plan: {now} instead of {then}."
        ));
    }
    let moves: Vec<_> = order
        .iter()
        .enumerate()
        .filter(|&(to, &from)| to != from)
        .map(|(to, &from)| {
            let slot = &slots[from];
            let (mut title, mut artist) = (&slot.title, &slot.artist);
            if let Who::Track(track) = plan.cells[to].who {
                (title, artist) = (&facts.tracks[track].title, &facts.tracks[track].artist);
            }
            json!({
                "slotId": slot.id, "trackId": slot.track_id, "title": title, "artist": artist,
                "from": from + 1, "to": to + 1,
            })
        })
        .collect();
    let transitions: Vec<_> = order
        .windows(2)
        .enumerate()
        .map(|(index, pair)| {
            let side = |index: usize| crate::suggest::mix_slot(&facts.tracks, plan.cells[index]);
            let mut shown = set_mix::transition(side(index), side(index + 1)).show();
            shown["from"] = json!(slots[pair[0]].id);
            shown["to"] = json!(slots[pair[1]].id);
            shown["fromSlot"] = json!(index + 1);
            shown["toSlot"] = json!(index + 2);
            shown["changed"] = json!(pair[0] + 1 != pair[1]);
            shown
        })
        .collect();
    Ok(json!({
        "revision": set.revision, "better": better, "message": message,
        "order": order.iter().map(|&index| &slots[index].id).collect::<Vec<_>>(),
        "moves": moves, "before": before, "after": after, "transitions": transitions,
        "notes": notes,
    }))
}

struct Preset {
    id: String,
    name: String,
    options: Options,
}

#[derive(Default)]
struct Presets {
    list: Vec<Preset>,
    last: Option<Options>,
}

fn preset_name(value: &Value) -> Result<String> {
    let name = value.as_str().map(str::trim).unwrap_or_default();
    ensure!(!name.is_empty(), "Enter a preset name.");
    ensure!(
        name.chars().count() <= MAX_PRESET_NAME,
        "A preset name can hold at most 100 characters."
    );
    Ok(name.to_owned())
}

impl Presets {
    fn load(db: &Connection) -> Result<Self> {
        match get_setting(db, PRESETS)? {
            None => Ok(Self::default()),
            Some(stored) => Self::parse(&stored)
                .context("The saved suggestion presets need a newer version of OpenLib."),
        }
    }

    /// None for a list of another version. A single entry that no save would have written is
    /// left out.
    fn parse(stored: &Value) -> Option<Self> {
        if stored["version"] != 1 {
            return None;
        }
        let mut presets = Self::default();
        for entry in stored["presets"].as_array()?.iter().take(MAX_PRESETS) {
            // Without its options a preset would silently mean the defaults.
            let (true, Ok(id), Ok(name), Ok(options)) = (
                entry["options"].is_object(),
                id(&entry["id"]),
                preset_name(&entry["name"]),
                Options::parse(&entry["options"]),
            ) else {
                continue;
            };
            if presets.list.iter().all(|preset| preset.id != id)
                && presets.check_name(&name, None).is_ok()
            {
                presets.list.push(Preset {
                    id: id.to_owned(),
                    name,
                    options,
                });
            }
        }
        presets.last = Some(&stored["last"])
            .filter(|last| last.is_object())
            .and_then(|last| Options::parse(last).ok());
        Some(presets)
    }

    fn show(&self) -> Value {
        let mut list: Vec<_> = self.list.iter().collect();
        list.sort_by_cached_key(|preset| (fold(&preset.name), preset.id.clone()));
        let presets: Vec<_> = list
            .iter()
            .map(|preset| {
                json!({"id": preset.id, "name": preset.name, "options": preset.options.show()})
            })
            .collect();
        json!({"presets": presets, "last": self.last.as_ref().map(Options::show)})
    }

    fn save(&self, db: &Connection) -> Result<Value> {
        let shown = self.show();
        let mut stored = shown.clone();
        stored["version"] = json!(1);
        set_setting(db, PRESETS, &stored)?;
        Ok(shown)
    }

    fn check_name(&self, name: &str, but: Option<&str>) -> Result<()> {
        let taken = self
            .list
            .iter()
            .find(|preset| but != Some(&preset.id) && fold(&preset.name) == fold(name));
        match taken {
            Some(preset) => bail!("There is already a preset called “{}”.", preset.name),
            None => Ok(()),
        }
    }

    fn position(&self, value: &Value) -> Result<usize> {
        let id = id(value)?;
        self.list
            .iter()
            .position(|preset| preset.id == id)
            .context("That preset no longer exists.")
    }

    fn edit(db: &Connection, action: &str, payload: &Value) -> Result<Value> {
        let mut presets = Self::load(db)?;
        match action {
            "saveSuggestPreset" => {
                let name = preset_name(&payload["name"])?;
                let options = Options::parse(&payload["options"])?;
                let saved = if payload["id"].is_null() {
                    presets.check_name(&name, None)?;
                    ensure!(
                        presets.list.len() < MAX_PRESETS,
                        "You can save at most 50 presets."
                    );
                    let id = uuid::Uuid::new_v4().simple().to_string();
                    presets.list.push(Preset {
                        id: id.clone(),
                        name,
                        options,
                    });
                    id
                } else {
                    let index = presets.position(&payload["id"])?;
                    let id = presets.list[index].id.clone();
                    presets.check_name(&name, Some(&id))?;
                    presets.list[index].name = name;
                    presets.list[index].options = options;
                    id
                };
                let mut shown = presets.save(db)?;
                shown["savedId"] = json!(saved);
                return Ok(shown);
            }
            "renameSuggestPreset" => {
                let index = presets.position(&payload["id"])?;
                let name = preset_name(&payload["name"])?;
                presets.check_name(&name, Some(&presets.list[index].id))?;
                presets.list[index].name = name;
            }
            "deleteSuggestPreset" => {
                let index = presets.position(&payload["id"])?;
                presets.list.remove(index);
            }
            _ => {
                presets.last = match &payload["options"] {
                    Value::Null => None,
                    options => Some(Options::parse(options)?),
                }
            }
        }
        presets.save(db)
    }
}

/// The presets and remembered options that ask for a vibe.
pub(super) fn vibe_uses(db: &Connection, vibe: &str) -> Vec<Value> {
    // Presets of a newer version cannot be looked into.
    let presets = Presets::load(db).unwrap_or_default();
    let asks = |options: &Options| {
        let mut asked = options.prefer.vibes.iter().chain(&options.filters.vibes);
        asked.any(|id| id == vibe)
    };
    let using = presets.list.iter().filter(|preset| asks(&preset.options));
    let mut found: Vec<_> = using
        .map(|preset| json!({"kind": "preset", "id": preset.id, "name": preset.name}))
        .collect();
    if presets.last.as_ref().is_some_and(asks) {
        found.push(json!({"kind": "options"}));
    }
    found
}

/// Takes over the presets of a backup. One without any leaves none; one whose presets cannot
/// be read leaves the ones here. Learning is not looked at: it belongs to this Mac.
pub(super) fn copy_presets(source: Option<&Connection>, target: &Connection) -> Result<()> {
    let stored = source.map(|source| get_setting(source, PRESETS));
    match stored.unwrap_or(Ok(None)) {
        Ok(None) => {
            target.execute("DELETE FROM settings WHERE key = ?", [PRESETS])?;
        }
        Ok(Some(stored)) => {
            if let Some(presets) = Presets::parse(&stored) {
                presets.save(target)?;
            }
        }
        Err(_) => {}
    }
    Ok(())
}

/// Whether past choices count. Only this choice is stored; the choices themselves are read
/// from the sets and the history each time.
#[derive(Default)]
struct Learning {
    on: bool,
    /// The last reset. Nothing from before it counts.
    since: Option<DateTime<Utc>>,
}

#[derive(Default)]
struct Learned {
    tracks: HashMap<String, Past>,
    sets: usize,
    sessions: usize,
}

impl Learning {
    fn load(db: &Connection) -> Result<Self> {
        let stored = get_setting(db, LEARNING)?.unwrap_or_default();
        Ok(Self {
            on: stored["on"] == true,
            since: stored["since"]
                .as_str()
                .and_then(|time| time.parse::<DateTime<Utc>>().ok()),
        })
    }

    /// What the library says about each track, leaving out one set.
    fn read(&self, db: &Connection, open: Option<&str>) -> Result<Learned> {
        let mut learned = Learned::default();
        for set in sets::all_sets(db)? {
            // A date that cannot be read is not known to be from after the reset.
            let old = self.since.is_some_and(|since| {
                !set.created_at
                    .parse::<DateTime<Utc>>()
                    .is_ok_and(|created| created > since)
            });
            if set.deleted.is_some() || old || open == Some(&set.id) {
                continue;
            }
            learned.sets += 1;
            let kept: HashSet<_> = set
                .contents
                .slots
                .iter()
                .filter_map(|slot| slot.track_id.as_deref())
                .collect();
            for entry in &set.contents.shelf {
                if !kept.contains(entry.track_id.as_str()) {
                    learned
                        .tracks
                        .entry(entry.track_id.clone())
                        .or_default()
                        .cut += 1;
                }
            }
            for id in kept {
                learned.tracks.entry(id.to_owned()).or_default().kept += 1;
            }
        }
        for session in sets::sessions(db)? {
            let played: HashSet<_> = session
                .iter()
                .filter(|play| {
                    self.since
                        .is_none_or(|since| play.started_at > since.timestamp_millis())
                })
                .map(|play| play.track_id.as_str())
                .collect();
            learned.sessions += usize::from(!played.is_empty());
            for id in played {
                learned.tracks.entry(id.to_owned()).or_default().played += 1;
            }
        }
        Ok(learned)
    }

    fn show(&self, db: &Connection) -> Result<Value> {
        let learned = self.read(db, None)?;
        let count =
            |of: fn(&Past) -> u32| learned.tracks.values().filter(|past| of(past) > 0).count();
        Ok(json!({
            "on": self.on, "since": self.since_text(), "sets": learned.sets,
            "sessions": learned.sessions, "kept": count(|past| past.kept),
            "cut": count(|past| past.cut), "played": count(|past| past.played),
        }))
    }

    fn since_text(&self) -> Option<String> {
        self.since
            .map(|since| since.to_rfc3339_opts(SecondsFormat::Millis, true))
    }

    fn save(&self, db: &Connection) -> Result<Value> {
        set_setting(
            db,
            LEARNING,
            &json!({"on": self.on, "since": self.since_text()}),
        )?;
        self.show(db)
    }
}

pub(super) fn dispatch(library: &Library, action: &str, payload: &Value) -> Result<Value> {
    let writes = !matches!(
        action,
        "suggestSlot" | "previewFill" | "previewReorder" | "suggestPresets" | "suggestLearning"
    );
    library.transaction(writes, |db| match action {
        "suggestSlot" => suggest_slot(db, payload, &random),
        "previewFill" => preview_fill(db, payload),
        "previewReorder" => preview_reorder(db, payload),
        "suggestPresets" => Ok(Presets::load(db)?.show()),
        "saveSuggestPreset"
        | "renameSuggestPreset"
        | "deleteSuggestPreset"
        | "rememberSuggestOptions" => Presets::edit(db, action, payload),
        "suggestLearning" => Learning::load(db)?.show(db),
        "setSuggestLearning" => {
            let mut learning = Learning::load(db)?;
            learning.on = payload["on"]
                .as_bool()
                .context("Learning must be on or off.")?;
            learning.save(db)
        }
        "resetSuggestLearning" => {
            let mut learning = Learning::load(db)?;
            learning.since = Some(Utc::now());
            learning.save(db)
        }
        _ => bail!("Unknown suggestion action: {action}"),
    })
}

#[cfg(test)]
mod tests;
