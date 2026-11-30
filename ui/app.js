'use strict';

const $ = id => document.getElementById(id);
const api = window.openlib;
const audio = $('audio');
const dialog = $('dialog');
const contextMenu = $('context-menu');

const formatLabels = {
  rekordbox: ['Rekordbox XML', 'xml'],
  traktor: ['Traktor NML', 'nml'],
  virtualdj: ['VirtualDJ XML', 'xml'],
  itunes: ['Apple Music / iTunes XML', 'xml'],
  serato: ['Legacy Serato crate', 'crate'],
  m3u: ['M3U playlist', 'm3u8'],
  csv: ['CSV track list', 'csv'],
};
const audioExtensions = ['mp3', 'wav', 'flac', 'aif', 'aiff', 'm4a', 'aac', 'ogg', 'opus', 'mp4', 'webm'];
const librarySections = [
  ['tracks', 'All tracks'],
  ['incoming', 'Incoming'],
  ['history', 'Recently previewed'],
  ['archive', 'Archive'],
];
const healthSections = [
  ['missing', 'Missing files'],
  ['duplicates', 'Duplicates'],
];
const navIconPaths = {
  tracks: '<circle cx="8" cy="8" r="5.5"/><circle cx="8" cy="8" r="1.4"/>',
  incoming: '<path d="M8 2.5v7m-2.5-2.5L8 9.5l2.5-2.5M3 10v3h10v-3"/>',
  history: '<circle cx="8" cy="8" r="5.5"/><path d="M8 5v3.2l2 1.1"/>',
  archive: '<path d="M3 6.5h10v6.5H3zM2.5 3.5h11v3h-11zm4 5.5h3"/>',
  missing: '<path d="M8 2.5 14 13H2L8 2.5zm0 4v2.5m0 2v.1"/>',
  duplicates: '<rect x="3" y="5.5" width="7.5" height="7.5" rx="1"/><path d="M5.5 5.5V4a1 1 0 0 1 1-1H12a1 1 0 0 1 1 1v5.5a1 1 0 0 1-1 1h-1.5"/>',
  folder: '<path d="M2.5 5a1 1 0 0 1 1-1H7l1.5 1.5h4a1 1 0 0 1 1 1V12a1 1 0 0 1-1 1h-9a1 1 0 0 1-1-1z"/>',
  favorite: '<path d="m8 2.5 1.65 3.35 3.7.55-2.68 2.6.63 3.7L8 10.95l-3.3 1.75.63-3.7-2.68-2.6 3.7-.55z"/>',
  smartlist: '<path d="M3 4h5M3 8h3m-3 4h3m5-8.5-3 5h3l-1 4 3-5h-3z"/>',
  playlist: '<path d="M3 4.5h10M3 8h10m-10 3.5h6"/>',
};
const allSectionLabels = new Map([...librarySections, ...healthSections]);
const CUE_PALETTE = [
  '#22d3ee', '#818cf8', '#34d399', '#fbbf24',
  '#ff6b6b', '#c084fc', '#38bdf8', '#a3e635',
];
const CUE_PALETTE_NAMES = [
  'Cyan', 'Indigo', 'Emerald', 'Amber',
  'Coral', 'Purple', 'Sky', 'Lime',
];
const CUE_NAME_PRESETS = ['Intro', 'Build', 'Drop', 'Break', 'Vocal', 'Outro'];
const HOT_CUE_SLOTS = 8;
const STAR_RATING_MEANINGS = [
  ['Chill', 'Odpoczynek, rozmowy, brak intensywnego tańca.'],
  ['Warmup', 'Bujanie się, pierwsze osoby wchodzą na parkiet.'],
  ['Groove', 'Regularny taniec, umiarkowana aktywność publiki.'],
  ['High Energy', 'Intensywny taniec, duża aktywność parkietu.'],
  ['Peak', 'Maksymalna reakcja publiki: skakanie, krzyki, intensywny taniec lub głośne wspólne śpiewanie.'],
];
const TRACK_LAYOUT_KEY = 'openlib.trackTable.v1';
const TRACK_TITLE_COLUMN = { label: 'Title', width: 172, minWidth: 128 };
const MAX_TRACK_COLUMN_WIDTH = 2400;
const TRACK_COLUMNS = {
  artist: { label: 'Artist', width: 112 },
  cueCount: { label: 'Hot Cues', width: 84 },
  bpm: { label: 'BPM', width: 56, numeric: true },
  key: { label: 'Key', width: 84 },
  genre: { label: 'Genre', width: 92 },
  duration: { label: 'Time', width: 54, numeric: true },
  rating: { label: 'Rating', width: 103, numeric: true },
  tags: { label: 'Tags', width: 160 },
  album: { label: 'Album', width: 145 },
  albumArtist: { label: 'Album Artist', width: 130 },
  year: { label: 'Year', width: 62, numeric: true },
  comment: { label: 'Comment', width: 200 },
  label: { label: 'Label', width: 120 },
  remixer: { label: 'Remixer', width: 130 },
  composer: { label: 'Composer', width: 130 },
  grouping: { label: 'Grouping', width: 120 },
  mix: { label: 'Mix', width: 120 },
  trackNumber: { label: 'Track #', width: 68, numeric: true },
  addedAt: { label: 'Date Added', width: 115 },
  audioSpecs: { label: 'Audio specs', width: 220 },
};
const DEFAULT_TRACK_COLUMNS = ['artist', 'bpm', 'key', 'rating', 'tags', 'cueCount', 'genre', 'duration'];
const TRACK_WINDOW_THRESHOLD = 160;
const TRACK_WINDOW_OVERSCAN = 12;
const trackCollator = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' });
const NEUTRAL_COVER_SVG = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 96 96" fill="none"><rect width="96" height="96" fill="#242526"/><circle cx="48" cy="48" r="28" stroke="#666664" stroke-width="2"/><circle cx="48" cy="48" r="17" stroke="#464746" stroke-width="1.5"/><circle cx="48" cy="48" r="6.5" fill="#343536" stroke="#868582" stroke-width="1.5"/><circle cx="48" cy="48" r="2" fill="#a3a19d"/></svg>`;
const NEUTRAL_COVER_URL = `data:image/svg+xml;utf8,${encodeURIComponent(NEUTRAL_COVER_SVG)}`;

let library = { tracks: [], playlists: [], canUndo: false };
let libraryTags = [];
let tracksById = new Map();
let view = 'tracks';
let inspected = null;
let inspectorTagQuery = '';
let inspectorSave = null;
let inspectorSaveTimer;
let inspectorSavingDraft;
let inspectorSaveError = '';
const inspectorDrafts = new Map();
const inspectorBaselines = new WeakMap();
const inspectorFields = ['title', 'artist', 'genre', 'bpm', 'key', 'album', 'comment'];
let steppingPlayback = false;
let trackLayout = readTrackLayout();
let playing = null;
let queue = [];
let sort = { field: '', direction: 1 };
let quickFilter = 'all';
const checked = new Set();
let selectionAnchor = null;
let focusedTrack = null;
let inspectSequence = 0;
let extraFilters = [];
const collectionViews = new Map();
const collapsedFolders = new Set();
let trackDrag = null;
let queueDrag = null;
let prepExpanded = false;
let tableTracks = [];
let paintedTrackRange = [];
let trackWindowFrame = 0;
let duplicateCount = null;
let pendingSeek = null;
let pendingAutoPlay = false;
let activeLoop = null;
let playbackRecorded = false;
let setSessionIds = null;
let playbackSource = null;
let playHistory = [];
let quantizeEnabled = true;
let watchState = null;
let toastTimer;
let toastRemaining = 3500;
let toastStartedAt = 0;
let submitDialog;
let flashSlotTimer;
let lastFlashedSlot = -1;
const COMPACT_BREAKPOINT = 960;
let desktopInspectorOpen = false;
let userToggledDesktopInspector = false;
let compactDrawerOpen = false;
let lastCompactState = window.innerWidth <= COMPACT_BREAKPOINT;
let inspectorReturnFocus = null;
let dialogReturnFocus = null;
let contextMenuReturnFocus = null;
const trackSearchText = new WeakMap();
const trackAudioSpecs = new WeakMap();
const pendingAudioSpecs = new Set();
let readingAudioSpecs = false;
const overviewRequests = new WeakSet();
let coverObserver = null;
const WAVEFORM_VERSION = 1;
const waveformDetails = new Map();
const analysisInFlight = new Map();
const analysisFailures = new Map();
const analysisJobs = [];
let nextAnalysisJobId = 0;
let automaticAnalysisPaused = false;
let activityJobsMarkup;
let activityFailuresMarkup;
let autoAnalysisTimer;
let manualAnalysisCount = 0;
let analysisPaintTimer;
const analysisRepaintIds = new Set();

function readTrackLayout() {
  const available = Object.keys(TRACK_COLUMNS);
  let saved;
  try {
    saved = JSON.parse(localStorage.getItem(TRACK_LAYOUT_KEY));
  } catch {
    // Use the default layout if the saved value cannot be read.
  }
  const knownKeys = keys => Array.isArray(keys) ? keys.filter(key => available.includes(key)) : [];
  const savedOrder = knownKeys(saved?.order);
  const visible = new Set(Array.isArray(saved?.visible) ? knownKeys(saved.visible) : DEFAULT_TRACK_COLUMNS);
  const widths = {};
  for (const key of ['title', ...available]) {
    const width = saved?.widths?.[key];
    if (Number.isFinite(width)) widths[key] = limitTrackColumnWidth(key, width);
  }
  return {
    order: [...new Set([...savedOrder, ...DEFAULT_TRACK_COLUMNS, ...available])],
    visible: [...visible],
    density: saved?.density === 'compact' ? 'compact' : 'default',
    widths,
  };
}

function isCompactLayout() {
  return window.innerWidth <= COMPACT_BREAKPOINT;
}

function captureFocusDescriptor(el = document.activeElement) {
  if (!el || el === document.body || el === document.documentElement) return null;
  if (el.id) return { selector: `#${CSS.escape(el.id)}` };
  const deckSlot = el.closest('#cue-pads [data-cue-slot]');
  if (deckSlot) {
    const slot = deckSlot.dataset.cueSlot;
    const action = el.dataset.cueEdit !== undefined ? '[data-cue-edit]' : el.dataset.cueDelete !== undefined ? '[data-cue-delete]' : '[data-cue-pad]';
    return {
      selector: `#cue-pads [data-cue-slot="${slot}"] ${action}`,
      fallback: `#cue-pads [data-cue-slot="${slot}"] [data-cue-pad]`,
    };
  }
  const inspSlot = el.closest('#inspector [data-inspector-slot]');
  if (inspSlot) {
    const slot = inspSlot.dataset.inspectorSlot;
    const action = el.dataset.cueEdit !== undefined ? '[data-cue-edit]' : el.dataset.cueDelete !== undefined ? '[data-cue-delete]' : '[data-cue-pad]';
    return {
      selector: `#inspector [data-inspector-slot="${slot}"] ${action}`,
      fallback: `#inspector [data-inspector-slot="${slot}"] [data-cue-pad]`,
    };
  }
  const row = el.closest('#tracks tr[data-id]');
  if (row) {
    const id = CSS.escape(row.dataset.id);
    const sub = el.dataset.inspect !== undefined ? '[data-inspect]' : el.dataset.play !== undefined ? '[data-play]' : el.dataset.check !== undefined ? '[data-check]' : '[data-inspect]';
    return {
      selector: `#tracks tr[data-id="${id}"] ${sub}`,
      fallback: '#tracks [data-inspect]',
    };
  }
  if (el.closest('#inspector') && el.dataset.ratingSet) {
    return { selector: `#inspector [data-rating-set="${CSS.escape(el.dataset.ratingSet)}"]`, fallback: '#inspector .star-btn' };
  }
  if (el.closest('#inspector') && el.dataset.tagToggle) {
    return { selector: `#inspector [data-tag-toggle="${CSS.escape(el.dataset.tagToggle)}"]`, fallback: '#tag-picker-input' };
  }
  if (el.closest('#inspector #track-form') && el.name) {
    return { selector: `#inspector #track-form [name="${CSS.escape(el.name)}"]` };
  }
  if (el.closest('#inspector') && el.dataset.ui) {
    return { selector: `#inspector [data-ui="${CSS.escape(el.dataset.ui)}"]`, fallback: '#toggle-inspector' };
  }
  if (el.closest('#sidebar') && el.dataset.view) {
    return { selector: `#sidebar [data-view="${CSS.escape(el.dataset.view)}"]` };
  }
  if (el.closest('#sidebar') && el.dataset.ui) {
    return { selector: `#sidebar [data-ui="${CSS.escape(el.dataset.ui)}"]` };
  }
  return null;
}

function restoreFocusDescriptor(desc) {
  if (!desc) return false;
  for (const sel of [desc.selector, desc.fallback]) {
    if (!sel) continue;
    const target = document.querySelector(sel);
    if (target && !target.disabled && !target.closest('[hidden]') && !target.closest('[inert]')) {
      target.focus({ preventScroll: true });
      return true;
    }
  }
  return false;
}

