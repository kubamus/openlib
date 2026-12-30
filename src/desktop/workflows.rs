mod duplicates;
mod energy;
mod files;
mod interchange;
mod phrases;
mod prepare;
mod settings;
mod suggestions;
mod vibes;

use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, ensure};
use openlib::Backend;
use rfd::FileDialog;
use serde_json::{Value, json};
use slint::{ComponentHandle, Model, ModelRc, Timer, TimerMode, VecModel};

use super::{
    Deck, MainWindow, WorkflowAction, WorkflowColumn, WorkflowField, WorkflowMarker, WorkflowPhraseMark, WorkflowRow, Workflows,
    Workspace, system, workspace::refill,
};

#[derive(Default)]
pub(super) struct Context {
    pub selected: Vec<String>,
    pub focused: Option<String>,
    pub visible: Vec<String>,
    pub playlist: Option<String>,
}

const ROWS_PER_PAGE: usize = 24;

type Task = Box<dyn FnOnce(&Backend) -> Result<Screen> + Send>;
type Handler = Arc<dyn Fn(&Screen) -> Result<CommandResult> + Send + Sync>;

#[derive(Clone, Copy)]
enum Page {
    Tools,
    Settings,
    Import,
    Export,
    Tags,
    Rekordbox,
    Backup,
    Restore,
    Diagnostics,
    Watch,
    Incoming,
    WriteTags,
    Organize,
    Relink,
    Duplicates,
    Recipes,
    Cues,
    Phrases,
    PhraseCues,
    SetList,
    Tracklist,
    Key,
    Energy,
    Suggestions,
    Vibes,
    ScaleWords,
    Api,
}

impl Page {
    fn parse(name: &str) -> Self {
        match name {
            "settings" => Self::Settings,
            "import" => Self::Import,
            "export" => Self::Export,
            "tags" | "tags-import" => Self::Tags,
            "rekordbox" => Self::Rekordbox,
            "backup" => Self::Backup,
            "restore" => Self::Restore,
            "diagnostics" => Self::Diagnostics,
            "watch" => Self::Watch,
            "incoming" => Self::Incoming,
            "write-tags" | "file-tags" => Self::WriteTags,
            "organize" => Self::Organize,
            "relink" => Self::Relink,
            "duplicates" => Self::Duplicates,
            "recipes" => Self::Recipes,
            "cues" => Self::Cues,
            "phrases" => Self::Phrases,
            "phrase-cues" => Self::PhraseCues,
            "setlist" => Self::SetList,
            "tracklist" => Self::Tracklist,
            "key" => Self::Key,
            "energy" => Self::Energy,
            "suggestions" => Self::Suggestions,
            "vibes" => Self::Vibes,
            "scale-words" => Self::ScaleWords,
            "api" => Self::Api,
            _ => Self::Tools,
        }
    }

    fn describe(self) -> (&'static str, &'static str) {
        match self {
            Self::Tools => (
                "Library tools",
                "Prepare tracks, review files, and exchange libraries with other DJ apps.",
            ),
            Self::Settings => (
                "Settings",
                "Manage folder monitoring, key analysis, and local integrations.",
            ),
            Self::Import => (
                "Import DJ library",
                "Review tracks and playlists before merging them into the catalog.",
            ),
            Self::Export => (
                "Export DJ file",
                "Save a portable copy of tracks or playlists for another DJ application.",
            ),
            Self::Tags => (
                "Import tags and ratings",
                "Match entries from a JSON file to tracks by their full filename.",
            ),
            Self::Rekordbox => (
                "Update Rekordbox",
                "Review changes to comments, tags, and star ratings in the local Rekordbox Collection.",
            ),
            Self::Backup => (
                "Back up catalog",
                "Save a copy of the catalog, including track metadata and playlists. Audio files stay in their current locations.",
            ),
            Self::Restore => (
                "Restore catalog",
                "Replace the current catalog from an OpenLib backup. OpenLib first saves a copy of the current catalog.",
            ),
            Self::Diagnostics => (
                "Export diagnostics",
                "Save one text file that helps to find a problem. It has the OpenLib version and kind of build, your system, the library format number, how many tracks, playlists and sets you have, and OpenLib’s record of its errors and crashes. It has no file or folder names, track titles, playlist or set names, settings or tokens.",
            ),
            Self::Watch => (
                "Watch folder",
                "Automatically import new audio files into Incoming.",
            ),
            Self::Incoming => (
                "Review incoming tracks",
                "Select the arrivals you’ve checked. Reviewed tracks stay in the library.",
            ),
            Self::WriteTags => (
                "Write audio tags",
                "Copy catalog metadata into MP3, FLAC, and M4A files. OpenLib saves originals before writing.",
            ),
            Self::Organize => (
                "Organize audio files",
                "Preview new paths before moving audio. Playlist membership and links are updated together.",
            ),
            Self::Relink => (
                "Relink missing tracks",
                "Match unavailable paths to audio files in a new location.",
            ),
            Self::Duplicates => (
                "Review duplicate tracks",
                "Compare versions by metadata, file content, or audio signature.",
            ),
            Self::Recipes => (
                "Clean up metadata",
                "Preview a batch edit before applying it to your catalog.",
            ),
            Self::Cues => (
                "Apply a cue template",
                "Create cue points and loops at consistent positions across several tracks.",
            ),
            Self::Phrases => (
                "Phrase prep",
                "Analyze or edit song structure, vocal timing, and mix anchors for the focused track.",
            ),
            Self::PhraseCues => ("Cue suggestions", "Preview and add suggested hot cues."),
            Self::SetList => (
                "Match a set list",
                "Find track requests in your library and save the matched tracks as a playlist.",
            ),
            Self::Tracklist => (
                "New set from a tracklist",
                "Paste a tracklist or choose a file. Every line becomes a slot, also the ones your library has no match for.",
            ),
            Self::Key => (
                "Key analysis",
                "Choose the model used to detect musical keys. Existing keys are kept until you re-analyze them.",
            ),
            Self::Energy => (
                "Tune energy estimates",
                "Set the energy of tracks you know well and use them as references. The estimates of all other tracks then follow your scale.",
            ),
            Self::Suggestions => (
                "Matches",
                "Matches are the tracks that fit after another one, or in a slot of a set. They can also learn from what you keep and play.",
            ),
            Self::Vibes => (
                "Vibes",
                "OpenLib can listen to your tracks and describe how they sound, such as dark or bright, chilled or driving. These are estimates and can be wrong.",
            ),
            Self::ScaleWords => (
                "Stars and energy",
                "What each star and each energy level means. These words show when you point at one, in the filters and in Track details.",
            ),
            Self::Api => (
                "Local API",
                "Allow other apps on this computer to access the OpenLib catalog over loopback HTTP.",
            ),
        }
    }

