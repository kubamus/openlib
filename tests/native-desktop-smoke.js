// The debug desktop binary injects this script with --smoke-test and uses a disposable catalog.
(() => {
  const assert = (value, message) => {
    if (!value) throw new Error(message);
  };
  const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
  async function until(test, label) {
    for (let attempt = 0; attempt < 160; attempt += 1) {
      if (await test()) return;
      await delay(100);
    }
    throw new Error(label + ' · ' + document.querySelector('#toast')?.textContent);
  }

  window.addEventListener('DOMContentLoaded', async () => {
    try {
      const initial = await openlib.run('state');
      assert(initial.tracks.length === 0, 'Smoke test catalog must start empty.');
      await until(() => document.querySelector('[data-ui=demo]'), 'Demo action did not render');
      assert(document.querySelector('#collection-title').textContent === 'All tracks', 'Workspace did not initialize.');
      const dropOverlay = document.querySelector('#drop-overlay');
      const setDragState = detail => window.dispatchEvent(new CustomEvent('openlib:drag-state', { detail }));
      assert(dropOverlay.hidden, 'The import overlay should be hidden at startup.');
      setDragState(true);
      assert(!dropOverlay.hidden, 'A native file drag should reveal the import overlay.');
      setDragState(false);
      assert(dropOverlay.hidden, 'Leaving a native file drag should hide the import overlay.');
      document.querySelector('#import').click();
      assert(document.querySelector('#cmd-category').value === 'Import' &&
        document.querySelector('#cmd-results [data-command=import-tags-json]'),
      'Import should open the command finder filtered to import options.');
      document.querySelector('#dialog [data-close]').click();

      const commandTrigger = document.querySelector('#command-palette');
      commandTrigger.focus();
      commandTrigger.click();
      let commandInput = document.querySelector('#cmd-input');
      const commandOptions = [...document.querySelectorAll('#cmd-results [role=option]')];
      const pressCommandKey = key => commandInput.dispatchEvent(new KeyboardEvent('keydown', {
        key, bubbles: true, cancelable: true,
      }));
      const activeCommand = () => document.getElementById(commandInput.getAttribute('aria-activedescendant'));
      assert(document.activeElement === commandInput && activeCommand() === commandOptions[0],
        'Commands should focus search and highlight the first result.');
      pressCommandKey('ArrowUp');
      assert(activeCommand() === commandOptions.at(-1), 'Arrow Up should wrap to the last command.');
      pressCommandKey('ArrowDown');
      assert(activeCommand() === commandOptions[0], 'Arrow Down should wrap to the first command.');
      commandInput.value = 'import dj library';
      commandInput.dispatchEvent(new Event('input'));
      assert(activeCommand().textContent.includes('Import DJ library'), 'Filtering should select the first matching command.');
      commandInput.value = 'rekordbox ratings comments';
      commandInput.dispatchEvent(new Event('input'));
      assert(document.querySelectorAll('#cmd-results [data-command=rekordbox-sync]').length === 1 &&
        activeCommand().textContent.includes('Sync Rekordbox'), 'Metadata should use a single Rekordbox command.');
      pressCommandKey('Escape');
      assert(!document.querySelector('#dialog').open, 'Escape should close Commands with a query entered.');
      await until(() => document.activeElement === commandTrigger, 'Closing Commands did not restore focus');
      commandTrigger.click();
      commandInput = document.querySelector('#cmd-input');
      pressCommandKey('ArrowDown');
      pressCommandKey('ArrowDown');
      pressCommandKey('Enter');
      assert(document.querySelector('#dialog-title').textContent === 'Import DJ library',
        'Enter should open the highlighted command after moving through results.');
      document.querySelector('#dialog [data-close]').click();

      document.querySelector('[data-ui=demo]').click();
      await until(() => document.querySelectorAll('#tracks [data-play]').length === 10, 'Demo tracks did not render');
      assert(document.querySelector('#track-head-row [data-key="audioSpecs"]')?.textContent === 'Audio specs',
        'The Audio specs column should be shown by default.');
      await until(() => {
        const cells = [...document.querySelectorAll('#tracks [data-column="audioSpecs"]')];
        return cells.length === 10 && cells.every(cell => cell.textContent === 'WAV (PCM) · 16-bit · 22.05 kHz');
      }, 'Track rows did not show their source audio specs');
      const audioSpecsSort = document.querySelector('[data-sort=audioSpecs]');
      audioSpecsSort.click();
      assert(audioSpecsSort.closest('th').getAttribute('aria-sort') === 'ascending', 'Audio specs should sort ascending.');
      audioSpecsSort.click();
      assert(audioSpecsSort.closest('th').getAttribute('aria-sort') === 'descending', 'Audio specs should sort descending.');
      const { tracks } = await openlib.run('state');
      assert(tracks.length === 10, 'The demo should contain ten persisted tracks.');
      document.querySelector('#manage-tags').click();
      const tagSubmit = () => document.querySelector('#dialog-actions [type=submit]').click();
      const tagOptions = () => [...document.querySelector('#tag-filter').options].map(option => option.value);
      document.querySelector('#new-library-tag').value = 'Smoke tag';
      tagSubmit();
      await until(() => document.querySelector('#library-tag')?.value === 'Smoke tag', 'New tag did not appear in the manager');
      assert(tagOptions().includes('Smoke tag'), 'New tag should appear in the track filter.');
      document.querySelector('#rename-library-tag').click();
      document.querySelector('#rename-tag-name').value = 'Renamed smoke tag';
      tagSubmit();
      await until(() => document.querySelector('#library-tag')?.value === 'Renamed smoke tag', 'Renamed tag did not appear in the manager');
      assert(!tagOptions().includes('Smoke tag') && tagOptions().includes('Renamed smoke tag'), 'The filter should show the renamed tag.');
      document.querySelector('#remove-library-tag').click();
      assert(document.querySelector('#dialog-title').textContent === 'Remove tag', 'Removal should ask for confirmation.');
      tagSubmit();
      await until(() => document.querySelector('#dialog-title').textContent === 'Manage tags', 'Removing the tag did not return to the manager');
      assert(!tagOptions().includes('Renamed smoke tag'), 'Removed tag should disappear from the filter.');
      document.querySelector('#dialog [data-close]').click();
      assert(document.querySelector('#inspector').hidden && document.querySelector('#prep-deck').classList.contains('is-idle'),
        'The list should use the available space before a track is selected.');
      assert(document.querySelectorAll('#maintenance [data-view]').length === 2,
        'The maintenance section should only list library health views.');
      const prepFilter = document.querySelector('#quick-filters');
      prepFilter.value = 'nocues';
      prepFilter.dispatchEvent(new Event('change'));
      assert(document.querySelectorAll('#tracks tr[data-id]').length === tracks.filter(track => !track.cues?.length).length,
        'The prep status selector should filter the track list.');
      const clearFilters = document.querySelector('#clear-filters');
      assert(!clearFilters.hidden, 'Active prep filters should show a clear action.');
      clearFilters.click();
      await until(() => prepFilter.value === 'all' && clearFilters.hidden &&
        document.querySelectorAll('#tracks tr[data-id]').length === tracks.length,
      'Clearing filters should restore all tracks and reset the prep selector');
      const selectAll = document.querySelector('#select-all');
      const collection = document.querySelector('#main-canvas');
      const selectAllKey = () => new KeyboardEvent('keydown', { key: 'a', metaKey: true, bubbles: true, cancelable: true });
      const trackShortcut = selectAllKey();
      collection.dispatchEvent(trackShortcut);
      assert(trackShortcut.defaultPrevented && selectAll.checked, 'Command+A should select the visible tracks.');
      assert(document.querySelectorAll('#tracks input[data-check]:checked').length === 10, 'Command+A missed a track.');
      document.querySelector('#selection-actions').click();
      assert(document.querySelector('#cmd-category').value === 'Selected tracks' &&
        document.querySelector('#cmd-results [data-command=rekordbox-sync]'),
      'Selected tracks should open the command finder with the contextual Rekordbox command.');
      document.querySelector('#cmd-results [data-command=rekordbox-sync]').click();
      assert(document.querySelector('#rekordbox-sync-path') &&
        document.querySelector('#dialog select[name=scope]').value === 'selection',
      'The selected-tracks Rekordbox command should preselect the checked tracks.');
      document.querySelector('#dialog [data-close]').click();
      await until(() => !document.querySelector('#selection-actions').disabled,
        'The selected-tracks command button did not become available.');
      document.querySelector('#selection-actions').click();
      document.querySelector('#cmd-results [data-command=copy-song-titles]').click();
      await until(() => document.querySelector('#toast').textContent === 'Copied 10 song titles',
        'Copying selected song titles did not succeed');
      assert(selectAll.checked, 'Copying song titles should keep the selection.');
      selectAll.click();

      const search = document.querySelector('#search');
      search.value = 'zz-no-matching-track';
      search.dispatchEvent(new Event('input'));
      assert(document.querySelectorAll('#tracks tr[data-id]').length === 0, 'A nonmatching search should filter out all tracks.');
      search.value = tracks[0].title;
      search.dispatchEvent(new Event('input'));
      assert(document.querySelector(`#tracks tr[data-id="${tracks[0].id}"]`), 'Editing the search should show the matching track.');
      clearFilters.click();
      search.focus();
      search.value = 'Test search';
      search.setSelectionRange(1, 1);
      assert(search.dispatchEvent(selectAllKey()), 'Command+A should keep native text selection in search.');
      window.dispatchEvent(new Event('openlib:select-all'));
      assert(search.selectionStart === 0 && search.selectionEnd === search.value.length && !selectAll.checked,
        'The desktop Select All action should select the focused search text.');
      search.value = '';
      search.blur();
      window.dispatchEvent(new Event('openlib:select-all'));
      assert(selectAll.checked, 'The desktop Select All menu action should select tracks outside a text field.');
      selectAll.click();

      const sendPointerDown = (target, point = {}) => target.dispatchEvent(
        new PointerEvent('pointerdown', { bubbles: true, isPrimary: true, ...point }),
      );
      sendPointerDown(document.querySelector('#playing-title'));
      const deckShortcut = selectAllKey();
      document.body.dispatchEvent(deckShortcut);
      assert(deckShortcut.defaultPrevented && !selectAll.checked, 'Command+A on the deck should not select page text or tracks.');

      document.querySelector('#table-columns-btn').click();
      const popup = document.querySelector('#dialog');
      assert(popup.open, 'The columns dialog did not open.');
      const clickBackdrop = () => popup.dispatchEvent(new MouseEvent('click', {
        bubbles: true, clientX: 0, clientY: 0,
      }));
      sendPointerDown(popup.querySelector('header'));
      clickBackdrop();
      assert(popup.open, 'Dragging out of a dialog should keep it open.');
      popup.addEventListener('cancel', event => event.preventDefault(), { once: true });
      sendPointerDown(popup, { clientX: 0, clientY: 0 });
      clickBackdrop();
      assert(popup.open, 'Clicking the backdrop should honor a dialog cancel guard.');
      sendPointerDown(popup, { clientX: 0, clientY: 0 });
      clickBackdrop();
      assert(!popup.open, 'Clicking the dialog backdrop should close it.');

      await until(async () => {
        const { tracks } = await openlib.run('state');
        const track = tracks.find(track => track.peaks?.length > 0);
        if (!track) return false;
        assert(!Object.hasOwn(track, 'energy'), 'Analysis should not add an energy score.');
        const workspace = await openlib.run('workspaceState');
        const summary = workspace.tracks.find(item => item.id === track.id);
        const overviews = await openlib.run('getTrackOverviews', { ids: [track.id] });
        assert(summary.hasPeaks && !Object.hasOwn(summary, 'peaks') && overviews[track.id].length === track.peaks.length,
          'The workspace should load track overviews on demand.');
        const detail = await openlib.run('getWaveform', {id: track.id});
        return detail.binsPerSecond === 100 && atob(detail.samples).length > 400;
      }, 'Background analysis did not produce a waveform');

      const keyColumn = document.querySelector('#track-head-row [data-key="key"]');
      const keyHandle = keyColumn.querySelector('.track-column-resize');
      const layoutKey = 'openlib.trackTable.v1';
      const storedLayout = localStorage.getItem(layoutKey);
      const trackList = document.querySelector('#track-list');
      const originalListWidth = trackList.style.width;
      try {
        const width = keyColumn.getBoundingClientRect().width;
        const key = width > 800 ? 'ArrowLeft' : 'ArrowRight';
        keyHandle.dispatchEvent(new KeyboardEvent('keydown', { key, shiftKey: true, bubbles: true }));
        const revised = keyColumn.getBoundingClientRect().width;
        assert(Math.abs(revised - width) >= 20, 'The key column did not resize.');
        assert(JSON.parse(localStorage.getItem(layoutKey)).widths.key === Math.round(revised), 'The key column width did not persist.');
        const badge = document.querySelector('#tracks [data-column="key"] .key-badge');
        badge.textContent = 'A-flat major';
        assert(badge.getBoundingClientRect().right < badge.parentElement.getBoundingClientRect().right,
          'A long key badge should stay inside its column.');
        const titleHandle = document.querySelector('[data-key="title"] .track-column-resize');
        titleHandle.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
        assert(JSON.parse(localStorage.getItem(layoutKey)).widths.title, 'Title should have a saved width.');
        trackList.style.width = '1800px';
        const trackTable = document.querySelector('#track-table');
        assert(trackTable.getBoundingClientRect().width >= trackList.clientWidth - 14,
          'The table should fill a wider window after the title column is resized.');
        trackList.style.width = '400px';
        assert(trackList.scrollWidth > trackList.clientWidth,
          'The table should scroll horizontally when its columns exceed the available width.');
      } finally {
        trackList.style.width = originalListWidth;
        if (storedLayout === null) localStorage.removeItem(layoutKey);
        else localStorage.setItem(layoutKey, storedLayout);
      }

      const artwork = new Image();
      artwork.src = openlib.coverURL(tracks[0].id);
      await until(() => artwork.complete && artwork.naturalWidth > 0, 'Cover route did not render');
      const firstPlay = document.querySelector('#tracks [data-play]');
      const track = tracks.find(track => track.id === firstPlay.dataset.play);
      firstPlay.click();
      const player = document.querySelector('#audio');
      await until(() => !player.paused && player.currentTime > 0, 'The native player did not start');
      const trackForm = () => document.querySelector('#track-form');
      const inspector = document.querySelector('#inspector');
      assert(!inspector.hidden && trackForm()?.dataset.trackId === track.id, 'Play should show details for the playing track.');
      await until(() => document.querySelector('#inspector-audio-specs')?.textContent === 'WAV (PCM) · 16-bit · 22.05 kHz',
        'Track details should show the audio file’s source specs');
      inspector.querySelector('[data-ui=spectrogram]').click();
      await until(() => {
        const chart = document.querySelector('.spectrogram canvas');
        if (!chart) return false;
        const bounds = chart.getBoundingClientRect();
        if (getComputedStyle(chart.closest('dialog')).opacity !== '1' ||
          document.elementFromPoint(bounds.left + bounds.width / 2, bounds.top + bounds.height / 2) !== chart) return false;
        const rgba = chart.getContext('2d').getImageData(0, 0, chart.width, chart.height).data;
        return rgba.some((level, offset) => offset % 4 === 0 && level > 40);
      }, 'Spectrogram did not show frequency content');
      assert(document.querySelector('.spectrogram-frequencies span').textContent.includes('kHz'),
        'Spectrogram should label the frequency axis.');
      assert(document.querySelector('#spectrogram-track-specs').textContent === 'WAV (PCM) · 16-bit · 22.05 kHz',
        'Spectrogram should show file specs beside the track title.');
      const plot = document.querySelector('.spectrogram canvas');
      const plotBounds = plot.getBoundingClientRect();
      const dialogBounds = plot.closest('dialog').getBoundingClientRect();
      plot.dispatchEvent(new PointerEvent('pointermove', {
        clientX: plotBounds.left + plotBounds.width / 2,
        clientY: plotBounds.top + plotBounds.height / 2,
      }));
      assert(document.querySelector('.spectrogram-position').textContent.includes('kHz'),
        'Hovering should show the frequency readout.');
      assert(plot.getBoundingClientRect().top === plotBounds.top &&
        plot.closest('dialog').getBoundingClientRect().height === dialogBounds.height,
        'The hover readout should leave the plot and dialog in place.');
      plot.dispatchEvent(new PointerEvent('pointerleave'));
      assert(document.querySelector('.spectrogram-position').textContent === '' &&
        plot.getBoundingClientRect().top === plotBounds.top,
        'Clearing the hover readout should leave the plot in place.');
      document.querySelector('#dialog [data-close]').click();
      player.pause();
      inspector.querySelector('[data-ui=hide-inspector]').click();
      await until(() => inspector.hidden, 'Track details did not close before testing the double-click');
      const titleButton = document.querySelector(`#tracks [data-inspect="${track.id}"]`);
      titleButton.click();
      assert(titleButton.isConnected, 'The first click should preserve the track title for a double-click.');
      titleButton.click();
      const doubleClickTitle = () => titleButton.dispatchEvent(new MouseEvent('dblclick', { bubbles: true, detail: 2 }));
      doubleClickTitle();
      await until(() => !player.paused && !inspector.hidden && trackForm()?.dataset.trackId === track.id,
        'Double-clicking the title did not play the track and show its details');
      doubleClickTitle();
      await delay(100);
      assert(!player.paused, 'Double-clicking the playing track should keep it playing.');

      const menuTrigger = document.querySelector(`#tracks [data-inspect="${track.id}"]`);
      menuTrigger.focus();
      menuTrigger.dispatchEvent(new KeyboardEvent('keydown', { key: 'F10', shiftKey: true, bubbles: true, cancelable: true }));
      const trackMenu = document.querySelector('#context-menu');
      const trackMenuItems = () => trackMenu.querySelectorAll('[role=menuitem]');
      await until(() => !trackMenu.hidden && document.activeElement === trackMenuItems()[0],
        'The track context menu should focus its first action');
      const pressMenuKey = key => document.activeElement.dispatchEvent(new KeyboardEvent('keydown', {
        key, bubbles: true, cancelable: true,
      }));
      pressMenuKey('ArrowDown');
      assert(document.activeElement === trackMenuItems()[1], 'Arrow Down should move to the next track action.');
      pressMenuKey('Escape');
      assert(trackMenu.hidden && document.activeElement.dataset.inspect === track.id,
        'Closing the track context menu should return focus to the track.');

      const star = number => inspector.querySelector(`[data-rating-set="${number}"]`);
      star(4).click();
      await until(() => star(4).getAttribute('aria-checked') === 'true', 'Four-star rating did not save');
      assert(star(4).textContent === '★' && star(5).textContent === '☆', 'Four stars should leave an outline for the fifth star.');
      star(5).click();
      await until(() => star(5).getAttribute('aria-checked') === 'true', 'Five-star rating did not save');
      assert(star(5).textContent === '★', 'Five stars should fill the fifth star.');
      star(5).click();
      assert((await openlib.run('getTrack', { id: track.id })).rating === 5,
        'Clicking the selected star should keep the saved rating.');
      player.currentTime = 7;
      await until(() => !player.seeking && player.currentTime >= 7, 'The native player did not seek');
      player.pause();
      const deck = document.querySelector('#prep-deck').getBoundingClientRect();
      const waveformRect = document.querySelector('#waveform-wrap').getBoundingClientRect();
      assert(waveformRect.width > deck.width * 0.9 && waveformRect.height >= 42,
        'The waveform should span the deck on a dedicated row.');
      assert(document.querySelector('.deck-cues').getBoundingClientRect().bottom <= deck.bottom,
        'The cue bank should fit within the main deck.');
      const editor = name => document.querySelector(`#precision-${name}`);
      const openEditor = document.querySelector('#open-precision');
      const panel = editor('editor');
      const cueBank = document.querySelector('.deck-cues');
      openEditor.click();
      assert(!panel.hidden && openEditor.getAttribute('aria-expanded') === 'true', 'The waveform editor did not expand.');
      assert(!document.querySelector('#waveform-wrap').getBoundingClientRect().width,
        'The editor should replace the deck overview.');
      assert(document.querySelectorAll('#prep-deck [role="group"][aria-label="Hot cue slots 1 to 8"]').length === 1,
        'The editor should share one hot cue bank with the deck.');
      assert(panel.previousElementSibling === cueBank, 'The editor should sit below the deck cue controls.');
      assert(!document.querySelector('dialog[open]'), 'Opening the waveform editor should keep the deck interactive.');
      const detail = editor('detail');
      const overview = editor('overview');
      await until(() => {
        const pixel = overview.getContext('2d').getImageData(overview.width / 2, overview.height / 2, 1, 1);
        return pixel.data[3] === 255;
      }, 'The waveform lanes did not render');
      assert(detail.getBoundingClientRect().height > overview.getBoundingClientRect().height, 'The detail lane should be larger.');
      assert(panel.getBoundingClientRect().top >= cueBank.getBoundingClientRect().bottom, 'The panel should lay out below the deck cue controls.');
      assert(!editor('grid-legend').hidden, 'The beatgrid legend should show bars and beats.');
      const gridY = Math.floor(24 * detail.height / detail.getBoundingClientRect().height);
      const gridPixels = detail.getContext('2d').getImageData(0, gridY, detail.width, 1).data;
      const gridHas = (red, green, blue) => {
        for (let offset = 0; offset < gridPixels.length; offset += 4) {
          if (Math.abs(gridPixels[offset] - red) < 14 && Math.abs(gridPixels[offset + 1] - green) < 14 &&
              Math.abs(gridPixels[offset + 2] - blue) < 14) return true;
        }
        return false;
      };
      assert(gridHas(246, 186, 99) && gridHas(165, 183, 206), 'Bars and beats should render in distinct colors.');
      const settings = panel.querySelector('.precision-settings');
      settings.open = true;
      cueBank.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, isPrimary: true }));
      assert(!settings.open, 'Clicking outside the waveform options should close them.');

      const start = player.currentTime;
      document.querySelector('#play').click();
      await until(() => !player.paused && player.currentTime > start + .1, 'Playback failed with the editor expanded');
      player.pause();
      await until(() => player.paused, 'The deck did not pause');

      await until(() => !editor('analysis').textContent, 'The selected track did not load its detailed waveform');
      const palette = editor('color');
      const paletteKey = 'openlib.waveformColor';
      const storedPalette = localStorage.getItem(paletteKey);
      const oldPalette = palette.value;
      const setPalette = value => {
        palette.value = value;
        palette.dispatchEvent(new Event('change'));
      };
      const nextPaint = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      try {
        setPalette('red-amber');
        await nextPaint();
        const rgbWaveform = overview.toDataURL();
        setPalette('blue-orange');
        await nextPaint();
        assert(overview.toDataURL() !== rgbWaveform, 'The 3-band palette did not update the overview.');
        assert(localStorage.getItem(paletteKey) === 'blue-orange', 'The waveform palette did not persist.');
      } finally {
        setPalette(oldPalette);
        if (storedPalette === null) localStorage.removeItem(paletteKey);
        else localStorage.setItem(paletteKey, storedPalette);
      }

      // Synthetic pointer events exercise the scrub mapping without an active system pointer.
      const seekWithPointer = async (canvas, ...fractions) => {
        const { left, width } = canvas.getBoundingClientRect();
        const capture = canvas.setPointerCapture;
        canvas.setPointerCapture = () => {};
        try {
          const send = (type, fraction) => canvas.dispatchEvent(new PointerEvent(
            type, { pointerId: 1, clientX: left + width * fraction },
          ));
          const time = player.currentTime;
          const position = editor('position').textContent;
          send('pointerdown', fractions[0]);
          if (canvas === detail) assert(player.paused, 'The detail drag should pause playback.');
          for (const fraction of fractions.slice(1, -1)) send('pointermove', fraction);
          await until(() => editor('position').textContent !== position, 'The waveform did not preview the scrub');
          if (canvas === overview) {
            assert(player.currentTime === time && !player.seeking, 'The overview should seek on release.');
          } else {
            await until(() => player.currentTime < time - .1, 'Detail scrubbing should move the media position before release');
          }
          send('pointerup', fractions.at(-1));
        } finally {
          canvas.setPointerCapture = capture;
        }
      };
      const at = time => !player.seeking && Math.abs(player.currentTime - time) < .00075;
      await seekWithPointer(overview, .25, .5);
      const midpoint = Math.round(player.duration * 500) / 1000;
      await until(() => at(midpoint), 'The overview did not seek to the final pointer position');
      await seekWithPointer(detail, .5, .55, .625);
      await until(() => at(midpoint - .5), 'The zoomed waveform did not scrub under the playhead');
      assert(player.paused, 'Scrubbing an already-paused track should keep it paused.');
      await player.play();
      await seekWithPointer(detail, .5, .55, .625);
      await until(() => !player.paused, 'The deck did not resume after scrubbing');
      player.pause();


      editor('seconds').value = '7.123';
      editor('seconds').dispatchEvent(new Event('input'));
      editor('go').click();
      await until(() => at(7.123), 'Millisecond seek failed');
      detail.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', shiftKey: true, bubbles: true }));
      await until(() => at(7.124), 'Millisecond nudge failed');
      const savedCue = async () => {
        const { tracks } = await openlib.run('state');
        return tracks.find(item => item.id === track.id).cues.find(cue => cue.slot === 1);
      };
      const snap = document.querySelector('#quantize');
      const cuePad = () => cueBank.querySelector('[data-cue-pad="1"]');
      if (snap.getAttribute('aria-pressed') === 'true') snap.click();
      cuePad().click();
      await until(async () => (await savedCue())?.time === 7.124, 'The shared pad did not save an exact cue.');

      snap.click();
      editor('seconds').value = '8.201';
      editor('seconds').dispatchEvent(new Event('input'));
      editor('go').click();
      await until(() => at(8.201), 'The seek did not move the playhead before editing the cue');
      const beat = 60 / track.bpm;
      const snapped = Math.round(Math.round(8.201 / beat) * beat * 1000) / 1000;
      cuePad().dispatchEvent(new MouseEvent('click', { bubbles: true, shiftKey: true }));
      await until(async () => (await savedCue()).time === snapped, 'The shared pad did not move the cue to the snapped time');
      editor('close').click();
      assert(panel.hidden && openEditor.getAttribute('aria-expanded') === 'false', 'The waveform editor did not collapse.');
      assert(openEditor.textContent === 'Edit cues & grid', 'The deck should expose a cue and grid editing action.');

      const compactSeek = document.querySelector('#seek');
      const scrubCompact = time => {
        compactSeek.value = String(time);
        compactSeek.dispatchEvent(new Event('input'));
      };
      scrubCompact(6.25);
      await until(() => at(6.25), 'The compact waveform did not seek during the drag');
      scrubCompact(4.5);
      scrubCompact(5.5);
      compactSeek.value = '6.125';
      compactSeek.dispatchEvent(new Event('change'));
      await until(() => at(6.125), 'The compact waveform did not seek to the release position');
      await delay(200);
      assert(at(6.125), 'A pending scrub should not override the release position.');

      const history = await openlib.run('playHistory');
      assert(history.length === 1, 'Playback should update the catalog history.');

      document.querySelector('#deck-focus').click();
      await until(() => trackForm()?.dataset.trackId === track.id, 'Track details did not open');
      const draftKey = `openlib.metadataDraft.v1.${openlib.draftScope}.${track.id}`;
      const editComment = value => {
        const comment = trackForm().elements.comment;
        comment.value = value;
        comment.dispatchEvent(new Event('input', { bubbles: true }));
      };
      editComment('Saved automatically');
      assert(JSON.parse(localStorage.getItem(draftKey)).values.comment === 'Saved automatically',
        'Typing should save a recoverable draft immediately.');
      await until(async () => (await openlib.run('getTrack', { id: track.id })).comment === 'Saved automatically',
        'Metadata should persist while track details stay open.');
      await until(() => !localStorage.getItem(draftKey), 'A committed draft should leave recovery storage.');
      const nextTrack = document.querySelector('#tracks tr.playing + tr')?.dataset.id;
      assert(nextTrack, 'The demo should have another track to play.');
      trackForm().elements.title.value = '';
      document.querySelector('#next').click();
      await until(() => document.querySelector('#toast').textContent.includes('Check the title'), 'An invalid draft should block Next');
      assert(trackForm().dataset.trackId === track.id, 'Next should keep details open when metadata is invalid.');
      trackForm().elements.title.value = track.title;
      const album = trackForm().elements.album;
      album.value = 'Saved on Next';
      album.focus();
      const stepTrackShortcut = (key, target) => {
        const event = new KeyboardEvent('keydown', {
          key, metaKey: true, altKey: true, bubbles: true, cancelable: true,
        });
        target.dispatchEvent(event);
        assert(event.defaultPrevented, 'The track shortcut should prevent the default arrow action.');
      };
      stepTrackShortcut('ArrowDown', album);
      await until(() => !player.paused && trackForm()?.dataset.trackId === nextTrack && !document.querySelector('#inspector').hidden,
        'Next did not play and show the next track');
      assert(inspector.scrollWidth <= inspector.clientWidth + 1,
        'Track details should fit the inspector without horizontal scrolling.');
      const savedBeforeNext = await openlib.run('getTrack', { id: track.id });
      assert(savedBeforeNext.album === 'Saved on Next', 'Next should save changed metadata before leaving.');

      trackForm().elements.comment.value = 'Saved on close';
      document.querySelector('#inspector [data-ui=hide-inspector]').click();
      await until(() => document.querySelector('#inspector').hidden, 'Track details did not close');
      const savedBeforeClose = await openlib.run('getTrack', { id: nextTrack });
      assert(savedBeforeClose.comment === 'Saved on close', 'Closing details should save changed metadata.');
      stepTrackShortcut('ArrowUp', document.body);
      await until(() => !player.paused && trackForm()?.dataset.trackId === track.id && !document.querySelector('#inspector').hidden,
        'The Previous shortcut did not play the previous track and reopen details');

      trackForm().elements.comment.value = 'Saved on quit';
      await window.openlibSaveDraft();
      assert((await openlib.run('getTrack', { id: track.id })).comment === 'Saved on quit',
        'The quit handler should store the active draft.');

      document.querySelector('#tracks input[data-check]').click();
      document.querySelector('#new-playlist').click();
      document.querySelector('#dialog input[name=name]').value = 'Delete from sidebar';
      tagSubmit();
      await until(() => document.querySelector('#collection-title').textContent === 'Delete from sidebar',
        'The test playlist did not open');
      document.querySelector('#sidebar [data-view="tracks"]').click();
      await until(() => document.querySelector('#collection-title').textContent === 'All tracks',
        'The collection did not reopen');
      const findTestPlaylist = () => [...document.querySelectorAll('#playlists [data-view^="playlist:"]')]
        .find(button => button.querySelector('.nav-label').textContent === 'Delete from sidebar');
      const playlistButton = findTestPlaylist();
      playlistButton.querySelector('.nav-label').dispatchEvent(new MouseEvent('contextmenu', {
        bubbles: true, cancelable: true, clientX: 100, clientY: 200,
      }));
      const deleteItem = () => document.querySelector('#context-menu [role=menuitem]');
      assert(deleteItem()?.textContent === 'Delete playlist' && document.activeElement === deleteItem(),
        'Right-clicking a playlist should offer deletion');
      deleteItem().click();
      assert(document.querySelector('#dialog-body').textContent.includes('“Delete from sidebar”'),
        'Deletion should name the right-clicked playlist');
      document.querySelector('#dialog [data-close]').click();
      await until(() => document.activeElement === playlistButton, 'Canceling deletion should return to the playlist button');
      playlistButton.dispatchEvent(new KeyboardEvent('keydown', { key: 'F10', shiftKey: true, bubbles: true, cancelable: true }));
      deleteItem().click();
      tagSubmit();
      await until(() => !findTestPlaylist(), 'The confirmed deletion did not remove the playlist');
      assert((await openlib.run('state')).tracks.length === tracks.length, 'Deleting a playlist should keep its tracks');

      await openlib.run('importLibraryData', { tracks: Array.from({ length: 220 }, (_, index) => ({
        path: `${track.path}.window-test-${index}.wav`, title: `Window track ${index + 1}`,
      })) });
      document.querySelector('#sidebar [data-view="tracks"]').click();
      const list = document.querySelector('#track-list');
      const table = document.querySelector('#track-table');
      await until(() => table.getAttribute('aria-rowcount') === '231', 'Large collection did not render');
      assert(table.querySelectorAll('tr[data-id]').length < 100, 'The table should only build rows near the viewport.');
      selectAll.click();
      list.scrollTop = list.scrollHeight;
      await until(() => table.querySelector('[aria-rowindex="231"]'), 'Scrolling did not render the last track');
      assert(table.querySelector('[aria-rowindex="231"] input').checked && selectAll.checked,
        'Select All should include tracks outside the viewport.');
      selectAll.click();

      document.querySelector('#quick-export').click();
      document.querySelector('#dialog-actions [type=submit]').click();
      await until(() => document.querySelector('#dialog-title').textContent === 'Export to Rekordbox XML',
        'Rekordbox export preview did not open');
      assert(document.querySelector('#dialog-body').textContent.includes('220 audio files could not be found'),
        'The export preview should report missing audio before the file picker opens.');

      window.ipc.postMessage(JSON.stringify({kind: 'smokeReport'}));
    } catch (error) {
      window.ipc.postMessage(JSON.stringify({kind: 'smokeReport', error: String(error)}));
    }
  }, {once: true});
})();