function escape(value) {
  return String(value ?? '').replace(/[&<>"']/g, symbol =>
    ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[symbol]);
}

/* ── Embedded Cover Art & Bounded Lazy Cache ─────────────────────── */
function trackCoverCacheKey(track) {
  if (!track || !track.id) return '';
  return `${track.id}\u0001${track.path || ''}\u0001${track.missing ? 1 : 0}`;
}

function renderArtHtml(track, extraClass = '', { eager = true } = {}) {
  const cls = `art${extraClass ? ` ${extraClass}` : ''}`;
  let url;
  if (track?.id && !track.missing && track.path && api?.coverURL) {
    // Keep browser cache entries stable across renders and invalidate them when a track is relinked.
    let revision = 2166136261;
    for (let index = 0; index < track.path.length; index++) {
      revision = Math.imul(revision ^ track.path.charCodeAt(index), 16777619);
    }
    url = api.coverURL(track.id, (revision >>> 0).toString(36));
  }
  const deferred = url && !eager ? ` data-cover-src="${escape(url)}"` : '';
  return `<span class="${cls}"><img draggable="false" src="${escape(deferred ? NEUTRAL_COVER_URL : url || NEUTRAL_COVER_URL)}"${deferred} alt="" decoding="async"></span>`;
}

function renderSleeveHtml(track = null) {
  return `<span class="sleeve">${renderArtHtml(track)}</span>`;
}

function loadRowCover(image) {
  image.src = image.dataset.coverSrc;
  delete image.dataset.coverSrc;
}

function observeRowCovers() {
  const container = $('track-list');
  coverObserver ??= typeof IntersectionObserver === 'function' ? new IntersectionObserver(entries => {
    for (const { isIntersecting, target } of entries) {
      if (!isIntersecting) continue;
      coverObserver.unobserve(target);
      if (target.isConnected) loadRowCover(target);
    }
  }, { root: container, rootMargin: '400px 0px' }) : null;
  coverObserver?.disconnect();
  for (const image of $('tracks').querySelectorAll('img[data-cover-src]')) {
    if (coverObserver) coverObserver.observe(image);
    else loadRowCover(image);
  }
}

document.addEventListener('error', event => {
  const image = event.target;
  if (image instanceof HTMLImageElement && image.parentElement?.classList.contains('art') &&
      image.getAttribute('src') !== NEUTRAL_COVER_URL) {
    image.src = NEUTRAL_COVER_URL;
  }
}, true);

function clock(seconds, precision = 0) {
  const digits = Number(precision);
  const scale = 10 ** digits;
  const round = digits === 3 ? Math.round : Math.floor;
  const units = Number.isFinite(seconds) && seconds > 0 ? round(seconds * scale) : 0;
  const whole = Math.floor(units / scale);
  const time = `${Math.floor(whole / 60)}:${String(whole % 60).padStart(2, '0')}`;
  return digits ? `${time}.${String(units % scale).padStart(digits, '0')}` : time;
}

function formatTotalDuration(tracks) {
  const total = tracks.reduce((sum, track) => sum + (Number(track.duration) > 0 ? Number(track.duration) : 0), 0);
  if (total <= 0) return '';
  const hours = Math.floor(total / 3600);
  const mins = Math.floor((total % 3600) / 60);
  const secs = Math.floor(total % 60);
  return hours > 0 ? `${hours}h ${mins}m` : `${mins}:${String(secs).padStart(2, '0')}`;
}

function cueColor(cue, fallbackSlot = 0) {
  if (typeof cue?.color === 'string' && /^#[0-9a-fA-F]{6}$/.test(cue.color)) return cue.color;
  const idx = Number.isInteger(cue?.slot) && cue.slot >= 0 ? cue.slot : fallbackSlot;
  return CUE_PALETTE[idx % CUE_PALETTE.length];
}

function cueColorClass(color) {
  const index = CUE_PALETTE.findIndex(c => c.toLowerCase() === String(color || '').toLowerCase());
  return index >= 0 ? `cue-c${index}` : '';
}

function applyCustomCueColors(root) {
  for (const node of root.querySelectorAll('[data-cue-hex]')) {
    node.style.setProperty('--cue-color', node.dataset.cueHex);
  }
}

function slottedCues(track) {
  const cues = Array.isArray(track?.cues) ? track.cues : [];
  const slots = Array(HOT_CUE_SLOTS).fill(null);
  const extra = [];
  cues.forEach((cue, index) => {
    const slot = cue?.slot;
    if (Number.isInteger(slot) && slot >= 0 && slot < HOT_CUE_SLOTS && !slots[slot]) {
      slots[slot] = { cue, index };
    } else {
      extra.push({ cue, index });
    }
  });
  return { slots, extra };
}

function nextFreeSlot(track) {
  const { slots } = slottedCues(track);
  const idx = slots.findIndex(entry => !entry);
  return idx >= 0 ? idx : null;
}

/* Sonner Principle: pause toast timer on hover or when tab is hidden */
function scheduleToastDismiss() {
  clearTimeout(toastTimer);
  toastStartedAt = Date.now();
  toastTimer = setTimeout(() => {
    $('toast').hidden = true;
  }, toastRemaining);
}

function pauseToastDismiss() {
  clearTimeout(toastTimer);
  toastRemaining = Math.max(600, toastRemaining - (Date.now() - toastStartedAt));
}

function notify(message, error = false) {
  const toast = $('toast');
  toast.setAttribute('role', error ? 'alert' : 'status');
  toast.setAttribute('aria-live', error ? 'assertive' : 'polite');
  toast.textContent = message;
  toast.classList.toggle('error', error);
  toast.hidden = false;
  toastRemaining = error ? 8000 : 3500;
  scheduleToastDismiss();
}

$('toast')?.addEventListener('pointerenter', pauseToastDismiss);
$('toast')?.addEventListener('pointerleave', () => {
  if (!$('toast').hidden) scheduleToastDismiss();
});
document.addEventListener('visibilitychange', () => {
  if ($('toast')?.hidden) return;
  if (document.hidden) pauseToastDismiss();
  else scheduleToastDismiss();
});

async function guarded(task, button) {
  const hadFocus = button && (document.activeElement === button || button.contains(document.activeElement));
  const focusDesc = hadFocus ? captureFocusDescriptor(document.activeElement) : null;
  if (button) button.disabled = true;
  try {
    return await task();
  } catch (error) {
    notify(error.message?.replace(/^Error invoking remote method '[^']+': Error: /, '') || String(error), true);
  } finally {
    if (button?.isConnected && button.id !== 'undo') button.disabled = false;
    if (focusDesc && !dialog.open && !document.querySelector('dialog[open]') && (document.activeElement === document.body || !document.activeElement)) {
      restoreFocusDescriptor(focusDesc);
    }
  }
}

function syncVolumeFill() {
  const vol = $('volume');
  if (vol) {
    const pct = Math.round(Number(vol.value) * 100);
    vol.style.setProperty('--filled', `${pct}%`);
    vol.setAttribute('aria-valuetext', `${pct}%`);
  }
}

function init() {
  syncVolumeFill();
  renderTrackHeader();
  if (!api) {
    $('empty').hidden = false;
    $('empty').textContent = 'Open the OpenLib desktop app to manage your music.';
    return;
  }
  audio.volume = Number($('volume').value);
  guarded(async () => {
    await refresh();
    const trackWithDraft = findInspectorDraftTrack();
    if (trackWithDraft) {
      selectInspectorTrack(trackWithDraft.id, { openDrawer: true });
      notify('Recovered track metadata draft');
    }
    await refreshWatchStatus();
    window.monitorWatchFolder?.({
      call: (action, payload = {}) => api.run(action, payload),
      onChanged: async () => {
        await refresh();
        await refreshWatchStatus();
      },
    });
  });
}

async function refreshWatchStatus() {
  try {
    watchState = await api.run('watchStatus');
    const dot = $('watch-dot');
    const label = $('watch-pill-label');
    if (watchState?.enabled && watchState?.path) {
      dot.classList.add('on');
      label.textContent = 'Watch active';
    } else {
      dot.classList.remove('on');
      label.textContent = watchState?.path ? 'Watch paused' : 'Watch folder';
    }
  } catch {
    // Watch status is optional.
  }
}

async function refresh() {
  const [nextLibrary, nextTags] = await Promise.all([
    api.run('workspaceState'),
    api.run('listTags').catch(() => []),
  ]);
  library = nextLibrary;
  libraryTags = Array.isArray(nextTags) ? nextTags : [];
  tracksById = new Map(library.tracks.map(track => [track.id, track]));
  if (view.startsWith('playlist:') && !currentPlaylist()) view = 'tracks';
  if (inspected && !tracksById.has(inspected)) inspected = null;
  if (playing && !tracksById.has(playing)) unloadAudio();
  for (const id of checked) if (!tracksById.has(id)) checked.delete(id);
  queue = queue.filter(id => tracksById.has(id));
  if (view === 'history') playHistory = await api.run('playHistory');
  else playHistory = [];
  render();
  scheduleAutoAnalysis();
}

function hasTrackOverview(track) {
  return Boolean(track?.hasPeaks || track?.peaks?.length);
}

function needsWaveform(track) {
  return Boolean(track && !track.missing && (track.waveformVersion !== WAVEFORM_VERSION || !hasTrackOverview(track)));
}

function scheduleAutoAnalysis() {
  if (automaticAnalysisPaused || autoAnalysisTimer || analysisInFlight.size || manualAnalysisCount) return;
  autoAnalysisTimer = setTimeout(async () => {
    autoAnalysisTimer = null;
    if (automaticAnalysisPaused || analysisInFlight.size || manualAnalysisCount) return;
    const eligible = track => track && needsWaveform(track) && analysisFailures.get(track.id)?.path !== track.path;
    const loaded = tracksById.get(playing);
    const next = eligible(loaded) ? loaded : library.tracks.find(eligible);
    if (!next) return;
    try {
      await analyzeOne(next.id);
    } catch {
      // The deck offers a retry and the queue continues with the next track.
    } finally {
      scheduleAutoAnalysis();
    }
  }, 200);
}

function renderAnalysisHint(track) {
  const hint = $('deck-analyze-hint');
  const failure = track && analysisFailures.get(track.id);
  const error = failure?.path === track?.path ? failure : null;
  const running = track && analysisInFlight.has(track.id);
  hint.hidden = !track || track.missing || (!error && !needsWaveform(track));
  hint.disabled = Boolean(running);
  hint.textContent = running ? 'Analyzing waveform…' : error ? 'Retry waveform analysis' : 'Analyze waveform now';
  hint.title = error?.message || 'Analyze waveform, BPM and key';
}

function queueAnalysisRepaint(id) {
  if (id) analysisRepaintIds.add(id);
  if (analysisPaintTimer) return;
  analysisPaintTimer = setTimeout(() => {
    analysisPaintTimer = null;
    if (trackDrag) {
      queueAnalysisRepaint();
      return;
    }
    const focus = captureFocusDescriptor();
    if (analysisRepaintIds.size) renderCollection();
    if (analysisRepaintIds.has(inspected)) {
      const input = document.activeElement;
      const selection = input?.closest('#track-form') && input.selectionStart != null
        ? [input.selectionStart, input.selectionEnd] : null;
      renderInspector();
      if (selection) {
        restoreFocusDescriptor(focus);
        document.activeElement?.setSelectionRange?.(...selection);
      }
    }
    analysisRepaintIds.clear();
    if (focus && document.activeElement === document.body && !document.querySelector('dialog[open]')) {
      restoreFocusDescriptor(focus);
    }
  }, 800);
}

function analyzeOne(id, manual = false, reanalyze) {
  const inFlight = analysisInFlight.get(id);
  if (inFlight) {
    return reanalyze
      ? inFlight.catch(() => {}).then(() => analyzeOne(id, manual, reanalyze))
      : inFlight;
  }
  const track = tracksById.get(id);
  if (!track) return Promise.reject(new Error('Track is unavailable.'));
  const request = api.run('analyzeTrack', {
    id, background: true, ...(manual ? { recordUndo: true } : {}),
    ...(reanalyze === 'missing-key' ? { missingKeyOnly: true } : reanalyze ? { reanalyze } : {}),
  }).then(result => {
    analysisFailures.delete(id);
    const current = tracksById.get(id);
    if (current?.path === track.path && Object.keys(result.changes || {}).length) {
      Object.assign(current, result.changes);
      if (Object.hasOwn(result.changes, 'key')) trackSearchText.delete(current);
      if (Object.hasOwn(result.changes || {}, 'waveformVersion')) waveformDetails.delete(id);
      queueAnalysisRepaint(id);
    }
    if (result.keyError) throw new Error(result.keyError);
    return result;
  }).catch(error => {
    if (tracksById.get(id)?.path === track.path) {
      analysisFailures.set(id, { path: track.path, message: error.message || String(error), reanalyze });
    }
    queueAnalysisRepaint();
    throw error;
  }).finally(() => {
    analysisInFlight.delete(id);
    renderActivity();
    if (id === playing) renderPlayer();
  });
  analysisInFlight.set(id, request);
  renderActivity();
  if (id === playing) renderAnalysisHint(track);
  return request;
}

function deckWaveform(track) {
  if (!track || track.waveformVersion !== WAVEFORM_VERSION) return null;
  const saved = waveformDetails.get(track.id);
  if (saved?.path === track.path) return saved.data;
  const entry = { path: track.path, data: null };
  waveformDetails.delete(track.id);
  waveformDetails.set(track.id, entry);
  if (waveformDetails.size > 6) waveformDetails.delete(waveformDetails.keys().next().value);
  api.run('getWaveform', { id: track.id }).then(result => {
    if (!result || waveformDetails.get(track.id) !== entry) return;
    const samples = Uint8Array.fromBase64
      ? Uint8Array.fromBase64(result.samples)
      : Uint8Array.from(atob(result.samples), byte => byte.charCodeAt(0));
    entry.data = { ...result, samples };
    if (playing === track.id) renderTimeline();
  }).catch(() => {
    // The overview remains usable with the saved peak summary.
  });
  return null;
}

function loadDeckOverview(track) {
  if (!track?.hasPeaks || track.peaks || overviewRequests.has(track)) return;
  overviewRequests.add(track);
  api.run('getTrackOverviews', { ids: [track.id] }).then(overviews => {
    if (tracksById.get(track.id) !== track || track.peaks) return;
    track.peaks = overviews[track.id];
    if (playing === track.id) renderTimeline();
  }).catch(() => {});
}

function getKnownTags() {
  const map = new Map();
  for (const raw of libraryTags) {
    const tag = normalizeTagText(raw);
    if (tag && !map.has(tag.toLocaleLowerCase())) map.set(tag.toLocaleLowerCase(), tag);
  }
  for (const track of library.tracks) {
    for (const raw of track.tags || []) {
      const tag = normalizeTagText(raw);
      if (tag && !map.has(tag.toLocaleLowerCase())) map.set(tag.toLocaleLowerCase(), tag);
    }
  }
  return [...map.values()].sort((a, b) => a.localeCompare(b, undefined, { sensitivity: 'base' }));
}

function normalizeTagText(value) {
  return String(value ?? '').trim().replace(/\s+/g, ' ');
}

function canonicalTagName(value) {
  const cleaned = normalizeTagText(value);
  if (!cleaned) return '';
  const folded = cleaned.toLocaleLowerCase();
  const known = getKnownTags().find(t => t.toLocaleLowerCase() === folded);
  return known || cleaned;
}

function parseTags(tagsInput) {
  const rawList = Array.isArray(tagsInput)
    ? tagsInput
    : String(tagsInput ?? '').split(',');
  const result = [];
  const seen = new Set();
  for (const raw of rawList) {
    const tag = canonicalTagName(raw);
    if (!tag) continue;
    const folded = tag.toLocaleLowerCase();
    if (seen.has(folded)) continue;
    seen.add(folded);
    result.push(tag);
  }
  return result;
}

function currentPlaylist() {
  return library.playlists.find(playlist => view === `playlist:${playlist.id}`);
}

function activeTracks() {
  return library.tracks.filter(track => !track.archived);
}

function collection() {
  const playlist = currentPlaylist();
  if (playlist) return (playlist.trackIds || []).map(id => tracksById.get(id)).filter(Boolean);
  if (view === 'archive') return library.tracks.filter(track => track.archived);
  if (view === 'incoming') return library.tracks.filter(track => track.incoming && !track.archived);
  if (view === 'history') return playHistory.map(entry => tracksById.get(entry.id)).filter(Boolean);
  if (view === 'missing') return library.tracks.filter(track => track.missing && !track.archived);
  if (view === 'duplicates') return [];
  if (view === 'last-import') return lastImportedTrackIds.map(id => tracksById.get(id)).filter(Boolean);
  return activeTracks();
}

function matchesQuickFilter(track) {
  if (quickFilter === 'unanalyzed') return !hasTrackOverview(track);
  if (quickFilter === 'cues') return Array.isArray(track.cues) && track.cues.length > 0;
  if (quickFilter === 'nocues') return !Array.isArray(track.cues) || track.cues.length === 0;
  return true;
}

function visibleTracks() {
  const terms = $('search').value.trim().toLocaleLowerCase().split(/\s+/).filter(Boolean);
  const genre = $('genre').value;
  const activeTag = ($('tag-filter')?.value || '').trim().toLocaleLowerCase();
  const tracks = collection().filter(track => {
    if (!matchesQuickFilter(track)) return false;
    if (!extraFilters.every(rule => matchesExtraFilter(track, rule))) return false;
    if (genre && track.genre !== genre) return false;
    if (activeTag && !(track.tags || []).some(tag => normalizeTagText(tag).toLocaleLowerCase() === activeTag)) {
      return false;
    }
    if (!terms.length) return true;
    let haystack = trackSearchText.get(track);
    if (haystack === undefined) {
      haystack = [track.title, track.artist, track.album, track.genre, track.key, track.comment, ...(track.tags || [])]
        .join(' ').toLocaleLowerCase();
      trackSearchText.set(track, haystack);
    }
    return terms.every(word => haystack.includes(word));
  });
  return sortTracks(tracks, sort);
}

function matchesExtraFilter(track, { field, operator, value }) {
  const actual = track[field];
  if (operator === 'empty') return actual == null || actual === '' || actual.length === 0;
  if (operator === 'gte') return actual != null && Number(actual) >= Number(value);
  if (operator === 'lte') return actual != null && Number(actual) <= Number(value);
  const folded = String(value).toLocaleLowerCase();
  return Array.isArray(actual)
    ? actual.some(item => item.toLocaleLowerCase() === folded)
    : String(actual ?? '').toLocaleLowerCase() === folded;
}

function openTrackFilters() {
  const value = (name, op = 'is') => extraFilters.find(rule => rule.field === name && rule.operator === op)?.value ?? '';
  const selectedTags = extraFilters.filter(rule => rule.field === 'tags').map(rule => rule.value);
  const missingField = extraFilters.find(rule => rule.operator === 'empty')?.field;
  openDialog('Track filters', `<div class="dialog-fields">
    <div class="form-row">${field('bpmMin', 'Minimum BPM', value('bpm', 'gte'), 'type="number" min="1" max="999" step=".01"')}${field('bpmMax', 'Maximum BPM', value('bpm', 'lte'), 'type="number" min="1" max="999" step=".01"')}</div>
    ${field('key', 'Musical key', value('key'), 'placeholder="e.g. 8A"')}
    ${field('rating', 'Minimum rating', value('rating', 'gte'), 'type="number" min="1" max="5"')}
    <label class="form-field"><span class="form-label">Missing metadata</span><select name="missing">
      <option value="">Any</option>${['artist', 'album', 'genre', 'key', 'bpm', 'rating', 'tags'].map(name =>
        `<option value="${name}" ${name === missingField ? 'selected' : ''}>${escape(TRACK_COLUMNS[name].label)}</option>`).join('')}
    </select></label>
    <details><summary>Require all selected tags ${selectedTags.length ? `(${selectedTags.length})` : ''}</summary>
    <div class="filter-tag-list">${getKnownTags().map(tag => `<label><input type="checkbox" name="tags" value="${escape(tag)}" ${selectedTags.includes(tag) ? 'checked' : ''}> ${escape(tag)}</label>`).join('') || '<p class="muted">No tags in this library.</p>'}</div></details>
    <button type="button" class="plain" data-ui="manage-tags">Manage tags</button>
  </div>`, data => {
    const min = data.get('bpmMin');
    const max = data.get('bpmMax');
    if (min && max && Number(min) > Number(max)) throw new Error('Minimum BPM exceeds maximum BPM.');
    extraFilters = [];
    if (min) extraFilters.push({ field: 'bpm', operator: 'gte', value: min });
    if (max) extraFilters.push({ field: 'bpm', operator: 'lte', value: max });
    if (data.get('key').trim()) extraFilters.push({ field: 'key', operator: 'is', value: data.get('key').trim() });
    if (data.get('rating')) extraFilters.push({ field: 'rating', operator: 'gte', value: data.get('rating') });
    if (data.get('missing')) extraFilters.push({ field: data.get('missing'), operator: 'empty' });
    for (const tag of data.getAll('tags')) extraFilters.push({ field: 'tags', operator: 'is', value: tag });
    onFilterControlChanged();
  }, 'Apply filters');
}

function sortTracks(tracks, { field, direction }) {
  if (!field) return tracks;
  if (field === 'audioSpecs') {
    if (tracks.some(track => !track.missing && trackAudioSpecs.get(track) === undefined)) return tracks;
    return tracks.sort((a, b) => {
      const left = trackAudioSpecs.get(a);
      const right = trackAudioSpecs.get(b);
      if (!left || !right) return Number(Boolean(right)) - Number(Boolean(left));
      for (const key of ['sampleRate', 'bitDepth', 'bitrateKbps']) {
        if (left[key] === right[key]) continue;
        if (left[key] == null) return 1;
        if (right[key] == null) return -1;
        return direction * (left[key] - right[key]);
      }
      return direction * trackCollator.compare(left.codec, right.codec);
    });
  }
  const value = track => {
    if (field === 'cueCount') return track.cues?.length || 0;
    if (field === 'tags') return (track.tags || []).join(', ');
    return track[field];
  };
  return tracks.sort((a, b) => {
    const left = value(a);
    const right = value(b);
    if (left === null || left === undefined || left === '') return right == null || right === '' ? 0 : 1;
    if (right === null || right === undefined || right === '') return -1;
    const comparison = typeof left === 'number' && typeof right === 'number'
      ? left - right
      : trackCollator.compare(String(left), String(right));
    return comparison * direction;
  });
}

function renderNavigation() {
  const active = activeTracks();
  const incomingCount = active.filter(track => track.incoming).length;
  const missingCount = active.filter(track => track.missing).length;
  const counts = {
    tracks: active.length,
    incoming: incomingCount > 0 ? incomingCount : undefined,
    archive: library.tracks.length - active.length,
    missing: missingCount,
    duplicates: duplicateCount,
  };

  function navButton(key, icon, name, count, alert = false) {
    const selected = view === key;
    return `<button type="button" data-view="${escape(key)}" class="${selected ? 'active' : ''}"${selected ? ' aria-current="page"' : ''}>
      <svg class="nav-icon" aria-hidden="true" viewBox="0 0 16 16" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round">${navIconPaths[icon]}</svg>
      <span class="nav-label">${escape(name)}</span>${Number.isInteger(count) ? `<span class="nav-count${alert && count > 0 ? ' alert' : ''}">${count}</span>` : ''}
      </button>`;
  }

  $('sections').innerHTML = librarySections.map(([key, label]) =>
    navButton(key, key, label, counts[key], key === 'incoming')).join('') +
    (lastImportedTrackIds.length ? navButton('last-import', 'incoming', 'Imported tracks', lastImportedTrackIds.length) : '');

  $('maintenance').innerHTML = healthSections.map(([key, label]) =>
    navButton(key, key, label, counts[key], key === 'missing')).join('');

  const favorites = library.playlists.filter(playlist => playlist.favorite && !playlist.isFolder);
  $('favorites-section').hidden = favorites.length === 0;
  $('favorites').innerHTML = favorites.map(playlist =>
    navButton(`playlist:${playlist.id}`, 'favorite', playlist.name, playlist.trackIds?.length || 0)).join('');

  const children = new Map();
  for (const playlist of library.playlists) {
    const parentId = playlist.parentId ?? null;
    if (!children.has(parentId)) children.set(parentId, []);
    children.get(parentId).push(playlist);
  }
  function tree(parentId) {
    return (children.get(parentId) || []).map(playlist => {
      const entry = navButton(`playlist:${playlist.id}`,
        playlist.isFolder ? 'folder' : playlist.favorite ? 'favorite' : playlist.smartRules ? 'smartlist' : 'playlist',
        playlist.name, playlist.isFolder ? undefined : playlist.trackIds?.length || 0);
      if (!playlist.isFolder) return entry;
      const collapsed = collapsedFolders.has(playlist.id);
      return `<div class="folder-row"><button type="button" class="plain folder-disclosure" data-folder="${escape(playlist.id)}" aria-expanded="${!collapsed}" aria-label="${collapsed ? 'Expand' : 'Collapse'} ${escape(playlist.name)}">${collapsed ? '▸' : '▾'}</button>${entry}</div>` +
        (collapsed ? '' : `<div class="nav-children">${tree(playlist.id)}</div>`);
    }).join('');
  }
  $('playlists').innerHTML = library.playlists.length
    ? tree(null)
    : '<small>Create playlists, folders, or smartlists.</small>';
}

function renderCollection() {
  const playlist = currentPlaylist();
  const tracks = collection();
  const currentGenre = $('genre').value;
  const genres = [...new Set(tracks.map(track => track.genre).filter(Boolean))].sort((a, b) => a.localeCompare(b));
  $('genre').innerHTML = '<option value="">All genres</option>' +
    genres.map(genre => `<option value="${escape(genre)}">${escape(genre)}</option>`).join('');
  if (genres.includes(currentGenre)) $('genre').value = currentGenre;

  const tagFilterEl = $('tag-filter');
  if (tagFilterEl) {
    const currentTag = tagFilterEl.value;
    const knownTags = getKnownTags();
    tagFilterEl.innerHTML = '<option value="">All tags</option>' +
      knownTags.map(tag => `<option value="${escape(tag)}">${escape(tag)}</option>`).join('');
    const matchedTag = knownTags.find(tag => tag.toLocaleLowerCase() === currentTag.toLocaleLowerCase());
    tagFilterEl.value = matchedTag || '';
  }

  $('collection-title').textContent = playlist?.name || (view === 'last-import' ? 'Imported tracks' : allSectionLabels.get(view)) || 'All tracks';
  const trackCount = `${tracks.length} ${tracks.length === 1 ? 'track' : 'tracks'}`;
  const totalDur = formatTotalDuration(tracks);
  const summaries = {
    missing: `${trackCount} with missing audio files`,
    duplicates: duplicateCount == null ? 'Check for duplicate files and tracks' : `${duplicateCount} ${duplicateCount === 1 ? 'group' : 'groups'} of possible duplicates`,
    archive: `${trackCount} in the archive`,
    incoming: `${trackCount} to review`,
  };
  $('collection-summary').textContent = summaries[view] ||
    `${trackCount}${totalDur ? ` · ${totalDur}` : ''}${playlist?.smartRules?.length ? ' · Smartlist' : ''}`;

  const showHistory = view === 'history' && tracks.length;
  $('playlist-settings').hidden = !playlist && !showHistory;
  $('playlist-settings').textContent = showHistory ? 'Save previews to playlist' : 'Playlist actions';

  const ctx = [];
  if (view === 'missing' && tracks.length) {
    ctx.push('<button type="button" class="primary compact-btn" data-ui="bulk-relink">Relink from folder</button>');
  } else if (view === 'incoming') {
    if (tracks.length) ctx.push('<button type="button" class="primary compact-btn" data-ui="review-all-incoming"></button>');
    ctx.push('<button type="button" class="compact-btn" data-ui="watch-folder">Watch folder settings</button>');
  } else if (view === 'history') {
    ctx.push(`<button type="button" class="compact-btn" data-ui="set-session">${setSessionIds ? `Save set session (${setSessionIds.size})` : 'Start set session'}</button>`);
  } else if (playlist && !playlist.isFolder) {
    ctx.push('<button type="button" class="compact-btn" data-ui="export-library">Export playlist</button>');
  }
  $('context-actions').innerHTML = ctx.join('');

  renderTrackFilters();
  renderTable();
  const duplicateView = view === 'duplicates';
  for (const id of ['table-toolbar', 'track-list']) $(id).hidden = duplicateView;
  document.querySelector('.collection-footer').hidden = duplicateView;
  const review = $('duplicate-review');
  review.hidden = !duplicateView;
  if (duplicateView) renderDuplicateReviewPage(review);
}

function renderDuplicateReviewPage(host) {
  window.renderDuplicateReview?.({
    host, playlists: library.playlists,
    call: (action, payload = {}) => api.run(action, payload),
    beforeAudition: () => audio.pause(), volume: () => audio.volume,
    onChanged: refresh,
    onCount: count => {
      if (count === duplicateCount) return;
      duplicateCount = count;
      renderNavigation();
      if (view === 'duplicates') $('collection-summary').textContent = count == null ? 'Check for duplicate files and tracks' :
        `${count} ${count === 1 ? 'group' : 'groups'} of possible duplicates`;
    },
  });
}

function renderTrackFilters() {
  const quickEl = $('quick-filters');
  const genreEl = $('genre');
  const tagEl = $('tag-filter');
  quickEl.value = quickFilter;
  genreEl?.classList.toggle('is-active', Boolean(genreEl.value));
  tagEl?.classList.toggle('is-active', Boolean(tagEl.value));
  quickEl?.classList.toggle('is-active', quickFilter !== 'all');
  $('more-filters').classList.toggle('is-active', extraFilters.length > 0);
  $('more-filters').textContent = extraFilters.length ? `Filters (${extraFilters.length})` : 'Filters';
  const hasAnyFilter = Boolean($('search').value.trim() || genreEl?.value || tagEl?.value || extraFilters.length || quickFilter !== 'all');
  if ($('clear-filters')) $('clear-filters').hidden = !hasAnyFilter;
  $('save-smartlist').hidden = !hasAnyFilter || !canSaveCollectionFilter();
}

function renderCuePips(track) {
  const cues = Array.isArray(track.cues) ? track.cues : [];
  if (!cues.length) return '<span class="cue-none" aria-hidden="true">—</span><span class="sr-only">No cues</span>';
  const sorted = [...cues].sort((a, b) => (a.slot ?? 99) - (b.slot ?? 99) || a.time - b.time);
  const visible = sorted.slice(0, 6);
  const pips = visible.map((cue, i) => {
    const hex = cueColor(cue, i);
    const cls = cueColorClass(hex);
    const title = `${Number.isInteger(cue.slot) ? `#${cue.slot + 1} ` : ''}${cue.name || (cue.type === 'loop' ? 'Loop' : 'Cue')} · ${clock(cue.time, true)}`;
    return `<span class="cue-pip ${cls}${cue.type === 'loop' ? ' loop' : ''}" data-cue-hex="${escape(hex)}" title="${escape(title)}"></span>`;
  }).join('');
  const extra = sorted.length > 6 ? `<span class="cue-pip-more">+${sorted.length - 6}</span>` : '';
  return `<span class="cue-pips">${pips}${extra}</span>`;
}

function shownTrackColumns() {
  const visible = new Set(trackLayout.visible);
  return trackLayout.order.filter(key => visible.has(key));
}

function limitTrackColumnWidth(key, width) {
  const minimum = key === 'title' ? TRACK_TITLE_COLUMN.minWidth : 48;
  return Math.max(minimum, Math.min(MAX_TRACK_COLUMN_WIDTH, Math.round(width)));
}

function applyTrackColumnWidths(widths = trackLayout.widths) {
  const header = $('track-head-row');
  const columns = ['title', ...shownTrackColumns()];
  const flexible = ['title', 'artist', 'tags', 'album', ...columns]
    .find(key => columns.includes(key) && widths[key] === undefined);
  let tableWidth = 64; // Selection and playback columns.
  for (const cell of header.querySelectorAll('[data-key]')) {
    const key = cell.dataset.key;
    const width = widths[key] ?? TRACK_COLUMNS[key]?.width ?? TRACK_TITLE_COLUMN.width;
    cell.style.width = key === flexible ? '' : `${width}px`;
    tableWidth += width;
  }
  $('track-table').style.minWidth = `${tableWidth}px`;
}

function saveTrackLayout(next) {
  localStorage.setItem(TRACK_LAYOUT_KEY, JSON.stringify(next));
  trackLayout = next;
}

const trackColumnObserver = new ResizeObserver(entries => {
  for (const { target } of entries) {
    const width = Math.round(target.getBoundingClientRect().width);
    if (width > 0) target.querySelector('.track-column-resize')?.setAttribute('aria-valuenow', String(width));
  }
});

function trackColumnResizeHandle(cell, key, label) {
  const handle = document.createElement('span');
  handle.className = 'track-column-resize';
  handle.tabIndex = 0;
  handle.title = `Drag to resize ${label} · Double-click to reset`;
  handle.setAttribute('role', 'separator');
  handle.setAttribute('aria-orientation', 'vertical');
  handle.setAttribute('aria-label', `Resize ${label}`);
  handle.setAttribute('aria-valuemin', String(limitTrackColumnWidth(key, 0)));
  handle.setAttribute('aria-valuemax', String(MAX_TRACK_COLUMN_WIDTH));

  function saveWidth(width) {
    const widths = { ...trackLayout.widths };
    if (width === undefined) delete widths[key];
    else widths[key] = width;
    saveTrackLayout({ ...trackLayout, widths });
    applyTrackColumnWidths();
  }

  let drag = null;
  const widthAt = x => limitTrackColumnWidth(key, drag.width + x - drag.x);
  handle.onpointerdown = event => {
    if (event.button !== 0 || drag) return;
    event.preventDefault();
    handle.focus({ preventScroll: true });
    drag = { id: event.pointerId, x: event.clientX, width: cell.getBoundingClientRect().width };
    handle.setPointerCapture(event.pointerId);
    handle.classList.add('is-resizing');
    $('track-table').classList.add('is-resizing');
  };
  handle.onpointermove = event => {
    if (drag?.id !== event.pointerId) return;
    applyTrackColumnWidths({ ...trackLayout.widths, [key]: widthAt(event.clientX) });
  };
  handle.onpointerup = event => {
    if (drag?.id !== event.pointerId) return;
    if (event.clientX !== drag.x) saveWidth(widthAt(event.clientX));
    else applyTrackColumnWidths();
    drag = null;
  };
  handle.onlostpointercapture = () => {
    if (drag) applyTrackColumnWidths();
    drag = null;
    handle.classList.remove('is-resizing');
    $('track-table').classList.remove('is-resizing');
  };
  handle.ondblclick = () => saveWidth(undefined);
  handle.onkeydown = event => {
    if (event.metaKey || event.ctrlKey || event.altKey) return;
    if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
    event.preventDefault();
    const change = (event.key === 'ArrowLeft' ? -1 : 1) * (event.shiftKey ? 24 : 8);
    saveWidth(limitTrackColumnWidth(key, cell.getBoundingClientRect().width + change));
  };
  return handle;
}

function renderTrackHeader() {
  const header = $('track-head-row');
  trackColumnObserver.disconnect();
  while (header.children.length > 2) header.lastElementChild.remove();
  for (const key of ['title', ...shownTrackColumns()]) {
    const { label } = key === 'title' ? TRACK_TITLE_COLUMN : TRACK_COLUMNS[key];
    const cell = document.createElement('th');
    cell.dataset.key = key;
    const text = document.createElement('span');
    text.textContent = label;
    const button = document.createElement('button');
    button.dataset.sort = key;
    button.type = 'button';
    if (key === 'audioSpecs') {
      button.title = 'Sort by sample rate, then bit depth, bitrate, and codec';
    }
    button.append(text);
    cell.append(button, trackColumnResizeHandle(cell, key, label));
    header.append(cell);
    trackColumnObserver.observe(cell);
  }
  applyTrackColumnWidths();
  $('track-list').dataset.density = trackLayout.density;
}

function renderTrackCell(track, key) {
  const value = track[key];
  let display;
  let text = value;
  switch (key) {
  case 'audioSpecs': text = formatAudioSpecs(trackAudioSpecs.get(track)); break;
  case 'cueCount': display = renderCuePips(track); break;
  case 'bpm': text = Number(value) > 0 ? Number(value).toFixed(1).replace(/\.0$/, '') : ''; break;
  case 'duration': text = value > 0 ? clock(value) : ''; break;
  case 'key': if (value) display = `<span class="key-badge">${escape(value)}</span>`; break;
  case 'tags': text = (value || []).join(', '); break;
  case 'addedAt': text = /^\d{4}-\d{2}-\d{2}T/.test(value) ? value.slice(0, 10) : value; break;
  case 'rating':
    if (value != null && value !== '') {
      const stars = Math.max(0, Math.min(5, Math.round(value)));
      text = `${value} out of 5 stars`;
      const meanings = STAR_RATING_MEANINGS.map(([label, description], index) => {
        const filled = index < stars;
        return `<span${filled ? ' class="table-stars-filled"' : ''} title="${escape(`${label} — ${description}`)}">${filled ? '★' : '☆'}</span>`;
      }).join('');
      const meaning = STAR_RATING_MEANINGS[stars - 1]?.[0];
      display = `<span class="table-stars" aria-hidden="true">${meanings}</span><span class="sr-only">${escape(meaning ? `${text} — ${meaning}` : text)}</span>`;
    }
    break;
  }
  const content = display ?? (escape(text) || '<span class="cell-empty" aria-hidden="true">—</span>');
  const action = key === 'rating' || key === 'tags'
    ? `<button class="plain" type="button" tabindex="-1" data-quick-edit="${key}" data-track-id="${escape(track.id)}" aria-label="Edit ${key} for ${escape(track.title)}">${content}</button>`
    : content;
  return `<td class="${TRACK_COLUMNS[key].numeric ? 'num-cell' : ''}" data-column="${key}" title="${escape(text)}">${action}</td>`;
}

function openTrackLayout() {
  const visible = new Set(trackLayout.visible);
  let widths = trackLayout.widths;
  const options = (order, shown) => order.map(key => {
    const { label } = TRACK_COLUMNS[key];
    return `<li class="column-option" data-column-option="${key}">
      <label><input type="checkbox" name="column" value="${key}"${shown.has(key) ? ' checked' : ''}> ${label}</label>
      <button type="button" class="column-handle" draggable="true" aria-label="Reorder ${label}"
        aria-describedby="column-order-help" title="Drag to reorder, or use ↑ and ↓">
        <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true" fill="currentColor">
          <circle cx="6" cy="4" r="1.25"/><circle cx="10" cy="4" r="1.25"/>
          <circle cx="6" cy="8" r="1.25"/><circle cx="10" cy="8" r="1.25"/>
          <circle cx="6" cy="12" r="1.25"/><circle cx="10" cy="12" r="1.25"/>
        </svg>
      </button>
    </li>`;
  }).join('');
  openDialog('Track columns', `<div class="dialog-fields" id="track-layout-options">
    <p class="sr-only" id="column-order-help">Drag the handles to reorder columns, or focus a handle and use the arrow keys.</p>
    <label class="form-field"><span class="form-label">Row density</span><select name="density">
      <option value="default">Default</option>
      <option value="compact"${trackLayout.density === 'compact' ? ' selected' : ''}>Compact</option>
    </select></label>
    <ol class="column-list" aria-label="Column order">${options(trackLayout.order, visible)}</ol>
    <span class="sr-only" role="status" id="column-order-status"></span>
    <button type="button" data-columns-reset>Reset defaults</button>
  </div>`, data => {
    const order = [...dialog.querySelectorAll('[data-column-option]')].map(row => row.dataset.columnOption);
    const next = { order, visible: data.getAll('column'), density: data.get('density'), widths };
    saveTrackLayout(next);
    if (sort.field !== 'title' && !next.visible.includes(sort.field)) sort = { field: '', direction: 1 };
    renderTrackHeader();
    renderTable();
  }, 'Apply');
  const controls = $('track-layout-options');
  const list = controls.querySelector('.column-list');
  let dragged = null;
  let target = null;
  let before = false;
  const clearTarget = () => {
    target?.removeAttribute('data-drop-position');
    target = null;
  };
  const finishDrag = () => {
    dragged?.classList.remove('is-dragging');
    dragged = null;
    clearTarget();
  };
  const move = (row, destination, above) => {
    if (above) destination.before(row);
    else destination.after(row);
    row.querySelector('.column-handle').focus();
    const position = Array.from(list.children).indexOf(row) + 1;
    $('column-order-status').textContent = `${TRACK_COLUMNS[row.dataset.columnOption].label} moved to position ${position}.`;
  };
  controls.querySelector('[data-columns-reset]').onclick = () => {
    finishDrag();
    widths = {};
    list.innerHTML = options(Object.keys(TRACK_COLUMNS), new Set(DEFAULT_TRACK_COLUMNS));
    controls.querySelector('[name="density"]').value = 'default';
  };
  list.addEventListener('keydown', event => {
    const handle = event.target.closest('.column-handle');
    if (!handle || !['ArrowUp', 'ArrowDown'].includes(event.key)) return;
    event.preventDefault();
    const row = handle.closest('[data-column-option]');
    const above = event.key === 'ArrowUp';
    const adjacent = above ? row.previousElementSibling : row.nextElementSibling;
    if (!adjacent) return;
    move(row, adjacent, above);
  });
  list.addEventListener('dragstart', event => {
    const handle = event.target.closest('.column-handle');
    if (!handle) return;
    dragged = handle.closest('[data-column-option]');
    event.dataTransfer.effectAllowed = 'move';
    event.dataTransfer.setData('application/x-openlib-column', dragged.dataset.columnOption);
    dragged.classList.add('is-dragging');
  });
  list.addEventListener('dragover', event => {
    if (!dragged) return;
    event.preventDefault();
    clearTarget();
    const row = event.target.closest('[data-column-option]');
    if (!row || row === dragged) return;
    const bounds = row.getBoundingClientRect();
    before = event.clientY < bounds.top + bounds.height / 2;
    target = row;
    target.dataset.dropPosition = before ? 'before' : 'after';
    event.dataTransfer.dropEffect = 'move';
  });
  list.addEventListener('dragleave', event => {
    if (!list.contains(event.relatedTarget)) clearTarget();
  });
  list.addEventListener('drop', event => {
    if (!dragged) return;
    event.preventDefault();
    if (target) move(dragged, target, before);
    finishDrag();
  });
  list.addEventListener('dragend', finishDrag);
}

function renderTable() {
  tableTracks = visibleTracks();
  if (!playing) $('play').disabled = !tableTracks.length;
  for (const header of document.querySelectorAll('th[data-key]')) {
    if (sort.field === header.dataset.key) header.setAttribute('aria-sort', sort.direction === 1 ? 'ascending' : 'descending');
    else header.removeAttribute('aria-sort');
  }
  $('track-table').setAttribute('aria-rowcount', tableTracks.length + 1);
  paintTrackWindow(true);
  if (sort.field === 'audioSpecs') loadTrackAudioSpecs(tableTracks);
  updateSelection();
  renderEmpty(tableTracks);
}

function scheduleTrackWindow() {
  if (trackWindowFrame || tableTracks.length <= TRACK_WINDOW_THRESHOLD) return;
  trackWindowFrame = requestAnimationFrame(() => {
    trackWindowFrame = 0;
    paintTrackWindow();
  });
}

function paintTrackWindow(force = false) {
  const list = $('track-list');
  const tbody = $('tracks');
  const tracks = tableTracks;
  const columns = shownTrackColumns();
  // Includes the table's 2px row spacing.
  const pitch = trackLayout.density === 'compact' ? 31 : 36;
  const windowed = tracks.length > TRACK_WINDOW_THRESHOLD;
  const visibleRows = Math.ceil(list.clientHeight / pitch);
  const first = Math.min(Math.floor(list.scrollTop / pitch), Math.max(0, tracks.length - visibleRows));
  const start = windowed ? Math.max(0, first - TRACK_WINDOW_OVERSCAN) : 0;
  const end = windowed ? Math.min(tracks.length, first + visibleRows + TRACK_WINDOW_OVERSCAN) : tracks.length;
  if (!force && start === paintedTrackRange[0] && end === paintedTrackRange[1]) return;
  paintedTrackRange = [start, end];
  const focus = tbody.contains(document.activeElement) ? captureFocusDescriptor(document.activeElement) : null;
  const spacer = count => count ? `<tr class="track-spacer" aria-hidden="true"><td colspan="${columns.length + 3}"></td></tr>` : '';
  const displayed = tracks.slice(start, end);
  const rows = displayed.map((track, index) => {
    const rowIndex = start + index;
    const selected = checked.has(track.id);
    const isPlaying = track.id === playing;
    const id = escape(track.id);
    const rowLabel = escape(track.title || 'Untitled track');
    const hasWave = hasTrackOverview(track);
    const inViewport = rowIndex >= first && rowIndex < first + visibleRows;
    const artHtml = renderArtHtml(track, 'row-art', { eager: inViewport || selected || isPlaying });
    const flags = (track.missing ? '<span class="track-flag missing" title="Audio file missing">Missing</span>' : '') +
      (track.incoming ? '<span class="track-flag incoming" title="Incoming track">New</span>' : '');
    const isActivelyPlaying = isPlaying && !audio.paused;
    return `<tr data-id="${id}" aria-rowindex="${rowIndex + 2}" aria-selected="${selected}" class="${selected ? 'selected' : ''} ${isPlaying ? 'playing' : ''} ${track.id === focusedTrack ? 'keyboard-track' : ''}">
      <td><input type="checkbox" tabindex="-1" data-check="${id}" aria-label="Select ${rowLabel}" ${selected ? 'checked' : ''}></td>
      <td><button tabindex="-1" type="button" class="icon plain row-play" ${track.missing ? `data-relink-id="${id}" title="Relink audio file" aria-label="Relink ${rowLabel}">!</button>` : `data-play="${id}" aria-label="${isActivelyPlaying ? 'Pause' : 'Play'} ${rowLabel}"${isPlaying ? ' aria-description="Loaded in deck"' : ''}>${isActivelyPlaying ? 'Ⅱ' : '▶'}</button>`}</td>
      <td title="${rowLabel}"><div class="title-cell-wrap">${artHtml}${hasWave ? '<span class="wave-dot" title="Analyzed" aria-hidden="true"></span>' : ''}<button type="button" tabindex="-1" class="plain title-button" data-inspect="${id}">${rowLabel}</button>${flags}</div></td>
      ${columns.map(key => renderTrackCell(track, key)).join('')}
    </tr>`;
  }).join('');
  tbody.innerHTML = spacer(start) + rows + spacer(tracks.length - end);
  if (start) tbody.firstElementChild.firstElementChild.style.height = `${start * pitch - 2}px`;
  if (end < tracks.length) tbody.lastElementChild.firstElementChild.style.height = `${(tracks.length - end) * pitch - 2}px`;
  applyCustomCueColors(tbody);
  observeRowCovers();
  if (columns.includes('audioSpecs')) loadTrackAudioSpecs(displayed);
  if (focus) restoreFocusDescriptor({ selector: focus.selector });
}

function syncTrackPlaybackRows() {
  for (const row of $('tracks').querySelectorAll('tr[data-id]')) {
    const id = row.dataset.id;
    const isPlaying = id === playing;
    const isSelected = checked.has(id);
    row.classList.toggle('selected', isSelected);
    row.classList.toggle('keyboard-track', id === focusedTrack);
    row.setAttribute('aria-selected', String(isSelected));
    row.classList.toggle('playing', isPlaying);
    const button = row.querySelector('[data-play]');
    const isActivelyPlaying = isPlaying && !audio.paused;
    const icon = isActivelyPlaying ? 'Ⅱ' : '▶';
    if (button) {
      if (button.textContent !== icon) button.textContent = icon;
      if (isPlaying) button.setAttribute('aria-description', 'Loaded in deck');
      else button.removeAttribute('aria-description');
      const trackTitle = tracksById.get(id)?.title || 'Untitled track';
      const label = `${isActivelyPlaying ? 'Pause' : 'Play'} ${trackTitle}`;
      if (button.getAttribute('aria-label') !== label) button.setAttribute('aria-label', label);
    }
    const titleBtn = row.querySelector('.title-button');
    if (titleBtn) {
      if (id === inspected) titleBtn.setAttribute('aria-current', 'true');
      else titleBtn.removeAttribute('aria-current');
    }
  }
}

function renderEmpty(tracks) {
  const empty = $('empty');
  empty.hidden = !!tracks.length;
  if (tracks.length) return;
  const playlist = currentPlaylist();
  const hasFilter = $('search').value || $('genre').value || $('tag-filter')?.value || quickFilter !== 'all';
  let title = 'This playlist is empty';
  let description = 'Select tracks, then choose Add selected tracks to playlist from Selected tracks.';
  let buttons = '<button type="button" data-ui="all-tracks">Browse all tracks</button>';
  let hints = '';
  if (playlist?.isFolder) {
    title = 'Playlist folder';
    description = 'Create a playlist here or move one here from its settings.';
    buttons = '<button type="button" class="primary" data-ui="new-playlist">New playlist</button>';
  } else if (hasFilter) {
    title = 'No matching tracks';
    description = 'Clear filters or try a different search.';
    buttons = '<button type="button" class="primary" data-ui="clear">Clear filters</button>';
  } else if (playlist?.smartRules) {
    title = 'No tracks match this smartlist';
    description = 'Adjust the smartlist rules or add matching tracks to your library.';
    buttons = '<button type="button" class="primary" data-ui="edit-playlist">Edit rules</button>' +
      '<button type="button" data-ui="all-tracks">Browse all tracks</button>';
  } else if (view === 'tracks') {
    if (library.tracks.length) {
      title = 'All tracks are archived';
      description = 'Restore tracks from Archive or import additional audio files.';
      buttons = '<button type="button" class="primary" data-view="archive">Open Archive</button>' +
        '<button type="button" data-ui="import">Import music</button>';
    } else {
      title = 'No tracks in this library';
      description = 'Drop audio files anywhere in this window, import an existing DJ library, or try demo tracks.';
      buttons = '<button type="button" class="primary" data-ui="import">Import music</button>' +
        '<button type="button" data-ui="import-library">Import DJ library</button>' +
        '<button type="button" data-ui="demo">Load demo tracks</button>';
      hints = '<div class="empty-hints"><span>Local SQLite catalog</span><span>Drag &amp; drop audio files</span><span>Press <kbd>⌘K</kbd> to find commands</span></div>';
    }
  } else if (view === 'incoming') {
    title = 'No incoming tracks';
    description = 'Choose a watch folder to import new audio files automatically.';
    buttons = '<button type="button" class="primary" data-ui="watch-folder">Configure watch folder</button>';
  } else if (['archive', 'missing', 'duplicates', 'history'].includes(view)) {
    title = { archive: 'No archived tracks', missing: 'No missing files', duplicates: 'No duplicates found', history: 'No playback history' }[view];
    description = {
      archive: 'You can restore archived tracks to your library.',
      missing: 'OpenLib found all audio files in the library.',
      duplicates: 'OpenLib checks for identical audio files and matching artists and titles.',
      history: 'Play a track to add it to your history.',
    }[view] || '';
  }
  empty.innerHTML = `<h2>${title}</h2>${description ? `<p>${description}</p>` : ''}<div class="empty-buttons">${buttons}</div>${hints}`;
}

function renderRatingControlHtml(track) {
  const raw = track.rating;
  const hasRating = raw !== null && raw !== undefined && raw !== '' && Number(raw) > 0;
  const ratingNum = hasRating ? Math.max(1, Math.min(5, Math.round(Number(raw)))) : 0;
  const readoutText = hasRating ? `${ratingNum} / 5 ★` : 'Unrated';
  const focusableStar = hasRating ? ratingNum : 1;
  const starsHtml = STAR_RATING_MEANINGS.map(([label, description], index) => {
    const star = index + 1;
    const lit = hasRating && star <= ratingNum;
    const checkedStar = hasRating && star === ratingNum;
    const name = `${star} ${star === 1 ? 'star' : 'stars'} — ${label}`;
    return `<button type="button" class="star-btn${lit ? ' lit' : ''}" data-rating-set="${star}"
      role="radio" aria-checked="${checkedStar}" tabindex="${star === focusableStar ? 0 : -1}" aria-label="${escape(name)}" aria-description="${escape(description)}"
      title="${escape(`${name}\n${description}`)}">${lit ? '★' : '☆'}</button>`;
  }).join('');
  const activeMeaning = hasRating ? STAR_RATING_MEANINGS[ratingNum - 1] : null;
  const meaningText = activeMeaning ? `${activeMeaning[0]} — ${activeMeaning[1]}` : '';
  return `<div class="control-block" id="rating-control">
    <div class="control-head">
      <span class="form-label" id="rating-group-label">Rating</span>
      <span class="control-head-right">
        <span class="control-readout${hasRating ? '' : ' is-empty'}" id="rating-readout">${escape(readoutText)}</span>
        <button type="button" class="field-clear-btn plain" data-rating-clear aria-label="Clear rating"${hasRating ? '' : ' hidden'}>Clear</button>
      </span>
    </div>
    <div class="star-picker" role="radiogroup" aria-labelledby="rating-group-label">${starsHtml}</div>
    <div class="rating-meaning" id="rating-meaning"${meaningText ? '' : ' hidden'}>${escape(meaningText)}</div>
  </div>`;
}

function renderTagChipCloudHtml(track, query = '') {
  const assigned = new Set((track?.tags || []).map(tag => normalizeTagText(tag).toLocaleLowerCase()));
  const known = getKnownTags();
  const cleanQuery = normalizeTagText(query);
  const foldedQuery = cleanQuery.toLocaleLowerCase();

  const matching = foldedQuery ? known.filter(tag => tag.toLocaleLowerCase().includes(foldedQuery)) : known;
  const exactExists = cleanQuery && known.some(tag => tag.toLocaleLowerCase() === foldedQuery);

  const createBtnHtml = cleanQuery && !exactExists
    ? `<button type="button" class="tag-chip tag-chip-create" data-tag-create="${escape(cleanQuery)}" aria-label="Create and assign tag ${escape(cleanQuery)}">＋ Create “${escape(cleanQuery)}”</button>`
    : '';

  const chipsHtml = matching.map(tag => {
    const isAssigned = assigned.has(tag.toLocaleLowerCase());
    return `<button type="button" class="tag-chip${isAssigned ? ' assigned' : ''}" data-tag-toggle="${escape(tag)}" aria-pressed="${isAssigned}" aria-label="${isAssigned ? `Remove tag ${escape(tag)}` : `Assign tag ${escape(tag)}`}" title="${isAssigned ? `Click to remove "${escape(tag)}"` : `Click to assign "${escape(tag)}"`}">
      <span class="tag-chip-mark" aria-hidden="true">${isAssigned ? '✓' : '＋'}</span>
      <span>${escape(tag)}</span>
    </button>`;
  }).join('');

  if (!createBtnHtml && !chipsHtml) {
    return '<span class="tag-empty-hint">Type to find or create a tag.</span>';
  }
  return createBtnHtml + chipsHtml;
}

function renderTagPickerHtml(track) {
  const assigned = parseTags(track.tags || []);
  return `<div class="control-block tag-picker" id="tag-picker">
    <div class="control-head">
      <span class="form-label" id="tags-group-label">Tags</span>
      <span class="control-readout${assigned.length ? '' : ' is-empty'}" id="tags-readout">${assigned.length ? `${assigned.length} assigned` : 'None assigned'}</span>
    </div>
    <div class="tag-picker-bar">
      <input type="text" id="tag-picker-input" value="${escape(inspectorTagQuery)}" placeholder="Search or add a tag…" aria-label="Search or add a tag" autocomplete="off">
      <button type="button" id="tag-picker-add" class="compact-btn primary" data-ui="add-custom-tag">＋ Add tag</button>
    </div>
    <div class="tag-picker-cloud" id="tag-picker-cloud" role="group" aria-labelledby="tags-group-label">
      ${renderTagChipCloudHtml(track, inspectorTagQuery)}
    </div>
  </div>`;
}

function field(name, label, value = '', attributes = '') {
  return `<label class="form-field"><span class="form-label">${label}</span><input name="${name}" value="${escape(value)}" ${attributes}></label>`;
}

function formatAudioSpecs(specs) {
  if (!specs) return '';
  return [
    specs.codec,
    specs.bitDepth && `${specs.bitDepth}-bit`,
    specs.sampleRate && `${specs.sampleRate / 1000} kHz`,
    specs.bitrateKbps && `${specs.bitrateKbps} kbps`,
  ].filter(Boolean).join(' · ');
}

async function loadTrackAudioSpecs(tracks) {
  for (const track of tracks) {
    if (track.missing || trackAudioSpecs.has(track)) continue;
    trackAudioSpecs.set(track, undefined);
    pendingAudioSpecs.add(track);
  }
  if (sort.field === 'audioSpecs' && (readingAudioSpecs || pendingAudioSpecs.size)) {
    $('track-table').setAttribute('aria-busy', 'true');
  }
  if (readingAudioSpecs || !pendingAudioSpecs.size) return;
  readingAudioSpecs = true;
  try {
    while (pendingAudioSpecs.size) {
      const batch = [];
      for (const track of pendingAudioSpecs) {
        pendingAudioSpecs.delete(track);
        if (tracksById.get(track.id) === track) batch.push(track);
        if (batch.length === 16) break;
      }
      if (!batch.length) continue;
      const results = await api.run('trackAudioSpecsBatch', { ids: batch.map(track => track.id) })
        .catch(() => null);
      for (const track of batch) {
        if (tracksById.get(track.id) !== track) continue;
        const specs = results?.[track.id] ?? null;
        trackAudioSpecs.set(track, specs);
        const cell = $('tracks').querySelector(`tr[data-id="${CSS.escape(track.id)}"] [data-column="audioSpecs"]`);
        if (cell) cell.outerHTML = renderTrackCell(track, 'audioSpecs');
        if (inspected === track.id && $('inspector-audio-specs')) {
          $('inspector-audio-specs').textContent = formatAudioSpecs(specs) || 'Audio specs unavailable';
        }
        const spectrogramSpecs = $('spectrogram-track-specs');
        if (spectrogramSpecs?.dataset.trackId === track.id) {
          spectrogramSpecs.textContent = formatAudioSpecs(specs);
        }
      }
    }
  } finally {
    readingAudioSpecs = false;
    $('track-table').removeAttribute('aria-busy');
    if (sort.field === 'audioSpecs') renderTable();
  }
}

function renderInspector() {
  const panel = $('inspector');
  const disclosures = [...panel.querySelectorAll('details[id][open]')].map(section => section.id);
  const liveDraft = captureInspectorDraft();
  const focused = document.activeElement;
  const caret = focused?.form?.id === 'track-form' && inspectorFields.includes(focused.name) && typeof focused.selectionStart === 'number'
    ? { name: focused.name, value: focused.value, start: focused.selectionStart, end: focused.selectionEnd } : null;
  const closeLabel = isCompactLayout() ? '× Close' : '×';
  const heading = `<div class="inspector-heading"><h2>Track details</h2><button type="button" data-ui="hide-inspector" class="inspector-close-btn plain" title="Close track details (Esc)" aria-label="Close track details">${closeLabel}</button></div>`;
  const track = tracksById.get(inspected);
  if (!track) {
    panel.innerHTML = heading + '<p class="muted">Select a track to edit its metadata, hot cues, and beatgrid.</p>';
    return;
  }

  const { slots, extra } = slottedCues(track);
  const grid = Array.isArray(track.grid) ? track.grid : [];
  const history = playHistory.find(entry => entry.id === track.id);
  const isLoaded = playing === track.id;
  const nowTime = isLoaded ? currentDeckTime(track) : -1;

  const actions = [
    !isLoaded && !track.missing && '<button type="button" data-ui="load-deck">Load in deck</button>',
    needsWaveform(track) && '<button type="button" data-ui="analyze">Analyze</button>',
    track.missing && '<button type="button" data-ui="relink">Relink missing file</button>',
  ].filter(Boolean);

  const slotHtml = slots.map((entry, slotIndex) => {
    if (!entry) {
      return `<div class="inspector-cue-slot" data-inspector-slot="${slotIndex}">
        <button type="button" class="inspector-cue-main" data-cue-pad="${slotIndex}" data-track-id="${escape(track.id)}" ${isLoaded ? '' : 'disabled'} title="${isLoaded ? `Set Hot Cue ${slotIndex + 1} at ${clock(currentDeckTime(track), true)}` : 'Load this track to place a cue'}">
          <span class="slot-num">${slotIndex + 1}</span>
          <span class="slot-text"><span class="slot-empty-label">＋ Set cue</span></span>
        </button>
      </div>`;
    }
    const { cue, index } = entry;
    const hex = cueColor(cue, slotIndex);
    const cls = cueColorClass(hex);
    const isNear = isLoaded && Math.abs(nowTime - Number(cue.time)) < 0.35;
    const label = cue.name || (cue.type === 'loop' ? `Loop ${slotIndex + 1}` : `Cue ${slotIndex + 1}`);
    return `<div class="inspector-cue-slot filled ${cls}${isNear ? ' active-cue' : ''}" data-cue-hex="${escape(hex)}" data-inspector-slot="${slotIndex}">
      <button type="button" class="inspector-cue-main" data-cue-pad="${slotIndex}" data-track-id="${escape(track.id)}" data-cue-index="${index}" title="Jump to ${escape(label)} (${clock(cue.time, true)}) · Shift+click to move">
        <span class="slot-num">${slotIndex + 1}</span>
        <span class="slot-text">
          <span class="slot-name">${cue.type === 'loop' ? '↻ ' : ''}${escape(label)}</span>
          <span class="slot-time">${clock(cue.time, true)}</span>
        </span>
      </button>
      <div class="inspector-cue-ops">
        <button type="button" data-cue-edit="${index}" data-track-id="${escape(track.id)}" title="Edit Hot Cue ${slotIndex + 1}" aria-label="Edit ${escape(label)}">✎</button>
        <button type="button" data-cue-delete="${index}" data-track-id="${escape(track.id)}" title="Delete Hot Cue ${slotIndex + 1}" aria-label="Delete ${escape(label)}">×</button>
      </div>
    </div>`;
  }).join('');

  panel.innerHTML = heading + `
    <div class="inspector-hero">
      <div class="inspector-hero-art" aria-hidden="true">${renderSleeveHtml(track)}</div>
      <div class="inspector-hero-copy">
        <div class="inspector-title">${escape(track.title || 'Untitled')}</div>
        <div class="inspector-caption">${escape(track.artist || 'Unknown artist')}${history ? ` · Played ${history.plays}×` : ''}</div>
      </div>
    </div>
    ${actions.length ? `<div class="action-row">${actions.join('')}</div>` : ''}

    <section>
      <div class="inspector-section-head">
        <h3>Metadata</h3>
        <span id="inspector-dirty-badge" class="inspector-dirty-badge" role="status" hidden></span>
      </div>
      <form id="track-form" data-track-id="${escape(track.id)}">
        ${field('title', 'Title', track.title, 'required')}
        <div class="form-row">${field('artist', 'Artist', track.artist)}${field('genre', 'Genre', track.genre)}</div>
        <div class="form-row">${field('bpm', 'BPM', track.bpm, 'inputmode="decimal"')}${field('key', 'Key', track.key)}</div>
        ${renderRatingControlHtml(track)}
        ${renderTagPickerHtml(track)}
        ${field('album', 'Album', track.album)}
        <label class="form-field"><span class="form-label">Comment</span><textarea name="comment" rows="2">${escape(track.comment)}</textarea></label>
        <div class="action-row"><button type="submit">Save now</button><button type="button" id="discard-track-draft" class="plain" data-ui="discard-track-draft" hidden>Discard draft</button></div>
      </form>
    </section>

    <details class="inspector-disclosure" id="inspector-cues">
      <summary>Cues &amp; loops</summary>
      <div class="inspector-section-head">
        <button type="button" class="compact-btn" data-ui="add-cue">＋ Cue / Loop</button>
      </div>
      <div class="inspector-cue-grid">${slotHtml}</div>
      ${extra.length ? `<ul>${extra.map(({ cue, index }) => {
        const label = cue.name || (cue.type === 'loop' ? 'Loop' : 'Memory cue');
        const hex = cueColor(cue, index);
        const cls = cueColorClass(hex);
        return `<li class="marker"><button type="button" data-jump="cue:${index}" title="Jump to marker"><span class="marker-dot ${cls}" data-cue-hex="${escape(hex)}"></span>${cue.type === 'loop' ? '↻ ' : ''}${escape(label)} · ${clock(Number(cue.time), true)}</button>
          <button type="button" class="plain icon" data-marker="cue:${index}" aria-label="Edit ${escape(label)}">✎</button>
          <button type="button" class="plain icon" data-cue-delete="${index}" data-track-id="${escape(track.id)}" aria-label="Delete ${escape(label)}">×</button></li>`;
      }).join('')}</ul>` : ''}
    </details>

    <details class="inspector-disclosure" id="inspector-grid">
      <summary>Beatgrid</summary>
      <div class="inspector-section-head">
        <div class="action-row">
          ${isLoaded ? '<button type="button" class="compact-btn" data-ui="set-downbeat" title="Set Beat 1 anchor at current playhead">Set downbeat</button>' : ''}
          <button type="button" class="compact-btn" data-ui="add-grid">＋ Marker</button>
        </div>
      </div>
      ${markerList(grid, 'grid')}
    </details>

    <details class="inspector-disclosure" id="inspector-file">
      <summary>Audio file</summary>
      <div id="inspector-audio-specs" class="inspector-caption">${track.missing ? 'Missing audio file' : 'Reading audio specs…'}</div>
      <small class="inspector-path">${escape(track.path)}</small>
      <div class="action-row">
        ${track.missing ? '<button type="button" data-ui="relink">Relink…</button>' : '<button type="button" data-ui="reveal-track">Reveal in Finder</button><button type="button" data-ui="spectrogram">Spectrogram</button>'}
        <button type="button" data-ui="copy-track-path">Copy Path</button>
      </div>
    </details>`;

  applyCustomCueColors(panel);
  for (const id of disclosures) $(id).open = true;
  const specs = trackAudioSpecs.get(track);
  if ($('inspector-audio-specs') && specs !== undefined) {
    $('inspector-audio-specs').textContent = formatAudioSpecs(specs) || 'Audio specs unavailable';
  } else {
    loadTrackAudioSpecs([track]);
  }
  bindInspectorControls(panel, track);
  const draft = liveDraft?.trackId === track.id ? liveDraft : readInspectorDraft(track.id);
  restoreInspectorDraft(track, draft);
  if (caret && liveDraft?.trackId === track.id && !document.querySelector('dialog[open]')) {
    const input = $('track-form').elements.namedItem(caret.name);
    if (caret.name !== 'comment' && !Object.hasOwn(liveDraft.values, caret.name) && input.value === caret.value.trim()) {
      input.defaultValue = caret.value;
      input.value = caret.value;
    }
    input?.focus({ preventScroll: true });
    input?.setSelectionRange(caret.start, caret.end);
  }
  syncInspectorDirtyBadge();
  if (draft && liveDraft?.trackId !== track.id) {
    persistInspectorDraft(captureInspectorDraft());
    scheduleInspectorSave();
  }
}

const inspectorDraftPrefix = () => `openlib.metadataDraft.v1.${api.draftScope}.`;
const inspectorDraftKey = id => inspectorDraftPrefix() + id;

function findInspectorDraftTrack() {
  try {
    const prefix = inspectorDraftPrefix();
    const ids = Object.keys(localStorage).filter(key => key.startsWith(prefix)).map(key => key.slice(prefix.length));
    return ids.map(id => tracksById.get(id)).find(track => track && readInspectorDraft(track.id));
  } catch {
    return null;
  }
}

function readInspectorDraft(id) {
  if (inspectorDrafts.has(id)) return inspectorDrafts.get(id);
  try {
    const draft = JSON.parse(localStorage.getItem(inspectorDraftKey(id)));
    if (draft?.trackId === id && draft.values && draft.expected) return draft;
  } catch {
    // An unreadable recovery entry does not prevent opening the track.
  }
  return null;
}

function persistInspectorDraft(draft) {
  if (!draft) return false;
  const { trackId, values } = draft;
  const hasDraft = Object.keys(values).length > 0;
  inspectorDrafts.set(trackId, hasDraft ? draft : null);
  try {
    const key = inspectorDraftKey(trackId);
    if (hasDraft) localStorage.setItem(key, JSON.stringify(draft));
    else if (localStorage.getItem(key) !== null) localStorage.removeItem(key);
    return true;
  } catch {
    return false;
  }
}

function syncInspectorDirtyBadge() {
  const badge = $('inspector-dirty-badge');
  if (!badge) return;
  const draft = captureInspectorDraft();
  const dirty = draft && Object.keys(draft.values).length > 0;
  const invalid = dirty ? invalidInspectorField(draft.values) : '';
  for (const name of ['title', 'bpm']) {
    $('track-form')?.elements.namedItem(name)?.setAttribute('aria-invalid', String(invalid === name));
  }
  $('discard-track-draft').hidden = !dirty;
  badge.hidden = false;
  if (!dirty) {
    badge.textContent = 'Saved';
    return;
  }
  if (inspectorDraftConflicts(draft)) badge.textContent = 'Review draft · Click Save now';
  else if (inspectorSaveError) badge.textContent = 'Save failed · Retry';
  else if (invalid) badge.textContent = invalid === 'title' ? 'Enter a title' : 'Enter a BPM from 1 to 999';
  else badge.textContent = 'Saving…';
}

async function leaveInspectorDraft({ refreshAfterSave = true } = {}) {
  const draft = captureInspectorDraft();
  if (!draft || !Object.keys(draft.values).length) return;
  const persisted = persistInspectorDraft(draft);
  try {
    if (!invalidInspectorField(draft.values) && !inspectorDraftConflicts(draft)) {
      await saveInspectorMetadata({ refreshAfterSave });
      return;
    }
  } catch {
    // The failed edit remains available when this track is opened again.
  }
  clearTimeout(inspectorSaveTimer);
  if (!refreshAfterSave && !persisted) throw new Error('This draft could not be saved. Correct it or discard it before quitting.');
  notify('Track draft kept for later');
}

function captureInspectorDraft() {
  const form = $('track-form');
  const baseline = inspectorBaselines.get(form);
  if (!baseline) return null;
  const trackId = form.dataset.trackId;
  const pending = inspectorSavingDraft?.trackId === trackId ? inspectorSavingDraft : null;
  const values = {};
  const expected = {};
  for (const name of inspectorFields) {
    const field = form.elements.namedItem(name);
    if (field.value !== field.defaultValue || Object.hasOwn(pending?.values || {}, name)) {
      values[name] = field.value;
      expected[name] = baseline[name];
    }
  }
  return { trackId, values, expected };
}

function restoreInspectorDraft(track, draft) {
  const form = $('track-form');
  const baseline = Object.fromEntries(inspectorFields.map(name => [name, track[name] ?? null]));
  if (draft) {
    for (const name of inspectorFields) {
      const value = draft.values[name];
      if (typeof value !== 'string') continue;
      const input = form.elements.namedItem(name);
      if (input.defaultValue !== value) {
        input.value = value;
        baseline[name] = draft.expected[name] ?? null;
      }
    }
  }
  inspectorBaselines.set(form, baseline);
}

function invalidInspectorField(values) {
  if (Object.hasOwn(values, 'title') && !values.title.trim()) return 'title';
  const bpm = values.bpm?.trim();
  if (bpm && (!/^\d+(?:\.\d{1,2})?$/.test(bpm) || Number(bpm) < 1 || Number(bpm) > 999)) return 'bpm';
  return '';
}

function inspectorDraftConflicts(draft) {
  const track = tracksById.get(draft.trackId);
  return Object.entries(draft.expected).some(([name, expected]) => (track?.[name] ?? null) !== expected);
}

function scheduleInspectorSave() {
  clearTimeout(inspectorSaveTimer);
  inspectorSaveTimer = setTimeout(() => {
    const draft = captureInspectorDraft();
    if (!draft || invalidInspectorField(draft.values) || inspectorDraftConflicts(draft)) return;
    saveInspectorMetadata().catch(error => {
      notify(error.message || String(error), true);
    });
  }, 450);
}

async function saveInspectorMetadata({ explicit = false, refreshAfterSave = true } = {}) {
  clearTimeout(inspectorSaveTimer);
  for (;;) {
    if (inspectorSave) {
      await inspectorSave;
      continue;
    }
    const form = $('track-form');
    const draft = captureInspectorDraft();
    if (!draft || draft.trackId !== inspected) return;
    const { trackId, values } = draft;
    const fields = Object.keys(values);
    if (!fields.length) return;
    const invalid = invalidInspectorField(values);
    if (invalid) {
      form.elements.namedItem(invalid).focus();
      throw new Error('Check the title and BPM to save track details.');
    }
    const track = tracksById.get(trackId);
    if (!explicit && inspectorDraftConflicts(draft)) {
      throw new Error('This track changed while you were editing. Review the draft and click Save now.');
    }
    const expected = explicit
      ? Object.fromEntries(fields.map(name => [name, track?.[name] ?? null]))
      : draft.expected;
    const changes = { ...values };
    if (Object.hasOwn(changes, 'bpm')) changes.bpm = changes.bpm.trim() ? Number(changes.bpm) : null;
    inspectorSavingDraft = draft;
    inspectorSaveError = '';
    persistInspectorDraft(draft);
    syncInspectorDirtyBadge();
    inspectorSave = (async () => {
      try {
        const saved = await api.run('updateTrack', { id: trackId, changes, expected });
        inspectorSavingDraft = null;
        const current = $('track-form');
        if (current?.dataset.trackId === trackId) {
          const baseline = inspectorBaselines.get(current);
          for (const name of fields) {
            const input = current.elements.namedItem(name);
            const value = input.value;
            const stillEditing = document.activeElement === input && value === values[name];
            input.defaultValue = stillEditing ? value : saved[name] ?? '';
            input.value = value === values[name] ? input.defaultValue : value;
            baseline[name] = saved[name] ?? null;
          }
          persistInspectorDraft(captureInspectorDraft());
          syncInspectorDirtyBadge();
        }
      } catch (error) {
        inspectorSavingDraft = null;
        inspectorSaveError = error.message || String(error);
        if (refreshAfterSave) await refresh().catch(() => {});
        syncInspectorDirtyBadge();
        throw error;
      }

      if (refreshAfterSave) await refresh();
    })();
    try {
      await inspectorSave;
    } finally {
      inspectorSave = null;
    }
    if (explicit) return;
  }
}

window.openlibSaveDraft = async () => {
  try {
    await leaveInspectorDraft({ refreshAfterSave: false });
  } catch (error) {
    notify(error.message, true);
    throw error;
  }
};

async function addCustomTagToTrack(rawText, trackId = inspected) {
  const cleaned = normalizeTagText(rawText);
  if (!cleaned) {
    $('tag-picker-input')?.focus();
    return;
  }
  inspectorTagQuery = '';
  const tagInput = $('tag-picker-input');
  if (tagInput) tagInput.value = '';
  const result = await api.run('createTag', {
    name: cleaned,
    ...(trackId ? { trackId } : {}),
  });
  const addedNames = Array.isArray(result?.added) && result.added.length ? result.added : [result?.tag || cleaned];
  await refresh();
  notify(trackId ? `Tag “${addedNames.join(', ')}” assigned` : `Tag “${addedNames.join(', ')}” added`);
}

async function toggleTrackTag(tagName, trackId = inspected) {
  const track = tracksById.get(trackId);
  if (!track) return;
  const canonical = canonicalTagName(tagName);
  if (!canonical) return;
  const current = parseTags(track.tags || []);
  const folded = canonical.toLocaleLowerCase();
  const hasTag = current.some(t => t.toLocaleLowerCase() === folded);
  await mutate('setTrackTag',
    { id: track.id, tag: canonical, assigned: !hasTag },
    ({ tag, assigned }) => assigned ? `Tag “${tag}” assigned` : `Tag “${tag}” removed`,
  );
}

async function setTrackRating(nextRating, trackId = inspected) {
  const track = tracksById.get(trackId);
  if (!track) return;
  const value = nextRating === null ? null : Math.max(1, Math.min(5, Math.round(Number(nextRating))));
  await mutate('updateTrack',
    { id: track.id, changes: { rating: value } },
    value === null ? 'Rating cleared' : `Rated ${value} / 5 ★`,
  );
}

function bindInspectorControls(panel, track) {
  const tagInput = panel.querySelector('#tag-picker-input');
  const tagCloud = panel.querySelector('#tag-picker-cloud');
  if (tagInput && tagCloud) {
    tagInput.addEventListener('input', () => {
      inspectorTagQuery = tagInput.value;
      tagCloud.innerHTML = renderTagChipCloudHtml(track, inspectorTagQuery);
    });
    tagInput.addEventListener('keydown', event => {
      if (event.key === 'Enter') {
        event.preventDefault();
        event.stopPropagation();
        guarded(() => addCustomTagToTrack(tagInput.value, track.id), $('tag-picker-add'));
      } else if (event.key === 'Escape' && tagInput.value) {
        event.preventDefault();
        event.stopPropagation();
        tagInput.value = '';
        inspectorTagQuery = '';
        tagCloud.innerHTML = renderTagChipCloudHtml(track, '');
      }
    });
  }

  const trackFormEl = panel.querySelector('#track-form');
  trackFormEl?.addEventListener('input', event => {
    if (!inspectorFields.includes(event.target.name)) return;
    inspectorSaveError = '';
    persistInspectorDraft(captureInspectorDraft());
    syncInspectorDirtyBadge();
    if (!event.isComposing) scheduleInspectorSave();
  });

  const starGroup = panel.querySelector('.star-picker');
  const meaningEl = panel.querySelector('#rating-meaning');
  if (starGroup) {
    const currentRating = track.rating != null && Number(track.rating) > 0 ? Math.round(Number(track.rating)) : 0;
    const showMeaning = star => {
      if (!meaningEl) return;
      const entry = star > 0 ? STAR_RATING_MEANINGS[star - 1] : null;
      meaningEl.textContent = entry ? `${entry[0]} — ${entry[1]}` : '';
      meaningEl.hidden = !entry;
    };
    starGroup.addEventListener('pointerover', event => {
      const btn = event.target.closest('[data-rating-set]');
      if (btn) showMeaning(Number(btn.dataset.ratingSet));
    });
    starGroup.addEventListener('pointerleave', () => showMeaning(currentRating));
    starGroup.addEventListener('focusin', event => {
      const btn = event.target.closest('[data-rating-set]');
      if (btn) showMeaning(Number(btn.dataset.ratingSet));
    });
    starGroup.addEventListener('focusout', event => {
      if (!starGroup.contains(event.relatedTarget)) showMeaning(currentRating);
    });
    starGroup.addEventListener('keydown', event => {
      if (event.metaKey || event.ctrlKey || event.altKey) return;
      const current = track.rating != null && Number(track.rating) > 0 ? Math.round(Number(track.rating)) : 0;
      if (event.key === 'ArrowRight' || event.key === 'ArrowUp') {
        event.preventDefault();
        const next = Math.min(5, current + 1);
        if (next === current) {
          $('inspector')?.querySelector(`[data-rating-set="${next}"]`)?.focus();
          return;
        }
        guarded(async () => {
          await setTrackRating(next, track.id);
          $('inspector')?.querySelector(`[data-rating-set="${next}"]`)?.focus();
        });
      } else if (event.key === 'ArrowLeft' || event.key === 'ArrowDown') {
        event.preventDefault();
        const next = current > 1 ? current - 1 : null;
        if (next === null && current === 0) return;
        guarded(async () => {
          await setTrackRating(next, track.id);
          $('inspector')?.querySelector(`[data-rating-set="${next || 1}"]`)?.focus();
        });
      } else if (event.key === '0' || event.key === 'Backspace' || event.key === 'Delete') {
        event.preventDefault();
        if (current > 0) guarded(() => setTrackRating(null, track.id));
      }
    });
  }

}

function markerList(markers, type) {
  if (!markers.length) return '<p class="dialog-note">No markers yet</p>';
  return `<ul>${markers.map((marker, index) => {
    const label = type === 'cue' ? marker.name || (marker.type === 'loop' ? 'Loop' : 'Cue') : `${marker.bpm} BPM`;
    const time = Number(marker.time) || 0;
    return `<li class="marker"><button type="button" data-jump="${type}:${index}" title="Jump to marker">${escape(label)} · ${time.toFixed(2)}s</button>
      <button type="button" class="plain icon" data-marker="${type}:${index}" aria-label="Edit ${escape(label)}">✎</button></li>`;
  }).join('')}</ul>`;
}

function syncInspectorVisibility({ focusDrawer = false, restoreFocus = false } = {}) {
  const compact = isCompactLayout();
  let visible;
  visible = compact ? compactDrawerOpen : desktopInspectorOpen;

  const panel = $('inspector');
  const backdrop = $('inspector-backdrop');
  const toggleBtn = $('toggle-inspector');
  const sidebarEl = $('sidebar');
  const canvasEl = $('main-canvas');

  panel.hidden = !visible;
  document.querySelector('.inspector-resizer').hidden = !visible || compact;
  if (backdrop) backdrop.hidden = !(compact && visible);
  if (toggleBtn) {
    toggleBtn.setAttribute('aria-pressed', String(visible));
    toggleBtn.setAttribute('aria-expanded', String(visible));
  }

  const drawerModalActive = compact && visible;
  if (sidebarEl) sidebarEl.inert = drawerModalActive;
  if (canvasEl) canvasEl.inert = drawerModalActive;

  if (drawerModalActive) {
    const active = document.activeElement;
    const obscured = active && (sidebarEl?.contains(active) || canvasEl?.contains(active));
    if (focusDrawer || obscured) {
      if (obscured && !inspectorReturnFocus) {
        inspectorReturnFocus = captureFocusDescriptor(active) || { selector: '#toggle-inspector' };
      }
      const closeBtn = panel.querySelector('[data-ui="hide-inspector"]');
      closeBtn?.focus({ preventScroll: true });
    }
  } else if (restoreFocus) {
    const targetDesc = inspectorReturnFocus || { selector: '#toggle-inspector' };
    inspectorReturnFocus = null;
    restoreFocusDescriptor(targetDesc);
  }
}

function render() {
  const active = document.activeElement;
  const focusInsideDynamic = active && active !== document.body &&
    (active.closest('#sections, #maintenance, #favorites, #playlists, #tracks, #inspector, #cue-pads'));
  const savedFocus = focusInsideDynamic ? captureFocusDescriptor(active) : null;

  const isEmptyWelcome = library.tracks.length === 0;
  if ($('genre')) $('genre').hidden = isEmptyWelcome && view === 'tracks';
  if ($('tag-filter')) $('tag-filter').hidden = isEmptyWelcome && view === 'tracks';
  if ($('quick-filters')) $('quick-filters').hidden = isEmptyWelcome && view === 'tracks';
  if ($('toggle-inspector')) $('toggle-inspector').hidden = isEmptyWelcome && view === 'tracks' && !userToggledDesktopInspector && !compactDrawerOpen;

  $('quick-export').disabled = !library.tracks.length && !library.playlists.some(playlist => !playlist.isFolder);
  $('rekordbox-update').disabled = !activeTracks().length;
  renderActivity({ pruneFailures: true });
  renderNavigation();
  renderCollection();
  renderInspector();
  syncInspectorVisibility();
  renderPlayer();
  $('undo').disabled = !library.canUndo;

  if (savedFocus && !dialog.open && !document.querySelector('dialog[open]') && (document.activeElement === document.body || !document.activeElement)) {
    restoreFocusDescriptor(savedFocus);
  }
}

function openDialog(title, html, onSubmit, submitLabel = 'Save', { instant = false, autoFocus = true } = {}) {
  if (!dialog.open && document.activeElement && document.activeElement !== document.body) {
    dialogReturnFocus = captureFocusDescriptor(document.activeElement);
  }
  dialog.classList.toggle('dialog-instant', instant);
  $('dialog-title').textContent = title;
  $('dialog-body').innerHTML = html;
  $('dialog-actions').innerHTML = '<button type="button" data-close>' + (onSubmit ? 'Cancel' : 'Close') + '</button>' +
    (onSubmit ? `<button type="submit" class="primary">${escape(submitLabel)}</button>` : '');
  submitDialog = onSubmit;
  if (!dialog.open) dialog.showModal();
  if (autoFocus) {
    const firstControl = $('dialog-body').querySelector('input:not([type="hidden"]):not(:disabled), select:not(:disabled), textarea:not(:disabled), button:not(:disabled)');
    const fallback = $('dialog-actions').querySelector('[data-close]:not(:disabled)');
    (firstControl || fallback)?.focus({ preventScroll: true });
  }
}

async function showSpectrogram(track) {
  if (!track || track.missing) return;
  openDialog('Spectrogram', `<div class="spectrogram">
    <div class="spectrogram-track">
      <strong>${escape(track.title || 'Untitled track')}</strong>
      <span id="spectrogram-track-specs" class="muted" data-track-id="${escape(track.id)}">${escape(formatAudioSpecs(trackAudioSpecs.get(track)))}</span>
    </div>
    <p role="status" class="muted">Generating spectrogram…</p>
  </div>`, undefined, undefined, { instant: true });
  loadTrackAudioSpecs([track]);
  const view = $('dialog-body').querySelector('.spectrogram');
  const status = view.querySelector('[role="status"]');
  try {
    const data = await api.run('generateSpectrogram', { id: track.id });
    if (dialog.open && view.isConnected) drawSpectrogram(view, status, data);
  } catch (error) {
    if (dialog.open && view.isConnected) status.textContent = error.message;
  }
}

function drawSpectrogram(view, status, { columns, bands, sampleRate, duration, secondsPerColumn, levels }) {
  const maximum = sampleRate / 2000;
  const decimal = new Intl.NumberFormat(undefined, { maximumFractionDigits: 2 });
  const frequency = khz => `${decimal.format(khz)} kHz`;
  const step = maximum > 25 ? 10 : maximum > 10 ? 5 : maximum > 5 ? 2 : 1;
  const ticks = [maximum];
  for (let khz = step; khz < maximum - step / 3; khz += step) ticks.push(khz);
  ticks.push(0);
  const axes = document.createElement('div');
  axes.className = 'spectrogram-chart';
  axes.innerHTML = `<div class="spectrogram-frequencies" aria-hidden="true">${ticks.map(khz =>
    `<span>${frequency(khz)}</span>`).join('')}</div>
    <canvas role="img" aria-label="Spectrogram with time from left to right and frequency increasing upward"></canvas>
    <div class="spectrogram-times" aria-hidden="true">${[0, .25, .5, .75, 1].map(fraction =>
      `<span>${clock(duration * fraction)}</span>`).join('')}</div>`;
  axes.querySelectorAll('.spectrogram-frequencies span').forEach((label, index) => {
    label.style.top = `${100 * (1 - ticks[index] / maximum)}%`;
  });
  view.insertBefore(axes, status);
  const canvas = axes.querySelector('canvas');
  canvas.width = 768;
  canvas.height = bands;
  const source = document.createElement('canvas');
  source.width = columns;
  source.height = bands;
  const context = source.getContext('2d');
  const pixels = context.createImageData(columns, bands);
  const bytes = atob(levels);
  const stops = [[9, 10, 21], [42, 36, 106], [137, 51, 120], [228, 106, 68], [255, 231, 148]];
  const palette = Array.from({ length: 256 }, (_, value) => {
    const position = value * (stops.length - 1) / 255;
    const index = Math.min(stops.length - 2, Math.floor(position));
    return stops[index].map((from, channel) => from + (stops[index + 1][channel] - from) * (position - index));
  });
  for (let x = 0; x < columns; x++) {
    for (let band = 0; band < bands; band++) {
      const index = ((bands - band - 1) * columns + x) * 4;
      const color = palette[bytes.charCodeAt(x * bands + band)];
      pixels.data.set(color, index);
      pixels.data[index + 3] = 255;
    }
  }
  context.putImageData(pixels, 0, 0);
  const plot = canvas.getContext('2d');
  plot.imageSmoothingEnabled = false;
  plot.drawImage(source, 0, 0, Math.min(columns, duration / secondsPerColumn), bands,
    0, 0, canvas.width, canvas.height);
  status.setAttribute('role', 'presentation');
  status.classList.add('spectrogram-legend');
  const legend = '<span>−90 dBFS</span><span class="spectrogram-gradient" aria-hidden="true"></span><span>0 dBFS</span>';
  status.innerHTML = legend;
  const position = document.createElement('output');
  position.className = 'spectrogram-position muted';
  position.setAttribute('aria-live', 'off');
  status.after(position);
  canvas.onpointermove = event => {
    const bounds = canvas.getBoundingClientRect();
    const time = duration * (event.clientX - bounds.left) / bounds.width;
    const khz = maximum * (1 - (event.clientY - bounds.top) / bounds.height);
    position.textContent = `${clock(time, true)} · ${frequency(khz)}`;
  };
  canvas.onpointerleave = () => { position.textContent = ''; };
}

function captureStandaloneReturnFocus() {
  const existing = dialogReturnFocus;
  if (existing) {
    dialogReturnFocus = null;
    return () => {
      setTimeout(() => {
        if (!dialog.open && !document.querySelector('dialog[open]')) {
          restoreFocusDescriptor(existing);
        }
      }, 0);
    };
  }
  const active = document.activeElement && document.activeElement !== document.body
    ? captureFocusDescriptor(document.activeElement)
    : null;
  return () => {
    if (!active) return;
    setTimeout(() => {
      if (!dialog.open && !document.querySelector('dialog[open]')) {
        restoreFocusDescriptor(active);
      }
    }, 0);
  };
}

dialog?.addEventListener('close', () => {
  const desc = dialogReturnFocus;
  dialogReturnFocus = null;
  if (!desc) return;
  setTimeout(() => {
    if (!dialog.open && !document.querySelector('dialog[open]')) {
      restoreFocusDescriptor(desc);
    }
  }, 0);
});

function pick(options) { return api.pick(options); }

async function mutate(action, payload, success) {
  const result = await api.run(action, payload);
  await refresh();
  if (success) notify(typeof success === 'function' ? success(result) : success);
  return result;
}

function openTagManager(selected = $('tag-filter').value) {
  const known = getKnownTags();
  openDialog('Manage tags', `
    <div class="tag-manager">
      ${field('name', 'New tag name', '', 'id="new-library-tag" autocomplete="off" required')}
      ${known.length ? `<div class="tag-manager-existing">
        <label class="form-field">
          <span class="form-label">Library tag</span>
          <select id="library-tag">
            ${known.map(tag => `<option value="${escape(tag)}">${escape(tag)}</option>`).join('')}
          </select>
        </label>
        <button type="button" id="rename-library-tag">Rename…</button>
        <button type="button" id="remove-library-tag">Remove…</button>
      </div>` : '<p class="muted">No library tags yet.</p>'}
    </div>`, async data => {
    const input = $('new-library-tag');
    const name = normalizeTagText(data.get('name'));
    if (!name) throw new Error('Enter a tag name.');
    const controls = $('dialog-body').querySelectorAll('input, select, button');
    controls.forEach(control => { control.disabled = true; });
    try {
      const result = await mutate('createTag', { names: [name] }, ({ tag }) => `Tag “${tag}” added`);
      if (dialog.open && input.isConnected) {
        openTagManager(result.tag);
        $('new-library-tag').focus();
      }
    } finally {
      controls.forEach(control => { control.disabled = false; });
    }
    return false;
  }, 'Add tag');
  $('dialog-actions').querySelector('[data-close]').textContent = 'Close';

  const select = $('library-tag');
  if (!select) return;
  if (known.includes(selected)) select.value = selected;
  $('rename-library-tag').onclick = () => editLibraryTag(select.value, false);
  $('remove-library-tag').onclick = () => editLibraryTag(select.value, true);
}

function editLibraryTag(name, removing) {
  const filter = $('tag-filter');
  const title = removing ? 'Remove tag' : 'Rename tag';
  openDialog(title, removing
    ? `<p class="dialog-note">Remove “${escape(name)}” from the library and every track using it?</p>`
    : field('name', 'Tag name', name, 'id="rename-tag-name" autocomplete="off" required'),
  async data => {
    const submit = $('dialog-actions').querySelector('button[type="submit"]');
    const filteredView = filter.value === name ? view : null;
    cancel.disabled = true;
    try {
      const result = removing
        ? await mutate('deleteTag', { name, removeFromTracks: true }, `Tag “${name}” removed`)
        : await mutate('renameTag', { name, newName: normalizeTagText(data.get('name')) }, ({ tag }) => `Tag renamed to “${tag}”`);
      if (filteredView === view && (!filter.value || filter.value === name) && result.tag) {
        filter.value = result.tag;
        onFilterControlChanged();
      }
      if (dialog.open && submit.isConnected) {
        openTagManager(result.tag || '');
        ($('library-tag') || $('new-library-tag')).focus();
      }
    } finally {
      cancel.disabled = false;
    }
    return false;
  }, removing ? 'Remove tag' : 'Rename tag');
  const cancel = $('dialog-actions').querySelector('[data-close]');
  cancel.removeAttribute('data-close');
  cancel.onclick = () => {
    openTagManager(name);
    $(removing ? 'remove-library-tag' : 'rename-library-tag').focus();
  };
  if (removing) {
    $('dialog-actions').querySelector('button[type="submit"]').className = 'danger';
    cancel.focus();
  } else {
    $('rename-tag-name').focus();
    $('rename-tag-name').select();
  }
}

let lastImportedTrackIds = [];

async function importFiles(paths, playlist) {
  if (!paths.length) return;
  openDialog('Importing audio', `<p id="audio-import-status" class="dialog-note" role="status">${playlist
    ? `Reading files for ${escape(playlist.name)}…` : 'Reading music files and folders…'}</p>`);
  const status = $('audio-import-status');
  let result;
  try {
    result = await api.run('importFiles', { paths, playlistId: playlist?.id });
  } catch (error) {
    if (dialog.open && status.isConnected) {
      $('dialog-title').textContent = 'Audio import failed';
      status.classList.add('status-error');
      status.textContent = error.message || String(error);
      return;
    }
    throw error;
  }
  const { tracks, skippedFiles = [], errors = [], playlistAdded = 0 } = result;
  if (tracks.length) lastImportedTrackIds = tracks.map(track => track.id);
  await refresh();
  const summary = [
    `${tracks.length} new ${tracks.length === 1 ? 'track' : 'tracks'} imported`,
    ...(playlist ? [`${playlistAdded} added to ${playlist.name}`] : []),
    ...(skippedFiles.length ? [`${skippedFiles.length} skipped`] : []),
    ...(errors.length ? [`${errors.length} failed`] : []),
  ].join(' · ');
  if (!dialog.open || !status.isConnected) {
    notify(summary);
    return;
  }
  const report = (label, items, expand = false) => items.length ? `<details${expand ? ' open' : ''}>
    <summary>${label} (${items.length})</summary><ul class="result-warnings">
      ${items.map(({ path, error, reason }) => `<li title="${escape(path)}">${escape(path.split(/[\\/]/).pop() || path)} · ${escape(error || reason)}</li>`).join('')}
    </ul></details>` : '';
  openDialog('Audio import results', `<div class="dialog-fields"><p class="dialog-note">${escape(summary)}</p>
    ${report('Failed files', errors, true)}${report('Skipped files', skippedFiles)}
    ${playlist && playlistAdded ? `<button type="button" class="plain" data-view="playlist:${escape(playlist.id)}">Open ${escape(playlist.name)}</button>` : ''}
    </div>`, tracks.length ? () => navigate('last-import') : undefined, 'View imported tracks');
  $('dialog-body').querySelector('[data-view]')?.addEventListener('click', event => {
    const target = event.currentTarget.dataset.view;
    event.stopPropagation();
    dialog.close();
    guarded(() => navigate(target));
  });
}

async function importTagsJson() {
  const [path] = await pick({ mode: 'file', title: 'Import tags and ratings from JSON', extensions: ['json'] });
  if (!path) return;
  await saveInspectorMetadata();
  const preview = await api.run('previewTagsJson', { path });
  openDialog('Review tag and rating import', tagImportReport(preview), preview.updated ? async () => {
    const result = await mutate('importTagsJson', { path, previewToken: preview.previewToken });
    openDialog('Tag and rating import results', tagImportReport(result), result.ratingMatched ? () => {
      if (!trackLayout.visible.includes('rating')) {
        saveTrackLayout({ ...trackLayout, visible: [...trackLayout.visible, 'rating'] });
        renderTrackHeader();
        renderTable();
      }
      document.querySelector('#track-head-row [data-key="rating"]')?.scrollIntoView({
        block: 'nearest', inline: 'nearest',
      });
    } : undefined, 'Show Rating column');
    $('dialog-actions').querySelector('[data-close]').textContent = 'Close';
    return false;
  } : undefined, `Update ${preview.updated} ${preview.updated === 1 ? 'track' : 'tracks'}`);
}

function tagImportReport({ matched, updated, ratingMatched, ratingUpdated, unmatched, ambiguous }) {
  const summary = `${matched} matched · ${updated} updated · ${matched - updated} already up to date`;
  const ratingSummary = ratingMatched
    ? `<p class="dialog-note">Ratings: ${ratingUpdated} updated · ${ratingMatched - ratingUpdated} already up to date</p>`
    : '';
  const skipped = [
    ['No matching track', unmatched],
    ['Multiple tracks with this filename', ambiguous],
  ].filter(([, names]) => names.length).map(([label, names]) =>
    `<h3>${label} (${names.length})</h3><ul class="result-warnings">${names.map(name => `<li>${escape(name)}</li>`).join('')}</ul>`
  ).join('');
  return `<p class="dialog-note">${summary}</p>${ratingSummary}${skipped}`;
}

async function navigate(next) {
  if (next === view) {
    await refresh();
    return;
  }
  await leaveInspectorDraft();
  ++inspectSequence;
  if (view === 'duplicates') window.stopDuplicateAudition?.();
  collectionViews.set(view, { search: $('search').value, genre: $('genre').value, tag: $('tag-filter').value,
    quickFilter, extraFilters, sort, scroll: $('track-list').scrollTop, focus: focusedTrack });
  view = next;
  checked.clear();
  selectionAnchor = null;
  inspected = null;
  inspectorTagQuery = '';
  const saved = collectionViews.get(next);
  focusedTrack = saved?.focus ?? null;
  quickFilter = saved?.quickFilter ?? 'all';
  extraFilters = saved?.extraFilters ?? [];
  $('search').value = saved?.search ?? '';
  $('genre').value = '';
  $('tag-filter').value = saved?.tag ?? '';
  sort = saved?.sort ?? { field: '', direction: 1 };
  await refresh();
  $('genre').value = [...$('genre').options].some(option => option.value === saved?.genre) ? saved.genre : '';
  $('track-list').scrollTop = saved?.scroll ?? 0;
  renderTrackFilters();
  renderTable();
}

function showInspector(visible, { userToggle = false, restoreFocus = false } = {}) {
  if (isCompactLayout()) {
    if (visible && !compactDrawerOpen && document.activeElement && document.activeElement !== document.body) {
      inspectorReturnFocus = captureFocusDescriptor(document.activeElement) || { selector: '#toggle-inspector' };
    }
    compactDrawerOpen = visible;
    syncInspectorVisibility({ focusDrawer: visible, restoreFocus: !visible && restoreFocus });
  } else {
    if (userToggle) userToggledDesktopInspector = true;
    desktopInspectorOpen = visible;
    syncInspectorVisibility({ restoreFocus: !visible && restoreFocus });
  }
}

async function closeInspector() {
  await leaveInspectorDraft();
  showInspector(false, { userToggle: true, restoreFocus: true });
}

function toggleInspector() {
  if (!$('inspector').hidden) return closeInspector();
  showInspector(true, { userToggle: true });
}

function loadDeckTrack(id) {
  const track = tracksById.get(id);
  if (!track || track.missing || playing === id) return;
  rememberPlaybackSource(id);
  cancelDeckSeekPreview();
  playing = id;
  playbackRecorded = false;
  pendingSeek = null;
  pendingAutoPlay = false;
  activeLoop = null;
  audio.src = api.audioURL(id);
  audio.load();
  renderPlayer();
  syncTrackPlaybackRows();
  renderInspector();
  scheduleAutoAnalysis();
}

async function inspect(id, options) {
  const sequence = ++inspectSequence;
  if (inspected !== id) await leaveInspectorDraft();
  if (sequence === inspectSequence) selectInspectorTrack(id, options);
}

function selectInspectorTrack(id, { openDrawer = false } = {}) {
  if (!tracksById.has(id)) return;
  if (inspected !== id) inspectorTagQuery = '';
  inspected = id;
  syncTrackPlaybackRows();
  renderInspector();
  if (openDrawer) showInspector(true, { userToggle: true });
  else syncInspectorVisibility();
  renderHotCuePads();
}

function playlistForm(existing, prefill = null) {
  const fields = ['title', 'artist', 'album', 'genre', 'tags', 'key', 'bpm', 'rating', 'trackSearch', 'prepStatus', 'collection'];
  const operators = ['contains', 'is', 'exact', 'isNot', 'startsWith', 'endsWith', 'lt', 'lte', 'gt', 'gte', 'between', 'empty', 'notEmpty'];
  const labels = {
    title: 'Title', artist: 'Artist', album: 'Album', genre: 'Genre',
    tags: 'Tags', key: 'Key', bpm: 'BPM', rating: 'Rating',
    trackSearch: 'Track search', prepStatus: 'Prep status', collection: 'Collection scope',
    contains: 'Contains', is: 'Equals', exact: 'Exactly matches', isNot: 'Does not equal',
    startsWith: 'Starts with', endsWith: 'Ends with',
    lt: 'Less than', lte: 'At most', gt: 'Greater than', gte: 'At least',
    between: 'Between', notEmpty: 'Has a value', empty: 'Is empty',
  };
  function options(values, selected) {
    return values.map(value => `<option value="${value}" ${value === selected ? 'selected' : ''}>${labels[value] || value}</option>`).join('');
  }
  function ruleRow(rule = {}) {
    const op = rule.operator || 'contains';
    const noVal = op === 'empty' || op === 'notEmpty';
    const placeholder = noVal ? 'Not needed' : op === 'between' ? 'e.g. 120, 128' : 'Value';
    return `<div class="rule-row">
      <select name="ruleField" aria-label="Rule field">${options(fields, rule.field || 'artist')}</select>
      <select name="ruleOperator" aria-label="Rule operator">${options(operators, op)}</select>
      <input name="ruleValue" aria-label="Rule value" placeholder="${placeholder}" title="For a range, enter two numbers separated by a comma" value="${escape(rule.value)}"${noVal ? ' disabled' : ''}>
      <button type="button" class="plain icon" data-remove-rule aria-label="Remove rule">×</button>
    </div>`;
  }
  const rules = existing?.smartRules || prefill?.smartRules || [];
  const current = currentPlaylist();
  const requestedParent = existing ? existing.parentId : current?.isFolder ? current.id : null;
  const parents = library.playlists.filter(item => item.isFolder && item.id !== existing?.id);
  const parentOptions = parents.map(item => `<option value="${escape(item.id)}" ${requestedParent === item.id ? 'selected' : ''}>${escape(item.name)}</option>`).join('');
  const ruleFields = `<div id="rules" ${rules.length ? '' : 'hidden'}>
    <label class="form-field"><span class="form-label">Match</span><select name="match">
      <option value="all">All rules</option><option value="any" ${existing?.match === 'any' ? 'selected' : ''}>Any rule</option>
    </select></label>
    <div id="rule-rows">${(rules.length ? rules : [{}]).map(ruleRow).join('')}</div>
    <button id="add-rule" type="button">＋ Add rule</button>
  </div>`;
  const oldOrder = existing && !rules.length
    ? existing.trackIds.filter(id => tracksById.has(id))
    : [];
  const order = `<div id="playlist-order" ${oldOrder.length > 1 ? '' : 'hidden'}>
    <span class="form-label">Track order</span>
    <ul class="order-list">${oldOrder.map(id => `<li data-order-id="${escape(id)}"><span>${escape(tracksById.get(id)?.title)}</span><button type="button" data-move-order="-1" aria-label="Move up">↑</button><button type="button" data-move-order="1" aria-label="Move down">↓</button></li>`).join('')}</ul>
  </div>`;
  openDialog(existing ? 'Playlist settings' : (prefill ? 'Save filter as smart playlist' : 'New playlist'), `<div class="dialog-fields">
    ${field('name', 'Name', existing?.name || prefill?.name || '', 'required')}
    <label class="form-field"><span class="form-label">Type</span>
      <select name="kind" id="playlist-kind"><option value="regular">Playlist</option>
      <option value="smart" ${rules.length ? 'selected' : ''}>Smart playlist</option>
      <option value="folder" ${existing?.isFolder ? 'selected' : ''}>Playlist folder</option></select>
    </label>
    ${parentOptions ? `<label class="form-field"><span class="form-label">Folder</span><select name="parentId">
      <option value="">Top level</option>${parentOptions}</select></label>` : ''}
    <label><input type="checkbox" name="favorite" ${existing?.favorite ? 'checked' : ''}> Favorite</label>
    ${ruleFields}${order}
    ${existing ? `<button type="button" data-ui="delete-playlist" class="danger">Delete ${existing.isFolder ? 'folder' : 'playlist'}</button>` : ''}
    </div>`, async data => {
    const smartRules = [];
    if (data.get('kind') === 'smart') {
      for (const row of $('rule-rows').querySelectorAll('.rule-row')) {
        const operator = row.querySelector('[name=ruleOperator]').value;
        let value = row.querySelector('[name=ruleValue]').value.trim();
        if (!value && !['empty', 'notEmpty'].includes(operator)) throw new Error('Enter a value for each rule.');
        if (operator === 'between') {
          const limits = value.split(',').map(limit => limit.trim());
          if (limits.length !== 2 || limits.some(limit => !limit || !Number.isFinite(Number(limit)))) {
            throw new Error('Enter two numbers separated by a comma for a range.');
          }
          value = limits.map(Number);
          if (value[0] > value[1]) throw new Error('Enter the lower number first.');
        }
        smartRules.push({ field: row.querySelector('[name=ruleField]').value, operator, value });
      }
      if (!smartRules.length) throw new Error('Add at least one rule.');
    }
    const isFolder = data.get('kind') === 'folder';
    const payload = {
      name: data.get('name').trim(), smartRules: smartRules.length ? smartRules : null,
      match: data.get('match'), favorite: data.has('favorite'), isFolder,
      parentId: data.get('parentId') || null,
    };
    if (!payload.name) throw new Error('Enter a playlist name.');
    if (existing) {
      payload.id = existing.id;
      if (isFolder || (payload.smartRules && !rules.length)) payload.trackIds = [];
      else if (!payload.smartRules) payload.trackIds = rules.length ? existing.trackIds :
        [...$('playlist-order').querySelectorAll('li')].map(row => row.dataset.orderId);
      await mutate('updatePlaylist', payload, 'Playlist updated');
    } else {
      if (!payload.smartRules && !isFolder) payload.trackIds = prefill?.trackIds || [...checked];
      const result = await api.run('createPlaylist', payload);
      const id = result?.id || result;
      await navigate(`playlist:${id}`);
      notify('Playlist created');
    }
  });
  $('playlist-kind').onchange = event => {
    $('rules').hidden = event.target.value !== 'smart';
    $('playlist-order').hidden = event.target.value !== 'regular' || oldOrder.length < 2;
  };
  $('rule-rows').addEventListener('change', event => {
    const opSelect = event.target.closest('select[name="ruleOperator"]');
    if (!opSelect) return;
    const input = opSelect.closest('.rule-row')?.querySelector('input[name="ruleValue"]');
    if (!input) return;
    const op = opSelect.value;
    const noVal = op === 'empty' || op === 'notEmpty';
    input.disabled = noVal;
    if (noVal) input.value = '';
    input.placeholder = noVal ? 'Not needed' : op === 'between' ? 'e.g. 120, 128' : 'Value';
  });
  $('add-rule').onclick = () => $('rule-rows').insertAdjacentHTML('beforeend', ruleRow());
}

function canSaveCollectionFilter() {
  return ['tracks', 'archive', 'incoming', 'missing'].includes(view) ||
    Boolean(currentPlaylist() && !currentPlaylist().isFolder);
}

function saveFilterAsSmartlist() {
  if (!canSaveCollectionFilter()) return;
  const search = $('search').value.trim();
  const genre = $('genre').value;
  const activeTag = ($('tag-filter')?.value || '').trim();
  const rules = [...extraFilters];
  if (genre) rules.push({ field: 'genre', operator: 'exact', value: genre });
  if (activeTag) rules.push({ field: 'tags', operator: 'is', value: activeTag });
  if (search) rules.push({ field: 'trackSearch', operator: 'contains', value: search });
  if (quickFilter !== 'all') rules.push({ field: 'prepStatus', operator: 'is', value: quickFilter });
  if (!rules.length) return;
  if (view !== 'tracks') rules.push({ field: 'collection', operator: 'is', value: view });
  const scope = $('collection-title').textContent;
  const suggestedName = [genre, activeTag, search].filter(Boolean).join(' · ') || `${scope} filters`;
  const labels = { trackSearch: 'Search', prepStatus: 'Prep status', collection: 'Collection' };
  const operators = { contains: 'matches', is: '=', exact: '=', empty: 'is empty', gte: '≥', lte: '≤' };
  const prepLabels = { unanalyzed: 'Unanalyzed', cues: 'Has cues', nocues: 'No cues' };
  openDialog('Save as smart playlist', `<div class="dialog-fields">
    ${field('name', 'Name', suggestedName, 'required')}
    <p class="muted">${tableTracks.length} matching tracks in ${escape(scope)}</p>
    <ul>${rules.map(rule => `<li>${escape(labels[rule.field] || TRACK_COLUMNS[rule.field]?.label || rule.field)} ${escape(operators[rule.operator])} ${escape(rule.field === 'collection' ? scope : prepLabels[rule.value] || rule.value)}</li>`).join('')}</ul>
  </div>`, async data => {
    const source = currentPlaylist();
    const playlist = await api.run('createPlaylist', { name: data.get('name'), smartRules: rules, match: 'all', parentId: source?.parentId });
    await navigate(`playlist:${playlist.id}`);
    notify('Smart playlist created');
  }, 'Save playlist');
}

/* ── Quantize, Beat Jump & Hot Cue Operations ────────────────────── */
const orderedBeatGrids = new WeakMap();

function trackBpmAt(track, time) {
  let grid = orderedBeatGrids.get(track?.grid);
  if (!grid && track?.grid?.length) {
    grid = track.grid.filter(marker => Number(marker.bpm) > 0 && Number.isFinite(Number(marker.time)))
      .sort((a, b) => a.time - b.time);
    orderedBeatGrids.set(track.grid, grid);
  }
  if (grid?.length) {
    let first = 1;
    let last = grid.length;
    while (first < last) {
      const middle = Math.floor((first + last) / 2);
      if (grid[middle].time > time) last = middle;
      else first = middle + 1;
    }
    const active = grid[first - 1];
    const anchor = Number(active.time);
    return {
      anchor, bpm: Number(active.bpm), segmentStart: first === 1 ? 0 : anchor,
      nextAnchor: first < grid.length ? Number(grid[first].time) : Infinity,
    };
  }
  if (Number(track?.bpm) > 0) return { anchor: 0, bpm: Number(track.bpm), segmentStart: 0, nextAnchor: Infinity };
  return null;
}

function quantizeTime(track, time) {
  const info = trackBpmAt(track, time);
  if (!info || info.bpm <= 0) return time;
  const beatLen = 60 / info.bpm;
  const duration = trackDuration(track) || Infinity;
  const first = Math.ceil((info.segmentStart - info.anchor) / beatLen - 1e-7);
  const last = Math.floor((Math.min(duration, info.nextAnchor) - info.anchor) / beatLen + 1e-7);
  const index = Math.min(last, Math.max(first, Math.round((time - info.anchor) / beatLen)));
  const snapped = first <= last ? info.anchor + index * beatLen : time;
  if (info.nextAnchor <= duration && Math.abs(time - info.nextAnchor) < Math.abs(time - snapped)) return info.nextAnchor;
  return snapped;
}

function trackDuration(track) {
  if (track && track.id === playing && Number.isFinite(audio.duration) && audio.duration > 0) return audio.duration;
  return Number(track?.duration) > 0 ? Number(track.duration) : 0;
}

function currentDeckTime(track = tracksById.get(playing)) {
  if (!track || track.id !== playing) return 0;
  if (pendingSeek !== null) return pendingSeek;
  return Number.isFinite(audio.currentTime) ? audio.currentTime : 0;
}

const deckSeekInterval = 80;
let deckSeekPreview = null;
let deckSeekTimer;
let lastDeckPreviewSeek = -Infinity;

function cancelDeckSeekPreview() {
  clearTimeout(deckSeekTimer);
  deckSeekTimer = undefined;
  deckSeekPreview = null;
}

function scheduleDeckPreviewSeek() {
  if (!deckSeekPreview || deckSeekTimer !== undefined || audio.seeking) return;
  const delay = Math.max(0, deckSeekInterval - (performance.now() - lastDeckPreviewSeek));
  deckSeekTimer = setTimeout(() => {
    deckSeekTimer = undefined;
    if (audio.seeking || !deckSeekPreview) return;
    const { time } = deckSeekPreview;
    deckSeekPreview = null;
    lastDeckPreviewSeek = performance.now();
    applyDeckSeek(time);
  }, delay);
}

function previewDeckSeek(time, compact = false) {
  deckSeekPreview = { time, compact };
  scheduleDeckPreviewSeek();
  if (compact) scheduleCompactTimeline();
}

function seekDeckTo(targetTime) {
  cancelDeckSeekPreview();
  applyDeckSeek(targetTime);
}

function applyDeckSeek(targetTime) {
  const track = tracksById.get(playing);
  if (!track) return;
  const dur = trackDuration(track);
  const clamped = Math.max(0, dur > 0 ? Math.min(dur, targetTime) : targetTime);
  activeLoop = null;
  if (Number.isFinite(audio.duration) && audio.duration > 0) {
    pendingSeek = null;
    if (audio.currentTime !== clamped) audio.currentTime = clamped;
  } else {
    pendingSeek = clamped;
  }
  $('loop-indicator').hidden = true;
  renderTimeline();
  updateDeckCuePosition(track, clamped);
}

function beatJump(beats) {
  const track = tracksById.get(playing);
  if (!track) return;
  const now = currentDeckTime(track);
  const info = trackBpmAt(track, now);
  const delta = info ? beats * (60 / info.bpm) : beats * 0.5;
  seekDeckTo(now + delta);
}

function flashCueSlot(slot) {
  lastFlashedSlot = slot;
  clearTimeout(flashSlotTimer);
  for (const el of document.querySelectorAll(`[data-cue-slot="${slot}"], [data-inspector-slot="${slot}"]`)) {
    el.classList.add('pad-flash');
  }
  flashSlotTimer = setTimeout(() => {
    lastFlashedSlot = -1;
    for (const el of document.querySelectorAll('.pad-flash')) el.classList.remove('pad-flash');
  }, 190);
}

function cuePlacementTime(track, time, exact) {
  const duration = trackDuration(track);
  const position = exact ? time : quantizeTime(track, time);
  const ms = Math.max(0, Math.round(position * 1000));
  return (duration > 0 ? Math.min(ms, Math.floor(duration * 1000)) : ms) / 1000;
}

async function setHotCue(trackId, slot, { moveIndex = null, loopBeats = 0 } = {}) {
  const track = tracksById.get(trackId);
  if (!track) return;
  if (trackId !== playing) throw new Error('Load this track in the deck before placing its cue.');
  const rawTime = currentDeckTime(track);
  const dur = trackDuration(track);
  const time = cuePlacementTime(track, rawTime, !quantizeEnabled);

  const cues = [...(track.cues || [])];
  let toastMessage;
  if (moveIndex !== null && cues[moveIndex]) {
    const existing = { ...cues[moveIndex] };
    const delta = existing.type === 'loop' && Number.isFinite(existing.end) ? existing.end - existing.time : 0;
    existing.time = time;
    if (existing.type === 'loop' && delta > 0) {
      existing.end = Math.round((dur > 0 ? Math.min(dur, time + delta) : time + delta) * 1000) / 1000;
      if (existing.end <= time) throw new Error('Choose a position before the end of the track to move this loop.');
    }
    cues[moveIndex] = existing;
    toastMessage = `Hot cue ${slot + 1} moved to ${clock(time, 3)}`;
  } else {
    const cue = {
      time,
      name: loopBeats > 0 ? `Loop ${slot + 1}` : `Cue ${slot + 1}`,
      type: 'cue',
      slot,
      color: CUE_PALETTE[slot % CUE_PALETTE.length],
    };
    if (loopBeats > 0) {
      const info = trackBpmAt(track, time);
      const len = info ? loopBeats * (60 / info.bpm) : 2;
      const end = Math.round((dur > 0 ? Math.min(dur, time + len) : time + len) * 1000) / 1000;
      if (end > time) {
        cue.type = 'loop';
        cue.end = end;
      }
    }
    cues.push(cue);
    toastMessage = `${cue.type === 'loop' ? 'Loop' : 'Hot cue'} ${slot + 1} set at ${clock(time, 3)}`;
  }
  cues.sort((a, b) => a.time - b.time);
  await mutate('updateTrack', { id: track.id, changes: { cues } }, toastMessage);
  flashCueSlot(slot);
}

async function setGridDownbeat(track, time) {
  const tempo = trackBpmAt(track, time);
  if (!tempo) throw new Error('Set the track BPM before placing its downbeat.');
  const grid = [...(track.grid || [])];
  // Moving the active marker preserves later tempo changes.
  const index = grid.findIndex(marker => Number(marker.time) === tempo.anchor && Number(marker.bpm) === tempo.bpm);
  const marker = { time: Math.round(time * 1000) / 1000, bpm: tempo.bpm, beat: 1 };
  if (index < 0) grid.push(marker);
  else grid[index] = { ...grid[index], ...marker };
  grid.sort((a, b) => a.time - b.time);
  await mutate('updateTrack', { id: track.id, changes: { grid } }, 'Downbeat saved');
}

async function deleteCue(trackId, cueIndex) {
  const track = tracksById.get(trackId);
  if (!track || !Array.isArray(track.cues) || !track.cues[cueIndex]) return;
  const removed = track.cues[cueIndex];
  const cues = track.cues.filter((_, i) => i !== cueIndex);
  const label = Number.isInteger(removed.slot) ? `Hot cue ${removed.slot + 1}` : (removed.name || 'Cue');
  await mutate('updateTrack', { id: track.id, changes: { cues } }, `${label} cleared · Undo available`);
}

async function handleCuePadClick(trackId, slot, cueIndex, event) {
  const track = tracksById.get(trackId);
  if (!track) return;
  if (cueIndex === null || cueIndex === undefined || Number.isNaN(cueIndex)) {
    await setHotCue(trackId, slot);
    return;
  }
  const cue = track.cues?.[cueIndex];
  if (!cue) {
    await setHotCue(trackId, slot);
    return;
  }
  if (event?.metaKey || event?.ctrlKey) {
    await deleteCue(trackId, cueIndex);
    return;
  }
  if (event?.shiftKey) {
    await setHotCue(trackId, slot, { moveIndex: cueIndex });
    return;
  }
  flashCueSlot(slot);
  await playDeckTrack(track.id, cue.time, cue.type === 'loop' ? cue.end : undefined);
}

function markerForm(type, index, trackId = inspected, requestedSlot = undefined) {
  const track = tracksById.get(trackId || playing);
  if (!track) return;
  const key = type === 'cue' ? 'cues' : 'grid';
  const markers = [...(track[key] || [])];
  const marker = index !== undefined && index !== null ? markers[index] : undefined;
  const isLoaded = playing === track.id;
  const time = marker?.time ?? (isLoaded ? currentDeckTime(track) : 0);

  let html;
  if (type === 'cue') {
    const selectedSlot = marker
      ? (Number.isInteger(marker.slot) ? String(marker.slot) : '')
      : (requestedSlot !== undefined ? String(requestedSlot) : (nextFreeSlot(track) !== null ? String(nextFreeSlot(track)) : ''));
    const chosenColor = cueColor(marker, selectedSlot !== '' ? Number(selectedSlot) : 0);
    const slotOptions = '<option value="">Memory cue (unslotted)</option>' +
      Array.from({ length: HOT_CUE_SLOTS }, (_, i) =>
        `<option value="${i}" ${selectedSlot === String(i) ? 'selected' : ''}>Hot Cue ${i + 1}</option>`).join('');
    const hasPaletteColor = CUE_PALETTE.some(hex => hex.toLowerCase() === chosenColor.toLowerCase());
    const swatches = (hasPaletteColor ? '' : `<button type="button" role="radio" aria-checked="true" class="color-swatch selected" data-pick-color="${escape(chosenColor)}" data-cue-hex="${escape(chosenColor)}" title="Custom color (${escape(chosenColor)})" aria-label="Custom color ${escape(chosenColor)}"></button>`) +
      CUE_PALETTE.map((hex, i) => {
        const isSelected = hex.toLowerCase() === chosenColor.toLowerCase();
        const colorName = CUE_PALETTE_NAMES[i] || `Color ${i + 1}`;
        return `<button type="button" role="radio" aria-checked="${isSelected}" class="color-swatch cue-c${i}${isSelected ? ' selected' : ''}" data-pick-color="${hex}" title="${colorName}" aria-label="${colorName}"></button>`;
      }).join('');
    const bpm = trackBpmAt(track, time)?.bpm;
    const loopPresetBtns = bpm
      ? `<div class="loop-presets"><span class="form-label">Quick length</span>${[4, 8, 16, 32].map(b =>
          `<button type="button" data-loop-beats="${b}">${b} beats</button>`).join('')}</div>`
      : '';
    const namePresetBtns = `<div class="cue-name-presets"><span class="form-label">Quick label</span>${CUE_NAME_PRESETS.map(preset =>
      `<button type="button" data-cue-name-preset="${escape(preset)}">${escape(preset)}</button>`).join('')}</div>`;
    html = `
      <div>
        ${field('name', 'Label', marker?.name || (selectedSlot !== '' ? `Cue ${Number(selectedSlot) + 1}` : ''))}
        ${namePresetBtns}
      </div>
      <div class="form-row">
        <label class="form-field"><span class="form-label">Type</span><select name="type" id="cue-type-select">
          <option value="cue">Hot Cue / Cue</option>
          <option value="loop" ${marker?.type === 'loop' ? 'selected' : ''}>Loop</option>
        </select></label>
        <label class="form-field"><span class="form-label">Slot</span><select name="slot">${slotOptions}</select></label>
      </div>
      <div id="loop-end-wrap" ${marker?.type === 'loop' ? '' : 'hidden'}>
        ${field('end', 'Loop end (seconds)', marker?.end, 'type="number" min="0" step=".001"')}
        ${loopPresetBtns}
      </div>
      <div class="form-field">
        <span class="form-label" id="cue-color-label">Color</span>
        <input type="hidden" name="color" id="cue-color-input" value="${escape(chosenColor)}">
        <div class="color-swatches" id="cue-color-swatches" role="radiogroup" aria-labelledby="cue-color-label">${swatches}</div>
      </div>`;
  } else {
    html = `${field('bpm', 'BPM', marker?.bpm || track.bpm, 'type="number" min="1" max="999" step=".01" required')}
      ${field('beat', 'Beat (optional)', marker?.beat, 'type="number" min="1" step="1"')}`;
  }

  openDialog(`${marker ? 'Edit' : 'Add'} ${type === 'cue' ? 'cue or loop' : 'beatgrid marker'}`, `<div class="dialog-fields">
    <label class="form-field">
      <span class="form-label">Position (seconds)</span>
      <div class="inline-input-row">
        <input name="time" id="marker-time-input" value="${Number(time).toFixed(3)}" type="number" min="0" step=".001" required>
        ${isLoaded ? '<button type="button" id="use-playhead" class="compact-btn" title="Capture current deck playhead time">Use playhead</button>' : ''}
      </div>
    </label>
    ${html}
    ${marker ? '<button type="button" data-delete-marker class="danger">Remove marker</button>' : ''}
    </div>`, async data => {
    const nextTime = Number(data.get('time'));
    const dur = trackDuration(track);
    if (dur > 0 && nextTime > dur) throw new Error('Choose a position within the track.');
    const result = { ...marker, time: nextTime };
    if (type === 'cue') {
      result.name = data.get('name').trim();
      result.type = data.get('type');
      delete result.end;
      if (result.type === 'loop') {
        result.end = Number(data.get('end'));
        if (!Number.isFinite(result.end) || result.end <= nextTime || (dur > 0 && result.end > dur)) {
          throw new Error('Choose a loop end after its start and within the track.');
        }
      }
      const rawSlot = data.get('slot');
      const prevSlot = marker?.slot;
      delete result.slot;
      if (rawSlot !== '' && rawSlot !== null) {
        const chosenSlot = Number(rawSlot);
        result.slot = chosenSlot;
        const occupant = markers.findIndex((m, i) => i !== index && m.slot === chosenSlot);
        if (occupant >= 0) {
          if (Number.isInteger(prevSlot)) markers[occupant] = { ...markers[occupant], slot: prevSlot };
          else {
            const demoted = { ...markers[occupant] };
            delete demoted.slot;
            markers[occupant] = demoted;
          }
        }
      }
      const color = data.get('color');
      if (typeof color === 'string' && /^#[0-9a-fA-F]{6}$/.test(color)) result.color = color;
    } else {
      result.bpm = Number(data.get('bpm'));
      delete result.beat;
      if (data.get('beat')) result.beat = Number(data.get('beat'));
    }
    if (marker) markers[index] = result;
    else markers.push(result);
    markers.sort((a, b) => a.time - b.time);
    await mutate('updateTrack', { id: track.id, changes: { [key]: markers } }, 'Marker saved');
  });

  const usePlayhead = $('use-playhead');
  if (usePlayhead) {
    usePlayhead.onclick = () => {
      $('marker-time-input').value = currentDeckTime(track).toFixed(3);
    };
  }
  const typeSelect = $('cue-type-select');
  if (typeSelect) {
    typeSelect.onchange = () => {
      $('loop-end-wrap').hidden = typeSelect.value !== 'loop';
      const endInput = $('dialog-body').querySelector('input[name="end"]');
      if (typeSelect.value === 'loop' && endInput && !endInput.value) {
        const startVal = Number($('marker-time-input').value) || 0;
        const info = trackBpmAt(track, startVal);
        const len = info ? 4 * (60 / info.bpm) : 2;
        endInput.value = (startVal + len).toFixed(3);
      }
    };
  }
  for (const btn of $('dialog-body').querySelectorAll('[data-cue-name-preset]')) {
    btn.onclick = () => {
      const nameInput = $('dialog-body').querySelector('input[name="name"]');
      if (nameInput) nameInput.value = btn.dataset.cueNamePreset;
    };
  }
  for (const btn of $('dialog-body').querySelectorAll('[data-loop-beats]')) {
    btn.onclick = () => {
      const startVal = Number($('marker-time-input').value) || 0;
      const info = trackBpmAt(track, startVal);
      if (!info) return;
      const end = startVal + Number(btn.dataset.loopBeats) * (60 / info.bpm);
      const dur = trackDuration(track);
      $('dialog-body').querySelector('input[name="end"]').value = (dur > 0 ? Math.min(dur, end) : end).toFixed(3);
    };
  }
  const swatchContainer = $('cue-color-swatches');
  const swatchButtons = swatchContainer ? [...swatchContainer.querySelectorAll('[data-pick-color]')] : [];
  const selectSwatch = swatch => {
    $('cue-color-input').value = swatch.dataset.pickColor;
    for (const s of swatchButtons) {
      const isMatch = s === swatch;
      s.classList.toggle('selected', isMatch);
      s.setAttribute('aria-checked', String(isMatch));
    }
  };
  for (const swatch of swatchButtons) {
    swatch.onclick = () => selectSwatch(swatch);
  }
  if (swatchContainer) {
    swatchContainer.addEventListener('keydown', event => {
      if (!['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown'].includes(event.key)) return;
      const idx = swatchButtons.indexOf(document.activeElement);
      if (idx < 0) return;
      event.preventDefault();
      const step = (event.key === 'ArrowRight' || event.key === 'ArrowDown') ? 1 : -1;
      const next = swatchButtons[(idx + step + swatchButtons.length) % swatchButtons.length];
      selectSwatch(next);
      next.focus();
    });
  }
  applyCustomCueColors($('dialog-body'));
  const deleteButton = $('dialog-body').querySelector('[data-delete-marker]');
  if (deleteButton) deleteButton.onclick = () => guarded(async () => {
    markers.splice(index, 1);
    await mutate('updateTrack', { id: track.id, changes: { [key]: markers } }, 'Marker removed');
    dialog.close();
  }, deleteButton);
}

/* ── Playback & Preparation Deck ─────────────────────────────────── */
function enqueue(ids, { next = false } = {}) {
  const playable = ids.filter(id => tracksById.has(id) && !tracksById.get(id).missing);
  if (!playable.length) return;
  if (next) queue.unshift(...playable);
  else queue.push(...playable);
  renderPlayer();
  notify(next ? `${playable.length === 1 ? 'Track plays' : `${playable.length} tracks play`} next` :
    `${playable.length === 1 ? 'Track' : playable.length + ' tracks'} added to queue`);
}

function unloadAudio() {
  cancelDeckSeekPreview();
  playing = null;
  pendingSeek = null;
  pendingAutoPlay = false;
  activeLoop = null;
  playbackRecorded = false;
  audio.removeAttribute('src');
  audio.load();
}

async function prepareTrackPlayback(id) {
  if (!tracksById.has(id) || tracksById.get(id).missing) throw new Error('Audio file is unavailable. Relink it to play this track.');
}

function rememberPlaybackSource(id) {
  const ids = tableTracks.map(track => track.id);
  const index = ids.indexOf(id);
  playbackSource = index < 0 ? null : { ids, index, label: $('collection-title').textContent };
}

async function playTrack(id, { toggle = true } = {}) {
  if (toggle && id === playing && !audio.paused) {
    audio.pause();
    return;
  }
  if (id !== playing || !playbackSource) rememberPlaybackSource(id);
  await playDeckTrack(id);
}

async function playDeckTrack(id, start, loopEnd) {
  await prepareTrackPlayback(id);
  window.stopDuplicateAudition?.();
  if (id === playing && start === undefined) {
    await audio.play();
    return;
  }
  cancelDeckSeekPreview();
  activeLoop = Number.isFinite(loopEnd) ? { start, end: loopEnd } : null;
  if (id !== playing) {
    playing = id;
    playbackRecorded = false;
    pendingSeek = start ?? null;
    pendingAutoPlay = start !== undefined ? true : false;
    audio.src = api.audioURL(id);
    syncTrackPlaybackRows();
    renderInspector();
    renderPlayer();
    if (pendingSeek !== null) {
      audio.load();
      return;
    }
  } else if (Number.isFinite(start)) {
    if (Number.isFinite(audio.duration) && audio.duration > 0) {
      pendingSeek = null;
      audio.currentTime = start;
      if (audio.paused) {
        try { await audio.play(); } catch { /* stay positioned */ }
      }
    } else {
      pendingSeek = start;
      pendingAutoPlay = true;
    }
    renderPlayer();
    return;
  }
  await audio.play();
}

async function stepPlayback(direction, { automatic = false } = {}) {
  if (steppingPlayback) return;
  steppingPlayback = true;
  try {
    const queued = direction > 0 ? queue.find(id => tracksById.has(id) && !tracksById.get(id).missing) : null;
    const source = playbackSource ?? { ids: tableTracks.map(track => track.id), index: tableTracks.findIndex(track => track.id === playing) };
    const remaining = direction > 0 ? source.ids.slice(source.index + 1) : source.ids.slice(0, Math.max(0, source.index)).reverse();
    const next = queued || remaining.find(id => tracksById.has(id) && !tracksById.get(id).missing);
    if (!next) {
      if (!automatic) notify(direction > 0 ? 'No next track to play' : 'No previous track to play');
      else if (direction > 0) audio.pause();
      return;
    }
    await prepareTrackPlayback(next);
    if (queued) {
      const position = queue.indexOf(queued);
      if (position >= 0) queue.splice(0, position + 1);
    } else if (playbackSource) playbackSource.index = source.ids.indexOf(next);
    if (next === playing) unloadAudio();
    await playDeckTrack(next);
  } finally {
    steppingPlayback = false;
  }
}

function renderHotCuePads() {
  const container = $('cue-pads');
  const track = tracksById.get(playing);
  const { slots, extra } = slottedCues(track);

  $('deck-add-loop').disabled = !track;
  const extraBtn = $('deck-extra-cues');
  extraBtn.hidden = !track || extra.length === 0;
  extraBtn.textContent = `+${extra.length} memory`;

  container.innerHTML = slots.map((entry, slotIndex) => {
    if (!track) {
      return `<div class="cue-pad" data-cue-slot="${slotIndex}">
        <button type="button" class="cue-pad-trigger" disabled>
          <span class="cue-pad-top"><span class="cue-pad-num">${slotIndex + 1}</span></span>
          <span class="cue-pad-empty">Empty</span>
        </button>
      </div>`;
    }
    if (!entry) {
      return `<div class="cue-pad${lastFlashedSlot === slotIndex ? ' pad-flash' : ''}" data-cue-slot="${slotIndex}">
        <button type="button" class="cue-pad-trigger" data-cue-pad="${slotIndex}" data-track-id="${escape(track.id)}" aria-label="Set Hot Cue ${slotIndex + 1}">
          <span class="cue-pad-top"><span class="cue-pad-num">${slotIndex + 1}</span></span>
          <span class="cue-pad-empty">＋ Set cue</span>
        </button>
      </div>`;
    }
    const { cue, index } = entry;
    const hex = cueColor(cue, slotIndex);
    const cls = cueColorClass(hex);
    const label = cue.name || (cue.type === 'loop' ? `Loop ${slotIndex + 1}` : `Cue ${slotIndex + 1}`);
    const cueTypeLabel = cue.type === 'loop' ? 'Loop' : 'Hot Cue';
    return `<div class="cue-pad filled ${cls}${lastFlashedSlot === slotIndex ? ' pad-flash' : ''}" data-cue-slot="${slotIndex}" data-cue-hex="${escape(hex)}">
      <button type="button" class="cue-pad-trigger" data-cue-pad="${slotIndex}" data-track-id="${escape(track.id)}" data-cue-index="${index}" aria-label="${cueTypeLabel} ${slotIndex + 1}: ${escape(label)} at ${clock(cue.time, true)}" title="Click or press ${slotIndex + 1} to jump · Shift+click to move to playhead · ⌘+click to clear · Right-click to edit">
        <span class="cue-pad-top">
          <span class="cue-pad-num">${slotIndex + 1}</span>
        </span>
        <span class="cue-pad-bottom">
          ${cue.type === 'loop' ? '<span class="cue-pad-loop-tag">LOOP</span>' : ''}
          <span class="cue-pad-label">${escape(label)}</span>
          <span class="cue-pad-time">${clock(cue.time, true)}</span>
        </span>
      </button>
      <div class="cue-pad-actions">
        <button type="button" class="cue-pad-action" data-cue-edit="${index}" data-track-id="${escape(track.id)}" title="Edit Hot Cue ${slotIndex + 1}" aria-label="Edit Hot Cue ${slotIndex + 1}">✎</button>
        <button type="button" class="cue-pad-action" data-cue-delete="${index}" data-track-id="${escape(track.id)}" title="Clear Hot Cue ${slotIndex + 1}" aria-label="Delete Hot Cue ${slotIndex + 1}">×</button>
      </div>
    </div>`;
  }).join('');

  applyCustomCueColors(container);
  if (track) updateDeckCuePosition(track, currentDeckTime(track));
}

function updateDeckCuePosition(track, time) {
  for (const button of $('cue-pads').querySelectorAll('[data-cue-pad]')) {
    const index = button.dataset.cueIndex;
    if (index !== undefined) {
      const cue = track.cues?.[index];
      button.parentElement.classList.toggle('active-cue', Boolean(cue && Math.abs(time - Number(cue.time)) < 0.35));
    } else {
      const slot = Number(button.dataset.cuePad) + 1;
      button.title = `Click or press ${slot} to insert Hot Cue ${slot} at ${clock(time, true)}`;
    }
  }
}

let lastDeckCoverKey = null;
function renderPlayer() {
  const track = tracksById.get(playing);
  $('prep-deck').classList.toggle('is-idle', !track);
  $('prep-deck').classList.toggle('is-browsing', !prepExpanded);
  $('toggle-prep').disabled = !track;
  $('toggle-prep').setAttribute('aria-expanded', String(Boolean(track && prepExpanded)));
  if (!$('queue-panel').hidden && queueDrag === null) renderQueue();
  const titleText = track ? (track.title || 'Untitled track') : 'No track loaded';
  const artistText = track?.artist || '';
  const titleEl = $('playing-title');
  const artistEl = $('playing-artist');
  titleEl.textContent = titleText;
  titleEl.title = track ? titleText : '';
  artistEl.textContent = artistText;
  artistEl.title = track ? artistText : '';
  const deckFocus = $('deck-focus');
  deckFocus.classList.toggle('is-playing', Boolean(track && !audio.paused));
  deckFocus.disabled = !track;
  const inspectLabel = track ? `Inspect ${titleText} — ${artistText}` : 'Inspect loaded track';
  deckFocus.title = inspectLabel;
  deckFocus.setAttribute('aria-label', inspectLabel);
  const coverKey = track ? trackCoverCacheKey(track) : 'empty-deck';
  if (lastDeckCoverKey !== coverKey || !deckFocus.innerHTML) {
    lastDeckCoverKey = coverKey;
    deckFocus.innerHTML = renderSleeveHtml(track || null);
  }

  const badges = [];
  if (track?.bpm) badges.push(`<span class="deck-pill">${Number(track.bpm).toFixed(1).replace(/\.0$/, '')} BPM</span>`);
  if (track?.key) badges.push(`<span class="deck-pill key-pill">${escape(track.key)}</span>`);
  $('deck-badges').innerHTML = badges.join('');

  const play = $('play');
  const noPlayable = !track && !tableTracks.length && !queue.length;
  play.disabled = !track && !tableTracks.length;
  $('previous').disabled = noPlayable;
  $('next').disabled = noPlayable;
  play.textContent = audio.paused ? '▶' : 'Ⅱ';
  play.setAttribute('aria-label', audio.paused ? 'Play' : 'Pause');
  play.title = audio.paused ? 'Play (Space)' : 'Pause (Space)';

  for (const btn of document.querySelectorAll('[data-beat-jump]')) btn.disabled = !track;
  $('quantize').classList.toggle('active', quantizeEnabled);
  $('quantize').setAttribute('aria-pressed', String(quantizeEnabled));
  $('loop-indicator').hidden = !activeLoop;
  renderAnalysisHint(track);
  $('queue-label').textContent = queue.length ? `Queue (${queue.length})` : 'Queue';

  renderTimeline();
  renderHotCuePads();
}

let compactTimelineFrame;
let compactWaveformSize;
let compactWaveformCache;

function renderTimeline() {
  const track = tracksById.get(playing);
  loadDeckOverview(track);
  const duration = trackDuration(track);
  const current = track ? currentDeckTime(track) : 0;
  const waveform = deckWaveform(track);
  precisionDeck?.render({ track, duration, current, waveform, quantize: quantizeEnabled, isPlaying: !audio.paused });
  scheduleCompactTimeline();
}

function scheduleCompactTimeline() {
  if ($('precision-editor').hidden && compactTimelineFrame === undefined) {
    compactTimelineFrame = requestAnimationFrame(drawCompactTimeline);
  }
}

function drawCompactTimeline() {
  compactTimelineFrame = undefined;
  if (!$('precision-editor').hidden) return;
  const track = tracksById.get(playing);
  const duration = trackDuration(track);
  const seek = $('seek');
  const dragging = seek.matches(':active');
  const preview = deckSeekPreview?.compact ? deckSeekPreview.time : null;
  const current = Math.min(duration, preview ?? (dragging ? Number(seek.value) : currentDeckTime(track)));
  const label = clock(current, 3);
  const elapsed = $('elapsed');
  const length = $('duration');
  if (elapsed.textContent !== label) {
    elapsed.textContent = label;
    seek.setAttribute('aria-valuetext', label);
  }
  const durationLabel = clock(duration);
  if (length.textContent !== durationLabel) length.textContent = durationLabel;
  if (seek.max !== String(duration)) seek.max = String(duration);
  // The native range already has the right thumb position during input.
  if (!dragging && Math.abs(Number(seek.value) - current) >= .0005) seek.value = String(current);
  const disabled = !track || !duration;
  if (seek.disabled !== disabled) seek.disabled = disabled;

  const readout = $('cue-status-readout');
  const nearCue = track?.cues?.find(cue => Math.abs(Number(cue.time) - current) < 0.4);
  const cueType = nearCue?.type === 'loop' ? 'Loop' : 'Cue';
  const cueLabel = Number.isInteger(nearCue?.slot) ? `${cueType} ${nearCue.slot + 1}` : cueType;
  const cueText = nearCue ? (nearCue.name || cueLabel) : '';
  if (readout.textContent !== cueText) readout.textContent = cueText;

  const { width, height } = compactWaveformSize || {};
  if (!width || !height) return;
  const canvas = $('waveform');
  const scale = window.devicePixelRatio || 1;
  const pixelWidth = Math.round(width * scale);
  const pixelHeight = Math.round(height * scale);
  const scaleX = pixelWidth / width;
  const scaleY = pixelHeight / height;
  const waveform = deckWaveform(track);
  const palette = precisionDeck?.palette();
  let cache = compactWaveformCache;
  if (!cache || cache.width !== width || cache.height !== height || cache.scale !== scale ||
      cache.duration !== duration || cache.peaks !== track?.peaks || cache.waveform !== waveform ||
      cache.grid !== track?.grid || cache.cues !== track?.cues || cache.palette !== palette ||
      cache.trackDuration !== track?.duration) {
    const accent = getComputedStyle(document.documentElement).getPropertyValue('--accent').trim() || '#67e8f9';
    const image = cache?.image || document.createElement('canvas');
    image.width = pixelWidth;
    image.height = pixelHeight * 2;
    const layer = image.getContext('2d');
    layer.setTransform(scaleX, 0, 0, scaleY, 0, 0);
    paintCompactWaveform(layer, width, height, track, duration, waveform, accent, false);
    layer.setTransform(scaleX, 0, 0, scaleY, 0, pixelHeight);
    paintCompactWaveform(layer, width, height, track, duration, waveform, accent, true);
    cache = compactWaveformCache = {
      image, width, height, scale, duration, waveform, palette,
      peaks: track?.peaks, grid: track?.grid, cues: track?.cues, trackDuration: track?.duration,
    };
  }

  if (canvas.width !== pixelWidth) canvas.width = pixelWidth;
  if (canvas.height !== pixelHeight) canvas.height = pixelHeight;
  const ctx = canvas.getContext('2d');
  const progress = duration > 0 ? current / duration : 0;
  const bars = Math.max(1, Math.floor(width / 3));
  const playedWidth = track?.peaks?.length ? (Math.floor(progress * bars) + 1) * 3 : width * progress;
  const played = Math.min(pixelWidth, Math.round(playedWidth * scaleX));
  ctx.resetTransform();
  ctx.clearRect(0, 0, pixelWidth, pixelHeight);
  if (played) ctx.drawImage(cache.image, 0, pixelHeight, played, pixelHeight, 0, 0, played, pixelHeight);
  if (played < pixelWidth) {
    const remaining = pixelWidth - played;
    ctx.drawImage(cache.image, played, 0, remaining, pixelHeight, played, 0, remaining, pixelHeight);
  }

  if (!duration || !track) return;
  const playX = Math.round(width * progress);
  ctx.setTransform(scaleX, 0, 0, scaleY, 0, 0);
  ctx.fillStyle = '#e0f2fe';
  ctx.fillRect(Math.max(0, playX - 1), 0, 2, height);
  ctx.fillRect(Math.max(0, playX - 3), 0, 6, 3);
}

function paintCompactWaveform(ctx, width, height, track, duration, waveform, accent, played) {
  // Centerline & studio oscilloscope graticule
  ctx.fillStyle = 'rgba(148, 163, 184, 0.1)';
  ctx.fillRect(0, Math.floor(height / 2), width, 1);

  // Shaded loop regions behind waveform
  if (duration && track) {
    for (const cue of track.cues || []) {
      if (cue.type === 'loop' && Number(cue.end) > Number(cue.time)) {
        const x1 = width * Number(cue.time) / duration;
        const x2 = width * Number(cue.end) / duration;
        ctx.fillStyle = `${cueColor(cue)}2e`;
        ctx.fillRect(x1, 0, Math.max(2, x2 - x1), height);
      }
    }
  }

  const peaks = track?.peaks;
  if (peaks?.length) {
    const bars = Math.max(1, Math.floor(width / 3));
    for (let i = 0; i < bars; i++) {
      const peak = Math.max(0, Math.min(1, Number(peaks[Math.floor(i * peaks.length / bars)]) || 0));
      const size = Math.max(2, peak * (height - 10));
      ctx.fillStyle = precisionDeck?.colorAt(track, i / bars, peak, played, waveform)
        || (played ? accent : 'rgba(176, 196, 226, 0.25)');
      ctx.fillRect(i * 3, (height - size) / 2, 2, size);
    }
  } else {
    ctx.fillStyle = played ? accent : 'rgba(148, 163, 184, 0.18)';
    ctx.fillRect(0, (height - 4) / 2, width, 4);
  }

  if (!duration || !track) return;

  // Beatgrid ticks along bottom
  ctx.fillStyle = 'rgba(186, 230, 253, 0.5)';
  for (const marker of track.grid || []) {
    const x = width * Number(marker.time) / duration;
    ctx.fillRect(x, height - 6, 1.5, 6);
  }

  // Color-coded numbered cue flags
  for (let i = 0; i < (track.cues || []).length; i++) {
    const marker = track.cues[i];
    const x = Math.round(width * Number(marker.time) / duration);
    const color = cueColor(marker, i);
    ctx.fillStyle = color;
    ctx.fillRect(x, 0, 1.5, height);
    const tagW = 12;
    const tagH = 12;
    const tagX = Math.min(width - tagW, Math.max(0, x));
    ctx.fillRect(tagX, 0, tagW, tagH);
    ctx.fillStyle = '#070b14';
    ctx.font = 'bold 8.5px -apple-system, sans-serif';
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    const tagText = Number.isInteger(marker.slot) && marker.slot >= 0 ? String(marker.slot + 1) : 'M';
    ctx.fillText(tagText, tagX + tagW / 2, tagH / 2 + 0.5);
  }
}

/* Hover Time Preview on Waveform Groove */
let waveformHoverX;
let waveformHoverFrame;
$('waveform-wrap')?.addEventListener('pointermove', event => {
  if (event.pointerType === 'touch') return;
  waveformHoverX = event.clientX;
  if (waveformHoverFrame !== undefined) return;
  waveformHoverFrame = requestAnimationFrame(() => {
    waveformHoverFrame = undefined;
    const preview = $('waveform-hover-time');
    const duration = trackDuration(tracksById.get(playing));
    const { left, width } = $('waveform-wrap').getBoundingClientRect();
    if (!preview || !duration || !width) return;
    const x = Math.max(0, Math.min(width, waveformHoverX - left));
    const label = clock(x / width * duration, 3);
    if (preview.textContent !== label) preview.textContent = label;
    preview.style.left = `${Math.max(24, Math.min(width - 24, x))}px`;
    preview.hidden = false;
  });
});
$('waveform-wrap')?.addEventListener('pointerleave', () => {
  cancelAnimationFrame(waveformHoverFrame);
  waveformHoverFrame = undefined;
  const preview = $('waveform-hover-time');
  if (preview) preview.hidden = true;
});

/* ── Command Finder ──────────────────────────────────────────────── */
function openCommandPalette(initialCategory = 'All commands') {
  const playlist = currentPlaylist();
  const actions = [];
  const add = (group, action, label, hint = '', keywords = '') => {
    actions.push({ group, action, label, hint, keywords });
  };

  add('Import', 'import-files', 'Import audio files', 'MP3, WAV, FLAC, AIFF, M4A, OGG, AAC');
  add('Import', 'import-folder', 'Import music folder', 'Include audio files in subfolders');
  add('Import', 'import-library', 'Import DJ library', 'Rekordbox XML, Traktor, VirtualDJ, Serato, iTunes, M3U, CSV');
  add('Import', 'import-tags-json', 'Import tags and ratings from JSON', 'Update tracks by filename');
  if (!library.tracks.length) add('Import', 'demo', 'Load demo tracks', 'Try OpenLib with 10 playable tracks');

  const syncScopes = ['Export & sync'];
  if (checked.size) syncScopes.push('Selected tracks');
  if (playlist && !playlist.isFolder) syncScopes.push('Current playlist');
  add(syncScopes, 'rekordbox-sync', 'Update existing tracks in Rekordbox', 'Write comments, star ratings, and tags directly to Rekordbox', 'metadata sync database');
  if (activeTracks().length) {
    add('Export & sync', 'export-library', 'Export DJ library or playlist', 'Rekordbox XML, Traktor NML, VirtualDJ, Serato, M3U, CSV');
  }

  const prepScopes = checked.size ? ['Track prep', 'Selected tracks'] : 'Track prep';
  add('Track prep', 'analyze-unanalyzed', 'Analyze unanalyzed tracks', 'Build waveforms and detect BPM and key');
  add('Track prep', 'analyze-missing-keys', 'Analyze missing keys', 'Fill blank keys across the active library');
  add(prepScopes, 'open-recipes', 'Clean up tags', 'Fix capitalization, remove track numbers, or split artist and title', 'batch recipe');
  add(prepScopes, 'open-cue-gen', 'Cue generator', 'Use a template to put hot cues and loops on the beat');
  add('Track prep', 'open-mixable', 'Find mixable tracks', 'Find tracks with compatible keys and similar BPM', 'harmonic mixing');
  add('Track prep', 'open-setlist', 'Set list matcher', 'Match pasted track lists against your library');
  add(prepScopes, 'write-file-tags', 'Write file tags', 'Preview catalog tags and write them to audio files', 'id3');
  add(prepScopes, 'organize-files', 'Organize audio files', 'Preview and move audio files into folders', 'rename');
  if (inspected && !tracksById.get(inspected)?.missing) {
    add('Track prep', 'spectrogram', 'Show track spectrogram', 'Inspect frequencies in the current track');
  }

  add('Library', 'manage-tags', 'Manage tags', 'Add, rename, or remove library tags');
  add('Library', 'new-playlist', 'New playlist, smartlist, or folder', 'Organize tracks or build dynamic rules');
  add(['Library', 'Import'], 'watch-folder', 'Watch folder settings', 'Auto-import new music into Incoming');
  add('Library', 'backup', 'Back up library', 'Save a copy of your catalog');
  add('Library', 'restore', 'Restore library backup', 'Replace the catalog with a saved backup');
  add('Library', 'track-columns', 'Track columns', 'Show, hide, or reorder columns', 'table layout');
  if (view === 'history' && collection().length) add('Library', 'save-history', 'Save history to playlist');
  if (view === 'incoming' && tableTracks.some(track => !checked.size || checked.has(track.id))) {
    add('Library', 'review-all-incoming', `Mark ${checked.size ? 'selected' : 'visible'} incoming tracks reviewed`);
  }

  add('Library health', 'duplicate-check', 'Review duplicate groups', 'Choose which copies to keep and update playlists');
  add('Library health', 'missing-files', 'Find missing audio files', 'Locate broken audio paths');
  add('Library health', 'bulk-relink', 'Relink audio files from folder', 'Repair broken audio paths in bulk');
  add('Settings & help', 'local-api', 'Local API settings', 'Configure the local HTTP API for scripts');
  add('Settings & help', 'key-analysis-settings', 'Key analysis mode', 'Choose Drone-v2 or KeyMyna');
  add('Settings & help', 'settings', 'Settings', 'Watch folder, integrations, and advanced settings');
  add('Settings & help', 'shortcuts', 'Keyboard shortcuts', 'View playback, cue, and navigation shortcuts');

  if (checked.size) {
    const group = 'Selected tracks';
    add(group, 'add-to-playlist', 'Add selected tracks to playlist');
    if (playlist && !playlist.smartRules && !playlist.isFolder) {
      add(group, 'remove-from-playlist', 'Remove selected tracks from playlist');
    }
    add(group, 'queue-selection', 'Add selected tracks to playback queue');
    add(group, 'copy-song-titles', 'Copy song titles', 'Copy titles of selected tracks to the clipboard');
    add(group, 'bulk-edit', 'Edit selected track metadata', 'Batch edit track fields, tags, and ratings');
    add(group, 'analyze-selection', 'Analyze selected tracks', 'Build waveforms and detect BPM and key');
    add(group, 'reanalyze-selection', 'Re-analyze selected tracks', 'Choose BPM, key, or grid');
    add(group, 'archive-selection', view === 'archive' ? 'Restore selected tracks to collection' : 'Archive selected tracks');
    add(group, 'delete-selection', 'Remove selected tracks from library', 'Keep audio files on disk');
  }

  if (playlist) {
    const group = 'Current playlist';
    add(group, 'edit-playlist', 'Edit playlist name, type, and rules');
    add(group, 'favorite-playlist', playlist.favorite ? 'Remove playlist from favorites' : 'Mark playlist as favorite');
    if (!playlist.isFolder) {
      add(group, 'compare-playlists', 'Compare or merge playlists');
      if (!playlist.smartRules && playlist.trackIds.length > 1) {
        add(group, 'sort-playlist', 'Sort playlist tracks');
        add(group, 'shuffle-playlist', 'Shuffle playlist track order');
        if (sort.field) add(group, 'save-order', 'Save current column order to playlist');
      }
    }
  }

  for (const pl of library.playlists) {
    const count = pl.trackIds?.length || 0;
    add('Playlists', `playlist:${pl.id}`, pl.name, pl.isFolder ? 'Folder' : `${count} ${count === 1 ? 'track' : 'tracks'}`);
  }

  const categories = ['All commands', ...new Set(actions.flatMap(item => item.group))];
  openDialog('Find commands', `
    <div class="cmd-filters">
      <input id="cmd-input" class="cmd-search" type="search" role="combobox" aria-label="Find a command or playlist"
        aria-controls="cmd-results" aria-expanded="true" aria-autocomplete="list"
        placeholder="Search commands and playlists…" autocomplete="off">
      <select id="cmd-category" aria-label="Command category">
        ${categories.map(category => `<option>${escape(category)}</option>`).join('')}
      </select>
    </div>
    <div id="cmd-results" class="cmd-list" role="listbox" aria-label="Commands"></div>
    <p id="cmd-empty" class="muted" role="status" hidden>No commands match your search.</p>`, undefined, 'Save', { instant: true });

  const input = $('cmd-input');
  const category = $('cmd-category');
  category.value = categories.includes(initialCategory) ? initialCategory : 'All commands';
  const list = $('cmd-results');
  let activeIndex = -1;

  function selectResult(index) {
    list.children[activeIndex]?.setAttribute('aria-selected', 'false');
    activeIndex = index;
    const result = list.children[index];
    if (result) {
      result.setAttribute('aria-selected', 'true');
      input.setAttribute('aria-activedescendant', result.id);
      result.scrollIntoView({ block: 'nearest' });
    } else {
      input.removeAttribute('aria-activedescendant');
    }
  }

  function drawList() {
    const query = input.value.trim().toLocaleLowerCase().replace(/\s+/g, ' ');
    const terms = query ? query.split(' ') : [];
    const group = category.value;
    const matches = actions.flatMap(item => {
      const groups = [].concat(item.group);
      if (group !== 'All commands' && !groups.includes(group)) return [];
      const label = item.label.toLocaleLowerCase();
      const searchable = `${label} ${item.hint} ${groups.join(' ')} ${item.keywords}`.toLocaleLowerCase();
      if (!terms.every(term => searchable.includes(term))) return [];
      const relevance = !query ? 0 :
        label === query ? 4 : label.startsWith(query) ? 3 :
          terms.every(term => label.includes(term)) ? 2 : 1;
      return [{ ...item, category: groups[0], relevance }];
    }).sort((a, b) => b.relevance - a.relevance);
    list.innerHTML = matches.map((item, i) => `<button type="button" class="cmd-item" id="cmd-result-${i}"
        role="option" aria-selected="false" tabindex="-1" data-command="${escape(item.action)}">
          <span class="cmd-item-main"><strong>${escape(item.label)}</strong>
            ${item.hint ? `<small>${escape(item.hint)}</small>` : ''}</span>
          ${group === 'All commands' ? `<span class="cmd-group-tag">${escape(item.category)}</span>` : ''}
        </button>`).join('');
    $('cmd-empty').hidden = matches.length > 0;
    activeIndex = -1;
    list.scrollTop = 0;
    selectResult(matches.length ? 0 : -1);
  }

  list.onmousedown = event => {
    if (event.target.closest('[data-command]')) event.preventDefault();
  };
  list.onclick = event => {
    const button = event.target.closest('[data-command]');
    if (!button) return;
    let action = button.dataset.command;
    if (action === 'rekordbox-sync' && category.value === 'Selected tracks') action = 'selection-rekordbox-sync';
    if (action === 'rekordbox-sync' && category.value === 'Current playlist') action = 'playlist-rekordbox-sync';
    dialog.close();
    guarded(() => action.startsWith('playlist:') ? navigate(action) : handleAction(action));
  };
  category.onchange = drawList;
  input.oninput = drawList;
  input.onkeydown = event => {
    if (event.isComposing || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    if (event.key === 'Enter') {
      event.preventDefault();
      list.children[activeIndex]?.click();
    } else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      const count = list.children.length;
      if (!count) return;
      event.preventDefault();
      const step = event.key === 'ArrowDown' ? 1 : -1;
      selectResult((activeIndex + step + count) % count);
    }
  };
  input.focus();
  drawList();
}

/* ── Context Menus ──────────────────────────────────────────────── */
function closeContextMenu({ restoreFocus = false } = {}) {
  const desc = contextMenuReturnFocus;
  contextMenuReturnFocus = null;
  contextMenu.hidden = true;
  contextMenu.innerHTML = '';
  if (restoreFocus && desc) restoreFocusDescriptor(desc);
}

function showTrackContextMenu(trackId, clientX, clientY) {
  const track = tracksById.get(trackId);
  if (!track) return;
  const returnFocus = captureFocusDescriptor(document.activeElement)
    || { selector: `#tracks tr[data-id="${CSS.escape(trackId)}"] [data-inspect]` };
  const ids = checked.has(trackId) ? selectedTrackIds() : [trackId];
  const single = ids.length === 1;
  const isPlaying = playing === trackId && !audio.paused;
  const items = [
    ...(single ? [
      track.missing ? { label: 'Relink audio file…', run: () => relinkTrack(trackId) } :
        { label: isPlaying ? 'Pause' : 'Play track', run: () => playTrack(trackId) },
      { label: 'Track details', run: () => inspect(trackId, { openDrawer: true }) },
      ...(!track.missing ? [{ label: 'Load in deck', run: () => loadDeckTrack(trackId) }] : []),
    ] : []),
    { label: 'Play Next', run: () => enqueue(ids, { next: true }) },
    { label: 'Add to Queue', run: () => enqueue(ids) },
    'sep',
    { label: 'Add to Playlist…', run: () => addToPlaylist(ids) },
    { label: 'Tag…', run: () => bulkEdit(ids, { tagsOnly: true }) },
    { label: 'Edit Metadata…', run: () => bulkEdit(ids) },
    { label: 'Analyze', run: () => analyze(ids) },
    { label: 'Re-analyze BPM, Key, or Grid…', run: () => reanalysisDialog(ids) },
    ...(single && !track.missing ? [
      { label: 'Find Mixable Tracks', run: () => openPrepTool('mix', trackId) },
      { label: 'Reveal in Finder', run: () => api.revealFile(track.path) },
    ] : []),
    ...(single ? [{ label: 'Copy File Path', run: async () => { await api.copyText(track.path); notify('File path copied'); } }] : []),
    ...(view !== 'archive' && ids.some(id => !tracksById.get(id)?.missing) ? [
      { label: 'File Actions…', run: () => handleAction('file-tools', { trackIds: ids }) },
    ] : []),
    ...(isManualPlaylist(currentPlaylist()) ? [{ label: 'Remove from This Playlist', run: () => removeFromPlaylist(currentPlaylist(), ids) }] : []),
    'sep',
    {
      label: view === 'archive' ? 'Restore to Library' : 'Archive from Library',
      run: () => mutate('archiveTracks', { ids, archived: view !== 'archive' }, view === 'archive' ? 'Tracks restored' : 'Tracks archived'),
    },
    {
      label: 'Remove from library…',
      danger: true,
      run: () => confirm('Remove from library', `Remove ${single ? `“${track.title}”` : `${ids.length} tracks`} from OpenLib? Audio files stay on disk.`, () =>
        mutate('deleteTracks', { ids }, 'Tracks removed'), 'Remove', { danger: true }),
    },
  ];

  showContextMenu(items, clientX, clientY, returnFocus);
}

function showPlaylistContextMenu(button, clientX, clientY) {
  const playlist = button.dataset.view
    ? library.playlists.find(item => button.dataset.view === `playlist:${item.id}`)
    : currentPlaylist();
  if (!playlist) return;
  const returnFocus = captureFocusDescriptor(button);
  showContextMenu([
    { label: 'Rename…', run: () => openDialog('Rename', field('name', 'Name', playlist.name, 'required'),
      data => mutate('updatePlaylist', { id: playlist.id, name: data.get('name') }, 'Playlist renamed'), 'Rename') },
    { label: 'Playlist Settings…', run: () => playlistForm(playlist) },
    ...(!playlist.isFolder ? [
      { label: playlist.favorite ? 'Remove from Favorites' : 'Add to Favorites', run: () =>
        mutate('updatePlaylist', { id: playlist.id, favorite: !playlist.favorite }, 'Favorites updated') },
      { label: 'Export Playlist…', run: async () => { if (view !== `playlist:${playlist.id}`) await navigate(`playlist:${playlist.id}`); chooseFormat(true); } },
      { label: 'Compare Playlists…', run: async () => { if (view !== `playlist:${playlist.id}`) await navigate(`playlist:${playlist.id}`); comparePlaylists(); } },
    ] : []),
    ...(isManualPlaylist(playlist) ? [{ label: 'Reorder Tracks…', run: () => playlistForm(playlist) }] : []),
    'sep',
    { label: playlist.isFolder ? 'Delete Folder…' : 'Delete Playlist…', danger: true, run: () => deletePlaylist(playlist) },
  ], clientX, clientY, returnFocus);
}

function showContextMenu(items, clientX, clientY, returnFocus) {
  contextMenuReturnFocus = returnFocus;
  contextMenu.innerHTML = items.map((item, i) =>
    item === 'sep'
      ? '<div class="context-menu-sep" role="separator"></div>'
      : `<button type="button" role="menuitem" class="${item.danger ? 'danger-item' : ''}" data-ctx="${i}">${escape(item.label)}</button>`).join('');
  contextMenu.hidden = false;
  const rect = contextMenu.getBoundingClientRect();
  const flipX = clientX + rect.width + 8 > window.innerWidth;
  const flipY = clientY + rect.height + 8 > window.innerHeight;
  contextMenu.style.setProperty('--menu-origin', `${flipY ? 'bottom' : 'top'} ${flipX ? 'right' : 'left'}`);
  const x = Math.min(window.innerWidth - rect.width - 8, Math.max(8, clientX));
  const y = Math.min(window.innerHeight - rect.height - 8, Math.max(8, clientY));
  contextMenu.style.left = `${x}px`;
  contextMenu.style.top = `${y}px`;
  const menuButtons = [...contextMenu.querySelectorAll('[data-ctx]')];
  for (const btn of menuButtons) {
    btn.onclick = () => {
      const action = items[Number(btn.dataset.ctx)];
      closeContextMenu({ restoreFocus: true });
      if (action?.run) guarded(() => action.run());
    };
  }
  contextMenu.onkeydown = event => {
    if (!menuButtons.length) return;
    const currentIndex = menuButtons.indexOf(document.activeElement);
    if (event.key === 'ArrowDown') {
      event.preventDefault();
      menuButtons[(currentIndex + 1) % menuButtons.length].focus();
    } else if (event.key === 'ArrowUp') {
      event.preventDefault();
      menuButtons[(currentIndex - 1 + menuButtons.length) % menuButtons.length].focus();
    } else if (event.key === 'Home') {
      event.preventDefault();
      menuButtons[0].focus();
    } else if (event.key === 'End') {
      event.preventDefault();
      menuButtons.at(-1).focus();
    } else if (event.key === 'Tab') {
      closeContextMenu();
    }
  };
  menuButtons[0]?.focus({ preventScroll: true });
}

/* ── Dialogs & Library Tools ─────────────────────────────────────── */
function showQueue() {
  const panel = $('queue-panel');
  panel.hidden = !panel.hidden;
  $('queue').setAttribute('aria-expanded', String(!panel.hidden));
  if (panel.hidden) $('queue').focus();
  else {
    renderQueue();
    panel.querySelector('button').focus();
  }
}

function renderQueue() {
  const panel = $('queue-panel');
  const active = captureFocusDescriptor(document.activeElement);
  const restore = panel.contains(document.activeElement);
  panel.innerHTML = `<header><h2>Playback queue</h2><button class="plain" type="button" data-ui="toggle-queue" aria-label="Close queue">×</button></header>
    ${playbackSource ? `<p class="muted">Continues from ${escape(playbackSource.label)}</p>` : ''}
    ${queue.length ? `<ol class="order-list">${queue.map((id, index) =>
    `<li data-queue-index="${index}"><button type="button" data-queue-play="${index}">${escape(tracksById.get(id)?.title || 'Untitled')}</button>
      <button type="button" class="icon plain" data-queue-move="${index}:-1" aria-label="Move up in queue" ${index === 0 ? 'disabled' : ''}>↑</button>
      <button type="button" class="icon plain" data-queue-move="${index}:1" aria-label="Move down in queue" ${index + 1 === queue.length ? 'disabled' : ''}>↓</button>
      <button type="button" class="icon plain" data-queue-remove="${index}" aria-label="Remove from queue">×</button></li>`).join('')}</ol>` :
    '<p class="muted">Drag tracks here or choose Play Next from a track menu.</p>'}`;
  if (restore) restoreFocusDescriptor(active || { selector: '#queue-panel [data-ui="toggle-queue"]' });
}

function formatNotes(warnings = []) {
  return warnings.length
    ? `<ul class="result-warnings">${warnings.map(warning => `<li>${escape(warning)}</li>`).join('')}</ul>`
    : '';
}

function openRekordboxSync(initialScope) {
  const playlist = currentPlaylist();
  const scopes = [
    { key: 'library', label: 'Entire active library', ids: activeTracks().map(track => track.id) },
    ...(playlist && !playlist.isFolder ? [{ key: 'playlist', label: playlist.name, ids: playlist.trackIds }] : []),
    ...(checked.size ? [{ key: 'selection', label: 'Selected tracks', ids: [...checked] }] : []),
  ].map(scope => ({ ...scope, ids: [...new Set(scope.ids)] }));
  const title = 'Update existing tracks in Rekordbox';

  function setup(selectedScope = initialScope || (checked.size ? 'selection' : playlist?.trackIds.length ? 'playlist' : 'library'), path = '') {
    if (scopes.every(scope => !scope.ids.length)) {
      openDialog(title, '<p class="dialog-note">There are no tracks to sync.</p>');
      return;
    }
    openDialog(title, `<div class="dialog-fields">
      <p class="dialog-note">Writes comments, tags, and star ratings directly to matching tracks already in your local Rekordbox 6 or 7 Collection. To transfer new tracks, playlists, cues, or beatgrids, use Export File and import the file into Rekordbox.</p>
      <p class="muted">Tags appear in Comments. Quit Rekordbox before applying changes.</p>
      <label class="form-field"><span class="form-label">Tracks to sync</span><select name="scope">
        ${scopes.map(scope => `<option value="${scope.key}" ${scope.key === selectedScope ? 'selected' : ''}
          ${scope.ids.length ? '' : 'disabled'}>${escape(scope.label)} · ${scope.ids.length}</option>`).join('')}
      </select></label>
      ${field('path', 'Rekordbox database', path, 'id="rekordbox-sync-path" placeholder="Use the default Rekordbox database"')}
      <button type="button" id="rekordbox-sync-picker">Choose database file…</button>
      <p id="rekordbox-sync-status" class="dialog-note" role="status" hidden></p>
      </div>`, async data => {
      const scope = scopes.find(scope => scope.key === data.get('scope'));
      if (!scope?.ids.length) throw new Error('Choose a group with tracks to sync.');
      const requestedPath = data.get('path')?.trim() || '';
      const status = $('rekordbox-sync-status');
      status.hidden = false;
      status.classList.remove('status-error');
      status.textContent = 'Matching Rekordbox tracks…';
      try {
        await saveInspectorMetadata();
        const result = await api.run('previewRekordboxSync', { ids: scope.ids, ...(requestedPath ? { path: requestedPath } : {}) });
        if (dialog.open && status.isConnected) showPreview(result, scope, requestedPath);
      } catch (error) {
        status.classList.add('status-error');
        status.textContent = error.message || String(error);
      }
      return false;
    }, 'Preview sync');
    $('rekordbox-sync-picker').onclick = event => guarded(async () => {
      const input = $('rekordbox-sync-path');
      const [file] = await pick({
        mode: 'file', title: 'Choose a Rekordbox database', extensions: ['db'], defaultPath: input.value.trim(),
      });
      if (file && input.isConnected) input.value = file;
    }, event.currentTarget);
  }

  function showPreview({ path, previewToken, changes, unchanged, unmatched, ambiguous }, scope, requestedPath) {
    const skipped = [['No matching track', unmatched], ['Multiple matching tracks', ambiguous]]
      .filter(([, tracks]) => tracks.length)
      .map(([label, tracks]) => `<details><summary>${label} (${tracks.length})</summary>${formatNotes(tracks)}</details>`)
      .join('');
    const rating = value => value > 0 ? `${value} / 5` : 'Unrated';
    const comment = value => escape(value?.replace(/[\u2063\u2064]/g, '') || 'Empty');
    const ratingCount = changes.filter(({ before, after }) => before.rating !== after.rating).length;
    const commentCount = changes.filter(({ before, after }) => before.comment !== after.comment).length;
    openDialog('Review Rekordbox sync', `<div class="dialog-fields">
      <p class="dialog-note">${escape(scope.label)} · ${changes.length} to update · ${unchanged} already up to date</p>
      <p class="dialog-note">Database <code>${escape(path)}</code></p>
      ${skipped}
      ${changes.length ? `<p class="dialog-note">${ratingCount} star rating updates · ${commentCount} comment or tag updates</p>
        <details${changes.length <= 6 ? ' open' : ''}><summary>Choose track changes to apply</summary><ul class="order-list rekordbox-sync-changes">${changes.map(({ id, title, path, before, after }) =>
          `<li><label title="${escape(path)}"><input type="checkbox" name="syncChange" value="${escape(id)}" checked> <strong>${escape(title)}</strong></label>
            ${before.rating !== after.rating ? `<span>Rating ${rating(before.rating)} → ${rating(after.rating)}</span>` : ''}
            ${before.comment !== after.comment ? `<span>Previous comment</span><small>${comment(before.comment)}</small>
              <span>Synced comment</span><small>${comment(after.comment)}</small>` : ''}</li>`).join('')}</ul></details>
        <p class="dialog-note">Quit Rekordbox before syncing. OpenLib backs up the database before applying changes.</p>` : ''}
      <button type="button" id="rekordbox-sync-back">Change tracks or database</button>
      <p id="rekordbox-sync-status" class="dialog-note" role="status" hidden></p>
      </div>`, changes.length ? async data => {
      const included = new Set(data.getAll('syncChange'));
      if (!included.size) throw new Error('Choose at least one track change to sync.');
      const excludeChangeIds = changes.map(change => change.id).filter(id => !included.has(id));
      const status = $('rekordbox-sync-status');
      const controls = [...dialog.querySelectorAll('[data-close], #rekordbox-sync-back')];
      const keepOpen = event => event.preventDefault();
      controls.forEach(button => { button.disabled = true; });
      dialog.addEventListener('cancel', keepOpen);
      status.hidden = false;
      status.classList.remove('status-error');
      status.textContent = 'Backing up and updating the Rekordbox database…';
      try {
        const result = await api.run('applyRekordboxSync', { ids: scope.ids, path, previewToken, excludeChangeIds, confirmed: true });
        showSavedFile('Rekordbox sync complete', `${result.updated} ${result.updated === 1 ? 'track' : 'tracks'} updated. Reopen Rekordbox to see your changes. OpenLib saved a database backup.`, result.backup);
      } catch (error) {
        status.classList.add('status-error');
        status.textContent = error.message || String(error);
      } finally {
        controls.forEach(button => { button.disabled = false; });
        dialog.removeEventListener('cancel', keepOpen);
      }
      return false;
    } : undefined, changes.length ? `Sync ${changes.length} ${changes.length === 1 ? 'track' : 'tracks'}` : undefined);
    $('rekordbox-sync-back').onclick = () => setup(scope.key, requestedPath);
    if (changes.length) $('dialog-body').querySelector('.rekordbox-sync-changes').onchange = () => {
      const count = $('dialog-body').querySelectorAll('[name="syncChange"]:checked').length;
      const submit = $('dialog-actions').querySelector('[type="submit"]');
      submit.disabled = count === 0;
      submit.textContent = `Sync ${count} ${count === 1 ? 'track' : 'tracks'}`;
    };
  }

  setup();
}

async function openKeyAnalysisSettings() {
  const { mode, performanceAvailable, setupPath } = await api.run('keyAnalysisSettings');
  const missingCount = activeTracks().filter(track => !track.missing && !track.key?.trim()).length;
  openDialog('Key analysis', `<div class="dialog-fields">
    <label class="form-field"><span class="form-label">Analysis mode</span><select name="mode">
      <option value="fast"${mode === 'fast' ? ' selected' : ''}>Fast · Drone-v2</option>
      <option value="performance"${mode === 'performance' ? ' selected' : ''}${!performanceAvailable && mode !== 'performance' ? ' disabled' : ''}>Performance · KeyMyna</option>
    </select></label>
    <p class="muted">The selected model is used for automatic key detection and key re-analysis. Existing keys keep their values until you explicitly re-analyze them.</p>
    ${performanceAvailable ? '' : `<p class="dialog-note">Performance mode requires the local KeyMyna runtime and model. ${setupPath ? 'Copy the setup command, run it in Terminal, then check availability.' : 'Run the KeyMyna setup script from the OpenLib project.'}</p>
    <div class="action-row">${setupPath ? '<button id="copy-keymyna-setup" type="button">Copy setup command</button>' : ''}<button id="refresh-keymyna-status" type="button">Check availability</button></div>`}
    <button type="button" class="plain" id="analyze-blank-keys"${missingCount ? '' : ' disabled'}>Analyze ${missingCount} missing ${missingCount === 1 ? 'key' : 'keys'}</button>
  </div>`, async data => {
    await api.run('setKeyAnalysisMode', { mode: data.get('mode') });
    notify('Key analysis mode saved');
  }, 'Save mode');
  if ($('copy-keymyna-setup')) $('copy-keymyna-setup').onclick = () => guarded(async () => {
    const quoted = "'" + setupPath.replaceAll("'", "'\\''") + "'";
    await api.copyText(`sh ${quoted}`);
    notify('KeyMyna setup command copied');
  });
  if ($('refresh-keymyna-status')) $('refresh-keymyna-status').onclick = () => guarded(openKeyAnalysisSettings);
  $('analyze-blank-keys').onclick = event => guarded(async () => {
    await api.run('setKeyAnalysisMode', { mode: new FormData($('dialog-form')).get('mode') });
    await handleAction('analyze-missing-keys');
  }, event.currentTarget);
}

function previewExport(format, scope, preview) {
  const [label, extension] = formatLabels[format];
  openDialog(`Export to ${label}`, `<p class="dialog-note">${escape(scope.label)} · ${preview.tracks} ${preview.tracks === 1 ? 'track' : 'tracks'}</p>
    ${formatNotes(preview.warnings)}
    <button type="button" class="plain" id="edit-export-options">Change format or scope</button>`,
  async () => {
    const name = scope.filename.replace(/[\\/:\u0000-\u001f]/g, ' ').trim() || 'OpenLib';
    const [path] = await pick({
      mode: 'save', title: `Export to ${label}`, extensions: [extension],
      defaultPath: `${name}.${extension}`,
    });
    if (!path) return false;
    const result = await api.run('exportLibrary', { path, format, ...scope.payload, review: preview });
    showSavedFile('Export complete', `${result.tracks} ${result.tracks === 1 ? 'track' : 'tracks'} exported`, result.path || path);
    return false;
  }, 'Save export');
  $('edit-export-options').onclick = () => chooseFormat(true, { format, scope });
}

function showSavedFile(title, message, path) {
  openDialog(title, `<div class="dialog-fields"><p class="dialog-note">${escape(message)}</p>
    <p class="muted"><code>${escape(path)}</code></p>
    <button type="button" id="reveal-saved-file">Reveal in Finder</button></div>`);
  $('reveal-saved-file').onclick = event => guarded(() => api.revealFile(path), event.currentTarget);
}

async function chooseLibraryImport() {
  if (dialog.open) dialog.close();
  const [path] = await pick({
    mode: 'file', title: 'Import DJ library', extensions: ['xml', 'plist', 'nml', 'crate', 'm3u8', 'm3u', 'csv'],
  });
  if (!path) return;
  await saveInspectorMetadata();
  const preview = await api.run('previewLibraryImport', { path });
  previewImport(preview.format, path, preview);
}

function previewImport(format, path, preview) {
  const names = new Intl.ListFormat(undefined, { type: 'conjunction' });
  const conflicts = preview.conflicts || [];
  const previewSummary = `${preview.imported} tracks to add · ${preview.updated} tracks to update · ${preview.playlists} playlists to add · ${preview.playlistsUpdated} playlists to update`;
  openDialog(`Import from ${formatLabels[format][0]}`, `<div class="dialog-fields">
    <p class="dialog-note">${escape(previewSummary)}</p>
    ${preview.conflictCount ? `<p class="muted">Existing values will be kept on ${preview.conflictCount} ${preview.conflictCount === 1 ? 'track with a conflict' : 'tracks with conflicts'} unless you choose to replace them.</p>
      <ul class="result-warnings">${conflicts.map(item => `<li>${escape(item.path.split(/[\\/]/).pop())} · ${escape(names.format(item.fields))}</li>`).join('')}</ul>
      ${preview.conflictCount > conflicts.length ? `<p class="muted">Plus ${preview.conflictCount - conflicts.length} more.</p>` : ''}
      <label><input type="checkbox" name="overwriteConflicts"> Replace conflicting track fields with imported values</label>` : ''}
    ${formatNotes(preview.warnings)}
    </div>`, async data => {
    await saveInspectorMetadata();
    const result = await mutate('importLibrary', { path, format, overwriteConflicts: data.has('overwriteConflicts') });
    const summary = `${result.imported} tracks added · ${result.updated} tracks updated · ${result.playlists} playlists added · ${result.playlistsUpdated} playlists updated`;
    if (result.warnings?.length) {
      openDialog('Library imported', `<p class="dialog-note">${escape(summary)}</p>${formatNotes(result.warnings)}`);
      return false;
    }
    notify(summary);
  }, 'Import library');
}

function exportScopeFields(playlists, selected, scopes, initialKey) {
  const byId = new Map(library.playlists.map(playlist => [playlist.id, playlist]));
  const nameWithFolders = playlist => {
    const names = [playlist.name];
    const seen = new Set([playlist.id]);
    let parent = byId.get(playlist.parentId);
    while (parent && !seen.has(parent.id)) {
      seen.add(parent.id);
      names.unshift(parent.name);
      parent = byId.get(parent.parentId);
    }
    return names.join(' › ');
  };
  return `<label class="form-field"><span class="form-label">Scope</span><select id="export-scope" name="scope">
    ${scopes.map(scope => `<option value="${scope.key}"${scope.key === initialKey ? ' selected' : ''}>${escape(scope.label)}</option>`).join('')}
    </select></label>
    <div class="export-playlist-options" id="export-playlists" role="group" aria-label="Playlists to export"${initialKey === 'playlists' ? '' : ' hidden'}>
      ${playlists.map(playlist => `<label><input type="checkbox" name="playlistId" value="${escape(playlist.id)}"${selected.has(playlist.id) ? ' checked' : ''}> ${escape(nameWithFolders(playlist))}</label>`).join('')}
    </div>`;
}

function chooseFormat(exporting, previous = {}) {
  if (!exporting) return chooseLibraryImport();
  const selectedIds = selectedTrackIds();
  const resultIds = tableTracks.map(track => track.id);
  const hiddenCount = selectedIds.length - resultIds.filter(id => checked.has(id)).length;
  const playlist = currentPlaylist();
  const playlists = library.playlists.filter(item => !item.isFolder);
  const playlistIds = new Set(previous.scope?.payload?.playlistIds ?? [playlist?.id]);
  const scopes = [];
  if (activeTracks().length) scopes.push({
    key: 'library', label: 'Entire active library', filename: 'OpenLib', payload: {},
  });
  if (selectedIds.length) scopes.push({
    key: 'selection', label: `Selected tracks (${selectedIds.length}${hiddenCount ? ` · ${hiddenCount} hidden` : ''})`, filename: 'Selected tracks',
    payload: { trackIds: selectedIds },
  });
  if (resultIds.length) scopes.push({
    key: 'results', label: `Current results (${resultIds.length})`, filename: 'Current results',
    payload: { trackIds: resultIds },
  });
  if (playlists.length) scopes.push({ key: 'playlists', label: 'Selected playlists' });
  if (!scopes.length) {
    openDialog('Export DJ file', '<p class="dialog-note">Add tracks or playlists to export a DJ file.</p>');
    return;
  }
  const initialKey = scopes.some(scope => scope.key === previous.scope?.key)
    ? previous.scope.key
    : playlist && !playlist.isFolder ? 'playlists' : selectedIds.length ? 'selection' : scopes[0].key;
  const formatOptions = Object.entries(formatLabels).map(([value, [label]]) =>
    `<option value="${value}"${value === previous.format ? ' selected' : ''}>${label}</option>`).join('');
  openDialog('Export DJ file', `<div class="dialog-fields">
    <p class="dialog-note">Saves a separate file to import into your DJ app. Choose a format and the tracks or playlists to include.</p>
    <label class="form-field"><span class="form-label">File format</span><select name="format">${formatOptions}</select></label>
    ${exportScopeFields(playlists, playlistIds, scopes, initialKey)}
    </div>`, async data => {
    const format = data.get('format');
    let scope = scopes.find(item => item.key === data.get('scope'));
    if (scope.key === 'playlists') {
      const ids = data.getAll('playlistId');
      if (!ids.length) throw new Error('Choose at least one playlist to export.');
      const name = ids.length === 1 ? playlists.find(item => item.id === ids[0]).name : `${ids.length} selected playlists`;
      scope = { ...scope, label: name, filename: name, payload: { playlistIds: ids } };
    }
    await saveInspectorMetadata();
    previewExport(format, scope, await api.run('previewLibraryExport', { format, ...scope.payload }));
    return false;
  }, 'Review export');
  $('export-scope').onchange = event => { $('export-playlists').hidden = event.currentTarget.value !== 'playlists'; };
}

function isManualPlaylist(playlist) {
  return Boolean(playlist && !playlist.isFolder && !playlist.smartRules);
}

function canReorderPlaylist() {
  const playlist = currentPlaylist();
  return isManualPlaylist(playlist) && !sort.field && tableTracks.length === playlist.trackIds.length;
}

async function savePlaylistOrder(playlist, order) {
  if (order.every((id, index) => id === playlist.trackIds[index])) return;
  await mutate('updateRegularPlaylist', { id: playlist.id, changes: { trackIds: order, expectedOrder: playlist.trackIds } }, 'Playlist order saved');
}

async function moveSelectedPlaylistTracks(direction) {
  const playlist = currentPlaylist();
  if (!canReorderPlaylist()) return;
  const order = [...playlist.trackIds];
  for (let index = direction < 0 ? 1 : order.length - 2; index >= 0 && index < order.length; index -= direction) {
    const neighbor = index + direction;
    if (neighbor < 0 || neighbor >= order.length) break;
    if (checked.has(order[index]) && !checked.has(order[neighbor])) {
      [order[index], order[neighbor]] = [order[neighbor], order[index]];
    }
  }
  await savePlaylistOrder(playlist, order);
  $('tracks').querySelector(`tr[data-id="${CSS.escape(focusedTrack || '')}"]`)?.scrollIntoView({ block: 'nearest' });
}

let recentPlaylistId = null;
let playlistPickerTrackIds = [];

function playlistPath(playlist) {
  const names = [playlist.name];
  for (let parentId = playlist.parentId; parentId;) {
    const parent = library.playlists.find(item => item.id === parentId);
    if (!parent) break;
    names.unshift(parent.name);
    parentId = parent.parentId;
  }
  return names.join(' / ');
}

async function addTracksToPlaylist(playlistId, ids) {
  const playlist = library.playlists.find(item => item.id === playlistId);
  if (!isManualPlaylist(playlist)) throw new Error('Choose a manual playlist.');
  const added = ids.filter(id => !playlist.trackIds.includes(id));
  if (!added.length) { notify('These tracks are already in this playlist'); return; }
  await mutate('updateRegularPlaylist', { id: playlistId, changes: { addTrackIds: added } },
    `${added.length} added to ${playlist.name}`);
  recentPlaylistId = playlistId;
}

async function removeFromPlaylist(playlist, ids) {
  if (!isManualPlaylist(playlist)) return;
  await mutate('updateRegularPlaylist', { id: playlist.id, changes: { removeTrackIds: ids } }, 'Tracks removed from playlist');
  for (const id of ids) checked.delete(id);
  updateSelection();
}

function showSelectionActions(button) {
  const ids = selectedTrackIds();
  if (!ids.length) return;
  const rect = button.getBoundingClientRect();
  const playlist = currentPlaylist();
  showContextMenu([
    { label: 'Play Next', run: () => enqueue(ids, { next: true }) },
    { label: 'Add to Queue', run: () => enqueue(ids) },
    { label: 'Analyze Tracks', run: () => analyze(ids) },
    { label: 'Re-analyze…', run: () => reanalysisDialog(ids) },
    { label: 'Copy Track Titles', run: async () => {
      await api.copyText(ids.map(id => tracksById.get(id)?.title || 'Untitled').join('\n'));
      notify(`Copied ${ids.length} track titles`);
    } },
    { label: 'Export Selection…', run: () => chooseFormat(true, { scope: { key: 'selection' } }) },
    { label: 'Write File Tags…', run: () => handleAction('write-file-tags', { trackIds: ids }) },
    { label: 'Organize Audio Files…', run: () => handleAction('organize-files', { trackIds: ids }) },
    ...(isManualPlaylist(playlist) ? [{ label: 'Remove from This Playlist', run: () => removeFromPlaylist(playlist, ids) }] : []),
    'sep',
    { label: view === 'archive' ? 'Restore to Library' : 'Archive from Library', run: () =>
      mutate('archiveTracks', { ids, archived: view !== 'archive' }, view === 'archive' ? 'Tracks restored' : 'Tracks archived') },
  ], rect.left, rect.bottom + 5, captureFocusDescriptor(button));
}

async function relinkTrack(id) {
  if (!tracksById.has(id)) return;
  const [path] = await pick({ mode: 'file', title: 'Locate audio file', extensions: audioExtensions });
  if (!path) return;
  if (playing === id) unloadAudio();
  await mutate('relinkTrack', { id, path }, 'File relinked');
}

function addToPlaylist(ids = selectedTrackIds()) {
  if (!ids.length) return;
  playlistPickerTrackIds = [...ids];
  const playlists = library.playlists.filter(isManualPlaylist).sort((a, b) => {
    if (a.id === recentPlaylistId) return -1;
    if (b.id === recentPlaylistId) return 1;
    return trackCollator.compare(playlistPath(a), playlistPath(b));
  });
  openDialog('Add to Playlist', `<div class="dialog-fields">
    <p class="muted">${ids.length} ${ids.length === 1 ? 'track' : 'tracks'}</p>
    ${field('playlist-search', 'Find a playlist', '', 'id="playlist-picker-search" type="search"')}
    <div class="dialog-list" id="playlist-picker-results">${playlists.map(playlist =>
      `<button type="button" data-add-playlist="${escape(playlist.id)}">${escape(playlistPath(playlist))}</button>`).join('')}</div>
    <button type="button" id="new-playlist-with-tracks">＋ New playlist</button>
  </div>`);
  $('playlist-picker-search').oninput = event => {
    const query = event.target.value.trim().toLocaleLowerCase();
    for (const option of $('playlist-picker-results').children) option.hidden = !option.textContent.toLocaleLowerCase().includes(query);
  };
  $('new-playlist-with-tracks').onclick = () => playlistForm(null, { trackIds: [...ids] });
}

function savePlaybackHistory() {
  const trackIds = collection().map(track => track.id);
  if (!trackIds.length) return;
  const date = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' }).format(new Date());
  openDialog('Save previews to playlist', `<div class="dialog-fields">
    ${field('name', 'Playlist name', `Previews · ${date}`, 'required')}
    <p class="muted">Save ${trackIds.length} ${trackIds.length === 1 ? 'track' : 'tracks'} in most-recently-played order.</p>
  </div>`, async data => {
    const result = await api.run('createPlaylist', { name: data.get('name').trim(), trackIds });
    await navigate(`playlist:${result.id}`);
    notify('Previews saved');
  }, 'Create playlist');
}

function openSetSession() {
  if (!setSessionIds) {
    setSessionIds = new Set();
    renderCollection();
    notify('Set session started. Tracks you play in the deck are added in order.');
    return;
  }
  const trackIds = [...setSessionIds];
  const date = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' }).format(new Date());
  openDialog('Save set session', `<div class="dialog-fields">
    <p class="muted">${trackIds.length} distinct tracks in first-play order.</p>
    ${field('name', 'Playlist name', `Set · ${date}`, 'required')}
    <button type="button" data-ui="end-set-session">End without saving</button>
  </div>`, async data => {
    if (!trackIds.length) throw new Error('Play a track to add it to this session.');
    const playlist = await api.run('createPlaylist', { name: data.get('name'), trackIds });
    setSessionIds = null;
    await navigate(`playlist:${playlist.id}`);
    notify('Set session saved to playlist');
  }, 'Save playlist');
}

function comparePlaylists() {
  const source = currentPlaylist();
  const targets = library.playlists.filter(playlist => playlist.id !== source.id && !playlist.isFolder);
  if (!targets.length) {
    openDialog('Compare or merge playlists', '<p class="muted">Create a second playlist to compare or merge it here.</p>');
    return;
  }
  const options = targets.map(playlist => `<option value="${escape(playlist.id)}">${escape(playlist.name)}</option>`).join('');
  openDialog('Compare or merge playlists', `<div class="dialog-fields">
    <label class="form-field"><span class="form-label">Other playlist</span><select name="other">${options}</select></label>
    <label class="form-field"><span class="form-label">Include tracks</span><select name="operation">
      <option value="union">All tracks (merge)</option><option value="intersection">In both playlists</option>
      <option value="difference">Only in ${escape(source.name)}</option><option value="otherOnly">Only in the other playlist</option>
    </select></label>
    ${field('name', 'New playlist name', `${source.name} selection`, 'required')}
    <p id="comparison-count" class="muted"></p>
    </div>`, async data => {
    const trackIds = comparedIds(data);
    const result = await api.run('createPlaylist', { name: data.get('name').trim(), trackIds, parentId: source.parentId });
    await navigate(`playlist:${result.id}`);
    notify('Playlist created');
  }, 'Create playlist');
  function comparedIds(data) {
    const other = tracksFor(data.get('other'));
    const own = source.trackIds;
    const otherSet = new Set(other);
    const ownSet = new Set(own);
    switch (data.get('operation')) {
    case 'intersection': return own.filter(id => otherSet.has(id));
    case 'difference': return own.filter(id => !otherSet.has(id));
    case 'otherOnly': return other.filter(id => !ownSet.has(id));
    default: return [...new Set([...own, ...other])];
    }
  }
  function tracksFor(id) { return targets.find(target => target.id === id)?.trackIds || []; }
  function updateCount() {
    const count = comparedIds(new FormData($('dialog-form'))).length;
    $('comparison-count').textContent = `${count} ${count === 1 ? 'track' : 'tracks'} in the resulting playlist`;
  }
  $('dialog-body').querySelectorAll('select').forEach(select => { select.onchange = updateCount; });
  updateCount();
}

function reorderPlaylist(action) {
  const playlist = currentPlaylist();
  async function apply(trackIds) {
    sort = { field: '', direction: 1 };
    await mutate('updatePlaylist', { id: playlist.id, trackIds }, 'Playlist order saved');
  }
  if (action === 'sort-playlist') {
    const labels = [['title', 'Title'], ['artist', 'Artist'], ['genre', 'Genre'], ['bpm', 'BPM'], ['duration', 'Duration']];
    const options = labels.map(([value, label]) => `<option value="${value}">${label}</option>`).join('');
    openDialog('Sort playlist tracks', `<div class="dialog-fields">
      <p class="muted">This updates the stored order of the entire playlist.</p>
      <label class="form-field"><span class="form-label">Sort by</span><select name="field">${options}</select></label>
      <label class="form-field"><span class="form-label">Direction</span><select name="direction">
        <option value="1">Ascending</option><option value="-1">Descending</option></select></label>
      </div>`, data => apply(sortTracks(collection(), {
        field: data.get('field'), direction: Number(data.get('direction')),
      }).map(track => track.id)), 'Replace order');
  } else if (action === 'save-order') {
    confirm('Save current column order', 'Apply the active column sort to all tracks in this playlist, including tracks hidden by filters.', () =>
      apply(sortTracks(collection(), sort).map(track => track.id)), 'Replace order');
  } else {
    confirm('Shuffle playlist tracks', 'Replace the stored track order with a new random order.', () => {
      const ids = [...playlist.trackIds];
      for (let i = ids.length - 1; i > 0; i--) {
        const index = Math.floor(Math.random() * (i + 1));
        [ids[i], ids[index]] = [ids[index], ids[i]];
      }
      return apply(ids);
    }, 'Shuffle tracks');
  }
}

function confirm(title, message, task, submitLabel, { danger = false } = {}) {
  openDialog(title, `<p class="dialog-note">${escape(message)}</p>`, task, submitLabel, { autoFocus: !danger });
  if (danger) {
    const submit = $('dialog-actions').querySelector('button[type="submit"]');
    if (submit) submit.className = 'danger';
    $('dialog-actions').querySelector('[data-close]')?.focus({ preventScroll: true });
  }
}

function deletePlaylist(playlist) {
  if (!playlist) return;
  const title = playlist.isFolder ? 'Delete folder' : 'Delete playlist';
  const details = playlist.isFolder ? 'Its contents move up one level.' : 'Its tracks stay in the library.';
  const success = playlist.isFolder ? 'Folder deleted' : 'Playlist deleted';
  confirm(title, `Delete “${playlist.name}”? ${details}`,
    () => mutate('deletePlaylist', { id: playlist.id }, success), title, { danger: true });
}

function openShortcutsDialog() {
  const sections = [
    ['Navigation & Search', [
      ['Find commands and playlists', ['⌘K']],
      ['Search current collection', ['⌘F']],
      ['Show or hide track details', ['⌘I']],
      ['Select all visible tracks', ['⌘A']],
      ['Undo last library edit', ['⌘Z']],
      ['Move between tracks in list', ['↑', '↓']],
      ['Open track or playlist menu from keyboard', ['Shift + F10']],
    ]],
    ['Playback & Deck', [
      ['Play or pause', ['Space']],
      ['Play previous track & show details', ['⌘⌥↑']],
      ['Play next track & show details', ['⌘⌥↓']],
      ['Jump 4 beats back / forward', ['⌥←', '⌥→']],
      ['Jump 16 beats back / forward', ['⌘←', '⌘→']],
    ]],
    ['Hot Cues & Waveform Editor', [
      ['Set or jump to Hot Cue 1–8', ['1–8']],
      ['Move Hot Cue 1–8 to playhead', ['Shift + 1–8']],
      ['Clear Hot Cue 1–8', ['⌘ + 1–8']],
      ['Toggle Snap to beatgrid', ['Q']],
      ['Nudge playhead 10 ms / 1 ms (editor)', ['← / →', 'Shift + ← / →']],
    ]],
  ];
  const html = `<div class="shortcuts-list">${sections.map(([heading, rows]) =>
    `<div class="shortcuts-group"><h3>${escape(heading)}</h3><dl class="shortcuts-rows">${rows.map(([label, keys]) =>
      `<div class="shortcuts-row"><dt>${escape(label)}</dt><dd>${keys.map(k => `<kbd>${escape(k)}</kbd>`).join('')}</dd></div>`).join('')}</dl></div>`).join('')}</div>`;
  openDialog('Keyboard shortcuts', html);
}

function bulkEdit(ids = selectedTrackIds(), { tagsOnly = false } = {}) {
  const targets = ids.map(id => tracksById.get(id)).filter(Boolean);
  if (!targets.length) return;
  const knownTags = getKnownTags();
  const tagChipsHtml = knownTags.length
    ? `<div class="form-field"><span class="form-label">Quick assign existing tags</span>
        <div class="tag-picker-cloud" id="bulk-tag-chips">${knownTags.map(tag =>
          `<button type="button" class="tag-chip" data-bulk-tag="${escape(tag)}" aria-pressed="false"><span class="tag-chip-mark" aria-hidden="true">＋</span><span>${escape(tag)}</span></button>`).join('')}</div>
      </div>`
    : '';
  const textFields = ['artist', 'album', 'genre', 'comment'];
  if (targets.length === 1) textFields.unshift('title', 'bpm', 'key');
  openDialog(tagsOnly ? 'Tag tracks' : 'Edit tracks', `<div class="dialog-fields">
    <p class="muted">${targets.length === 1 ? escape(targets[0].title) : `${targets.length} tracks`}</p>
    ${tagsOnly ? '' : textFields.map(name => {
      const current = targets[0][name];
      const display = targets.every(track => track[name] === current) ? current ?? 'Empty' : 'Multiple values';
      return `<div class="bulk-field">${field(name, name === 'bpm' ? 'BPM' : name[0].toUpperCase()+name.slice(1), '', `placeholder="${escape(display)}"`)}
        ${name !== 'title' ? `<label><input type="checkbox" name="clear" value="${name}"> Clear</label>` : ''}</div>`;
    }).join('')}
    ${tagsOnly ? '' : `<label class="form-field"><span class="form-label">Rating</span><select name="rating">
      <option value="">Keep current ratings</option><option value="clear">Clear rating</option>
      ${[1, 2, 3, 4, 5].map(rating => `<option value="${rating}">${'★'.repeat(rating)}</option>`).join('')}
    </select></label>`}
    ${field('tags', 'Add tags (comma separated)', '', 'id="bulk-tags-input"')}
    ${field('removeTags', 'Remove tags (comma separated)')}
    ${tagChipsHtml}
    </div>`, async data => {
    const values = {};
    for (const name of textFields) {
      const value = data.get(name)?.trim();
      if (value) values[name] = value;
    }
    for (const name of data.getAll('clear')) values[name] = '';
    const invalid = invalidInspectorField(values);
    if (invalid) throw new Error('Enter a BPM from 1 to 999.');
    if (Object.hasOwn(values, 'bpm')) values.bpm = values.bpm ? Number(values.bpm) : null;
    const rating = data.get('rating');
    if (rating) values.rating = rating === 'clear' ? null : Number(rating);
    const added = parseTags(data.get('tags') || '');
    const removed = new Set(parseTags(data.get('removeTags') || '').map(tag => tag.toLocaleLowerCase()));
    if (!Object.keys(values).length && !added.length && !removed.size) throw new Error('Enter at least one change.');
    await leaveInspectorDraft();
    const updates = targets.map(({ id }) => {
      const track = tracksById.get(id);
      if (!track) throw new Error('A selected track is no longer available.');
      const changes = { ...values };
      if (added.length || removed.size) changes.tags = [...(track.tags || []).filter(tag => !removed.has(tag.toLocaleLowerCase())), ...added];
      return { id, changes, before: Object.fromEntries(Object.keys(changes).map(key => [key, track[key] ?? null])) };
    });
    await mutate('updateTrackChanges', { updates }, 'Tracks updated');
  }, 'Apply changes');
  for (const chip of $('dialog-body').querySelectorAll('[data-bulk-tag]')) {
    chip.onclick = () => {
      const input = $('bulk-tags-input');
      if (!input) return;
      const current = parseTags(input.value);
      const tag = chip.dataset.bulkTag;
      const exists = current.some(t => t.toLocaleLowerCase() === tag.toLocaleLowerCase());
      const next = exists ? current.filter(t => t.toLocaleLowerCase() !== tag.toLocaleLowerCase()) : [...current, tag];
      input.value = next.join(', ');
      chip.classList.toggle('assigned', !exists);
      chip.setAttribute('aria-pressed', String(!exists));
      const mark = chip.querySelector('.tag-chip-mark');
      if (mark) mark.textContent = exists ? '＋' : '✓';
    };
  }
}

function reanalysisDialog(ids) {
  if (!ids.length) return;
  openDialog('Re-analyze tracks', `<div class="dialog-fields">
    <p class="muted">${ids.length} ${ids.length === 1 ? 'track' : 'tracks'}. Check cue alignment after changing the grid.</p>
    <label><input type="checkbox" name="fields" value="bpm" checked> BPM</label>
    <label><input type="checkbox" name="fields" value="key" checked> Musical key</label>
    <label><input type="checkbox" name="fields" value="grid"> Beatgrid</label>
    </div>`, async data => {
    const fields = data.getAll('fields');
    if (!fields.length) throw new Error('Choose at least one field to re-analyze.');
    await saveInspectorMetadata();
    dialog.close();
    await analyze(ids, fields);
    return false;
  }, 'Re-analyze');
}

async function analyze(ids, reanalyze) {
  const targets = [...new Set(ids)].filter(id => tracksById.has(id));
  if (!targets.length) return;
  const job = {
    id: ++nextAnalysisJobId, total: targets.length, completed: 0, failed: 0, unresolved: 0,
    current: null, active: true, stopped: false, reanalyze,
  };
  analysisJobs.unshift(job);
  manualAnalysisCount++;
  renderActivity();
  try {
    for (const id of targets) {
      if (job.stopped) break;
      job.current = id;
      renderActivity();
      try {
        const result = await analyzeOne(id, true, reanalyze);
        if (result.unresolved?.length) job.unresolved++;
        job.completed++;
      } catch {
        job.failed++;
      }
    }
  } finally {
    manualAnalysisCount--;
    job.current = null;
    job.active = false;
    const finished = analysisJobs.filter(item => !item.active).slice(3);
    for (const item of finished) analysisJobs.splice(analysisJobs.indexOf(item), 1);
    renderActivity();
    scheduleAutoAnalysis();
  }
  await refresh();
  if (job.stopped) notify(`Analysis stopped · ${job.completed} analyzed`);
  else if (job.failed) notify(`${job.completed} analyzed · ${job.failed} failed. See Library Activity.`, true);
  else if (job.unresolved) notify(`${job.completed} analyzed · ${job.unresolved} with values that could not be estimated`);
  else notify(`${job.completed} ${job.completed === 1 ? 'track' : 'tracks'} analyzed`);
}

function renderActivity({ pruneFailures = false } = {}) {
  if (pruneFailures) {
    for (const [id, failure] of analysisFailures) {
      if (tracksById.get(id)?.path !== failure.path) analysisFailures.delete(id);
    }
  }
  const failedCount = analysisFailures.size;
  const active = analysisInFlight.size > 0 || manualAnalysisCount > 0;
  const button = $('library-activity');
  const badge = $('activity-badge');
  button.classList.toggle('activity-running', active);
  button.setAttribute('aria-label', failedCount ? `Library activity, ${failedCount} analysis failures`
    : active ? 'Library activity, analysis in progress' : 'Library activity');
  badge.hidden = !failedCount;
  badge.textContent = failedCount ? String(failedCount) : '';
  if ($('activity-panel').hidden) return;

  const pending = library.tracks.reduce((count, track) =>
    count + Number(needsWaveform(track) && !analysisFailures.has(track.id)), 0);
  const currentId = analysisInFlight.keys().next().value;
  const current = tracksById.get(currentId);
  const automatic = automaticAnalysisPaused ? 'Automatic analysis paused.'
    : active && !manualAnalysisCount && current ? `Analyzing ${current.title || 'Untitled track'} in the background…`
      : pending ? `${pending} ${pending === 1 ? 'track' : 'tracks'} waiting for waveform analysis.`
        : 'No background analysis pending.';
  if ($('activity-summary').textContent !== automatic) $('activity-summary').textContent = automatic;
  $('toggle-automatic-analysis').textContent = automaticAnalysisPaused ? 'Resume automatic analysis' : 'Pause automatic analysis';

  const focusId = $('activity-panel').contains(document.activeElement) ? document.activeElement.id : '';
  const jobHtml = analysisJobs.map(job => {
    const title = job.reanalyze === 'missing-key' ? 'Missing key analysis' : job.reanalyze?.length ? 'Re-analysis' : 'Track analysis';
    const finished = job.completed + job.failed;
    const status = job.active ? job.stopped ? 'Stopping after this track'
      : tracksById.get(job.current)?.title || 'Starting…' : job.stopped ? 'Stopped' : 'Complete';
    const counts = [`${finished} of ${job.total} processed`, job.failed ? `${job.failed} failed` : '',
      job.unresolved ? `${job.unresolved} could not be fully analyzed` : ''].filter(Boolean).join(' · ');
    return `<section class="activity-job"><h3>${title}</h3><p>${escape(status)} · ${counts}</p>
      <progress value="${finished}" max="${job.total}" aria-label="${title} progress"></progress>
      ${job.active ? `<button id="stop-analysis-${job.id}" type="button" class="plain" data-stop-analysis="${job.id}"${job.stopped ? ' disabled' : ''}>Stop after current track</button>` : ''}
    </section>`;
  }).join('');
  const visibleFailures = [...analysisFailures.entries()].slice(0, 50);
  const failedHtml = failedCount ? `<section class="activity-failure-list"><h3>Analysis failures (${failedCount})</h3>
    ${failedCount > visibleFailures.length ? '<p>Showing the first 50 failures.</p>' : ''}
    <button id="retry-analysis-failures" data-retry-analysis-all type="button"${manualAnalysisCount ? ' disabled' : ''}>Retry failed tracks</button>
    <ul class="plain-list">${visibleFailures.map(([id, failure]) => `<li>
      <div><strong>${escape(tracksById.get(id)?.title || 'Untitled track')}</strong><small>${escape(failure.message)}</small></div>
      <button id="retry-analysis-${escape(id)}" data-retry-analysis="${escape(id)}" type="button" class="plain"${analysisInFlight.has(id) ? ' disabled' : ''}>Retry</button>
    </li>`).join('')}</ul></section>` : '';
  const jobs = $('activity-jobs');
  const errors = $('activity-failures');
  if (activityJobsMarkup !== jobHtml) {
    jobs.innerHTML = jobHtml;
    activityJobsMarkup = jobHtml;
  }
  if (activityFailuresMarkup !== failedHtml) {
    errors.innerHTML = failedHtml;
    activityFailuresMarkup = failedHtml;
  }
  if (focusId && document.activeElement === document.body) {
    const target = $(focusId);
    (target && !target.disabled ? target : $('close-activity')).focus({ preventScroll: true });
  }
}

function toggleActivity(open = $('activity-panel').hidden) {
  $('activity-panel').hidden = !open;
  $('library-activity').setAttribute('aria-expanded', String(open));
  if (open) renderActivity();
  (open ? $('close-activity') : $('library-activity')).focus({ preventScroll: true });
}

function openPrepTool(initialTool = 'recipes', referenceId = inspected || playing) {
  const onClose = captureStandaloneReturnFocus();
  const collectionTracks = collection();
  const scopeOptions = [];
  if (tableTracks.length < collectionTracks.length) {
    scopeOptions.push({ label: 'Filtered tracks', ids: tableTracks.map(track => track.id) });
  }
  if (view !== 'tracks') {
    scopeOptions.push({ label: $('collection-title').textContent, ids: collectionTracks.map(track => track.id) });
  }
  if (dialog.open) dialog.close();
  window.openLibraryTools({
    call: (action, payload = {}) => api.run(action, payload),
    tracks: library.tracks,
    selectedTrackId: referenceId,
    selectedIds: selectedTrackIds(),
    scopeOptions,
    onChanged: refresh,
    onPlay: id => playTrack(id),
    onPlayNext: id => enqueue([id], { next: true }),
    onQueue: id => enqueue([id]),
    onAddToPlaylist: ids => addToPlaylist(ids),
    onOpenPlaylist: id => navigate(`playlist:${id}`),
    onClose,
    initialTool,
  });
}

async function handleAction(action, { trackIds } = {}) {
  switch (action) {
  case 'spectrogram': await showSpectrogram(tracksById.get(inspected)); break;
  case 'import':
  case 'import-files':
  case 'import-folder':
    if (dialog.open) dialog.close();
    await importFiles(await pick({ mode: action === 'import-folder' ? 'folder' : 'files', title: 'Import music', extensions: audioExtensions }));
    break;
  case 'demo':
    if (dialog.open) dialog.close();
    await mutate('loadDemo', {}, 'Demo tracks loaded');
    break;
  case 'track-columns': openTrackLayout(); break;
  case 'save-history': savePlaybackHistory(); break;
  case 'shortcuts': openShortcutsDialog(); break;
  case 'manage-tags': openTagManager(); break;
  case 'open-recipes': openPrepTool('recipes'); break;
  case 'open-cue-gen': openPrepTool('cues'); break;
  case 'open-mixable': openPrepTool('mix'); break;
  case 'open-setlist': openPrepTool('setlist'); break;
  case 'mix-from-track': openPrepTool('mix', inspected); break;
  case 'rekordbox-sync': openRekordboxSync(); break;
  case 'playlist-rekordbox-sync': openRekordboxSync('playlist'); break;
  case 'selection-rekordbox-sync': openRekordboxSync('selection'); break;
  case 'watch-folder': {
    const onClose = captureStandaloneReturnFocus();
    if (dialog.open) dialog.close();
    window.openWatchFolder({
      call: (action, payload = {}) => api.run(action, payload),
      pick,
      onChanged: async () => { await refresh(); await refreshWatchStatus(); },
      onOpenIncoming: () => guarded(async () => {
        await navigate('incoming');
        $('sections').querySelector('[data-view="incoming"]')?.focus();
      }),
      onClose,
    });
    break;
  }
  case 'file-tools':
  case 'write-file-tags':
  case 'organize-files':
  case 'bulk-relink': {
    const onClose = captureStandaloneReturnFocus();
    if (dialog.open) dialog.close();
    const visibleIds = tableTracks.map(track => track.id);
    const relink = action === 'bulk-relink';
    const selectedIds = relink && view === 'missing'
      ? tableTracks.filter(track => checked.has(track.id)).map(track => track.id)
      : trackIds ?? selectedTrackIds();
    const initialTool = { 'write-file-tags': 'tags', 'organize-files': 'organize', 'bulk-relink': 'relink' }[action];
    window.openFileTools({
      call: (action, payload = {}) => api.run(action, payload),
      pick, initialTool, initialScope: relink && view === 'missing' && !selectedIds.length ? 'visible' : 'selection',
      selectedIds, visibleIds, tracks: library.tracks, onChanged: refresh,
      onClose,
    });
    break;
  }
  case 'local-api': {
    const onClose = captureStandaloneReturnFocus();
    if (dialog.open) dialog.close();
    window.openLocalApi({
      call: (action, payload = {}) => api.run(action, payload),
      copyText: text => api.copyText(text),
      onClose,
    });
    break;
  }
  case 'import-library': await chooseLibraryImport(); break;
  case 'import-tags-json':
    if (dialog.open) dialog.close();
    await importTagsJson();
    break;
  case 'export-library': chooseFormat(true); break;
  case 'settings':
    openDialog('Settings', `<div class="dialog-fields">
      <button type="button" data-ui="track-columns">Track columns</button>
      <button type="button" data-ui="watch-folder">Watch folder</button>
      <button type="button" data-ui="key-analysis-settings">Key analysis mode</button>
      <h3>Integrations</h3>
      <button type="button" data-ui="rekordbox-sync">Update existing tracks in Rekordbox…</button>
      <h3>Advanced</h3>
      <button type="button" data-ui="local-api">Local API settings</button>
    </div>`);
    break;
  case 'key-analysis-settings': await openKeyAnalysisSettings(); break;
  case 'backup': {
    if (dialog.open) dialog.close();
    const [path] = await pick({ mode: 'save', title: 'Save a catalog backup (audio files are stored separately)', extensions: ['sqlite'], defaultPath: 'OpenLib-backup.sqlite' });
    if (path) {
      await saveInspectorMetadata();
      await api.run('backup', { path });
      showSavedFile('Library backup saved', 'The backup contains your catalog and playlists. Audio files are stored separately.', path);
    }
    break;
  }
  case 'restore': {
    if (dialog.open) dialog.close();
    const [path] = await pick({ mode: 'file', title: 'Choose library backup', extensions: ['sqlite', 'db'] });
    if (path) confirm('Restore library backup', 'OpenLib saves a copy of the current catalog before restoring. Audio files are kept on disk.', async () => {
      await saveInspectorMetadata();
      unloadAudio();
      waveformDetails.clear();
      analysisFailures.clear();
      const { previousBackup } = await mutate('restore', { path });
      openDialog('Library restored', `<p class="dialog-note">Previous library backup <code>${escape(previousBackup)}</code></p>`);
      return false;
    }, 'Restore', { danger: true });
    break;
  }
  case 'duplicate-check': {
    if (dialog.open) dialog.close();
    await navigate('duplicates');
    break;
  }
  case 'missing-files':
    if (dialog.open) dialog.close();
    await navigate('missing');
    break;
  case 'review-all-incoming': {
    const ids = tableTracks.filter(track => track.incoming && (!checked.size || checked.has(track.id))).map(track => track.id);
    if (ids.length) await mutate('reviewIncoming', { ids }, result => `${result.reviewed} incoming ${result.reviewed === 1 ? 'track' : 'tracks'} reviewed`);
    break;
  }
  case 'analyze-unanalyzed': {
    const targets = activeTracks().filter(needsWaveform).map(track => track.id);
    if (targets.length) await analyze(targets);
    else notify('All active tracks are already analyzed');
    break;
  }
  case 'analyze-missing-keys': {
    if (dialog.open) dialog.close();
    const ids = activeTracks().filter(track => !track.missing && !track.key?.trim()).map(track => track.id);
    if (ids.length) { toggleActivity(true); await analyze(ids, 'missing-key'); }
    else notify('All available tracks have a key');
    break;
  }
  case 'clear':
    $('search').value = '';
    $('genre').value = '';
    if ($('tag-filter')) $('tag-filter').value = '';
    quickFilter = 'all';
    extraFilters = [];
    $('track-list').scrollTop = 0;
    renderCollection();
    break;
  case 'all-tracks': await navigate('tracks'); break;
  case 'hide-inspector': await closeInspector(); break;
  case 'new-playlist': playlistForm(); break;
  case 'edit-playlist': playlistForm(currentPlaylist()); break;
  case 'favorite-playlist': {
    const playlist = currentPlaylist();
    if (dialog.open) dialog.close();
    await mutate('updatePlaylist', { id: playlist.id, favorite: !playlist.favorite },
      playlist.favorite ? 'Removed from favorites' : 'Playlist marked as favorite');
    break;
  }
  case 'compare-playlists': comparePlaylists(); break;
  case 'sort-playlist':
  case 'shuffle-playlist':
  case 'save-order': reorderPlaylist(action); break;
  case 'delete-playlist': deletePlaylist(currentPlaylist()); break;
  case 'selection-actions': showSelectionActions($('selection-actions')); break;
  case 'clear-selection':
    checked.clear();
    selectionAnchor = null;
    updateSelection();
    $('track-table').focus({ preventScroll: true });
    break;
  case 'clear-hidden-selection': {
    const visible = new Set(tableTracks.map(track => track.id));
    for (const id of checked) if (!visible.has(id)) checked.delete(id);
    updateSelection();
    break;
  }
  case 'tag-selection': bulkEdit(selectedTrackIds(), { tagsOnly: true }); break;
  case 'add-to-playlist': addToPlaylist(); break;
  case 'remove-from-playlist': {
    const playlist = currentPlaylist();
    if (dialog.open) dialog.close();
    await removeFromPlaylist(playlist, selectedTrackIds());
    break;
  }
  case 'queue-selection': if (dialog.open) dialog.close(); enqueue([...checked]); break;
  case 'copy-song-titles': {
    const titles = [...checked].map(id => tracksById.get(id)).filter(Boolean)
      .map(track => track.title || 'Untitled track');
    if (!titles.length) break;
    if (dialog.open) dialog.close();
    await api.copyText(titles.join('\n'));
    notify(`Copied ${titles.length} song ${titles.length === 1 ? 'title' : 'titles'}`);
    break;
  }
  case 'bulk-edit': bulkEdit(); break;
  case 'analyze-selection': if (dialog.open) dialog.close(); await analyze([...checked]); break;
  case 'reanalyze-selection': reanalysisDialog([...checked]); break;
  case 'archive-selection':
    if (dialog.open) dialog.close();
    if (checked.has(inspected)) await saveInspectorMetadata();
    await mutate('archiveTracks', { ids: [...checked], archived: view !== 'archive' }, view === 'archive' ? 'Tracks restored' : 'Tracks archived');
    checked.clear();
    if (inspected && !collection().some(track => track.id === inspected)) inspected = null;
    render();
    break;
  case 'delete-selection':
    {
      const ids = selectedTrackIds();
      confirm('Remove tracks from library', `Remove ${ids.length} selected ${ids.length === 1 ? 'track' : 'tracks'} from OpenLib? Audio files are kept on disk.`, () =>
        mutate('deleteTracks', { ids }, 'Tracks removed'), 'Remove tracks', { danger: true });
    }
    break;
  case 'load-deck':
    if (inspected) {
      loadDeckTrack(inspected);
      renderTable();
      renderInspector();
    }
    break;
  case 'analyze': if (inspected) await analyze([inspected]); break;
  case 'relink': if (inspected) await relinkTrack(inspected); break;
  case 'reveal-track': if (inspected) await api.revealFile(tracksById.get(inspected).path); break;
  case 'copy-track-path':
    if (inspected) { await api.copyText(tracksById.get(inspected).path); notify('File path copied'); }
    break;
  case 'discard-track-draft':
    clearTimeout(inspectorSaveTimer);
    if (inspectorSave) await inspectorSave.catch(() => {});
    persistInspectorDraft({ trackId: inspected, values: {} });
    $('track-form').reset();
    inspectorSaveError = '';
    renderInspector();
    break;
  case 'toggle-queue': showQueue(); break;
  case 'set-session': openSetSession(); break;
  case 'end-set-session':
    setSessionIds = null;
    dialog.close();
    renderCollection();
    break;
  case 'enqueue': if (inspected) enqueue([inspected]); break;
  case 'add-custom-tag':
    await addCustomTagToTrack($('tag-picker-input')?.value || '', inspected);
    break;
  case 'add-cue': markerForm('cue', undefined, inspected); break;
  case 'add-grid': markerForm('grid', undefined, inspected); break;
  case 'set-downbeat': {
    const track = tracksById.get(inspected);
    if (!track || track.id !== playing) break;
    await setGridDownbeat(track, currentDeckTime(track));
    break;
  }
  }
}

/* ── Global Event Delegation ─────────────────────────────────────── */
function dialogBackdropAt(event) {
  const target = event.target;
  if (!(target instanceof HTMLDialogElement) || !target.open) return null;
  const { left, top, right, bottom } = target.getBoundingClientRect();
  return event.clientX < left || event.clientX > right || event.clientY < top || event.clientY > bottom
    ? target : null;
}

let backdropPress = null;
let selectionPointerArea = null;
document.addEventListener('pointerdown', event => {
  if (!event.isPrimary || event.button !== 0) return;
  backdropPress = dialogBackdropAt(event);
  selectionPointerArea = event.target.closest('#inspector, #prep-deck');
  if (!contextMenu.hidden && !contextMenu.contains(event.target)) closeContextMenu();
}, true);
document.addEventListener('pointercancel', () => { backdropPress = null; }, true);

document.addEventListener('click', event => {
  const outside = dialogBackdropAt(event);
  if (outside && outside === backdropPress) {
    backdropPress = null;
    if (outside.dispatchEvent(new Event('cancel', { cancelable: true }))) outside.close();
    return;
  }
  backdropPress = null;
  const button = event.target.closest('button');
  const row = event.target.closest('tr[data-id]');
  if (!button) {
    if (row && !event.target.closest('input')) selectTrackFromPointer(row.dataset.id, event);
    return;
  }
  const { dataset } = button;
  if (dataset.close !== undefined) { dialog.close(); return; }
  if (!api) return;
  if (dataset.quickEdit) {
    const track = tracksById.get(dataset.trackId);
    if (!track) return;
    if (dataset.quickEdit === 'tags') bulkEdit([track.id], { tagsOnly: true });
    else {
      const bounds = button.getBoundingClientRect();
      const items = [1, 2, 3, 4, 5].map(rating => ({
        label: `${'★'.repeat(rating)} ${rating === track.rating ? '· Current' : ''}`.trim(),
        run: () => setTrackRating(rating, track.id),
      }));
      if (track.rating) items.push({ label: 'Clear Rating', run: () => setTrackRating(null, track.id) });
      showContextMenu(items, bounds.left, bounds.bottom + 5, captureFocusDescriptor(button));
    }
    return;
  }
  if (dataset.folder) {
    if (collapsedFolders.has(dataset.folder)) collapsedFolders.delete(dataset.folder);
    else collapsedFolders.add(dataset.folder);
    renderNavigation();
    $('playlists').querySelector(`[data-folder="${CSS.escape(dataset.folder)}"]`)?.focus();
    return;
  }
  if (dataset.relinkId) { guarded(() => relinkTrack(dataset.relinkId), button); return; }
  if (dataset.ratingSet !== undefined) {
    guarded(() => setTrackRating(Number(dataset.ratingSet), inspected), button);
    return;
  }
  if (dataset.ratingClear !== undefined) {
    guarded(() => setTrackRating(null, inspected), button);
    return;
  }
  if (dataset.tagToggle !== undefined) {
    guarded(() => toggleTrackTag(dataset.tagToggle, inspected), button);
    return;
  }
  if (dataset.tagCreate !== undefined) {
    guarded(() => addCustomTagToTrack(dataset.tagCreate, inspected), button);
    return;
  }
  if (dataset.beatJump) {
    beatJump(Number(dataset.beatJump));
    return;
  }
  if (dataset.cueEdit !== undefined) {
    markerForm('cue', Number(dataset.cueEdit), dataset.trackId || playing);
    return;
  }
  if (dataset.cueDelete !== undefined) {
    guarded(() => deleteCue(dataset.trackId || playing, Number(dataset.cueDelete)), button);
    return;
  }
  if (dataset.cuePad !== undefined) {
    const slot = Number(dataset.cuePad);
    const cueIndex = dataset.cueIndex !== undefined ? Number(dataset.cueIndex) : null;
    guarded(() => handleCuePadClick(dataset.trackId || playing, slot, cueIndex, event), button);
    return;
  }
  if (dataset.ui) { guarded(() => handleAction(dataset.ui), button); return; }
  if (dataset.view) { guarded(() => navigate(dataset.view), button); return; }
  if (dataset.sort) {
    if (dataset.sort === sort.field && sort.direction === -1) sort = { field: '', direction: 1 };
    else sort = { field: dataset.sort, direction: sort.field === dataset.sort ? -1 : 1 };
    if (sort.field !== 'audioSpecs') $('track-table').removeAttribute('aria-busy');
    $('track-list').scrollTop = 0;
    renderTable();
    return;
  }
  if (dataset.inspect) { selectTrackFromPointer(dataset.inspect, event); return; }
  if (dataset.play) { guarded(() => playTrack(dataset.play), button); return; }
  if (dataset.marker) {
    const [type, index] = dataset.marker.split(':');
    markerForm(type, Number(index), inspected);
    return;
  }
  if (dataset.jump) {
    const [type, index] = dataset.jump.split(':');
    const track = tracksById.get(inspected);
    const marker = track?.[type === 'cue' ? 'cues' : 'grid']?.[Number(index)];
    if (marker) guarded(() => playDeckTrack(track.id, marker.time, marker.type === 'loop' ? marker.end : undefined), button);
    return;
  }
  if (dataset.removeRule !== undefined) { button.closest('.rule-row').remove(); return; }
  if (dataset.moveOrder) {
    const item = button.closest('li');
    if (dataset.moveOrder === '-1') item.previousElementSibling?.before(item);
    else item.nextElementSibling?.after(item);
    return;
  }
  if (dataset.addPlaylist) {
    guarded(async () => {
      await addTracksToPlaylist(dataset.addPlaylist, playlistPickerTrackIds);
      dialog.close();
    }, button);
    return;
  }
  if (dataset.queuePlay !== undefined) {
    const index = Number(dataset.queuePlay);
    const id = queue[index];
    guarded(async () => {
      await prepareTrackPlayback(id);
      if (queue[index] === id) queue.splice(index, 1);
      if (id === playing) unloadAudio();
      await playDeckTrack(id);
      renderPlayer();
    });
    return;
  }
  if (dataset.queueRemove !== undefined) {
    queue.splice(Number(dataset.queueRemove), 1);
    renderPlayer();
    $('queue-panel').querySelector('[data-ui="toggle-queue"]')?.focus();
  }
  if (dataset.queueMove) {
    const [index, direction] = dataset.queueMove.split(':').map(Number);
    const other = index + direction;
    if (other >= 0 && other < queue.length) {
      [queue[index], queue[other]] = [queue[other], queue[index]];
      renderQueue();
      ($('queue-panel').querySelector(`[data-queue-move="${other}:${direction}"]:not(:disabled)`) ||
        $('queue-panel').querySelector(`[data-queue-play="${other}"]`))?.focus();
    }
  }
});

document.addEventListener('dblclick', event => {
  const row = event.target.closest('#tracks tr[data-id]');
  if (!row || event.metaKey || event.shiftKey || event.ctrlKey || event.target.closest('input, button:not([data-inspect])')) return;
  guarded(() => playTrack(row.dataset.id, { toggle: false }));
});

document.addEventListener('contextmenu', event => {
  const playlist = event.target.closest('#sidebar button[data-view^="playlist:"]');
  if (playlist) {
    event.preventDefault();
    showPlaylistContextMenu(playlist, event.clientX, event.clientY);
    return;
  }
  if (event.target.closest('#track-table-head')) {
    event.preventDefault();
    $('table-columns-btn').focus();
    openTrackLayout();
    return;
  }
  const row = event.target.closest('tr[data-id]');
  if (row) {
    event.preventDefault();
    guarded(() => showTrackContextMenu(row.dataset.id, event.clientX, event.clientY));
    return;
  }
  const pad = event.target.closest('.cue-pad.filled, .inspector-cue-slot.filled');
  if (pad) {
    event.preventDefault();
    const editBtn = pad.querySelector('[data-cue-edit]');
    if (editBtn) markerForm('cue', Number(editBtn.dataset.cueEdit), editBtn.dataset.trackId || playing);
  }
});

document.addEventListener('change', event => {
  const id = event.target.dataset.check;
  if (!id) return;
  if (event.target.checked) checked.add(id);
  else checked.delete(id);
  focusedTrack = selectionAnchor = id;
  updateSelection();
});

function selectedTrackIds() {
  const visible = tableTracks.filter(track => checked.has(track.id)).map(track => track.id);
  const inView = new Set(visible);
  return [...visible, ...[...checked].filter(id => !inView.has(id))];
}

function selectTrack(id, { extend = false, toggle = false } = {}) {
  if (!id) return;
  focusedTrack = id;
  if (extend) {
    const end = tableTracks.findIndex(track => track.id === id);
    const anchor = tableTracks.findIndex(track => track.id === selectionAnchor);
    const start = anchor < 0 ? end : anchor;
    if (!toggle) checked.clear();
    for (const track of tableTracks.slice(Math.min(start, end), Math.max(start, end) + 1)) checked.add(track.id);
    if (anchor < 0) selectionAnchor = id;
  } else {
    if (!toggle) checked.clear();
    if (toggle && checked.has(id)) checked.delete(id);
    else checked.add(id);
    selectionAnchor = id;
  }
  updateSelection();
  guarded(() => inspect(id));
}

function selectTrackFromPointer(id, event) {
  // Keep the table as the primary keyboard target after a mouse selection.
  $('track-table').focus({ preventScroll: true });
  selectTrack(id, { extend: event.shiftKey, toggle: event.metaKey });
}

function focusTrackAt(index, { extend = false } = {}) {
  const track = tableTracks[index];
  if (!track) return;
  selectTrack(track.id, { extend });
  const container = $('track-list');
  const pitch = trackLayout.density === 'compact' ? 31 : 36;
  if (index < paintedTrackRange[0] || index >= paintedTrackRange[1]) {
    container.scrollTop = index * pitch;
    paintTrackWindow();
  }
  const row = $('tracks').querySelector(`tr[data-id="${CSS.escape(track.id)}"]`);
  row?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  $('track-table').focus({ preventScroll: true });
}

function updateSelection() {
  const total = tableTracks.length;
  const allInView = collection().length;
  const hasFilter = Boolean($('search').value.trim() || $('genre').value || $('tag-filter')?.value || extraFilters.length || quickFilter !== 'all');
  const countLabel = hasFilter && total !== allInView
    ? `${total} of ${allInView} matching`
    : `${total} ${total === 1 ? 'track' : 'tracks'}`;
  $('footer-count').textContent = `${countLabel}${checked.size ? ` · ${checked.size} selected` : ''}`;
  const selected = checked.size ? tableTracks.reduce((count, track) => count + Number(checked.has(track.id)), 0) : 0;
  const hiddenCount = checked.size - selected;
  $('selection-bar').hidden = !checked.size || view === 'duplicates';
  $('selection-count').textContent = `${checked.size} selected${hiddenCount ? ` · ${hiddenCount} hidden` : ''}`;
  $('selection-bar').querySelector('[data-ui="clear-hidden-selection"]').hidden = !hiddenCount;
  for (const input of $('tracks').querySelectorAll('[data-check]')) input.checked = checked.has(input.dataset.check);
  syncTrackPlaybackRows();
  $('select-all').checked = total > 0 && selected === total;
  $('select-all').indeterminate = selected > 0 && selected < total;
  $('select-all').disabled = total === 0;
  const review = $('context-actions').querySelector('[data-ui="review-all-incoming"]');
  if (review) {
    const count = checked.size ? selected : total;
    review.textContent = `Mark ${count} ${checked.size ? 'selected' : 'visible'} reviewed`;
    review.disabled = !count;
  }
}

function setVisibleTrackSelection(selected) {
  for (const track of tableTracks) {
    if (selected) checked.add(track.id);
    else checked.delete(track.id);
  }
  updateSelection();
}

$('select-all').addEventListener('change', event => setVisibleTrackSelection(event.target.checked));
$('track-list').addEventListener('scroll', scheduleTrackWindow, { passive: true });
new ResizeObserver(scheduleTrackWindow).observe($('track-list'));

document.addEventListener('submit', event => {
  if (event.target.id === 'track-form') {
    event.preventDefault();
    guarded(() => saveInspectorMetadata({ explicit: true }), event.submitter);
  } else if (event.target.id === 'dialog-form') {
    event.preventDefault();
    if (!submitDialog) return;
    const data = new FormData(event.target);
    guarded(async () => {
      const outcome = await submitDialog(data);
      if (outcome !== false) dialog.close();
    }, event.submitter);
  }
});

/* ── Control Bindings ────────────────────────────────────────────── */
for (const name of ['import', 'new-playlist', 'selection-actions']) {
  $(name).onclick = event => guarded(() => handleAction(name), event.currentTarget);
}
$('command-palette').onclick = () => openCommandPalette();
$('quick-export').onclick = () => chooseFormat(true);
$('import-options').onclick = event => {
  event.stopPropagation();
  if (!contextMenu.hidden) {
    closeContextMenu({ restoreFocus: true });
    return;
  }
  const button = event.currentTarget;
  const bounds = button.getBoundingClientRect();
  const options = [
    { label: 'Import audio files…', run: () => handleAction('import-files') },
    { label: 'Import music folder…', run: () => handleAction('import-folder') },
    'sep',
    { label: 'Import DJ library…', run: () => handleAction('import-library') },
    { label: 'Import tags and ratings from JSON…', run: () => handleAction('import-tags-json') },
  ];
  showContextMenu(options, bounds.right - 215, bounds.bottom + 5, { selector: '#import-options' });
};

window.addEventListener('openlib:menu-action', event => {
  const action = event.detail;
  if (action === 'find-commands') {
    if ($('cmd-input')) dialog.close();
    else if (!document.querySelector('dialog[open]')) openCommandPalette();
    return;
  }
  if (dialog.open || document.querySelector('dialog[open]')) return;
  if (action === 'focus-search') {
    $('search').focus();
    $('search').select();
    return;
  }
  if (action === 'toggle-details') {
    $('toggle-inspector').click();
    return;
  }
  if (action === 'show-queue') {
    $('queue').click();
    return;
  }
  if (action === 'show-activity') {
    toggleActivity(true);
    return;
  }
  if (action === 'reveal-selected') {
    const track = tracksById.get(selectedTrackIds()[0]);
    if (track) guarded(() => api.revealFile(track.path));
    return;
  }
  guarded(() => handleAction(action));
});

$('library-activity').onclick = () => toggleActivity();
$('close-activity').onclick = () => toggleActivity(false);
$('toggle-automatic-analysis').onclick = () => {
  automaticAnalysisPaused = !automaticAnalysisPaused;
  renderActivity();
  scheduleAutoAnalysis();
};
$('activity-panel').addEventListener('keydown', event => {
  if (event.key === 'Escape') {
    event.stopPropagation();
    event.preventDefault();
    toggleActivity(false);
  }
});
$('activity-panel').addEventListener('click', event => {
  const stop = event.target.closest('[data-stop-analysis]');
  if (stop) {
    const job = analysisJobs.find(item => item.id === Number(stop.dataset.stopAnalysis));
    if (job?.active) {
      job.stopped = true;
      automaticAnalysisPaused = true;
      renderActivity();
    }
    return;
  }
  const retry = event.target.closest('[data-retry-analysis]');
  if (retry) {
    const id = retry.dataset.retryAnalysis;
    guarded(() => analyze([id], analysisFailures.get(id)?.reanalyze), retry);
    return;
  }
  const retryAll = event.target.closest('[data-retry-analysis-all]');
  if (retryAll) {
    const groups = new Map();
    for (const [id, { reanalyze }] of analysisFailures) {
      const key = JSON.stringify(reanalyze ?? []);
      if (!groups.has(key)) groups.set(key, { ids: [], reanalyze });
      groups.get(key).ids.push(id);
    }
    guarded(async () => {
      for (const group of groups.values()) await analyze(group.ids, group.reanalyze);
    }, retryAll);
  }
});

$('playlist-settings').onclick = () => {
  if (view === 'history') savePlaybackHistory();
  else {
    const button = $('playlist-settings');
    const rect = button.getBoundingClientRect();
    showPlaylistContextMenu(button, rect.left, rect.bottom + 5);
  }
};
$('save-smartlist').onclick = saveFilterAsSmartlist;
$('more-filters').onclick = openTrackFilters;
$('table-columns-btn').onclick = openTrackLayout;
$('toggle-inspector').onclick = () => guarded(toggleInspector);
for (const handle of document.querySelectorAll('[data-resize-pane]')) {
  const pane = handle.dataset.resizePane;
  const workspace = $('workspace');
  const min = Number(handle.getAttribute('aria-valuemin'));
  const max = Number(handle.getAttribute('aria-valuemax'));
  const direction = pane === 'sidebar' ? 1 : -1;
  const key = `openlib.pane.${pane}`;
  const width = () => $(pane).getBoundingClientRect().width;
  const resize = (next, persist = false) => {
    const value = Math.max(min, Math.min(max, Math.round(next)));
    workspace.style.setProperty(`--${pane}-width`, `${value}px`);
    handle.setAttribute('aria-valuenow', String(value));
    if (persist) localStorage.setItem(key, String(value));
  };
  const saved = Number(localStorage.getItem(key));
  if (saved > 0) resize(saved);
  let drag;
  handle.onpointerdown = event => {
    if (event.button !== 0) return;
    drag = { start: event.clientX, width: width() };
    handle.setPointerCapture(event.pointerId);
  };
  handle.onpointermove = event => { if (drag) resize(drag.width + direction * (event.clientX - drag.start)); };
  handle.onlostpointercapture = () => { if (drag) resize(width(), true); drag = null; };
  handle.onkeydown = event => {
    if (!['ArrowLeft', 'ArrowRight'].includes(event.key)) return;
    event.preventDefault();
    resize(width() + (event.key === 'ArrowRight' ? 1 : -1) * direction * (event.shiftKey ? 24 : 8), true);
  };
  handle.ondblclick = () => {
    workspace.style.removeProperty(`--${pane}-width`);
    localStorage.removeItem(key);
    handle.setAttribute('aria-valuenow', String(Math.round(width())));
  };
}
$('inspector-backdrop')?.addEventListener('click', () => guarded(closeInspector));
window.addEventListener('resize', () => {
  const nowCompact = isCompactLayout();
  if (nowCompact !== lastCompactState) {
    lastCompactState = nowCompact;
    if (nowCompact) compactDrawerOpen = false;
    renderInspector();
    syncInspectorVisibility();
  }
});
$('undo').onclick = event => guarded(async () => {
  try { await mutate('undo', {}, 'Last library edit undone'); }
  finally { $('undo').disabled = !library.canUndo; }
}, event.currentTarget);

function onFilterControlChanged() {
  $('track-list').scrollTop = 0;
  renderTrackFilters();
  renderTable();
}
$('search').oninput = $('genre').onchange = onFilterControlChanged;
if ($('tag-filter')) $('tag-filter').onchange = onFilterControlChanged;
$('quick-filters').onchange = event => {
  quickFilter = event.target.value;
  onFilterControlChanged();
};

$('deck-focus').onclick = () => { if (playing) guarded(() => inspect(playing, { openDrawer: true })); };
$('deck-analyze-hint').onclick = event => guarded(() => playing && analyze([playing]), event.currentTarget);
$('deck-extra-cues').onclick = () => {
  if (playing) guarded(async () => {
    await inspect(playing, { openDrawer: true });
    const cues = $('inspector-cues');
    if (cues) { cues.open = true; cues.scrollIntoView({ block: 'nearest' }); }
  });
};
$('deck-add-loop').onclick = event => guarded(async () => {
  const track = tracksById.get(playing);
  if (!track) return;
  const free = nextFreeSlot(track);
  if (free !== null) await setHotCue(track.id, free, { loopBeats: 4 });
  else markerForm('cue', undefined, track.id, '');
}, event.currentTarget);
$('quantize').onclick = () => {
  quantizeEnabled = !quantizeEnabled;
  renderPlayer();
  notify(quantizeEnabled ? 'Quantize enabled · Cues snap to beatgrid' : 'Quantize disabled · Free cue placement');
};
$('loop-indicator').onclick = () => {
  activeLoop = null;
  renderPlayer();
};

$('play').onclick = () => {
  const id = playing || inspected || visibleTracks()[0]?.id;
  if (id) guarded(() => playTrack(id));
};
$('next').onclick = () => guarded(() => stepPlayback(1));
$('previous').onclick = () => guarded(() => stepPlayback(-1));
$('volume').oninput = event => {
  audio.volume = Number(event.target.value);
  syncVolumeFill();
};
$('queue').onclick = showQueue;
$('toggle-prep').onclick = () => {
  prepExpanded = !prepExpanded;
  if (!prepExpanded && !$('precision-editor').hidden) $('precision-close').click();
  renderPlayer();
};
$('seek').oninput = event => {
  if (trackDuration(tracksById.get(playing)) > 0) previewDeckSeek(Number(event.target.value), true);
};
$('seek').onchange = event => {
  if (trackDuration(tracksById.get(playing)) > 0) seekDeckTo(Number(event.target.value));
};

audio.onloadedmetadata = () => {
  if (pendingSeek !== null) {
    const target = pendingSeek;
    pendingSeek = null;
    if (Number.isFinite(audio.duration) && audio.duration > 0) {
      audio.currentTime = Math.min(audio.duration, Math.max(0, target));
    }
  }
  if (pendingAutoPlay) {
    pendingAutoPlay = false;
    audio.play().catch(() => {});
  }
  renderPlayer();
};
audio.onplay = audio.onpause = () => { renderPlayer(); syncTrackPlaybackRows(); };
audio.onplaying = () => {
  if (!playing || playbackRecorded) return;
  playbackRecorded = true;
  const id = playing;
  setSessionIds?.add(id);
  guarded(async () => {
    await api.run('recordPlayback', { id });
    if (view === 'history') {
      playHistory = await api.run('playHistory');
      if (view === 'history') renderCollection();
    }
  });
};
audio.ontimeupdate = () => {
  if (activeLoop && !audio.paused && audio.currentTime >= activeLoop.end) audio.currentTime = activeLoop.start;
  renderTimeline();
};
audio.onseeked = scheduleDeckPreviewSeek;
audio.onended = () => {
  playbackRecorded = false;
  guarded(() => stepPlayback(1, { automatic: true }));
};
audio.onerror = () => { if (playing) { notify('OpenLib could not play this audio file.', true); renderPlayer(); } };
const precisionDeck = window.createPrecisionDeck?.({
  seek: seekDeckTo,
  previewSeek: previewDeckSeek,
  readTime: currentDeckTime,
  cuePlacementTime,
  cueColor,
  pausePlayback: () => {
    if (audio.paused) return false;
    audio.pause();
    return true;
  },
  resumePlayback: async trackId => {
    if (playing === trackId && audio.paused) await audio.play();
  },
  setDownbeat: setGridDownbeat,
  editGrid: track => {
    const info = trackBpmAt(track, currentDeckTime(track));
    const index = track.grid?.findIndex(marker => Number(marker.time) === info?.anchor);
    markerForm('grid', index >= 0 ? index : undefined, track.id);
  },
  togglePlayback: () => playTrack(playing),
  onColorChange: renderTimeline,
});
new ResizeObserver(([{ contentRect }]) => {
  compactWaveformSize = contentRect;
  renderTimeline();
}).observe($('waveform'));

/* ── Keyboard Shortcuts ──────────────────────────────────────────── */
function selectAllInContext(target) {
  const textInput = target.closest('textarea, input:is(:not([type]), [type="text"], [type="search"], [type="email"], [type="tel"], [type="url"], [type="password"], [type="number"])');
  if (textInput || target.isContentEditable) return false;
  const focusOnPage = target === document.body || target === document.documentElement;
  const inPrepControls = focusOnPage ? selectionPointerArea && !selectionPointerArea.hidden : target.closest('#inspector, #prep-deck');
  if (!document.querySelector('dialog[open]') && contextMenu.hidden &&
      !inPrepControls && !$('main-canvas').inert && !$('select-all').disabled) {
    setVisibleTrackSelection(true);
  }
  return true;
}

window.addEventListener('openlib:select-all', () => {
  if (!selectAllInContext(document.activeElement || document.body)) document.execCommand('selectAll');
});

document.addEventListener('keydown', event => {
  const mod = event.metaKey || event.ctrlKey;
  const inDialog = Boolean(document.querySelector('dialog[open]'));
  const inField = Boolean(event.target.closest('input, select, textarea'));

  if (mod && !event.altKey && !event.shiftKey && event.key.toLowerCase() === 'a') {
    if (!event.defaultPrevented && selectAllInContext(event.target)) event.preventDefault();
    return;
  }

  if (event.key === 'Escape') {
    if (dialog.open && $('cmd-input') && !event.isComposing) {
      event.preventDefault();
      dialog.close();
      return;
    }
    if (!contextMenu.hidden) {
      event.preventDefault();
      closeContextMenu({ restoreFocus: true });
      return;
    }
    if (!inDialog && !$('inspector').hidden && (isCompactLayout() || event.target.closest('#inspector'))) {
      event.preventDefault();
      guarded(closeInspector);
      return;
    }
    return;
  }
  if (mod && event.key.toLowerCase() === 'i' && !inDialog) {
    event.preventDefault();
    guarded(toggleInspector);
    return;
  }
  if (mod && event.key.toLowerCase() === 'k' && (!inDialog || (dialog.open && $('cmd-input')))) {
    event.preventDefault();
    openCommandPalette();
    return;
  }
  if (mod && event.key.toLowerCase() === 'f' && !inDialog) {
    event.preventDefault();
    $('search').focus();
    $('search').select();
    return;
  }
  if (mod && !event.shiftKey && event.key.toLowerCase() === 'z' && !inDialog && !inField) {
    if (!$('undo').disabled) {
      event.preventDefault();
      $('undo').click();
    }
    return;
  }
  if (event.metaKey && event.altKey && !event.ctrlKey && !event.shiftKey &&
      !event.defaultPrevented && !event.isComposing && !inDialog && contextMenu.hidden &&
      (event.key === 'ArrowDown' || event.key === 'ArrowUp')) {
    event.preventDefault();
    if (!event.repeat) $(event.key === 'ArrowDown' ? 'next' : 'previous').click();
    return;
  }
  if (inDialog || inField) return;

  if ((event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10')) && !mod && !event.altKey && contextMenu.hidden) {
    const playlist = event.target.closest('#sidebar button[data-view^="playlist:"]');
    if (playlist) {
      event.preventDefault();
      const anchor = playlist.getBoundingClientRect();
      showPlaylistContextMenu(playlist, anchor.left + Math.min(anchor.width, 40), anchor.bottom + 2);
      return;
    }
    const row = event.target.closest('#tracks tr[data-id]') ||
      (event.target === $('track-table') && focusedTrack ? $('tracks').querySelector(`tr[data-id="${CSS.escape(focusedTrack)}"]`) : null);
    if (row) {
      event.preventDefault();
      const anchor = event.target.getBoundingClientRect();
      guarded(() => showTrackContextMenu(row.dataset.id, anchor.left + Math.min(anchor.width, 40), anchor.bottom + 2));
      return;
    }
  }
  const trackTableFocused = event.target === $('track-table') || event.target.closest('#tracks');
  if (trackTableFocused && !mod && !event.altKey && contextMenu.hidden) {
    const activeId = focusedTrack || event.target.closest('tr[data-id]')?.dataset.id;
    const index = tableTracks.findIndex(track => track.id === activeId);
    if (['ArrowDown', 'ArrowUp', 'Home', 'End', 'PageUp', 'PageDown'].includes(event.key)) {
      event.preventDefault();
      const step = Math.max(1, Math.floor($('track-list').clientHeight / (trackLayout.density === 'compact' ? 31 : 36)) - 1);
      const target = { ArrowDown: index + 1, ArrowUp: index - 1, Home: 0, End: tableTracks.length - 1,
        PageUp: index - step, PageDown: index + step }[event.key];
      focusTrackAt(Math.max(0, Math.min(tableTracks.length - 1, target)), { extend: event.shiftKey });
      return;
    }
    if (event.key === 'Enter' || event.code === 'Space' || event.key === 'F2') {
      event.preventDefault();
      if (!activeId || event.repeat) return;
      if (event.code === 'Space') guarded(() => playTrack(activeId));
      else guarded(async () => {
        await inspect(activeId, { openDrawer: true });
        if (event.key === 'F2') $('track-form')?.elements.namedItem('title')?.select();
      });
      return;
    }
  }
  if (trackTableFocused && event.altKey && !mod && !event.shiftKey && ['ArrowDown', 'ArrowUp'].includes(event.key) &&
      canReorderPlaylist() && checked.size) {
    event.preventDefault();
    guarded(() => moveSelectedPlaylistTracks(event.key === 'ArrowUp' ? -1 : 1));
    return;
  }
  if (event.code === 'Space' && !event.repeat && !event.target.closest('button')) {
    event.preventDefault();
    $('play').click();
    return;
  }
  if (event.key.toLowerCase() === 'q' && !mod && !event.altKey) {
    event.preventDefault();
    $('quantize').click();
    return;
  }
  if (event.key === 'ArrowLeft' && (mod || event.altKey)) {
    event.preventDefault();
    beatJump(mod ? -16 : -4);
    return;
  }
  if (event.key === 'ArrowRight' && (mod || event.altKey)) {
    event.preventDefault();
    beatJump(mod ? 16 : 4);
    return;
  }
  if (/^[1-8]$/.test(event.key) && !event.altKey && !event.repeat) {
    const track = tracksById.get(playing || inspected);
    if (!track) return;
    event.preventDefault();
    const slot = Number(event.key) - 1;
    const { slots } = slottedCues(track);
    const entry = slots[slot];
    guarded(() => handleCuePadClick(track.id, slot, entry ? entry.index : null, event));
  }
});

let fileDragDepth = 0;
let pointerDrag = null;
let dragPreview = null;

function clearDropHighlight() {
  const target = document.querySelector('.drop-target, .drop-before, .drop-after');
  target?.classList.remove('drop-target', 'drop-before', 'drop-after');
}

function resetLibraryDrag() {
  pointerDrag = null;
  trackDrag = null;
  queueDrag = null;
  dragPreview?.remove();
  dragPreview = null;
  document.body.classList.remove('is-library-dragging');
  clearDropHighlight();
}

function dragDestination(x, y) {
  const target = document.elementFromPoint(x, y);
  if (!target) return null;
  const queueRow = target.closest('#queue-panel [data-queue-index]');
  if (queueDrag !== null) return queueRow ? { type: 'queue-order', element: queueRow } : null;
  if (!trackDrag) return null;
  const queueTarget = target.closest('#queue-panel, #queue');
  if (queueTarget) return { type: 'queue', element: queueTarget };
  const deckTarget = target.closest('.now-playing, #waveform-wrap');
  if (deckTarget && trackDrag.ids.length === 1 && !tracksById.get(trackDrag.ids[0])?.missing) {
    return { type: 'load', element: deckTarget };
  }
  const destination = target.closest('#sidebar [data-view^="playlist:"]');
  if (destination) {
    const playlist = library.playlists.find(item => destination.dataset.view === `playlist:${item.id}`);
    if (isManualPlaylist(playlist)) return { type: 'playlist', element: destination, playlist };
  }
  const row = target.closest('#tracks tr[data-id]');
  if (row && view === trackDrag.view && canReorderPlaylist() && !trackDrag.ids.includes(row.dataset.id)) {
    return { type: 'order', element: row };
  }
  return null;
}

function lowerHalf(element, y) {
  const bounds = element.getBoundingClientRect();
  return y >= bounds.top + bounds.height / 2;
}

document.addEventListener('pointerdown', event => {
  if (!event.isPrimary || event.button !== 0 || event.ctrlKey || event.shiftKey || event.metaKey ||
      document.querySelector('dialog[open]')) return;
  const row = event.target.closest('#tracks tr[data-id]');
  const queueRow = event.target.closest('#queue-panel [data-queue-index]');
  if (!row && !queueRow || event.target.closest('input, button:not([data-inspect], [data-queue-play])')) return;
  pointerDrag = {
    pointer: event.pointerId, x: event.clientX, y: event.clientY,
    id: row?.dataset.id,
    queueIndex: queueRow ? Number(queueRow.dataset.queueIndex) : null,
  };
});

document.addEventListener('pointermove', event => {
  if (pointerDrag?.pointer !== event.pointerId) return;
  if (!dragPreview) {
    if (Math.hypot(event.clientX - pointerDrag.x, event.clientY - pointerDrag.y) < 6) return;
    window.getSelection()?.removeAllRanges();
    if (pointerDrag.id) {
      const id = pointerDrag.id;
      const ids = checked.has(id) ? tableTracks.filter(track => checked.has(track.id)).map(track => track.id) : [id];
      trackDrag = { ids, view };
    } else queueDrag = pointerDrag.queueIndex;
    document.body.setPointerCapture(event.pointerId);
    document.body.classList.add('is-library-dragging');
    dragPreview = document.createElement('div');
    dragPreview.className = 'library-drag-preview';
    dragPreview.setAttribute('aria-hidden', 'true');
    const ids = trackDrag?.ids ?? [queue[queueDrag]];
    dragPreview.textContent = ids.length > 1 ? `${ids.length} tracks` : tracksById.get(ids[0])?.title || 'Track';
    document.body.append(dragPreview);
  }

  dragPreview.style.left = `${Math.min(window.innerWidth - dragPreview.offsetWidth - 8, event.clientX + 14)}px`;
  dragPreview.style.top = `${Math.min(window.innerHeight - dragPreview.offsetHeight - 8, event.clientY + 13)}px`;
  clearDropHighlight();
  const destination = dragDestination(event.clientX, event.clientY);
  if (!destination) return;
  const reorder = destination.type === 'order' || destination.type === 'queue-order';
  const position = lowerHalf(destination.element, event.clientY) ? 'drop-after' : 'drop-before';
  destination.element.classList.add(reorder ? position : 'drop-target');
});

document.addEventListener('pointerup', event => {
  if (pointerDrag?.pointer !== event.pointerId) return;
  if (!dragPreview) { pointerDrag = null; return; }
  const destination = dragDestination(event.clientX, event.clientY);
  const ids = trackDrag?.ids ?? [];
  const sourceIndex = queueDrag;
  resetLibraryDrag();
  if (!destination) return;
  event.preventDefault();
  const { type, element, playlist } = destination;
  if (type === 'queue') enqueue(ids);
  else if (type === 'load') loadDeckTrack(ids[0]);
  else if (type === 'playlist') guarded(() => addTracksToPlaylist(playlist.id, ids));
  else if (type === 'queue-order') {
    const target = Number(element.dataset.queueIndex);
    const insert = target + Number(lowerHalf(element, event.clientY));
    const [moved] = queue.splice(sourceIndex, 1);
    if (moved) queue.splice(insert - Number(sourceIndex < insert), 0, moved);
    renderPlayer();
  } else if (type === 'order') {
    const current = currentPlaylist();
    const moved = new Set(ids);
    const order = current.trackIds.filter(id => !moved.has(id));
    const target = order.indexOf(element.dataset.id);
    if (target < 0) return;
    order.splice(target + Number(lowerHalf(element, event.clientY)), 0, ...ids);
    guarded(() => savePlaylistOrder(current, order));
  }
});
document.addEventListener('pointercancel', resetLibraryDrag);
document.addEventListener('lostpointercapture', event => {
  if (event.target === document.body && pointerDrag?.pointer === event.pointerId) resetLibraryDrag();
});
document.addEventListener('keydown', event => {
  if (event.key === 'Escape' && pointerDrag) {
    resetLibraryDrag();
  }
}, true);

function setDropOverlayVisible(visible) {
  const overlay = $('drop-overlay');
  if (!overlay) return;
  overlay.hidden = !visible;
  if (!visible) updateExternalDropDestination();
}

function externalDropDestination(position) {
  const hit = position && document.elementFromPoint(...position);
  if (!hit || document.querySelector('dialog[open]')) return {};
  const button = hit.closest('#sidebar button[data-view^="playlist:"]');
  const playlist = button
    ? library.playlists.find(playlist => button.dataset.view === `playlist:${playlist.id}`)
    : hit.closest('#track-list, #collection-header, #table-toolbar') ? currentPlaylist() : null;
  return playlist && !playlist.isFolder && !playlist.smartRules ? { playlist, button } : {};
}

function updateExternalDropDestination({ playlist, button } = {}) {
  const previous = document.querySelector('#sidebar [data-external-drop-target]');
  if (previous !== button) {
    previous?.removeAttribute('data-external-drop-target');
    button?.setAttribute('data-external-drop-target', '');
  }
  const overlay = $('drop-overlay');
  if (overlay.dataset.playlist === playlist?.id) return;
  if (playlist) {
    overlay.dataset.playlist = playlist.id;
    overlay.style.setProperty('--drag-sidebar-width', `${$('sidebar').offsetWidth + 10}px`);
  } else delete overlay.dataset.playlist;
  const title = overlay.querySelector('strong');
  title.textContent = playlist ? `Drop audio files into ${playlist.name}` : 'Drop audio files to import';
}

window.addEventListener('openlib:drag-state', event => {
  fileDragDepth = 0;
  setDropOverlayVisible(Boolean(event.detail));
});

window.addEventListener('openlib:drag-position', event => {
  updateExternalDropDestination(externalDropDestination(event.detail));
});

window.addEventListener('openlib:import', event => {
  const { paths, position } = event.detail;
  const { playlist } = externalDropDestination(position);
  fileDragDepth = 0;
  setDropOverlayVisible(false);
  if (document.querySelector('dialog[open]')) return;
  guarded(() => importFiles(paths, playlist));
});

window.addEventListener('blur', () => {
  fileDragDepth = 0;
  setDropOverlayVisible(false);
});

document.addEventListener('dragenter', event => {
  if (!event.dataTransfer?.types?.includes('Files')) return;
  fileDragDepth += 1;
  setDropOverlayVisible(true);
});
document.addEventListener('dragover', event => {
  if (event.dataTransfer?.types?.includes('Files')) event.preventDefault();
});
document.addEventListener('dragleave', event => {
  if (!fileDragDepth) return;
  fileDragDepth = Math.max(0, fileDragDepth - 1);
  if (fileDragDepth === 0 || event.relatedTarget === null) {
    fileDragDepth = 0;
    setDropOverlayVisible(false);
  }
});
document.addEventListener('drop', event => {
  fileDragDepth = 0;
  setDropOverlayVisible(false);
  if (event.dataTransfer?.files?.length) event.preventDefault();
});

init();