    fn open(
        self,
        backend: &Backend,
        context: Context,
        skipped: duplicates::Skipped,
    ) -> Result<Screen> {
        match self {
            Self::Tools => Ok(self.index(&[
                Self::Import,
                Self::Export,
                Self::Tags,
                #[cfg(target_os = "macos")]
                Self::Rekordbox,
                Self::Recipes,
                Self::Cues,
                Self::Phrases,
                Self::SetList,
                Self::Incoming,
                Self::Duplicates,
                Self::Relink,
                Self::Organize,
                Self::WriteTags,
            ])),
            Self::Settings => Ok(self.index(&[
                Self::Watch,
                Self::Key,
                Self::Energy,
                Self::Suggestions,
                Self::Vibes,
                Self::ScaleWords,
                Self::Api,
                Self::Backup,
                Self::Restore,
                Self::Diagnostics,
            ])),
            Self::Import
            | Self::Export
            | Self::Tags
            | Self::Rekordbox
            | Self::Backup
            | Self::Restore
            | Self::Diagnostics => interchange::open(self, backend, context),
            Self::Duplicates => Ok(duplicates::setup(skipped)),
            Self::WriteTags | Self::Organize | Self::Relink => files::open(self, backend, context),
            Self::Phrases => phrases::open(backend, context),
            Self::PhraseCues => phrases::cue_screen(
                backend,
                context.focused.context("Load a track to review its cue suggestions.")?,
            ),
            Self::Recipes | Self::Cues | Self::SetList | Self::Tracklist => {
                prepare::open(self, backend, context)
            }
            Self::Energy => energy::open(backend),
            Self::Suggestions => suggestions::open(backend),
            Self::Vibes => vibes::open(backend),
            Self::Watch | Self::Incoming | Self::Key | Self::ScaleWords | Self::Api => settings::open(self, backend),
        }
    }

    fn index(self, pages: &[Self]) -> Screen {
        let mut screen = Screen::new(self);
        for &page in pages {
            let (title, detail) = page.describe();
            screen
                .rows
                .push(Row::info(title, detail).action(Action::open("Open", page)));
        }
        screen
    }
}

#[derive(Default)]
struct Screen {
    title: String,
    description: String,
    /// Shown while the screen has nothing but text and buttons.
    heading: &'static str,
    status: String,
    fields: Vec<Field>,
    rows: Vec<Row>,
    actions: Vec<Action>,
    page: usize,
    reviewing_duplicates: bool,
    failed: bool,
    choice_effect: Option<ChoiceEffect>,
    marker_template: Option<Vec<prepare::MarkerDraft>>,
    phrase_timeline: Vec<WorkflowPhraseMark>,
    phrase_duration: String,
    phrase_preview_scope: bool,
    live_watch: bool,
    rows_when: Option<ChoiceFilter>,
    columns: Option<interchange::Columns>,
    reset_confirmation: Option<&'static str>,
    /// Every row has a choice to make, and none of them is left out. So nothing to check off.
    keeps_all_rows: bool,
    /// The fields stay the same ones when the screen is replaced, and the keyboard with them.
    keeps_fields: bool,
    /// Where to go as soon as this screen arrives.
    then: Option<String>,
}

#[derive(Clone, Copy)]
struct ChoiceFilter {
    key: &'static str,
    values: &'static [&'static str],
    invert: bool,
}

impl ChoiceFilter {
    fn accepts(self, screen: &Screen) -> bool {
        let selected = screen.option(self.key);
        let value = selected.as_str().unwrap_or_else(|| text(&selected["kind"]));
        self.values.contains(&value) != self.invert
    }
}

struct ChoiceEffect {
    key: &'static str,
    choices: Vec<(Value, String)>,
    placeholder: String,
}

impl Screen {
    fn new(page: Page) -> Self {
        let (title, description) = page.describe();
        Self::titled(title, description)
    }

    fn titled(title: impl Into<String>, description: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            description: description.into(),
            ..Self::default()
        }
    }

    fn text(&self, key: &str) -> &str {
        &self.field(key).value
    }

    fn checked(&self, key: &str) -> bool {
        self.field(key).checked
    }

    fn option(&self, key: &str) -> &Value {
        self.field(key).options.value()
    }

    fn field(&self, key: &str) -> &Field {
        self.fields
            .iter()
            .find(|field| field.key == key)
            .expect("workflow field is defined")
    }

    fn selected(&self) -> impl Iterator<Item = &Value> {
        self.rows
            .iter()
            .filter_map(|row| match (&row.selected, row.options.value()) {
                (Some((true, value)), _)
                | (None, value @ (Value::Object(_) | Value::String(_))) => Some(value),
                _ => None,
            })
    }

    fn checked_values(&self) -> Vec<Value> {
        self.selected().cloned().collect()
    }

    fn scope(&self) -> Result<&Value> {
        let ids = self.option("scope");
        ensure!(
            !array(ids).is_empty(),
            "Choose a group that contains tracks."
        );
        Ok(ids)
    }

    fn add_warnings(&mut self, messages: &Value, title: &str) {
        self.rows.extend(
            array(messages)
                .iter()
                .filter_map(Value::as_str)
                .map(|message| Row::info(title, message)),
        );
    }
}

#[derive(Default)]
struct Choices {
    items: Vec<(String, Value)>,
    index: usize,
}

impl Choices {
    fn new(items: impl IntoIterator<Item = (impl Into<String>, impl Into<Value>)>) -> Self {
        Self {
            items: items
                .into_iter()
                .map(|(label, value)| (label.into(), value.into()))
                .collect(),
            index: 0,
        }
    }

