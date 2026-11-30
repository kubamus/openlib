(() => {
  const byId = name => document.getElementById(`precision-${name}`);
  const clamp = (value, low, high) => Math.max(low, Math.min(high, value));
  const roundTime = time => Math.round(time * 1000) / 1000;
  const timestamp = (time, decimals = 3) => {
    const ms = Math.round(time * 1000);
    const fraction = String(ms % 1000).padStart(3, '0').slice(0, decimals);
    return `${Math.floor(ms / 60000)}:${String(Math.floor(ms / 1000) % 60).padStart(2, '0')}${fraction ? '.' + fraction : ''}`;
  };

  const palettes = {
    'red-amber': { bands: [[220, 59, 51], [255, 170, 57], [168, 224, 255]] },
    rgb: { bands: [[244, 74, 69], [77, 221, 113], [78, 145, 255]] },
    'blue-orange': { stacked: true, bands: [[54, 112, 251], [255, 163, 38], [255, 243, 219]] },
    'lilac-cyan': { stacked: true, bands: [[176, 135, 255], [49, 213, 232], [241, 251, 255]] },
    blue: { solid: ['#69d5ee', '#387d9f'] },
    mono: { solid: ['#d7e0ea', '#677789'] },
  };
  const colorKey = 'openlib.waveformColor';
  const barColor = '#f6ba63';
  const beatColor = '#a5b7ce';
  const binCount = waveform => (waveform?.samples?.length || 0) / 4;

  function waveformSample(track, waveform, start, end, duration) {
    if (end <= 0 || start >= duration) return [0, 0, 0, 0];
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

  function waveColor(palette, played, sample) {
    const config = palettes[palette];
    if (config.solid) return config.solid[played ? 0 : 1];
    const [, low, mid, high] = sample;
    const bass = low * low;
    const middle = mid * mid;
    const treble = high * high;
    const sum = bass + middle + treble;
    if (!sum) return played ? '#9bb5cd' : '#5a7189';
    const [lows, mids, highs] = config.bands;
    const light = (played ? 1 : .72) / sum;
    return `rgb(${[0, 1, 2].map(channel => Math.round(
      (lows[channel] * bass + mids[channel] * middle + highs[channel] * treble) * light,
    )).join(',')})`;
  }

  function paintBands(ctx, sample, colors, x, width, center, half, detail) {
    const [, low, mid, high] = sample;
    if (detail) {
      const middle = mid * .85;
      const treble = high * .5;
      const strongest = Math.max(low, middle, treble);
      if (!strongest) return;
      const back = low >= middle ? 0 : 1;
      const overlap = Math.min(low, middle) / strongest * half;
      const tip = treble / strongest * half;
      ctx.fillStyle = colors[back];
      ctx.fillRect(x, center - half, width, 2 * half);
      ctx.fillStyle = colors[1 - back];
      ctx.fillRect(x, center - overlap, width, 2 * overlap);
      ctx.fillStyle = colors[2];
      ctx.fillRect(x, center - tip, width, 2 * tip);
      return;
    }
    const sum = low + mid + high;
    if (!sum) return;
    const bass = low / sum * half;
    const middle = (low + mid) / sum * half;
    for (const [index, level] of [[2, half], [1, middle], [0, bass]]) {
      ctx.fillStyle = colors[index];
      ctx.fillRect(x, center - level, width, 2 * level);
    }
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

  function paintRuler(ctx, width, from, size, duration) {
    const minimum = size * 76 / width;
    const unit = 10 ** Math.floor(Math.log10(minimum));
    const step = ([1, 2, 5, 10].find(value => value * unit >= minimum) || 10) * unit;
    const decimals = clamp(-Math.floor(Math.log10(step)), 0, 3);
    const end = Math.min(from + size, duration);
    ctx.fillStyle = '#121c27';
    ctx.fillRect(0, 0, width, 22);
    ctx.font = '10px ui-monospace, monospace';
    ctx.textAlign = 'left';
    ctx.textBaseline = 'top';
    for (let tick = Math.max(0, Math.ceil(from / step)); tick * step <= end; tick++) {
      const time = tick * step;
      const x = Math.floor((time - from) * width / size);
      ctx.fillStyle = '#42556a';
      ctx.fillRect(x, 16, 1, 6);
      if (x + 57 > width) continue;
      ctx.fillStyle = '#a5b7ca';
      ctx.fillText(timestamp(time, decimals), x + 4, 3);
    }
  }

  function paintGrid(ctx, width, height, segments, left, span, duration) {
    ctx.font = '11px ui-monospace, monospace';
    ctx.textAlign = 'left';
    ctx.textBaseline = 'top';
    const right = left + span;
    const px = width / span;
    for (let index = 0; index < segments.length; index++) {
      const { start, length, offset } = segments[index];
      const from = Math.max(0, left, index === 0 ? 0 : start);
      const to = Math.min(duration, right, segments[index + 1]?.start ?? right);
      if (from >= to) continue;

      const beatPixels = length * px;
      const labelEvery = Math.max(1, Math.ceil(40 / (beatPixels * 4)));
      const increment = beatPixels < 7 ? 4 * labelEvery : 1;
      const first = Math.ceil((from - start) / length - 1e-8);
      const beat = Math.ceil((first + offset) / increment) * increment - offset;
      for (let step = beat; start + step * length < to - 1e-8; step += increment) {
        const ordinal = step + offset;
        const downbeat = ordinal % 4 === 0;
        const x = Math.round((start + step * length - left) * px);
        ctx.fillStyle = downbeat ? barColor : beatColor;
        ctx.globalAlpha = downbeat ? .45 : .24;
        ctx.fillRect(x, 22, 1, height - 22);
        ctx.globalAlpha = 1;
        ctx.fillRect(x, 22, downbeat ? 2 : 1, downbeat ? 14 : 7);
        ctx.fillRect(x, height - (downbeat ? 8 : 4), downbeat ? 2 : 1, downbeat ? 8 : 4);
        if (downbeat && (ordinal / 4) % labelEvery === 0) {
          ctx.fillText(String(Math.floor(ordinal / 4) + 1), x + 4, 25);
        } else if (!downbeat && beatPixels >= 32) {
          const beatInBar = ((ordinal % 4 + 4) % 4) + 1;
          ctx.fillText(String(beatInBar), x + 4, 25);
        }
      }
    }
  }

  window.createPrecisionDeck = function ({
    seek, previewSeek, cueColor, cuePlacementTime, setDownbeat, editGrid, pausePlayback, resumePlayback, togglePlayback, onColorChange, readTime,
  }) {
    const panel = byId('editor');
    const open = document.getElementById('open-precision');
    const detail = byId('detail');
    const overview = byId('overview');
    const zoom = byId('zoom');
    const color = byId('color');
    const seconds = byId('seconds');
    const position = byId('position');
    const downbeat = byId('downbeat');
    const editGridButton = byId('edit-grid');
    const status = byId('status');
    const follow = byId('follow');
    const grid = byId('grid');
    const gridLegend = byId('grid-legend');
    const back = byId('back');
    const forward = byId('forward');
    const settings = panel.querySelector('details');
    const saved = localStorage.getItem(colorKey);
    color.value = Object.hasOwn(palettes, saved) ? saved : 'red-amber';
    editGridButton.hidden = !editGrid;

    let state = {};
    let segments = [];
    let left = 0;
    let drag = null;
    let dirtyTime = false;
    let busy = false;
    let frame;
    let lastPositionUpdate = -Infinity;
    let lastGrid;
    let lastPeaks;
    let wheelZoomDistance = 0;
    let lastWheelZoom = 0;
    const waveCache = new WeakMap();
    const canvasSizes = new WeakMap();

    function deckTime() {
      const time = readTime?.();
      return Number.isFinite(time) ? clamp(time, 0, state.duration) : state.current;
    }

    function span() {
      return Math.min(Number(zoom.value) || state.duration, state.duration);
    }

    function center(time) {
      left = span() < state.duration ? time - span() / 2 : 0;
    }

    function getTarget(time) {
      return state.quantize && segments.length && !drag
        ? cuePlacementTime(state.track, time, false)
        : null;
    }

    function waveTile(cache, index, track, detailed) {
      const { tiles, tileWidth, height, pixels, palette, duration, waveform, middle, amplitude, step } = cache;
      let image = tiles.get(index);
      if (image) {
        tiles.delete(index);
        tiles.set(index, image);
        return image;
      }
      // Keep room for adjacent views and reuse the oldest canvas when panning farther.
      if (tiles.size === 4) {
        const oldest = tiles.keys().next().value;
        image = tiles.get(oldest);
        tiles.delete(oldest);
      } else {
        image = document.createElement('canvas');
      }
      image.width = tileWidth;
      if (image.height !== height * 2) image.height = height * 2;
      const tile = image.getContext('2d');
      const config = palettes[palette];
      const shape = config.solid ? new Path2D() : null;
      const bandColors = config.stacked ? config.bands.map(rgb => `rgb(${rgb.join(',')})`) : null;

      const start = index * tileWidth;
      // On a close zoom, neighboring columns often resolve to the same recorded samples.
      // Paint each run together to avoid repeating color and Canvas operations.
      let run = null;
      let runStart = 0;
      const paintRun = end => {
        if (!run) return;
        const width = end - runStart;
        const half = Math.max(.5, run[0] * amplitude);
        if (shape) {
          shape.rect(runStart, middle - half, width, 2 * half);
        } else if (bandColors && (run[1] || run[2] || run[3])) {
          tile.globalAlpha = .72;
          paintBands(tile, run, bandColors, runStart, width, middle, half, detailed);
          tile.globalAlpha = 1;
          paintBands(tile, run, bandColors, runStart, width, height + middle, half, detailed);
        } else {
          tile.fillStyle = waveColor(palette, false, run);
          tile.fillRect(runStart, middle - half, width, 2 * half);
          tile.fillStyle = waveColor(palette, true, run);
          tile.fillRect(runStart, height + middle - half, width, 2 * half);
        }
      };
      for (let x = 0; x < tileWidth; x += step) {
        const time = (start + x) / pixels;
        const end = (start + x + step) / pixels;
        if (end <= 0) continue;
        if (time >= duration) {
          paintRun(x);
          run = null;
          break;
        }
        const bands = waveformSample(track, waveform, time, end, duration);
        if (run && run[0] === bands[0] && (shape ||
            (run[1] === bands[1] && run[2] === bands[2] && run[3] === bands[3]))) continue;
        paintRun(x);
        run = bands;
        runStart = x;
      }
      paintRun(tileWidth);
      if (shape) {
        tile.fillStyle = config.solid[1];
        tile.fill(shape);
        tile.translate(0, height);
        tile.fillStyle = config.solid[0];
        tile.fill(shape);
      }
      tiles.set(index, image);
      return image;
    }

    function paintWave(canvas, ctx, from, size, current, middle, amplitude, detailed, scale) {
      const { track, duration, waveform } = state;
      if (!binCount(waveform) && !track.peaks?.length) return;
      const { width, height } = canvas;
      const pixels = width / size;
      const palette = color.value;
      const step = Math.max(1, Math.round((detailed ? 1 : 2) * scale));
      let cache = waveCache.get(canvas);
      if (!cache || cache.width !== width || cache.height !== height || cache.size !== size ||
          cache.middle !== middle || cache.amplitude !== amplitude || cache.step !== step ||
          cache.palette !== palette || cache.duration !== duration || cache.peaks !== track.peaks ||
          cache.waveform !== waveform) {
        const tileWidth = detailed && size < duration ? Math.ceil(width / step) * step : width;
        cache = {
          tiles: new Map(), tileWidth, pixels, width, height,
          middle, amplitude, step, size, palette, duration, peaks: track.peaks, waveform,
        };
        waveCache.set(canvas, cache);
      }

      const firstPixel = Math.round(from * pixels);
      const played = clamp(Math.round((current - from) * pixels), 0, width);
      ctx.save();
      ctx.resetTransform();
      for (let dest = 0; dest < width;) {
        const index = Math.floor((firstPixel + dest) / cache.tileWidth);
        const source = firstPixel + dest - index * cache.tileWidth;
        const count = Math.min(cache.tileWidth - source, width - dest);
        const playedCount = clamp(played - dest, 0, count);
        const image = waveTile(cache, index, track, detailed);
        if (playedCount) {
          ctx.drawImage(image, source, height, playedCount, height, dest, 0, playedCount, height);
        }
        if (playedCount < count) {
          const remaining = count - playedCount;
          ctx.drawImage(image, source + playedCount, 0, remaining, height, dest + playedCount, 0, remaining, height);
        }
        dest += count;
      }
      ctx.restore();
    }

    function paint(canvas, from, size, detailed, current, candidate) {
      const { width, height } = canvasSizes.get(canvas) || {};
      if (!width || !height || !size) return;
      const scale = window.devicePixelRatio || 1;
      const pixelWidth = Math.round(width * scale);
      const pixelHeight = Math.round(height * scale);
      if (canvas.width !== pixelWidth) canvas.width = pixelWidth;
      if (canvas.height !== pixelHeight) canvas.height = pixelHeight;
      const ctx = canvas.getContext('2d');
      const scaleX = pixelWidth / width;
      const scaleY = pixelHeight / height;
      ctx.setTransform(scaleX, 0, 0, scaleY, 0, 0);
      ctx.clearRect(0, 0, width, height);

      const { track, duration } = state;
      const cap = detailed ? 39 : 0;
      const foot = detailed ? height - 22 : height;
      const middle = (foot + cap) / 2;
      const amplitude = (foot - cap) / 2 - 3;
      const right = from + size;
      const pixels = width / size;
      const xAt = time => (time - from) * pixels;

      const startX = clamp(xAt(0), 0, width);
      const endX = clamp(xAt(duration), 0, width);
      ctx.fillStyle = '#1b1c1e';
      ctx.fillRect(startX, detailed ? 22 : 0, endX - startX, height);
      if (detailed) {
        paintRuler(ctx, width, from, size, duration);
      }
      ctx.fillStyle = '#314456';
      ctx.fillRect(startX, Math.floor(middle), endX - startX, 1);

      for (const [index, cue] of (track.cues || []).entries()) {
        if (cue.type !== 'loop' || !Number.isFinite(Number(cue.end)) ||
            Number(cue.end) <= Math.max(from, Number(cue.time)) || Number(cue.time) > right) continue;
        const color = cueColor(cue, index);
        const start = Math.max(0, xAt(Number(cue.time)));
        ctx.fillStyle = /^#[\da-f]{6}$/i.test(color) ? color + '36' : '#528fc336';
        ctx.fillRect(start, detailed ? 22 : 0, Math.min(width, xAt(Number(cue.end))) - start, height - cap);
      }

      paintWave(canvas, ctx, from, size, current, middle * scaleY, amplitude * scaleY, detailed, scaleX);
      if (detailed && grid.checked) paintGrid(ctx, width, height, segments, from, size, duration);

      if (!detailed) {
        const windowStart = clamp(xAt(left), 0, width);
        const windowEnd = clamp(xAt(left + span()), 0, width);
        ctx.fillStyle = '#14141480';
        ctx.fillRect(0, 0, windowStart, height);
        ctx.fillRect(windowEnd, 0, width - windowEnd, height);
        ctx.fillStyle = '#63cde319';
        ctx.fillRect(windowStart, 0, windowEnd - windowStart, height);
        ctx.strokeStyle = '#80e2f3';
        ctx.strokeRect(windowStart + .5, .5, Math.max(0, windowEnd - windowStart - 1), height - 1);
      }
      for (const [index, cue] of (track.cues || []).entries()) {
        const time = Number(cue.time);
        if (!Number.isFinite(time) || time < from || time > right) continue;
        const x = clamp(Math.round(xAt(time)), 0, width - 1);
        ctx.fillStyle = cueColor(cue, index);
        const active = Math.abs(Number(cue.time) - current) < .015;
        ctx.fillRect(x, detailed ? 22 : 0, active ? 2 : 1, height);
        if (!detailed) continue;
        const tagX = clamp(x, 0, width - 20);
        ctx.fillRect(tagX, height - 19, 20, 17);
        ctx.fillStyle = '#161719';
        ctx.font = 'bold 11px sans-serif';
        ctx.textAlign = 'center';
        ctx.textBaseline = 'middle';
        ctx.fillText(Number.isInteger(cue.slot) ? cue.slot + 1 : 'M', tagX + 10, height - 10);
      }
      if (detailed && candidate !== null && Math.abs(candidate - current) > .001) {
        const x = Math.round(xAt(candidate));
        if (x >= 0 && x < width && Math.abs(x - xAt(current)) >= 5) {
          ctx.strokeStyle = '#fbbf70';
          ctx.setLineDash([4, 4]);
          ctx.beginPath();
          ctx.moveTo(x + .5, 22);
          ctx.lineTo(x + .5, height);
          ctx.stroke();
          ctx.setLineDash([]);
        }
      }
      if (current >= from && current <= right) {
        const x = clamp(Math.round(xAt(current)), 0, width - 2);
        ctx.fillStyle = '#f8fcff';
        ctx.fillRect(x, detailed ? 16 : 0, 2, height);
        if (detailed) {
          ctx.beginPath();
          ctx.moveTo(x - 5, 16);
          ctx.lineTo(x + 7, 16);
          ctx.lineTo(x + 1, 23);
          ctx.fill();
        }
      }
    }

    function draw(now) {
      if (panel.hidden || !state.track || !state.duration) return;
      const preview = drag?.preview;
      const current = preview ?? deckTime();
      if (follow.checked || (preview !== undefined && drag.overview)) center(current);
      const candidate = getTarget(current);
      if (!state.isPlaying || drag || now - lastPositionUpdate >= 80) {
        updatePosition(current);
        lastPositionUpdate = now;
      }
      paint(detail, left, span(), true, current, candidate);
      paint(overview, 0, state.duration, false, current, null);
    }

    function scheduleDraw() {
      if (panel.hidden || frame !== undefined) return;
      frame = requestAnimationFrame(now => {
        frame = undefined;
        draw(now);
        if (state.isPlaying && readTime && state.duration) scheduleDraw();
      });
    }

    function seekTo(time, recenter = false, commitScrub = false) {
      if (!state.track || !state.duration || !Number.isFinite(time)) return;
      const value = time >= state.duration ? state.duration : clamp(roundTime(time), 0, state.duration);
      dirtyTime = false;
      seconds.value = Math.min(roundTime(value), Number(seconds.max)).toFixed(3);
      lastPositionUpdate = -Infinity;
      if (recenter || value < left || value > left + span()) center(value);
      if (commitScrub || value !== deckTime()) seek(value);
      scheduleDraw();
    }

    function updatePosition(current) {
      const label = timestamp(current);
      const time = roundTime(current).toFixed(3);
      if (position.textContent !== label) {
        position.textContent = label;
        for (const canvas of [detail, overview]) {
          canvas.setAttribute('aria-valuenow', time);
          canvas.setAttribute('aria-valuetext', label);
        }
      }
      if (!dirtyTime && document.activeElement !== seconds) {
        const value = Math.min(Number(time), Number(seconds.max)).toFixed(3);
        if (seconds.value !== value) seconds.value = value;
      }
      back.disabled = !state.duration || span() >= state.duration || left <= -span() / 2;
      forward.disabled = !state.duration || span() >= state.duration || left >= state.duration - span() / 2;
    }

    function render(next, refresh = false) {
      const changed = state.track?.id !== next.track?.id;
      const durationChanged = state.duration !== next.duration;
      const gridChanged = changed || next.track?.grid !== lastGrid;
      const controlsChanged = refresh || state.track !== next.track || durationChanged || gridChanged ||
        state.waveform !== next.waveform || state.isPlaying !== next.isPlaying ||
        state.quantize !== next.quantize || lastPeaks !== next.track?.peaks;
      const positionChanged = drag?.preview === undefined && state.current !== next.current;
      state = next;
      lastPeaks = next.track?.peaks;
      if (changed) {
        drag = null;
        dirtyTime = false;
        wheelZoomDistance = 0;
        setStatus('');
      }
      if (open.disabled !== !next.track) open.disabled = !next.track;
      if (gridChanged) {
        lastGrid = next.track?.grid;
        segments = gridSegments(next.track);
      }
      if (panel.hidden) return;
      if (!next.track) {
        closePanel();
        return;
      }

      if (changed || durationChanged) center(next.current);
      if (controlsChanged) {
        byId('track-name').textContent = [next.track.title, next.track.artist].filter(Boolean).join(' · ');
        byId('duration').textContent = timestamp(next.duration, 0);
        seconds.max = String(Math.floor(next.duration * 1000) / 1000);
        for (const canvas of [detail, overview]) {
          canvas.setAttribute('aria-valuemax', String(roundTime(next.duration)));
          canvas.setAttribute('aria-disabled', String(!next.duration));
        }
        downbeat.disabled = !next.duration || !setDownbeat || !segments.length && !(Number(next.track.bpm) > 0) || busy;
        editGridButton.disabled = busy;
        let analysis = segments.length ? '' : 'No beatgrid';
        if (!binCount(next.waveform)) analysis = next.track.peaks?.length ? 'Overview data only' : 'Waveform not analyzed';
        byId('analysis').textContent = analysis;
        gridLegend.hidden = !grid.checked || !segments.length;
        updatePosition(drag?.preview ?? next.current);
      }
      if (controlsChanged || positionChanged) scheduleDraw();
    }

    open.onclick = () => {
      if (!panel.hidden) {
        closePanel();
        return;
      }
      if (!state.track) return;
      follow.checked = true;
      dirtyTime = false;
      setStatus('');
      center(deckTime());
      panel.hidden = false;
      open.setAttribute('aria-expanded', 'true');
      render(state, true);
      detail.focus({ preventScroll: true });
    };

    function closePanel() {
      panel.hidden = true;
      open.setAttribute('aria-expanded', 'false');
      if (drag) finishScrub(drag.preview ?? drag.time);
      settings.open = false;
      cancelAnimationFrame(frame);
      frame = undefined;
      if (!open.disabled) open.focus();
    }
    byId('close').onclick = closePanel;
    document.addEventListener('pointerdown', event => {
      if (settings.open && !settings.contains(event.target)) settings.open = false;
    });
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
    editGridButton.onclick = () => {
      settings.open = false;
      editGrid?.(state.track);
    };
    zoom.onchange = () => { center(deckTime()); scheduleDraw(); };
    grid.onchange = () => {
      gridLegend.hidden = !grid.checked || !segments.length;
      scheduleDraw();
    };
    follow.onchange = () => {
      if (follow.checked) center(deckTime());
      scheduleDraw();
    };
    color.onchange = () => {
      localStorage.setItem(colorKey, color.value);
      onColorChange?.();
      scheduleDraw();
    };
    const pan = direction => {
      if (!state.duration) return;
      follow.checked = false;
      left = clamp(left + span() * direction * .75, -span() / 2, state.duration - span() / 2);
      scheduleDraw();
    };
    back.onclick = () => pan(-1);
    forward.onclick = () => pan(1);
    detail.addEventListener('wheel', event => {
      if (!state.duration || drag) return;
      if (event.altKey && event.deltaY) {
        event.preventDefault();
        if (event.timeStamp - lastWheelZoom > 250 ||
            Math.sign(wheelZoomDistance) !== Math.sign(event.deltaY)) wheelZoomDistance = 0;
        lastWheelZoom = event.timeStamp;
        wheelZoomDistance += event.deltaY * (event.deltaMode ? 30 : 1);
        if (Math.abs(wheelZoomDistance) < 40) return;
        const index = clamp(zoom.selectedIndex - Math.sign(wheelZoomDistance), 0, zoom.options.length - 1);
        wheelZoomDistance = 0;
        if (index === zoom.selectedIndex) return;
        const bounds = detail.getBoundingClientRect();
        const fraction = clamp((event.clientX - bounds.left) / bounds.width, 0, 1);
        const anchor = left + fraction * span();
        zoom.selectedIndex = index;
        follow.checked = false;
        left = span() < state.duration
          ? clamp(anchor - fraction * span(), -span() / 2, state.duration - span() / 2)
          : 0;
        scheduleDraw();
      } else if (Math.abs(event.deltaX) > Math.abs(event.deltaY) && span() < state.duration) {
        event.preventDefault();
        follow.checked = false;
        const distance = event.deltaX * (event.deltaMode ? 30 : 1);
        left = clamp(left + distance * span() / detail.clientWidth, -span() / 2, state.duration - span() / 2);
        scheduleDraw();
      }
    }, { passive: false });

    seconds.oninput = () => {
      dirtyTime = true;
      scheduleDraw();
    };
    function enteredTime() {
      if (!seconds.value || !seconds.validity.valid || !Number.isFinite(seconds.valueAsNumber)) {
        setStatus('Enter a time within the track.', true);
        seconds.focus();
        return null;
      }
      return seconds.valueAsNumber;
    }
    const seekEnteredTime = () => {
      const time = enteredTime();
      if (time === null) return;
      setStatus('');
      seekTo(time, true);
    };
    byId('go').onclick = seekEnteredTime;
    seconds.onkeydown = event => {
      if (event.key !== 'Enter') return;
      event.preventDefault();
      seekEnteredTime();
    };
    for (const button of panel.querySelectorAll('[data-precision-nudge]')) {
      button.onclick = () => seekTo(deckTime() + Number(button.dataset.precisionNudge));
    }

    const save = async (action, confirmation) => {
      if (busy) return;
      const trackId = state.track?.id;
      busy = true;
      setStatus('');
      render(state, true);
      try {
        await action();
        if (state.track?.id === trackId) setStatus(confirmation());
      } catch (error) {
        if (state.track?.id === trackId) setStatus(error.message, true);
      } finally {
        busy = false;
        render(state, true);
      }
    };
    downbeat.onclick = () => {
      const time = dirtyTime ? enteredTime() : deckTime();
      if (time === null) return;
      return save(() => setDownbeat(state.track, time), () => `Beat 1 saved at ${timestamp(time)}`);
    };

    function scrubTime(event, released = false) {
      if (drag?.id !== event.pointerId || !state.duration) return;
      const distance = event.clientX - drag.pointerX;
      if (Math.abs(distance) >= 3) drag.moved = true;
      if (!released && drag.relative && !drag.moved) return;
      const { left: x, width } = drag.bounds;
      const fraction = clamp((event.clientX - x) / width, 0, 1);
      return drag.relative && drag.moved
        ? drag.time - distance * drag.span / width
        : drag.start + fraction * drag.span;
    }

    function previewScrub(event) {
      const time = scrubTime(event);
      if (time === undefined) return;
      const preview = clamp(roundTime(time), 0, state.duration);
      if (drag.preview === preview) return;
      dirtyTime = false;
      drag.preview = preview;
      if (!drag.overview) previewSeek(preview);
      scheduleDraw();
    }

    function finishScrub(time, recenter = false) {
      const { resume, trackId } = drag;
      drag = null;
      seekTo(time, recenter, true);
      if (resume) resumePlayback(trackId).catch(error => setStatus(error.message, true));
    }

    for (const canvas of [detail, overview]) {
      canvas.addEventListener('pointerdown', event => {
        if (!state.duration || event.button !== 0 || drag) return;
        const detailed = canvas === detail;
        const bounds = canvas.getBoundingClientRect();
        if (!bounds.width) return;
        drag = {
          id: event.pointerId,
          bounds,
          overview: !detailed,
          start: detailed ? left : 0,
          originalLeft: left,
          span: detailed ? span() : state.duration,
          pointerX: event.clientX,
          time: deckTime(),
          trackId: state.track.id,
          relative: detailed && follow.checked && span() < state.duration,
          moved: false,
        };
        canvas.setPointerCapture(event.pointerId);
        if (detailed) drag.resume = pausePlayback();
        if (!detailed) previewScrub(event);
      });
      canvas.addEventListener('pointermove', previewScrub);
      canvas.addEventListener('pointerup', event => {
        if (drag?.id !== event.pointerId) return;
        finishScrub(scrubTime(event, true), canvas === overview);
      });
      const cancelScrub = event => {
        if (drag?.id !== event.pointerId) return;
        left = drag.originalLeft;
        finishScrub(drag.time);
      };
      canvas.addEventListener('pointercancel', cancelScrub);
      canvas.addEventListener('lostpointercapture', cancelScrub);
    }
    panel.addEventListener('keydown', event => {
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        if (settings.open) {
          settings.open = false;
          settings.querySelector('summary').focus();
        } else {
          closePanel();
        }
        return;
      }
      if (event.target.closest('input, select, summary') || event.metaKey || event.ctrlKey || event.altKey) return;
      if (event.code === 'Space' && !event.repeat && !event.target.closest('button')) {
        event.preventDefault();
        event.stopPropagation();
        toggle();
        return;
      }
      const step = event.shiftKey ? .001 : .01;
      const current = deckTime();
      const offset = {
        ArrowLeft: -step, ArrowRight: step, ArrowUp: step, ArrowDown: -step,
        Home: -current, End: state.duration - current,
      }[event.key];
      if (typeof offset !== 'number') return;
      event.preventDefault();
      event.stopPropagation();
      seekTo(current + offset);
    });
    const resize = new ResizeObserver(entries => {
      for (const { target, contentRect } of entries) canvasSizes.set(target, contentRect);
      scheduleDraw();
    });
    resize.observe(detail);
    resize.observe(overview);

    return {
      render,
      palette: () => color.value,
      colorAt(track, fraction, peak, played, waveform) {
        const duration = Number(track?.duration) || Number(waveform?.duration) || 0;
        const at = fraction * duration;
        const bands = binCount(waveform) && !palettes[color.value].solid
          ? waveformSample(track, waveform, at, at + .01, duration)
          : [peak, 0, 0, 0];
        return waveColor(color.value, played, bands);
      },
    };
  };
})();
