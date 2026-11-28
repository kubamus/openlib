(() => {
  const byId = name => document.getElementById(`precision-${name}`);
  const clamp = (value, low, high) => Math.max(low, Math.min(high, value));
  const roundTime = time => Math.round(time * 1000) / 1000;
  const timestamp = time => {
    const ms = Math.round(time * 1000);
    return `${Math.floor(ms / 60000)}:${String(Math.floor(ms / 1000) % 60).padStart(2, '0')}.${String(ms % 1000).padStart(3, '0')}`;
  };

  const palettes = {
    blue: ['#73befd', '#3670a0'],
    rgb: ['#99adbd', '#5f7386'],
    mono: ['#d7e0ea', '#677789'],
  };
  const colorKey = 'openlib.waveformColor';
  const binCount = waveform => (waveform?.samples?.length || 0) / 4;

  function waveformSample(track, waveform, start, end, duration) {
    const count = binCount(waveform);
    if (count && waveform.binsPerSecond > 0) {
      const { samples, binsPerSecond } = waveform;
      if (start >= count / binsPerSecond) return [0, 0, 0, 0];
      const first = clamp(Math.floor(start * binsPerSecond), 0, count - 1);
      const last = clamp(Math.ceil(end * binsPerSecond), first + 1, count);
      let peak = 0;
      let low = 0;
      let mid = 0;
      let high = 0;
      for (let i = first * 4; i < last * 4; i += 4) {
        peak = Math.max(peak, samples[i]);
        low = Math.max(low, samples[i + 1]);
        mid = Math.max(mid, samples[i + 2]);
        high = Math.max(high, samples[i + 3]);
      }
      return [peak / 255, low, mid, high];
    }

    const peaks = track?.peaks;
    if (!peaks?.length || !duration) return [0, 0, 0, 0];
    const first = clamp(Math.floor(start * peaks.length / duration), 0, peaks.length - 1);
    const last = clamp(Math.ceil(end * peaks.length / duration), first + 1, peaks.length);
    let peak = 0;
    for (let index = first; index < last; index++) peak = Math.max(peak, Number(peaks[index]) || 0);
    return [clamp(peak, 0, 1), 0, 0, 0];
  }

  function waveColor(palette, played, bands) {
    const [, low, mid, high] = bands;
    const strongest = Math.max(low, mid, high);
    if (palette !== 'rgb' || !strongest) return palettes[palette][played ? 0 : 1];
    const factor = (played ? 223 : 163) / strongest;
    return `rgb(${Math.round(32 + low * factor)}, ${Math.round(32 + mid * factor)}, ${Math.round(32 + high * factor)})`;
  }

  function gridSegments(track) {
    const markers = (track?.grid || [])
      .filter(marker => Number.isFinite(Number(marker.time)) && Number.isFinite(Number(marker.bpm)) && Number(marker.bpm) > 0)
      .sort((a, b) => Number(a.time) - Number(b.time));
    if (!markers.length) return [];
    let previous = null;
    return markers.map(marker => {
      const start = Number(marker.time);
      const length = 60 / Number(marker.bpm);
      const nearby = previous ? Math.round((start - previous.start) / previous.length) + previous.offset : 0;
      // Preserve imported beat-in-bar values at tempo changes.
      const beat = Number(marker.beat);
      const offset = Number.isInteger(beat) && beat >= 1 && beat <= 4
        ? (previous ? Math.round((nearby - (beat - 1)) / 4) * 4 : 0) + beat - 1
        : nearby;
      previous = { start, length, offset };
      return previous;
    });
  }

  function paintGrid(ctx, width, height, segments, left, span) {
    ctx.font = '11px ui-monospace, monospace';
    ctx.textAlign = 'left';
    ctx.textBaseline = 'top';
    const right = left + span;
    const px = width / span;
    for (let index = 0; index < segments.length; index++) {
      const { start, length, offset } = segments[index];
      const from = index === 0 ? left : Math.max(left, start);
      const to = Math.min(right, segments[index + 1]?.start ?? right);
      if (from >= to) continue;

      const beatPixels = length * px;
      const labelEvery = Math.max(1, Math.ceil(34 / (beatPixels * 4)));
      const increment = beatPixels < 7 ? 4 * labelEvery : 1;
      const first = Math.ceil((from - start) / length - 1e-8);
      const beat = Math.ceil((first + offset) / increment) * increment - offset;
      for (let step = beat; start + step * length < to - 1e-8; step += increment) {
        const ordinal = step + offset;
        const downbeat = ordinal % 4 === 0;
        const x = Math.round((start + step * length - left) * px);
        ctx.fillStyle = downbeat ? '#677f9b' : '#28384a';
        ctx.fillRect(x, 16, 1, height - 16);
        if (downbeat && (ordinal / 4) % labelEvery === 0) {
          ctx.fillStyle = '#c0d2e6';
          ctx.fillText(String(Math.floor(ordinal / 4) + 1), x + 4, 3);
        } else if (!downbeat && beatPixels >= 33) {
          ctx.fillStyle = '#879fb9';
          const beatInBar = ((ordinal % 4 + 4) % 4) + 1;
          ctx.fillText(`${Math.floor(ordinal / 4) + 1}.${beatInBar}`, x + 4, 3);
        }
      }
    }
  }

  window.createPrecisionDeck = function ({
    seek, cueColor, setDownbeat, editGrid, setCue, editCue, togglePlayback, onColorChange, readTime,
  }) {
    const dialog = byId('editor');
    const open = document.getElementById('open-precision');
    const detail = byId('detail');
    const overview = byId('overview');
    const zoom = byId('zoom');
    const color = byId('color');
    const snap = byId('snap');
    const slotSelect = byId('slot');
    const seconds = byId('seconds');
    const jump = byId('jump');
    const editCueButton = byId('edit-cue');
    const place = byId('set');
    const downbeat = byId('downbeat');
    const editGridButton = byId('edit-grid');
    const status = byId('status');
    const play = byId('play');
    const follow = byId('follow');
    const grid = byId('grid');
    const back = byId('back');
    const forward = byId('forward');
    const saved = localStorage.getItem(colorKey);
    color.value = Object.hasOwn(palettes, saved) ? saved : 'blue';
    editGridButton.hidden = !editGrid;

    let state = {};
    let segments = [];
    let left = 0;
    let drag = null;
    let dirtyTime = false;
    let busy = false;
    let frame;
    let lastPaint = 0;
    let lastCues;
    let lastGrid;
    let refreshZoom = true;
    const waveCache = new WeakMap();

    function deckTime() {
      const time = readTime?.();
      return Number.isFinite(time) ? clamp(time, 0, state.duration) : state.current;
    }

    function span() {
      return Math.min(Number(zoom.value) || state.duration, state.duration);
    }

    function center(time) {
      left = clamp(time - span() / 2, 0, state.duration - span());
    }

    function options(track) {
      const cueList = track?.cues;
      const selected = slotSelect.value || '0';
      const found = Array.from({ length: 8 }, (_, slot) => (
        (cueList || []).find(cue => cue.slot === slot)
      ));
      slotSelect.replaceChildren(...found.map((cue, slot) => (
        new Option(cue ? `${slot + 1} · ${cue.name || 'Cue'}` : `${slot + 1} · Empty`, slot)
      )));
      slotSelect.value = selected;
    }

    function selectedCueIndex() {
      return (state.track?.cues || []).findIndex(cue => cue.slot === Number(slotSelect.value));
    }

    function updateCueControls() {
      const existing = selectedCueIndex() >= 0;
      snap.disabled = !segments.length;
      const exact = !snap.checked || snap.disabled;
      jump.disabled = !existing || busy;
      editCueButton.hidden = !editCue || !existing;
      editCueButton.disabled = busy;
      place.disabled = !state.duration || busy;
      place.textContent = `${existing ? 'Move' : 'Set'} ${exact ? 'exact' : 'snapped'} cue`;
    }

    function paint(canvas, from, size, detailed, current) {
      const { width, height } = canvas.getBoundingClientRect();
      if (!width || !height || !size) return;
      const scale = window.devicePixelRatio || 1;
      const pixelWidth = Math.round(width * scale);
      const pixelHeight = Math.round(height * scale);
      if (canvas.width !== pixelWidth) canvas.width = pixelWidth;
      if (canvas.height !== pixelHeight) canvas.height = pixelHeight;
      const ctx = canvas.getContext('2d');
      ctx.setTransform(scale, 0, 0, scale, 0, 0);
      ctx.clearRect(0, 0, width, height);

      const { track, duration, waveform } = state;
      const cap = detailed ? 17 : 0;
      const middle = (height + cap) / 2;
      const amplitude = (height - cap) / 2 - 3;
      const right = from + size;
      const pixels = width / size;
      const xAt = time => (time - from) * pixels;

      if (detailed && grid.checked) paintGrid(ctx, width, height, segments, from, size);
      ctx.fillStyle = '#29394b';
      ctx.fillRect(0, Math.floor(middle), width, 1);

      for (const [index, cue] of (track.cues || []).entries()) {
        if (cue.type !== 'loop' || Number(cue.end) < from || Number(cue.time) > right) continue;
        const color = cueColor(cue, index);
        const start = Math.max(0, xAt(Number(cue.time)));
        ctx.fillStyle = /^#[\da-f]{6}$/i.test(color) ? color + '36' : '#528fc336';
        ctx.fillRect(start, cap, Math.min(width, xAt(Number(cue.end))) - start, height - cap);
      }

      if (binCount(waveform) || track.peaks?.length) {
        const stride = detailed ? 1 : 2;
        let cache = waveCache.get(canvas);
        if (!cache || cache.from !== from || cache.size !== size || cache.width !== width || cache.duration !== duration ||
            cache.peaks !== track.peaks || cache.waveform !== waveform) {
          const samples = [];
          for (let x = 0; x < width; x += stride) {
            samples.push(waveformSample(track, waveform, from + x / pixels, from + (x + stride) / pixels, duration));
          }
          cache = { from, size, width, duration, peaks: track.peaks, waveform, samples };
          waveCache.set(canvas, cache);
        }
        for (let x = 0; x < width; x += stride) {
          const begin = from + x / pixels;
          const bands = cache.samples[x / stride];
          const half = Math.max(.5, bands[0] * amplitude);
          ctx.fillStyle = waveColor(color.value, begin <= current, bands);
          ctx.fillRect(x, middle - half, 1, 2 * half);
        }
      }

      if (!detailed) {
        // Show the window represented by the detailed waveform on the full-track strip.
        ctx.fillStyle = '#94c8f522';
        ctx.strokeStyle = '#94c8f5bb';
        const windowStart = xAt(left);
        const windowWidth = span() * pixels;
        ctx.fillRect(windowStart, 0, windowWidth, height);
        ctx.strokeRect(windowStart + .5, .5, Math.max(0, windowWidth - 1), height - 1);
      }
      for (const [index, cue] of (track.cues || []).entries()) {
        const time = Number(cue.time);
        if (time < from || time > right) continue;
        const x = clamp(Math.round(xAt(time)), 0, width - 1);
        ctx.fillStyle = cueColor(cue, index);
        ctx.fillRect(x, cap, 1, height - cap);
        if (!detailed) continue;
        const tagX = clamp(x, 0, width - 19);
        ctx.fillRect(tagX, height - 17, 19, 17);
        ctx.fillStyle = '#080d16';
        ctx.font = 'bold 11px sans-serif';
        ctx.textAlign = 'center';
        ctx.textBaseline = 'middle';
        ctx.fillText(Number.isInteger(cue.slot) ? cue.slot + 1 : 'M', tagX + 9.5, height - 8);
      }
      if (current >= from && current <= right) {
        const x = clamp(Math.round(xAt(current)), 0, width - 2);
        ctx.fillStyle = '#f8fcff';
        ctx.fillRect(x, 0, 2, height);
      }
    }

    function draw() {
      if (!dialog.open || !state.track || !state.duration) return;
      const current = deckTime();
      if (state.isPlaying && follow.checked && !drag) center(current);
      byId('position').textContent = timestamp(current);
      paint(detail, left, span(), true, current);
      paint(overview, 0, state.duration, false, current);
    }

    function scheduleDraw() {
      if (!dialog.open || frame) return;
      frame = requestAnimationFrame(now => {
        frame = undefined;
        const animate = Boolean(state.isPlaying && readTime);
        if (!animate || now - lastPaint >= 1000 / 32) {
          lastPaint = now;
          draw();
        }
        if (animate) scheduleDraw();
      });
    }

    function seekTo(time) {
      if (!state.track || !state.duration || !Number.isFinite(time)) return;
      const value = roundTime(clamp(time, 0, state.duration));
      dirtyTime = false;
      seconds.value = value.toFixed(3);
      seek(value);
    }

    function render(next) {
      const changed = state.track?.id !== next.track?.id;
      const durationChanged = state.duration !== next.duration;
      const gridChanged = changed || next.track?.grid !== lastGrid;
      state = next;
      open.disabled = !next.track;
      if (gridChanged) {
        lastGrid = next.track?.grid;
        segments = gridSegments(next.track);
      }
      if (!dialog.open) return;
      if (!next.track) {
        dialog.close();
        return;
      }

      if (changed || durationChanged || refreshZoom) {
        refreshZoom = false;
        center(next.current);
        dirtyTime = false;
        byId('track').textContent = [next.track.title || 'Untitled track', next.track.artist].filter(Boolean).join(' · ');
      } else if (follow.checked && !drag && (next.isPlaying || next.current < left || next.current > left + span())) {
        center(next.current);
      }
      if (changed || lastCues !== next.track.cues || !slotSelect.options.length) {
        lastCues = next.track.cues;
        options(next.track);
      }

      byId('position').textContent = timestamp(next.current);
      const time = roundTime(next.current).toFixed(3);
      seconds.max = String(roundTime(next.duration));
      if (!dirtyTime && document.activeElement !== seconds) seconds.value = time;
      for (const canvas of [detail, overview]) {
        canvas.setAttribute('aria-valuemax', String(roundTime(next.duration)));
        canvas.setAttribute('aria-valuenow', time);
        canvas.setAttribute('aria-valuetext', timestamp(next.current));
        canvas.setAttribute('aria-disabled', String(!next.duration));
      }
      back.disabled = !next.duration || left <= 0;
      forward.disabled = !next.duration || left >= next.duration - span();
      play.textContent = next.isPlaying ? 'Pause' : 'Play';
      downbeat.disabled = !next.duration || !setDownbeat || !segments.length && !(Number(next.track.bpm) > 0) || busy;
      editGridButton.disabled = busy;
      const hasPeaks = Boolean(next.track.peaks?.length);
      byId('analysis').textContent = !hasPeaks && !binCount(next.waveform)
        ? 'Waveform pending analysis'
        : !segments.length ? 'No beatgrid' : '';
      updateCueControls();
      scheduleDraw();
    }

    open.onclick = () => {
      if (!state.track) return;
      snap.checked = Boolean(state.quantize);
      follow.checked = true;
      dirtyTime = false;
      setStatus('');
      refreshZoom = true;
      open.focus();
      dialog.showModal();
      render(state);
      detail.focus();
    };
    byId('close').onclick = () => dialog.close();
    function setStatus(message, error = false) {
      status.textContent = message;
      status.classList.toggle('has-error', error);
    }
    const toggle = async () => {
      try {
        await togglePlayback?.();
      } catch (error) {
        setStatus(error.message, true);
      }
    };
    play.onclick = toggle;
    editGridButton.onclick = () => editGrid?.(state.track);
    zoom.onchange = () => { center(state.current); render(state); };
    grid.onchange = scheduleDraw;
    follow.onchange = () => {
      if (follow.checked) center(state.current);
      render(state);
    };
    color.onchange = () => {
      localStorage.setItem(colorKey, color.value);
      onColorChange?.();
      scheduleDraw();
    };
    const pan = direction => {
      if (!state.duration) return;
      follow.checked = false;
      left = clamp(left + span() * direction * .75, 0, state.duration - span());
      render(state);
    };
    back.onclick = () => pan(-1);
    forward.onclick = () => pan(1);

    seconds.oninput = () => { dirtyTime = true; };
    function enteredTime() {
      if (!seconds.value || !seconds.validity.valid || !Number.isFinite(seconds.valueAsNumber)) {
        setStatus('Enter a valid position within the track, in seconds.', true);
        seconds.focus();
        return null;
      }
      return seconds.valueAsNumber;
    }
    const seekEnteredTime = () => {
      const time = enteredTime();
      if (time === null) return;
      setStatus('');
      seekTo(time);
    };
    byId('go').onclick = seekEnteredTime;
    seconds.onkeydown = event => {
      if (event.key !== 'Enter') return;
      event.preventDefault();
      seekEnteredTime();
    };
    for (const button of dialog.querySelectorAll('[data-precision-nudge]')) {
      button.onclick = () => seekTo(deckTime() + Number(button.dataset.precisionNudge));
    }

    slotSelect.onchange = updateCueControls;
    snap.onchange = updateCueControls;
    jump.onclick = () => {
      const cue = state.track?.cues?.[selectedCueIndex()];
      if (cue) seekTo(Number(cue.time));
    };
    editCueButton.onclick = () => {
      const index = selectedCueIndex();
      if (index >= 0) editCue?.(state.track, Number(slotSelect.value), index);
    };
    const save = async (action, confirmation) => {
      if (busy) return;
      busy = true;
      setStatus('');
      render(state);
      try {
        await action();
        setStatus(confirmation());
      } catch (error) {
        setStatus(error.message, true);
      } finally {
        busy = false;
        render(state);
      }
    };
    place.onclick = () => {
      const index = selectedCueIndex();
      const slot = Number(slotSelect.value);
      const time = dirtyTime ? enteredTime() : deckTime();
      if (time === null) return;
      return save(() => setCue(state.track, slot, index < 0 ? null : index, time, {
        exact: !snap.checked || snap.disabled,
      }), () => {
        const cue = state.track?.cues?.find(item => item.slot === slot);
        return cue ? `Cue ${slot + 1} saved at ${timestamp(cue.time)}` : `Cue ${slot + 1} saved`;
      });
    };
    downbeat.onclick = () => {
      const time = dirtyTime ? enteredTime() : deckTime();
      if (time === null) return;
      return save(() => setDownbeat(state.track, time), () => `Beat 1 saved at ${timestamp(time)}`);
    };

    function scrub(event) {
      if (!drag || !state.duration) return;
      const { left: x, width } = event.currentTarget.getBoundingClientRect();
      const fraction = clamp((event.clientX - x) / width, 0, 1);
      const time = drag.start + fraction * drag.span;
      if (event.currentTarget === overview) center(time);
      seekTo(time);
    }
    for (const canvas of [detail, overview]) {
      canvas.addEventListener('pointerdown', event => {
        if (!state.duration || event.button !== 0 || drag) return;
        if (canvas === detail) drag = { id: event.pointerId, start: left, span: span() };
        else drag = { id: event.pointerId, start: 0, span: state.duration };
        canvas.setPointerCapture(event.pointerId);
        scrub(event);
      });
      canvas.addEventListener('pointermove', event => {
        if (drag?.id === event.pointerId) scrub(event);
      });
      canvas.addEventListener('lostpointercapture', event => {
        if (drag?.id === event.pointerId) drag = null;
      });
      canvas.addEventListener('keydown', event => {
        const step = event.shiftKey ? .001 : .01;
        const current = deckTime();
        const offset = {
          ArrowLeft: -step, ArrowRight: step, ArrowUp: step, ArrowDown: -step,
          Home: -current, End: state.duration - current,
        }[event.key];
        if (typeof offset !== 'number') return;
        event.preventDefault();
        seekTo(current + offset);
      });
    }
    dialog.addEventListener('keydown', event => {
      if (event.code === 'Space' && !event.repeat && !event.target.closest('button, input, select')) {
        event.preventDefault();
        toggle();
      }
    });
    const resize = new ResizeObserver(scheduleDraw);
    resize.observe(detail);
    resize.observe(overview);

    return {
      render,
      colorAt(track, fraction, peak, played, waveform) {
        const duration = Number(track?.duration) || Number(waveform?.duration) || 0;
        const at = fraction * duration;
        const bands = binCount(waveform) && color.value === 'rgb'
          ? waveformSample(track, waveform, at, at + .01, duration)
          : [peak, 0, 0, 0];
        return waveColor(color.value, played, bands);
      },
    };
  };
})();