    fn value(&self) -> &Value {
        self.items
            .get(self.index)
            .map_or(&Value::Null, |(_, value)| value)
    }

    fn clone_label(&self) -> String {
        self.items
            .get(self.index)
            .map(|(label, _)| label.clone())
            .unwrap_or_default()
    }

    fn select_value(&mut self, label: String, id: String) {
        self.index = self
            .items
            .iter()
            .position(|(_, value)| value == &id)
            .unwrap_or_else(|| {
                self.items.push((label, json!(id)));
                self.items.len() - 1
            });
    }

    fn model(&self) -> ModelRc<slint::SharedString> {
        model(
            self.items
                .iter()
                .map(|(label, _)| label.as_str().into())
                .collect(),
        )
    }
}

#[derive(Default)]
struct Field {
    key: &'static str,
    label: String,
    value: String,
    hint: String,
    options: Choices,
    multiline: bool,
    toggle: bool,
    checked: bool,
    picker: Option<Picker>,
    visibility: Option<ChoiceFilter>,
    /// Runs as soon as it is switched.
    live: Option<Handler>,
}

impl Field {
    fn text(key: &'static str, label: &str, value: &str, hint: &str) -> Self {
        Self {
            key,
            label: label.into(),
            value: value.into(),
            hint: hint.into(),
            ..Self::default()
        }
    }

    fn multiline(key: &'static str, label: &str, value: &str) -> Self {
        Self {
            multiline: true,
            ..Self::text(key, label, value, "")
        }
    }

    fn select(key: &'static str, label: &str, options: Choices) -> Self {
        Self {
            options,
            ..Self::text(key, label, "", "")
        }
    }

    fn toggle(key: &'static str, label: &str, checked: bool) -> Self {
        Self {
            toggle: true,
            checked,
            ..Self::text(key, label, "", "")
        }
    }

    fn path(key: &'static str, label: &str, value: &str, hint: &str, picker: Picker) -> Self {
        Self {
            picker: Some(picker),
            ..Self::text(key, label, value, hint)
        }
    }

    fn when(mut self, key: &'static str, values: &'static [&'static str]) -> Self {
        self.visibility = Some(ChoiceFilter {
            key,
            values,
            invert: false,
        });
        self
    }

    fn unless(mut self, key: &'static str, values: &'static [&'static str]) -> Self {
        self.visibility = Some(ChoiceFilter {
            key,
            values,
            invert: true,
        });
        self
    }

    fn model(&self, index: usize) -> WorkflowField {
        WorkflowField {
            index: index as i32,
            label: self.label.as_str().into(),
            hint: self.hint.as_str().into(),
            value: self.value.as_str().into(),
            options: self.options.model(),
            choice: self.options.index as i32,
            multiline: self.multiline,
            checked: self.checked,
            toggle: self.toggle,
            browse: self.picker.is_some(),
        }
    }
}

#[derive(Default)]
struct Row {
    title: String,
    detail: String,
    selected: Option<(bool, Value)>,
    options: Choices,
    action: Option<Action>,
    extra_actions: Vec<Action>,
    audition_id: String,
    marker_wave: Option<prepare::MarkerWave>,
}

impl Row {
    fn info(title: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            detail: detail.into(),
            ..Self::default()
        }
    }

    fn selected(mut self, checked: bool, value: Value) -> Self {
        self.selected = Some((checked, value));
        self
    }

    fn options(mut self, options: Choices) -> Self {
        self.options = options;
        self
    }

    fn action(mut self, action: Action) -> Self {
        if self.audition_id.is_empty()
            && let Some(id) = &action.audition_id
        {
            self.audition_id = id.clone();
        }
        self.action = Some(action);
        self
    }

    fn extra(mut self, action: Action) -> Self {
        self.extra_actions.push(action);
        self
    }

    fn model(&self) -> WorkflowRow {
        WorkflowRow {
            title: self.title.as_str().into(),
            detail: self.detail.as_str().into(),
            selectable: self.selected.is_some(),
            selected: self
                .selected
                .as_ref()
                .is_some_and(|(selected, _)| *selected),
            options: self.options.model(),
            choice: self.options.index as i32,
            action: self
                .action
                .as_ref()
                .map_or("", |action| &action.label)
                .into(),
            audition_id: self.audition_id.as_str().into(),
            waveform: self
                .marker_wave
                .as_ref()
                .map(prepare::MarkerWave::image)
                .unwrap_or_default(),
            extra_actions: model(
                self.extra_actions
                    .iter()
                    .map(|action| action.label.as_str().into())
                    .collect(),
            ),
        }
    }
}

#[derive(Clone)]
enum Command {
    Open(Page),
    Handler(Handler),
}

struct Action {
    label: String,
    primary: bool,
    selection: bool,
    confirmation: Option<&'static str>,
    required_choice: Option<&'static str>,
    audition_id: Option<String>,
    command: Command,
}

impl Action {
    fn open(label: &str, page: Page) -> Self {
        Self {
            label: label.into(),
            command: Command::Open(page),
            primary: false,
            selection: false,
            confirmation: None,
            required_choice: None,
            audition_id: None,
        }
    }

    fn run(
        label: &str,
        primary: bool,
        handle: impl Fn(&Screen) -> Result<CommandResult> + Send + Sync + 'static,
    ) -> Self {
        Self {
            label: label.into(),
            primary,
            selection: false,
            confirmation: None,
            required_choice: None,
            audition_id: None,
            command: Command::Handler(Arc::new(handle)),
        }
    }

    fn audition(id: &str) -> Self {
        let owned = id.to_owned();
        let mut action = Self::run("Audition", false, move |_| {
            Ok(CommandResult::Audition(owned.clone()))
        });
        action.audition_id = Some(id.to_owned());
        action
    }

    fn selection(mut self) -> Self {
        self.selection = true;
        self
    }

    fn confirmed(mut self, key: &'static str) -> Self {
        self.confirmation = Some(key);
        self
    }

    fn requires_choice(mut self, key: &'static str) -> Self {
        self.required_choice = Some(key);
        self
    }

