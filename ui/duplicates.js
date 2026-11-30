(() => {
  "use strict";

  let review;

  function node(tag, properties = {}, children = []) {
    const element = document.createElement(tag);
    Object.assign(element, properties);
    element.append(...children);
    return element;
  }

  function button(label, run, properties = {}) {
    const control = node("button", { type: "button", textContent: label, ...properties });
    control.addEventListener("click", run);
    return control;
  }

  function groupKey(group) {
    return JSON.stringify(group.tracks.map(track => [track.id, track.path]).sort());
  }

  function specsLabel(specs) {
    if (!specs) return "";
    return [
      specs.codec,
      specs.sampleRate && `${specs.sampleRate / 1000} kHz`,
      specs.bitDepth && `${specs.bitDepth}-bit`,
      specs.bitrateKbps && `${specs.bitrateKbps} kbps`,
    ].filter(Boolean).join(" · ");
  }

  function durationLabel(duration) {
    if (!(duration > 0)) return "";
    const seconds = Math.round(duration);
    return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
  }

  function createReview(host) {
    const savedKey = `openlib.duplicateKeepBoth.v1.${window.openlib.draftScope}`;
    let kept = new Set();
    try {
      kept = new Set(JSON.parse(localStorage.getItem(savedKey) || "[]"));
    } catch {
      // The review still works for this session when storage is unavailable.
    }
    const skipped = new Set();
    let options;
    let groups = [];
    let currentKey = null;
    let keeperId = null;
    let copyMetadata = true;
    let scanned = false;
    let busy = false;
    let sourceId = null;
    const specs = new Map();
    const pendingSpecs = new Set();
    const player = node("audio", { controls: true, preload: "none", hidden: true });
    player.setAttribute("aria-label", "Duplicate audio preview");
    const nowPlaying = node("strong");
    const preview = node("div", { className: "duplicate-preview", hidden: true }, [nowPlaying, player]);
    const status = node("p", { className: "muted", role: "status" });
    const list = node("ol", { className: "duplicate-groups" });
    list.setAttribute("aria-label", "Duplicate groups");
    list.addEventListener("keydown", event => {
      const buttons = [...list.querySelectorAll("button")];
      const index = buttons.indexOf(event.target);
      if (index < 0 || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
      const indices = { ArrowUp: index - 1, ArrowDown: index + 1, Home: 0, End: buttons.length - 1 };
      if (!(event.key in indices)) return;
      event.preventDefault();
      buttons[indices[event.key]]?.click();
    });
    const detail = node("section", { className: "duplicate-detail" });
    const scanFiles = button("Scan files and tags", () => scan(false));
    const scanAudio = button("Scan audio signatures", () => scan(true), {
      title: "Compare decoded audio to detect re-encoded copies with different filenames or tags",
    });
    const resetReviewed = button("Show kept and skipped groups", () => {
      for (const group of groups) {
        const key = groupKey(group);
        kept.delete(key);
        skipped.delete(key);
      }
      saveKept();
      setStatus("Kept and skipped groups are back in the review queue.");
      render();
      detail.querySelector("h2")?.focus({ preventScroll: true });
    }, { hidden: true });
    const columns = node("div", { className: "duplicate-columns" }, [list, detail]);
    host.classList.add("duplicate-review");
    host.replaceChildren(
      node("div", { className: "action-row" }, [scanFiles, scanAudio, resetReviewed]),
      status, preview, columns,
    );

    function saveKept() {
      try {
        localStorage.setItem(savedKey, JSON.stringify([...kept]));
      } catch {
        // Keep the decision in memory when storage is unavailable.
      }
    }

    function setStatus(message, error = false) {
      status.textContent = message;
      status.classList.toggle("status-error", error);
      status.classList.toggle("muted", !error);
    }

    function stopAudition() {
      if (!sourceId) return;
      player.pause();
      player.removeAttribute("src");
      player.load();
      preview.hidden = true;
      player.hidden = true;
      sourceId = null;
    }

    async function audition(track, positionInGroup) {
      if (sourceId === track.id && !player.paused) {
        player.pause();
        return;
      }
      options.beforeAudition?.();
      if (sourceId !== track.id) {
        const position = sourceId ? player.currentTime : 0;
        sourceId = track.id;
        nowPlaying.textContent = `Previewing version ${positionInGroup}: ${track.title}`;
        const url = window.openlib.audioURL(track.id);
        player.src = url;
        player.onloadedmetadata = () => {
          if (player.src === url && Number.isFinite(player.duration)) {
            player.currentTime = Math.min(position, Math.max(0, player.duration - 0.1));
          }
        };
        player.volume = options.volume?.() ?? 0.75;
      }
      player.hidden = false;
      preview.hidden = false;
      try {
        await player.play();
      } catch (error) {
        if (sourceId === track.id && error.name !== "AbortError") {
          setStatus(`Could not preview ${track.title}: ${error.message}`, true);
        }
      }
    }

    player.addEventListener("play", () => {
      options.beforeAudition?.();
      updateAuditionButtons();
    });
    player.addEventListener("pause", updateAuditionButtons);
    player.addEventListener("keydown", event => {
      if (event.code === "Space" || event.key.startsWith("Arrow")) event.stopPropagation();
    });

    function updateAuditionButtons() {
      for (const control of detail.querySelectorAll("[data-audition]")) {
        const active = control.dataset.audition === sourceId && !player.paused;
        control.textContent = active ? "Pause" : "Audition";
        control.setAttribute("aria-pressed", String(active));
        control.setAttribute("aria-label", `${control.textContent} ${control.dataset.version}`);
      }
    }

    function choose(key) {
      if (key !== currentKey) {
        stopAudition();
        keeperId = null;
        copyMetadata = true;
      }
      currentKey = key;
      render();
    }

    function nextKey(available, key) {
      const index = available.findIndex(group => groupKey(group) === key);
      const next = available[index + 1] || available[index - 1];
      return next ? groupKey(next) : null;
    }

    function defer(group, available, keep) {
      const key = groupKey(group);
      if (keep) {
        kept.add(key);
        saveKept();
      } else {
        skipped.add(key);
      }
      choose(nextKey(available, key));
      setStatus(keep ? "Kept all versions." : "Skipped this group for this session.");
      (detail.querySelector("h2") || resetReviewed).focus({ preventScroll: true });
    }

    function updateSpecs() {
      for (const cell of detail.querySelectorAll("[data-specs]")) {
        const values = specs.get(cell.dataset.specs);
        if (values !== undefined) {
          cell.textContent = specsLabel(values) || "Audio specs unavailable";
        }
      }
    }

    async function loadSpecs(tracks) {
      const ids = tracks
        .filter(track => !track.missing && !specs.has(track.id) && !pendingSpecs.has(track.id))
        .map(track => track.id);
      if (!ids.length) return;
      ids.forEach(id => pendingSpecs.add(id));
      try {
        for (let offset = 0; offset < ids.length; offset += 16) {
          const batch = ids.slice(offset, offset + 16);
          const result = await options.call("trackAudioSpecsBatch", { ids: batch }).catch(() => null);
          batch.forEach(id => specs.set(id, result?.[id] || null));
        }
      } finally {
        ids.forEach(id => pendingSpecs.delete(id));
        updateSpecs();
      }
    }

    function playlistNames(trackId) {
      return (options.playlists || [])
        .filter(playlist => !playlist.isFolder && !playlist.smartRules?.length && playlist.trackIds?.includes(trackId))
        .map(playlist => playlist.name);
    }

    function candidate(track, index) {
      const name = [track.artist, track.title].filter(Boolean).join(" — ");
      const keeper = node("input", { type: "radio", name: "openlib-duplicate-keeper", value: track.id,
        disabled: busy, checked: keeperId === track.id });
      keeper.setAttribute("aria-label", `Keep ${name} at ${track.path}`);
      const properties = [
        track.missing ? "Missing audio" : durationLabel(track.duration),
        track.bpm && `${track.bpm} BPM`,
        track.rating > 0 ? `${track.rating}/5 stars` : "Unrated",
        `${track.cues?.length || 0} cues`,
        track.grid?.length ? "Has beatgrid" : "",
      ].filter(Boolean).join(" · ");
      const playlists = playlistNames(track.id);
      const info = node("span", { className: "tools-result-label" }, [
        node("strong", { textContent: `Version ${index + 1} · ${name}` }),
        node("small", { className: "muted", textContent: properties }),
        node("small", { className: "muted", textContent: track.path, title: track.path }),
      ]);
      if (!track.missing) {
        const audioSpecs = node("small", { className: "muted", textContent: "Reading audio specs…" });
        audioSpecs.dataset.specs = track.id;
        info.append(audioSpecs);
      }
      if (track.tags?.length) info.append(node("small", { textContent: track.tags.join(" · ") }));
      if (playlists.length) {
        info.append(node("small", { textContent: `Playlists: ${playlists.join(", ")}` }));
      }
      const play = button("Audition", () => audition(track, index + 1), { disabled: busy || track.missing });
      play.dataset.audition = track.id;
      play.dataset.version = `version ${index + 1}: ${name}`;
      play.title = track.path;
      return node("li", { className: "duplicate-candidate" }, [node("label", {}, [keeper, info]), play]);
    }

    function render() {
      const available = groups.filter(group => !kept.has(groupKey(group)) && !skipped.has(groupKey(group)));
      const active = available.find(group => groupKey(group) === currentKey) || available[0];
      currentKey = active ? groupKey(active) : null;
      if (!active?.tracks.some(track => track.id === keeperId)) keeperId = null;
      list.hidden = !available.length;
      list.replaceChildren(...available.map((group, index) => {
        const key = groupKey(group);
        const first = group.tracks[0];
        const control = button("", () => {
          choose(key);
          list.children[index]?.querySelector("button")?.focus();
        }, { className: "plain", disabled: busy, tabIndex: key === currentKey ? 0 : -1 });
        if (key === currentKey) control.setAttribute("aria-current", "true");
        control.append(node("strong", { textContent: first.title }),
          node("small", { textContent: `${group.tracks.length} versions · ${group.reason}` }));
        return node("li", {}, [control]);
      }));
      scanFiles.disabled = scanAudio.disabled = resetReviewed.disabled = busy;
      columns.setAttribute("aria-busy", String(busy));
      resetReviewed.hidden = !groups.some(group => kept.has(groupKey(group)) || skipped.has(groupKey(group)));
      options.onCount?.(scanned ? available.length : null);
      detail.replaceChildren();
      if (!active) {
        if (scanned && !busy) detail.append(node("p", {
          className: "muted", textContent: "No groups to review.",
        }));
        return;
      }

      const key = currentKey;
      const title = node("h2", { textContent: active.tracks[0].title, tabIndex: -1 });
      const keep = button("Keep all versions", () => defer(active, available, true), { disabled: busy });
      const skip = button("Skip", () => defer(active, available, false), { disabled: busy });
      const choices = node("ul", { className: "duplicate-candidates" }, active.tracks.map(candidate));
      const metadata = node("input", { type: "checkbox", checked: copyMetadata, disabled: busy });
      metadata.addEventListener("change", () => { copyMetadata = metadata.checked; });
      const merge = button("Archive other versions", mergeSelected, { className: "primary", disabled: true });
      const timing = active.method === "file";
      const effect = node("p", { className: "muted", textContent: "Choose the version to keep." });
      function describeEffect() {
        if (!keeperId) return;
        const toArchive = active.tracks.filter(track => track.id !== keeperId);
        const affected = new Set(toArchive.flatMap(track => playlistNames(track.id)));
        const keepsMissing = active.tracks.some(track => track.id === keeperId && track.missing);
        merge.disabled = !keeperId || busy;
        merge.textContent = `Archive ${toArchive.length} ${toArchive.length === 1 ? "version" : "versions"}`;
        const impact = affected.size
          ? `Playlist entries will point to the keeper: ${[...affected].join(", ")}. Audio files stay on disk.`
          : "The other versions will move to Archive. Audio files stay on disk.";
        effect.textContent = keepsMissing ? `The selected version has missing audio. ${impact}` : impact;
      }
      choices.addEventListener("change", () => {
        keeperId = choices.querySelector("input:checked")?.value;
        describeEffect();
      });
      describeEffect();
      const reason = timing
        ? "File contents are identical."
        : active.method === "audio"
          ? "Decoded audio is similar. Audition both versions before choosing."
          : "Artist and title match. The audio may be different.";
      detail.append(title, node("p", { className: "muted", textContent: reason }), choices,
        node("label", { className: "tools-check" }, [metadata, timing
          ? "Keep all tags and fill missing rating, cues, and beatgrid"
          : "Keep all tags and fill a missing rating"]),
        effect, node("div", { className: "action-row" }, [merge, keep, skip]));
      updateSpecs();
      updateAuditionButtons();
      if (!busy) void loadSpecs(active.tracks);

      async function mergeSelected() {
        if (busy || !keeperId) return;
        const duplicateIds = active.tracks.filter(track => track.id !== keeperId).map(track => track.id);
        stopAudition();
        busy = true;
        render();
        setStatus("Archiving duplicate versions…");
        try {
          const result = await options.call("reconcileDuplicates", {
            keeperId, duplicateIds, copyMetadata, copyTiming: timing,
            audio: active.method === "audio", confirmed: true,
          });
          const archived = new Set(duplicateIds);
          keeperId = null;
          copyMetadata = true;
          currentKey = nextKey(available, key);
          groups = groups.map(group => ({ ...group, tracks: group.tracks.filter(track => !archived.has(track.id)) }))
            .filter(group => group.tracks.length > 1);
          setStatus(`Archived ${result.archived} · Updated ${result.playlists} ${result.playlists === 1 ? "playlist" : "playlists"} · Undo available`);
          await options.onChanged?.();
        } catch (error) {
          setStatus(error.message || String(error), true);
        } finally {
          busy = false;
          render();
          if (!host.hidden) detail.querySelector("h2")?.focus({ preventScroll: true });
        }
      }
    }

    async function scan(audio) {
      if (busy) return;
      busy = true;
      stopAudition();
      render();
      setStatus(audio ? "Scanning audio signatures. You can keep using your library." : "Scanning files and tags…");
      try {
        groups = await options.call("duplicateGroups", { audio });
        scanned = true;
        specs.clear();
        const remaining = groups.filter(group => !kept.has(groupKey(group)) && !skipped.has(groupKey(group))).length;
        setStatus(`${remaining} ${remaining === 1 ? "group" : "groups"} to review`);
      } catch (error) {
        setStatus(error.message || String(error), true);
      } finally {
        busy = false;
        render();
      }
    }

    setStatus("Scan files and tags for identical files and matching artist and title. Scan audio signatures when looking for re-encoded copies.");
    return {
      host,
      update(next) {
        options = next;
        if (!list.childElementCount || !host.contains(document.activeElement)) render();
      },
      stopAudition,
    };
  }

  window.renderDuplicateReview = function renderDuplicateReview(options) {
    if (!document.getElementById("library-tools-style")) {
      document.head.append(node("link", { id: "library-tools-style", rel: "stylesheet", href: "tools.css" }));
    }
    if (!review || review.host !== options.host) review = createReview(options.host);
    review.update(options);
  };

  window.stopDuplicateAudition = () => review?.stopAudition();
})();