    fn model(&self, screen: &Screen) -> WorkflowAction {
        WorkflowAction {
            label: self.label.as_str().into(),
            enabled: (!self.selection || screen.selected().next().is_some())
                && self.confirmation.is_none_or(|key| screen.checked(key))
                && screen.columns().is_none_or(interchange::Columns::any)
                && self
                    .required_choice
                    .is_none_or(|key| !text(screen.option(key)).is_empty()),
            primary: self.primary,
        }
    }
}

#[derive(Clone, Copy)]
enum Picker {
    Folder,
    File(&'static str, &'static [&'static str]),
    Save(&'static str, &'static [&'static str]),
}

impl Picker {
    fn choose(self, title: &str, initial: &str) -> Option<String> {
        let mut dialog = FileDialog::new().set_title(title);
        let initial_path = Path::new(initial);
        // It may come from the library, with a path of another system.
        let folder = |path: &Path| path.is_absolute() && path.is_dir();
        if folder(initial_path) {
            dialog = dialog.set_directory(initial_path);
        } else if let Some(directory) = initial_path.parent().filter(|directory| folder(directory)) {
            dialog = dialog.set_directory(directory);
        }
        let path: PathBuf = match self {
            Self::Folder => dialog.pick_folder()?,
            Self::File(filter, exts) => dialog.add_filter(filter, exts).pick_file()?,
            Self::Save(filter, exts) => {
                let mut save = dialog.add_filter(filter, exts);
                if let Some(name) = initial_path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .filter(|name| !name.is_empty())
                {
                    save = save.set_file_name(name);
                }
                save.save_file()?
            }
        };
        path.to_str().map(str::to_owned)
    }
}

enum CommandResult {
    Cancelled,
    Message(String),
    Audition(String),
    AuditionVersion(String),
    PhraseAudition { id: String, start: f64, end: f64, looping: bool },
    PhraseJump { id: String, start: f64 },
    PhraseCountdown { id: String, anchor: f64 },
    PhrasePairPreview { from: String, out: f64, to: String, enter: f64 },
    MixPreview { from: String, out: f64, to: String, enter: f64 },
    CopyApiToken,
    /// A command of the library, such as those of its menus.
    Library(&'static str),
    Navigate(String),
    ChooseTrack {
        /// The row it is for.
        row: usize,
        label: String,
        id: String,
    },
    Work {
        task: Task,
        transition: Transition,
        refresh: bool,
        stop: Option<Arc<AtomicBool>>,
    },
}

fn work(task: impl FnOnce(&Backend) -> Result<Screen> + Send + 'static) -> CommandResult {
    CommandResult::Work {
        task: Box::new(task),
        transition: Transition::Push,
        refresh: false,
        stop: None,
    }
}

fn change(task: impl FnOnce(&Backend) -> Result<Screen> + Send + 'static) -> CommandResult {
    CommandResult::Work {
        task: Box::new(task),
        transition: Transition::Replace,
        refresh: true,
        stop: None,
    }
}

fn reload(task: impl FnOnce(&Backend) -> Result<Screen> + Send + 'static) -> CommandResult {
    CommandResult::Work {
        task: Box::new(task),
        transition: Transition::Replace,
        refresh: false,
        stop: None,
    }
}

fn cancellable_change(
    task: impl FnOnce(&Backend, &AtomicBool) -> Result<Screen> + Send + 'static,
) -> CommandResult {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    CommandResult::Work {
        task: Box::new(move |backend| task(backend, &flag)),
        transition: Transition::Replace,
        refresh: true,
        stop: Some(stop),
    }
}

#[derive(Clone, Copy)]
enum Transition {
    Push,
    Replace,
    ReplaceParent,
}

fn finish_review(
    refresh: bool,
    task: impl FnOnce(&Backend) -> Result<Screen> + Send + 'static,
) -> CommandResult {
    CommandResult::Work {
        task: Box::new(task),
        transition: Transition::ReplaceParent,
        refresh,
        stop: None,
    }
}

fn request(backend: &Backend, action: &str) -> Result<Value> {
    backend.run(action, json!({}))
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn id(value: &Value) -> &str {
    text(&value["id"])
}

fn track_name(track: &Value) -> String {
    let title = text(&track["title"]);
    let title = if title.is_empty() {
        filename(text(&track["path"]))
    } else {
        title
    };
    let artist = text(&track["artist"]);
    match (artist.is_empty(), title.is_empty()) {
        (_, true) => "Untitled track".into(),
        (true, false) => title.into(),
        (false, false) => format!("{artist} · {title}"),
    }
}

fn filename(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(path)
}

fn scope_options(context: &Context, eligible: impl Fn(&Value) -> bool, catalog: &Value) -> Choices {
    let eligible_ids: std::collections::HashSet<_> = array(&catalog["tracks"])
        .iter()
        .filter(|track| eligible(track))
        .map(id)
        .collect();
    let selected: Vec<_> = context
        .selected
        .iter()
        .filter(|id| eligible_ids.contains(id.as_str()))
        .collect();
    let visible: Vec<_> = context
        .visible
        .iter()
        .filter(|id| eligible_ids.contains(id.as_str()))
        .collect();
    let all: Vec<_> = array(&catalog["tracks"])
        .iter()
        .filter(|track| eligible(track))
        .map(id)
        .collect();
    let mut options = Vec::new();
    if !selected.is_empty() {
        options.push((
            format!("Selected tracks ({})", selected.len()),
            json!(selected),
        ));
    }
    if !visible.is_empty() {
        options.push((
            format!("Current results ({})", visible.len()),
            json!(visible),
        ));
    }
    if let Some(playlist) = context.playlist.as_ref().and_then(|current| {
        array(&catalog["playlists"])
            .iter()
            .find(|playlist| id(playlist) == current)
    }) {
        let members: Vec<_> = array(&playlist["trackIds"])
            .iter()
            .map(text)
            .filter(|id| eligible_ids.contains(id))
            .collect();
        if !members.is_empty() {
            options.push((
                format!("Playlist · {} ({})", text(&playlist["name"]), members.len()),
                json!(members),
            ));
        }
    }
    options.push((format!("All eligible tracks ({})", all.len()), json!(all)));
    Choices::new(options)
}

fn active(track: &Value) -> bool {
    track["archived"] != true
}

fn reveal(path: &str) -> Result<CommandResult> {
    system::reveal_file(path)?;
    Ok(CommandResult::Cancelled)
}

fn copy(value: &str, what: &str) -> Result<CommandResult> {
    system::copy_text(value)?;
    Ok(CommandResult::Message(format!("{what} copied.")))
}

fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(rows))
}

struct Completion {
    screen: Result<Screen>,
    transition: Transition,
    refresh: bool,
}

#[derive(Default)]
struct Session {
    screen: Screen,
    back: Vec<Screen>,
    result: Option<mpsc::Receiver<Completion>>,
    worker: Option<thread::JoinHandle<()>>,
    stop: Option<Arc<AtomicBool>>,
    skipped_duplicates: duplicates::Skipped,
    last_watch_check: Option<Instant>,
}

impl Session {
    fn render(&self, ui: &MainWindow) {
        let global = ui.global::<Workflows>();
        global.set_title(self.screen.title.as_str().into());
        global.set_description(self.screen.description.as_str().into());
        global.set_heading(self.screen.heading.into());
        global.set_status(self.screen.status.as_str().into());
        global.set_live_status("".into());
        global.set_live_status_error(false);
        self.render_effect(ui);
        self.render_markers(ui);
        global.set_phrase_timeline(model(self.screen.phrase_timeline.clone()));
        global.set_phrase_duration(self.screen.phrase_duration.as_str().into());
        global.set_can_go_back(!self.back.is_empty());
        global.set_failed(self.screen.failed);
        self.render_fields(ui);
        self.render_rows(ui);
        self.render_columns(ui);
        self.render_actions(ui);
    }

    fn render_fields(&self, ui: &MainWindow) {
        let global = ui.global::<Workflows>();
        let fields = self
            .screen
            .fields
            .iter()
            .enumerate()
            .filter(|(_, field)| {
                field
                    .visibility
                    .is_none_or(|visibility| visibility.accepts(&self.screen))
            })
            .map(|(index, field)| field.model(index))
            .collect();
        global.set_fields(if self.screen.keeps_fields {
            refill(global.get_fields(), fields)
        } else {
            model(fields)
        });
    }

    fn poll_watch(&mut self, ui: &MainWindow, backend: &Backend) {
        let global = ui.global::<Workflows>();
        if !global.get_open()
            || !self.screen.live_watch
            || self.result.is_some()
            || self
                .last_watch_check
                .is_some_and(|last| last.elapsed() < Duration::from_secs(3))
        {
            return;
        }
        self.last_watch_check = Some(Instant::now());
        if let Ok(status) = request(backend, "watchStatus") {
            let (text, errored) = settings::watch_status(&status);
            global.set_live_status(text.into());
            global.set_live_status_error(errored);
        }
    }

    fn invalidate_confirmation(&mut self, ui: &MainWindow) {
        if let Some(key) = self.screen.reset_confirmation
            && let Some(field) = self.screen.fields.iter_mut().find(|field| field.key == key)
            && field.checked
        {
            field.checked = false;
            self.render_fields(ui);
        }
    }

    fn render_effect(&self, ui: &MainWindow) {
        let message = self.screen.choice_effect.as_ref().map_or("", |effect| {
            let choice = self.screen.option(effect.key);
            effect
                .choices
                .iter()
                .find(|(value, _)| value == choice)
                .map_or(effect.placeholder.as_str(), |(_, message)| message.as_str())
        });
        ui.global::<Workflows>().set_review_effect(message.into());
    }

    fn render_markers(&self, ui: &MainWindow) {
        let global = ui.global::<Workflows>();
        global.set_marker_editor(self.screen.marker_template.is_some());
        if let Some(markers) = &self.screen.marker_template {
            global.set_markers(model(
                markers.iter().map(prepare::MarkerDraft::model).collect(),
            ));
            global.set_marker_unit(
                if self.screen.option("units") == "beats" {
                    "beats"
                } else {
                    "s"
                }
                .into(),
            );
        } else {
            global.set_markers(ModelRc::default());
        }
    }

    fn stop_review_audition(&self, ui: &MainWindow) {
        let deck = ui.global::<Deck>();
        if self.screen.reviewing_duplicates {
            deck.invoke_stop_audition();
        } else if self.screen.phrase_preview_scope && deck.get_auditioning() && !deck.get_phrase_status().is_empty() {
            deck.invoke_clear_phrase_prep();
        }
    }

    fn render_rows(&self, ui: &MainWindow) {
        let global = ui.global::<Workflows>();
        let visible = self
            .screen
            .rows_when
            .is_none_or(|filter| filter.accepts(&self.screen));
        global.set_rows_visible(visible);
        global.set_page_index(self.screen.page as i32);
        global.set_page_count(if visible {
            self.screen.rows.len().div_ceil(ROWS_PER_PAGE) as i32
        } else {
            0
        });
        if visible {
            global.set_rows(model(
                self.screen
                    .rows
                    .iter()
                    .skip(self.screen.page * ROWS_PER_PAGE)
                    .take(ROWS_PER_PAGE)
                    .map(Row::model)
                    .collect(),
            ));
        } else {
            global.set_rows(ModelRc::default());
        }
        global.set_revision(global.get_revision().wrapping_add(1));
    }

    fn row_index(&self, index: i32) -> usize {
        self.screen.page * ROWS_PER_PAGE + index.max(0) as usize
    }

    fn render_actions(&self, ui: &MainWindow) {
        let global = ui.global::<Workflows>();
        let mut checkable = 0;
        let mut checked = 0;
        for row in &self.screen.rows {
            if let Some((included, _)) = &row.selected {
                checkable += 1;
                checked += i32::from(*included);
            } else if row.options.items.len() > 1 {
                checkable += 1;
                if matches!(row.options.value(), Value::Object(_) | Value::String(_)) {
                    checked += 1;
                }
            }
        }
        global.set_checked_count(checked);
        global.set_checkable_count(if global.get_rows_visible() && !self.screen.keeps_all_rows {
            checkable
        } else {
            0
        });
        let actions = ui.global::<Workflows>().get_actions();
        ui.global::<Workflows>().set_actions(refill(
            actions,
            self.screen
                .actions
                .iter()
                .map(|action| action.model(&self.screen))
                .collect(),
        ));
    }

    fn error(ui: &MainWindow, error: anyhow::Error) {
        let global = ui.global::<Workflows>();
        global.set_failed(true);
        global.set_status(format!("{error:#}").into());
    }

    fn execute(
        &mut self,
        ui: &MainWindow,
        backend: &Backend,
        command: Command,
        context: &dyn Fn() -> Context,
    ) {
        if self.result.is_some() {
            return;
        }
        let outcome = match command {
            Command::Open(page) => {
                let context = context();
                let skipped = self.skipped_duplicates.clone();
                Ok(work(move |backend| page.open(backend, context, skipped)))
            }
            Command::Handler(handle) => handle(&self.screen),
        };
        match outcome {
            Ok(CommandResult::Work {
                task,
                transition,
                refresh,
                stop,
            }) => {
                let backend = backend.clone();
                let (send, receive) = mpsc::sync_channel(1);
                match thread::Builder::new()
                    .name("openlib-workflow".into())
                    .spawn(move || {
                        let _ = send.send(Completion {
                            screen: task(&backend),
                            transition,
                            refresh,
                        });
                    }) {
                    Ok(worker) => {
                        self.result = Some(receive);
                        self.worker = Some(worker);
                        self.stop = stop;
                        let global = ui.global::<Workflows>();
                        global.set_busy(true);
                        global.set_cancellable(self.stop.is_some());
                        global.set_failed(false);
                        global.set_status("Working…".into());
                    }
                    Err(error) => Self::error(ui, error.into()),
                }
            }
            Ok(CommandResult::Message(message)) => {
                ui.global::<Workflows>().set_failed(false);
                ui.global::<Workflows>().set_status(message.into());
            }
            Ok(CommandResult::Audition(id)) => ui.global::<Deck>().invoke_play_id(id.into()),
            Ok(CommandResult::AuditionVersion(id)) => {
                ui.global::<Deck>().invoke_audition_id(id.into(), true)
            }
            Ok(CommandResult::PhraseAudition { id, start, end, looping }) => {
                ui.global::<Deck>().invoke_phrase_audition(id.into(), start as f32, end as f32, looping)
            }
            Ok(CommandResult::PhraseJump { id, start }) => {
                ui.global::<Deck>().invoke_phrase_jump(id.into(), start as f32)
            }
            Ok(CommandResult::PhraseCountdown { id, anchor }) => {
                ui.global::<Deck>().invoke_phrase_countdown(id.into(), anchor as f32)
            }
            Ok(CommandResult::PhrasePairPreview { from, out, to, enter }) => {
                ui.global::<Deck>().invoke_phrase_pair_preview(from.into(), out as f32, to.into(), enter as f32)
            }
            Ok(CommandResult::MixPreview { from, out, to, enter }) => {
                let view = ui.global::<super::Transition>();
                view.invoke_open_pair(from.into(), out as f32, to.into(), enter as f32)
            }
            Ok(CommandResult::ChooseTrack { row, label, id }) => {
                let Some(previous) = self.back.last_mut() else {
                    return;
                };
                let Some(item) = previous.rows.get_mut(row) else {
                    return;
                };
                item.options.select_value(label, id);
                item.detail = "Library match selected".into();
                self.screen = self.back.pop().expect("previous results exist");
                self.render(ui);
            }
            Ok(CommandResult::CopyApiToken) => {
                match request(backend, "localApiToken")
                    .and_then(|result| copy(text(&result["token"]), "Access token"))
                {
                    Ok(CommandResult::Message(message)) => {
                        ui.global::<Workflows>().set_status(message.into());
                    }
                    Ok(_) => {}
                    Err(error) => Self::error(ui, error),
                }
            }
            // Later, because it may open this page again while this session is in use here.
            Ok(CommandResult::Library(command)) => {
                let ui = ui.as_weak();
                Timer::single_shot(Duration::ZERO, move || {
                    if let Some(ui) = ui.upgrade() {
                        ui.global::<Workspace>().invoke_command(command.into());
                    }
                });
            }
            Ok(CommandResult::Navigate(id)) => ui.global::<Workspace>().invoke_navigate(id.into()),
            Ok(CommandResult::Cancelled) => {}
            Err(error) => Self::error(ui, error),
        }
    }

    fn poll(&mut self, ui: &MainWindow) -> bool {
        let Some(result) = &self.result else {
            return false;
        };
        let result = match result.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => None,
        };
        self.result = None;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.stop = None;
        ui.global::<Workflows>().set_busy(false);
        ui.global::<Workflows>().set_cancellable(false);
        match result {
            Some(Completion {
                screen: Ok(screen),
                transition,
                refresh,
            }) => {
                self.stop_review_audition(ui);
                match transition {
                    Transition::Push if !self.screen.title.is_empty() => {
                        self.back.push(std::mem::replace(&mut self.screen, screen));
                    }
                    Transition::ReplaceParent => {
                        self.back.pop();
                        self.screen = screen;
                    }
                    _ => self.screen = screen,
                }
                self.render(ui);
                if let Some(target) = self.screen.then.take() {
                    // Going there closes this session, which is still in use here.
                    let ui = ui.as_weak();
                    Timer::single_shot(Duration::ZERO, move || {
                        if let Some(ui) = ui.upgrade() {
                            ui.global::<Workspace>().invoke_navigate(target.into());
                        }
                    });
                }
                if refresh && self.screen.phrase_preview_scope {
                    ui.global::<Deck>().invoke_reload_phrases();
                }
                refresh
            }
            Some(Completion {
                screen: Err(error), ..
            }) => {
                Self::error(ui, error);
                false
            }
            None => {
                Self::error(
                    ui,
                    anyhow::anyhow!("The operation stopped before returning a result."),
                );
                false
            }
        }
    }
}

pub(super) struct Controller {
    _timer: Timer,
    session: Rc<RefCell<Session>>,
}

impl Drop for Controller {
    fn drop(&mut self) {
        let mut session = self.session.borrow_mut();
        if let Some(flag) = session.stop.take() {
            flag.store(true, Ordering::Relaxed);
        }
        if let Some(worker) = session.worker.take() {
            let _ = worker.join();
        }
    }
}

pub(super) fn migrate_legacy_duplicate_review(backend: &Backend, directory: &Path) -> Result<()> {
    use sha2::{Digest, Sha256};

    if backend.kept_duplicate_groups()?.is_some() {
        return Ok(());
    }
    let scope = Sha256::digest(directory.as_os_str().as_encoded_bytes());
    let key = format!("openlib.duplicateKeepBoth.v1.{scope:x}");
    let kept = super::legacy_storage::read(&key)
        .into_iter()
        .find_map(|(name, raw)| {
            (name == key)
                .then(|| serde_json::from_str(&raw).ok())
                .flatten()
        })
        .unwrap_or_default();
    backend.save_kept_duplicate_groups(&kept)
}

pub(super) fn install(
    ui: &MainWindow,
    backend: Backend,
    refresh: impl Fn() + 'static,
    context: impl Fn() -> Context + 'static,
    prepare_backup: impl Fn(bool) -> Result<()> + 'static,
) -> Controller {
    let session = Rc::new(RefCell::new(Session::default()));
    let context = Rc::new(context);
    let global = ui.global::<Workflows>();
    let ui_weak = ui.as_weak();

    global.on_show({
        let ui = ui_weak.clone();
        move |page| {
            if let Some(ui) = ui.upgrade() {
                ui.global::<Workflows>().invoke_show_for_track(page, "".into());
            }
        }
    });

    global.on_show_for_track({
        let session = session.clone();
        let ui = ui_weak.clone();
        let backend = backend.clone();
        let context = context.clone();
        move |page, track| {
            let Some(ui) = ui.upgrade() else {
                return;
            };
            let Ok(mut state) = session.try_borrow_mut() else {
                return;
            };
            if state.result.is_some() {
                return;
            }
            state.stop_review_audition(&ui);
            state.screen = Screen::default();
            state.back.clear();
            state.render(&ui);
            let page = Page::parse(&page);
            let (title, description) = page.describe();
            let global = ui.global::<Workflows>();
            global.set_title(title.into());
            global.set_description(description.into());
            global.set_open(true);
            state.execute(&ui, &backend, Command::Open(page), &|| {
                let mut context = context();
                if !track.is_empty() {
                    let id = track.to_string();
                    if !context.selected.contains(&id) {
                        context.selected.clear();
                    }
                    context.focused = Some(id);
                }
                context
            });
        }
    });

    global.on_close({
        let session = session.clone();
        let ui = ui_weak.clone();
        move || {
            if let Some(ui) = ui.upgrade() {
                let global = ui.global::<Workflows>();
                if !global.get_busy() {
                    session.borrow().stop_review_audition(&ui);
                    global.set_open(false);
                }
            }
        }
    });

    global.on_cancel({
        let session = session.clone();
        let ui = ui_weak.clone();
        move || {
            let Some(ui) = ui.upgrade() else {
                return;
            };
            if let Some(flag) = &session.borrow().stop {
                flag.store(true, Ordering::Relaxed);
                let global = ui.global::<Workflows>();
                global.set_cancellable(false);
                global.set_status("Stopping after the current track…".into());
            }
        }
    });

    global.on_back({
        let session = session.clone();
        let ui = ui_weak.clone();
        move || {
            let Some(ui) = ui.upgrade() else {
                return;
            };
            let mut state = session.borrow_mut();
            if state.result.is_none()
                && let Some(previous) = state.back.pop()
            {
                state.stop_review_audition(&ui);
                state.screen = previous;
                state.render(&ui);
            }
        }
    });

    global.on_turn_page({
        let session = session.clone();
        let ui = ui_weak.clone();
        move |direction| {
            let Some(ui) = ui.upgrade() else {
                return;
            };
            let mut state = session.borrow_mut();
            let last = state
                .screen
                .rows
                .len()
                .div_ceil(ROWS_PER_PAGE)
                .saturating_sub(1);
            let next = state
                .screen
                .page
                .saturating_add_signed(direction as isize)
                .min(last);
            if state.screen.page != next {
                state.screen.page = next;
                state.render_rows(&ui);
            }
        }
    });

    global.on_toggle_all({
        let session = session.clone();
        let ui = ui_weak.clone();
        move |checked| {
            let Some(ui) = ui.upgrade() else {
                return;
            };
            let mut state = session.borrow_mut();
            for (included, _) in state
                .screen
                .rows
                .iter_mut()
                .filter_map(|row| row.selected.as_mut())
            {
                *included = checked;
            }
            state.invalidate_confirmation(&ui);
            state.render_rows(&ui);
            state.render_actions(&ui);
        }
    });

    global.on_edit({
        let session = session.clone();
        move |index, value| {
            if let Some(field) = session.borrow_mut().screen.fields.get_mut(index as usize) {
                field.value = value.to_string();
            }
        }
    });
    global.on_choose({
        let session = session.clone();
        let ui = ui_weak.clone();
        move |index, option| {
            let Some(ui) = ui.upgrade() else {
                return;
            };
            let mut state = session.borrow_mut();
            if let Some(field) = state.screen.fields.get_mut(index as usize)
                && (0..field.options.items.len() as i32).contains(&option)
            {
                field.options.index = option as usize;
            }
            if state
                .screen
                .fields
                .iter()
                .any(|field| field.visibility.is_some())
            {
                let current = ui.global::<Workflows>().get_fields();
                let next = state
                    .screen
                    .fields
                    .iter()
                    .enumerate()
                    .filter(|(_, field)| {
                        field
                            .visibility
                            .is_none_or(|filter| filter.accepts(&state.screen))
                    })
                    .map(|(index, _)| index as i32);
                if !current.iter().map(|field| field.index).eq(next) {
                    state.render_fields(&ui);
                }
            }
            if state.screen.rows_when.is_some() {
                state.render_rows(&ui);
            }
            state.render_effect(&ui);
            state.render_columns(&ui);
            if state.screen.marker_template.is_some() {
                ui.global::<Workflows>().set_marker_unit(
                    if state.screen.option("units") == "beats" {
                        "beats"
                    } else {
                        "s"
                    }
                    .into(),
                );
            }
            state.render_actions(&ui);
        }
    });
    global.on_edit_marker({
        let session = session.clone();
        move |index, field, value| {
            let mut state = session.borrow_mut();
            if let Some(marker) = state
                .screen
                .marker_template
                .as_mut()
                .and_then(|markers| markers.get_mut(index as usize))
            {
                marker.edit(field, value.to_string());
            }
        }
    });

    global.on_add_marker({
        let session = session.clone();
        let ui = ui_weak.clone();
        move || {
            let Some(ui) = ui.upgrade() else {
                return;
            };
            let mut state = session.borrow_mut();
            if let Some(markers) = state.screen.marker_template.as_mut()
                && markers.len() < prepare::MAX_TEMPLATE_MARKERS
            {
                markers.push(prepare::MarkerDraft::new(
                    "",
                    (markers.len() * 16).to_string(),
                ));
                state.render_markers(&ui);
            }
        }
    });

    global.on_remove_marker({
        let session = session.clone();
        let ui = ui_weak.clone();
        move |index| {
            let Some(ui) = ui.upgrade() else {
                return;
            };
            let mut state = session.borrow_mut();
            if let Some(markers) = state.screen.marker_template.as_mut()
                && (index as usize) < markers.len()
            {
                markers.remove(index as usize);
                state.render_markers(&ui);
            }
        }
    });

    global.on_toggle_field({
        let session = session.clone();
        let ui = ui_weak.clone();
        let backend = backend.clone();
        move |index, checked| {
            let Some(ui) = ui.upgrade() else {
                return;
            };
            let mut state = session.borrow_mut();
            if let Some(field) = state.screen.fields.get_mut(index as usize) {
                field.checked = checked;
                if let Some(handle) = field.live.clone() {
                    let command = Command::Handler(handle);
                    return state.execute(&ui, &backend, command, &Context::default);
                }
            }
            state.render_actions(&ui);
        }
    });
    global.on_browse({
        let session = session.clone();
        let ui = ui_weak.clone();
        move |index| {
            let Some(ui) = ui.upgrade() else {
                return;
            };
            let selection = session
                .borrow()
                .screen
                .fields
                .get(index as usize)
                .and_then(|field| Some((field.picker?, field.label.clone(), field.value.clone())));
            if let Some((picker, title, initial)) = selection
                && let Some(path) = picker.choose(&title, &initial)
            {
                let mut state = session.borrow_mut();
                let field = &mut state.screen.fields[index as usize];
                field.value = path;
                state.render_fields(&ui);
            }
        }
    });
    global.on_toggle_row({
        let session = session.clone();
        let ui = ui_weak.clone();
        move |index, checked| {
            let Some(ui) = ui.upgrade() else {
                return;
            };
            let mut state = session.borrow_mut();
            let index = state.row_index(index);
            if let Some(row) = state.screen.rows.get_mut(index)
                && let Some((value, _)) = &mut row.selected
            {
                *value = checked;
                state.invalidate_confirmation(&ui);
            }
            state.render_actions(&ui);
        }
    });
    global.on_choose_row({
        let session = session.clone();
        let ui = ui_weak.clone();
        move |index, option| {
            let Some(ui) = ui.upgrade() else {
                return;
            };
            let mut state = session.borrow_mut();
            let index = state.row_index(index);
            if let Some(row) = state.screen.rows.get_mut(index)
                && (0..row.options.items.len() as i32).contains(&option)
                && row.options.index != option as usize
            {
                row.options.index = option as usize;
                state.invalidate_confirmation(&ui);
            }
            state.render_actions(&ui);
        }
    });

    interchange::install_columns(ui, &session);

    let watch_backend = backend.clone();
    let execute = {
        let session = session.clone();
        let ui = ui_weak.clone();
        Rc::new(move |index: i32, row_action: Option<i32>| {
            let Some(ui) = ui.upgrade() else {
                return;
            };
            let Ok(mut state) = session.try_borrow_mut() else {
                return;
            };
            let action = match row_action {
                Some(action) => state
                    .screen
                    .rows
                    .get(state.row_index(index))
                    .and_then(|row| {
                        if action < 0 {
                            row.action.as_ref()
                        } else {
                            row.extra_actions.get(action as usize)
                        }
                    }),
                None => state.screen.actions.get(index as usize),
            };
            if let Some(action) = action {
                if row_action.is_none() {
                    let is_restore = state.screen.title == Page::Restore.describe().0;
                    let is_backup = state.screen.title == Page::Backup.describe().0;
                    if (is_restore || is_backup)
                        && let Err(error) = prepare_backup(is_restore)
                    {
                        let global = ui.global::<Workflows>();
                        global.set_status(format!("{error:#}").into());
                        global.set_failed(true);
                        return;
                    }
                }
                let command = action.command.clone();
                state.execute(&ui, &backend, command, &*context);
            }
        })
    };
    global.on_execute({
        let execute = execute.clone();
        move |index| execute(index, None)
    });
    global.on_submit_primary({
        let session = session.clone();
        let execute = execute.clone();
        move || {
            let index = {
                let state = session.borrow();
                state
                    .screen
                    .actions
                    .iter()
                    .position(|action| action.primary && action.model(&state.screen).enabled)
            };
            if let Some(index) = index {
                execute(index as i32, None);
            }
        }
    });
    global.on_act_row({
        let execute = execute.clone();
        move |index| execute(index, Some(-1))
    });
    global.on_act_extra(move |index, action| execute(index, Some(action)));

    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(80), {
        let session = session.clone();
        move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let Ok(mut state) = session.try_borrow_mut() else {
                return;
            };
            let changed = state.poll(&ui);
            state.poll_watch(&ui, &watch_backend);
            if !ui.global::<Workflows>().get_open() && ui.global::<Deck>().get_auditioning() {
                state.stop_review_audition(&ui);
            }
            drop(state);
            if changed {
                refresh();
            }
        }
    });
    Controller {
        _timer: timer,
        session,
    }
}
