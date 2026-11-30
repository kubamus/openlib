(() => {
  "use strict";

  const recipeOperations = [
    ["clean", "Clean spaces, links and track numbers"],
    ["removeNumbers", "Remove leading track numbers"],
    ["removeUrls", "Remove links"],
    ["titleCase", "Title case"],
    ["uppercase", "Uppercase"],
    ["lowercase", "Lowercase"],
    ["replace", "Find and replace"],
    ["prefix", "Add prefix"],
    ["suffix", "Add suffix"],
    ["splitArtist", "Extract artist from title"],
  ];

  const recipeFields = [
    ["title", "Title"], ["artist", "Artist"], ["album", "Album"], ["genre", "Genre"],
    ["comment", "Comment"], ["label", "Label"], ["remixer", "Remixer"],
  ];

  const toolDefinitions = [
    ["recipes", "Clean up tags"],
    ["cues", "Cue generator"],
    ["mix", "Mixable tracks"],
    ["setlist", "Set list matcher"],
  ];

  function element(tag, properties = {}, children = []) {
    const node = document.createElement(tag);
    Object.assign(node, properties);
    node.append(...children);
    return node;
  }

  function field(title, control) {
    return element("label", { className: "form-field" }, [
      element("span", { className: "form-label", textContent: title }), control,
    ]);
  }

  function options(values, selected = "") {
    return element("select", {}, values.map(([value, label]) =>
      element("option", { value, textContent: label, selected: value === selected })));
  }

  function button(text, action, primary = false, className = "") {
    const node = element("button", { type: "button", textContent: text, className: primary ? "primary" : className });
    node.addEventListener("click", action);
    return node;
  }

  function line(title, subtitle, control) {
    const text = element("div", { className: "tools-result-label" }, [
      element("strong", { textContent: title }), element("small", { className: "muted", textContent: subtitle }),
    ]);
    return element("li", { className: "tools-result" }, control ? [text, control] : [text]);
  }

  function trackName(track) {
    return [track.artist, track.title].filter(Boolean).join(" · ");
  }

  function trackPicker(candidates, { label, selectedId = "", onChange, limit = 30 }) {
    const search = element("input", { type: "search", placeholder: "Search by title or artist" });
    const select = options([]);
    search.setAttribute("aria-label", `Search tracks for ${label}`);
    select.setAttribute("aria-label", label);
    const names = new Map(candidates.map(track => [
      track.id, trackName(track) + (track.missing ? " · File missing" : ""),
    ]));
    let selected = selectedId;
    function render() {
      const terms = search.value.toLowerCase().trim().split(/\s+/).filter(Boolean);
      const matches = [];
      for (const [id, name] of names) {
        if (selected !== id && terms.every(term => name.toLowerCase().includes(term))) {
          matches.push([id, name]);
          if (matches.length === limit) break;
        }
      }
      const placeholder = matches.length || selected ? "Choose a track…" : "No matching tracks";
      select.replaceChildren(element("option", { value: "", textContent: placeholder }));
      if (selected && names.has(selected)) matches.unshift([selected, names.get(selected)]);
      select.append(...matches.map(([value, name]) => element("option", { value, textContent: name })));
      select.value = names.has(selected) ? selected : "";
    }
    search.addEventListener("input", render);
    select.addEventListener("change", () => {
      selected = select.value;
      onChange(selected);
    });
    render();
    return { search, select, node: element("div", { className: "tools-track-picker" }, [search, select]) };
  }

  function makePanelMovable(dialog, header) {
    let drag;
    header.title = "Drag to move · Double-click to reset";
    header.addEventListener("pointerdown", event => {
      if (event.button !== 0 || event.target.closest("button")) return;
      const { left, top } = dialog.getBoundingClientRect();
      drag = { id: event.pointerId, x: event.clientX - left, y: event.clientY - top };
      header.setPointerCapture(event.pointerId);
      header.classList.add("is-dragging");
    });
    header.addEventListener("pointermove", event => {
      if (drag?.id !== event.pointerId) return;
      dialog.style.setProperty("--tools-panel-left", `${event.clientX - drag.x}px`);
      dialog.style.setProperty("--tools-panel-top", `${event.clientY - drag.y}px`);
    });
    header.addEventListener("lostpointercapture", () => {
      drag = null;
      header.classList.remove("is-dragging");
    });
    header.addEventListener("dblclick", event => {
      if (event.target.closest("button")) return;
      dialog.style.removeProperty("--tools-panel-left");
      dialog.style.removeProperty("--tools-panel-top");
    });
  }

  function cueTime(seconds) {
    const milliseconds = Math.round(seconds * 1000);
    const remainder = (milliseconds % 60000 / 1000).toFixed(3).padStart(6, "0");
    return `${Math.floor(milliseconds / 60000)}:${remainder}`;
  }

  function cueWaveform(peaks, duration, markers) {
    const canvas = element("canvas", { className: "tools-cue-waveform", width: 864, height: 72 });
    canvas.setAttribute("aria-hidden", "true");
    const context = canvas.getContext("2d");
    if (!context) return canvas;
    const { width, height } = canvas;
    const middle = height / 2;
    context.fillStyle = "rgba(190, 200, 215, 0.55)";
    if (peaks?.length) {
      const step = width / peaks.length;
      peaks.forEach((peak, index) => {
        const half = Math.max(1, Math.min(1, peak) * (middle - 3));
        context.fillRect(index * step, middle - half, Math.max(1, step - 0.5), half * 2);
      });
    } else {
      context.fillRect(0, middle, width, 1);
    }
    const position = time => Math.min(width - 2, Math.max(0, time / duration * width));
    for (const marker of markers) {
      const start = position(marker.time);
      if (marker.end != null) {
        context.fillStyle = "rgba(239, 179, 91, 0.26)";
        context.fillRect(start, 0, position(marker.end) - start, height);
      }
      context.fillStyle = "#efb35b";
      context.fillRect(start, 0, 2, height);
    }
    return canvas;
  }

  window.openLibraryTools = function openLibraryTools({
    call, tracks, selectedTrackId, selectedIds = [], scopeOptions = [], onChanged = async () => {},
    onPlay, onQueue, onPlayNext, onAddToPlaylist, onOpenPlaylist, onClose,
    initialTool = "recipes",
  }) {
    const existing = document.getElementById("library-tools-dialog");
    if (existing?.open && existing.dataset.tool === initialTool &&
        existing.dataset.reference === (selectedTrackId || "")) {
      existing.querySelector("input, select, textarea")?.focus({ preventScroll: true });
      return;
    }
    if (existing?.open) existing.close();
    existing?.remove();
    if (!document.getElementById("library-tools-style")) {
      document.head.append(element("link", { id: "library-tools-style", rel: "stylesheet", href: "tools.css" }));
    }
    const dialog = element("dialog", { id: "library-tools-dialog" });
    const [activeTool, title] = toolDefinitions.find(([id]) => id === initialTool) ?? toolDefinitions[0];
    dialog.dataset.tool = activeTool;
    dialog.dataset.reference = selectedTrackId || "";
    const heading = element("h2", { id: "library-tools-heading", textContent: title });
    dialog.setAttribute("aria-labelledby", heading.id);
    const header = element("header", {}, [heading, button("Close", () => dialog.close(), false, "plain")]);
    const content = element("div", { className: "tools-body" });
    const status = element("p", { className: "muted", role: "status" });
    const setStatus = (message, error = false) => {
      status.textContent = message;
      status.classList.toggle("status-error", error);
      status.classList.toggle("muted", !error);
    };
    const results = element("ul", { className: "tools-results" });
    const controls = element("div", { className: "action-row" });
    dialog.append(header, element("div", { className: "tools-body" }, [
      content, controls, status, results,
    ]));
    document.body.append(dialog);
    let openedPlaylist = false;
    dialog.addEventListener("close", () => {
      dialog.remove();
      if (!openedPlaylist && !document.getElementById(dialog.id)?.open) onClose?.();
    }, { once: true });
    dialog.addEventListener("keydown", event => {
      if (activeTool !== "mix" || event.key !== "Escape" || event.defaultPrevented) return;
      event.preventDefault();
      event.stopPropagation();
      dialog.close();
    });
    let generation = 0;
    let busy = false;
    const activeTracks = tracks.filter(track => !track.archived);
    const activeIds = new Set(activeTracks.map(track => track.id));

    function scopes() {
      const entries = [
        { label: "Selected tracks", ids: selectedIds },
        ...scopeOptions,
        { label: "All active tracks", ids: [...activeIds] },
      ].map(({ label, ids }) => ({ label, ids: [...new Set(ids.filter(id => activeIds.has(id)))] }));
      const available = entries.filter(entry => entry.ids.length);
      const control = options(available.map(({ label, ids }, index) => [String(index), `${label} (${ids.length})`]));
      control.disabled = !available.length;
      return { control, ids: () => available[Number(control.value)]?.ids || [] };
    }

    async function perform(action, trigger) {
      trigger.disabled = true;
      try {
        await action();
      } catch (error) {
        setStatus(error.message || String(error), true);
      } finally {
        trigger.disabled = false;
      }
    }

    async function run(action, payload, showResult, trigger) {
      if (busy) return;
      const view = generation;
      setStatus("Working…");
      busy = true;
      trigger.disabled = true;
      try {
        const result = await call(action, payload);
        if (view === generation && dialog.open) await showResult(result);
      } catch (error) {
        if (view === generation && dialog.open) setStatus(error.message || String(error), true);
      } finally {
        busy = false;
        trigger.disabled = false;
      }
    }

    function resetResults() {
      setStatus("");
      results.replaceChildren();
      controls.querySelectorAll("[data-result-action]").forEach(node => node.remove());
    }

    function resultButton(label, action) {
      const control = button(label, action, true);
      control.dataset.resultAction = "true";
      controls.append(control);
      return control;
    }

    function recipeForm() {
      const operation = options(recipeOperations);
      const fieldSelect = options(recipeFields);
      const { control: scope, ids: scopeIds } = scopes();
      const find = element("input", { type: "text" });
      const value = element("input", { type: "text" });
      const findField = field("Find", find);
      const valueField = field("Text", value);
      const valueLabel = valueField.querySelector(".form-label");
      const fields = field("Track field", fieldSelect);
      const hint = element("p", { className: "muted" });
      const updateForm = () => {
        findField.hidden = operation.value !== "replace";
        valueField.hidden = !["replace", "prefix", "suffix"].includes(operation.value);
        fields.hidden = operation.value === "splitArtist";
        if (operation.value === "replace") valueLabel.textContent = "Replace with";
        else if (operation.value === "prefix") valueLabel.textContent = "Prefix text";
        else if (operation.value === "suffix") valueLabel.textContent = "Suffix text";
        hint.textContent = operation.value === "splitArtist"
          ? "Splits titles formatted as “Artist - Title” into separate Artist and Title fields."
          : "";
        hint.hidden = !hint.textContent;
        invalidateResults();
      };
      operation.addEventListener("change", updateForm);
      [fieldSelect, scope, find, value].forEach(item => item.addEventListener("input", invalidateResults));
      content.append(field("Apply to", scope), field("Recipe", operation), fields, findField, valueField, hint);
      const preview = button("Preview changes", () => {
        resetResults();
        run("previewRecipe", {
          ids: scopeIds(), operation: operation.value,
          field: fieldSelect.value, find: find.value, value: value.value,
        }, updates => {
          setStatus(updates.length
            ? `${updates.length} ${updates.length === 1 ? "track has" : "tracks have"} changes`
            : "No changes found");
          const selected = new Set(updates.map(item => item.id));
          let apply = null;
          const syncApply = () => {
            if (!apply) return;
            apply.disabled = selected.size === 0;
            apply.textContent = selected.size
              ? `Apply to ${selected.size} ${selected.size === 1 ? "track" : "tracks"}`
              : "Apply checked changes";
          };
          for (const item of updates) {
            const checkbox = element("input", { type: "checkbox", checked: true });
            checkbox.setAttribute("aria-label", `Include edit to ${item.title}`);
            checkbox.addEventListener("change", () => {
              if (checkbox.checked) selected.add(item.id);
              else selected.delete(item.id);
              syncApply();
            });
            const detail = Object.entries(item.changes).map(([key, after]) =>
              `${key} · ${item.before[key] || "(empty)"} → ${after || "(empty)"}`).join("  |  ");
            results.append(line(item.title, detail, checkbox));
          }
          if (!updates.length) return;
          apply = resultButton("", () => run("applyRecipe", {
            updates: updates.filter(item => selected.has(item.id)),
          }, async result => {
            resetResults();
            setStatus(`${result.updated} ${result.updated === 1 ? "track" : "tracks"} updated. Undo is available in the library.`);
            await onChanged();
            dialog.close();
          }, apply));
          syncApply();
        }, preview);
      }, true);
      preview.disabled = !activeTracks.length;
      controls.append(preview);
      updateForm();
    }

    function mixForm() {
      const candidates = activeTracks.filter(track => track.bpm > 0);
      const candidateById = new Map(candidates.map(track => [track.id, track]));
      let referenceId = candidateById.has(selectedTrackId) ? selectedTrackId : (candidates[0]?.id || "");
      const reference = trackPicker(candidates, {
        label: "Reference track",
        selectedId: referenceId,
        onChange: id => {
          referenceId = id;
          updateReference();
          invalidateResults();
        },
      });
      reference.search.disabled = reference.select.disabled = !candidates.length;
      const tolerance = element("input", { type: "number", value: "6", min: "0.1", max: "100", step: "any", required: true });
      const harmonic = element("input", { type: "checkbox", checked: true });
      const audition = onPlay && button("Audition reference", event =>
        perform(() => onPlay(referenceId), event.currentTarget));
      content.append(element("div", { className: "tools-reference" }, [
        element("span", { className: "form-label", textContent: "Reference track" }), reference.node,
        ...(audition ? [audition] : []),
      ]), element("div", { className: "tools-mix-filters" }, [
        field("BPM tolerance (%)", tolerance),
        element("label", { className: "tools-check" }, [harmonic, "Harmonic matches only"]),
      ]));
      const search = button("Find tracks", () => {
        if (!referenceId || !tolerance.reportValidity()) return;
        resetResults();
        run("mixableTracks", { id: referenceId, tolerance: Number(tolerance.value),
          harmonicOnly: harmonic.checked }, matches => {
          setStatus(matches.length
            ? `${matches.length} ${matches.length === 1 ? "track matches" : "tracks match"}`
            : "No tracks match these settings");
          for (const match of matches) {
            const actions = element("div", { className: "tools-match-actions" });
            for (const [label, action] of [
              ["Audition", onPlay], ["Play next", onPlayNext], ["Queue", onQueue],
              ["Add to playlist…", onAddToPlaylist && (id => onAddToPlaylist([id]))],
            ]) {
              if (!action) continue;
              const control = button(label, event => perform(() => action(match.track.id), event.currentTarget));
              control.setAttribute("aria-label", `${label} · ${trackName(match.track)}`);
              control.disabled = match.track.missing && label !== "Add to playlist…";
              actions.append(control);
            }
            results.append(line(trackName(match.track),
              [match.track.key, `${match.effectiveBpm} BPM`, `${match.tempoDifference}% tempo change`, match.keyMatch,
                match.track.missing ? "File missing" : ""].filter(Boolean).join(" · "), actions));
          }
        }, search);
      }, true);
      function updateReference() {
        search.disabled = !referenceId;
        if (audition) audition.disabled = !referenceId || Boolean(candidateById.get(referenceId)?.missing);
      }
      updateReference();
      [tolerance, harmonic].forEach(item => item.addEventListener("input", invalidateResults));
      if (!candidates.length) setStatus("Add BPM values or analyze a track to find matches.");
      controls.append(search);
    }

    function cueForm() {
      const byId = new Map(tracks.map(track => [track.id, track]));
      const { control: scope, ids: scopeIds } = scopes();
      const units = options([["beats", "Beats"], ["seconds", "Seconds"]]);
      const anchor = options([
        ["start", "Track start / first beat"], ["end", "Track end (use negative offsets)"], ["cue", "Named cue"],
      ]);
      const anchorName = element("input", { type: "text", placeholder: "Cue name" });
      const anchorNameField = field("Existing cue name", anchorName);
      anchorNameField.hidden = true;
      anchor.addEventListener("change", () => {
        anchorNameField.hidden = anchor.value !== "cue";
        invalidateResults();
      });
      const overwrite = element("input", { type: "checkbox" });
      const template = element("div", { className: "tools-body" });
      const rows = [];
      const unitSuffix = () => units.value === "beats" ? "beats" : "s";
      const syncUnitLabels = () => {
        const suffix = unitSuffix();
        for (const entry of rows) {
          entry.offsetLabel.textContent = `Offset (${suffix})`;
          entry.lengthLabel.textContent = `Loop (${suffix})`;
        }
      };
      units.addEventListener("change", () => {
        syncUnitLabels();
        invalidateResults();
      });
      const add = button("Add marker", () => addMarker("", rows.length * 16));
      function addMarker(nameValue, offsetValue) {
        const name = element("input", { type: "text", value: nameValue });
        const offset = element("input", { type: "number", value: String(offsetValue), step: "any", required: true });
        const length = element("input", { type: "number", min: "0", step: "any", placeholder: "None" });
        const offsetField = field(`Offset (${unitSuffix()})`, offset);
        const lengthField = field(`Loop (${unitSuffix()})`, length);
        const entry = {
          name, offset, length,
          offsetLabel: offsetField.querySelector(".form-label"),
          lengthLabel: lengthField.querySelector(".form-label"),
        };
        const remove = button("Remove", () => {
          rows.splice(rows.indexOf(entry), 1);
          row.remove();
          add.disabled = false;
          preview.disabled = !rows.length || !activeTracks.length;
          invalidateResults();
        }, false, "plain");
        remove.setAttribute("aria-label", `Remove marker ${nameValue || rows.length + 1}`);
        const row = element("div", { className: "tools-cue-row" }, [
          field("Name", name), offsetField, lengthField, remove,
        ]);
        rows.push(entry);
        template.append(row);
        add.disabled = rows.length >= 8;
        preview.disabled = !activeTracks.length;
        invalidateResults();
      }
      for (const input of [scope, units, anchorName, overwrite, template]) {
        input.addEventListener("input", invalidateResults);
      }
      const preview = button("Preview cues", () => {
        if (anchor.value === "cue" && !anchorName.value.trim()) {
          setStatus("Enter the cue name to use as an anchor.", true);
          anchorName.focus();
          return;
        }
        if (rows.some(({ offset, length }) => !offset.reportValidity() || !length.reportValidity())) return;
        const markers = rows.map(({ name, offset, length }, slot) => ({
          name: name.value.trim() || `Cue ${slot + 1}`, offset: Number(offset.value),
          units: units.value, slot, ...(length.value && { length: Number(length.value) }),
        }));
        resetResults();
        const request = {
          ids: scopeIds(),
          template: markers, overwrite: overwrite.checked, anchor: anchor.value,
          anchorName: anchorName.value.trim(),
        };
        run("previewCues", request, result => {
          const { entries, skipped, stamp } = result;
          const selected = new Set(entries.map(item => item.id));
          const cueCount = entries.reduce((count, item) => count + item.markers.length, 0);
          setStatus(`${cueCount} proposed ${cueCount === 1 ? "cue" : "cues"} across ${entries.length} ${entries.length === 1 ? "track" : "tracks"} · ${skipped.length} skipped`);
          const apply = entries.length ? resultButton("", () =>
            run("applyCuePreview", { ...request, stamp, selectedIds: [...selected] }, async applied => {
              resetResults();
              setStatus(`${applied.generated} ${applied.generated === 1 ? "cue" : "cues"} added across ${applied.updated} ${applied.updated === 1 ? "track" : "tracks"}. Undo is available in the library.`);
              if (applied.updated) await onChanged();
            }, apply)) : null;
          const syncApply = () => {
            if (!apply) return;
            apply.disabled = !selected.size;
            apply.textContent = selected.size
              ? `Apply cues to ${selected.size} ${selected.size === 1 ? "track" : "tracks"}`
              : "Apply cues to checked tracks";
          };
          syncApply();
          const items = [...entries, ...skipped];
          const pageSize = 25;
          let page = 0;
          function drawPage() {
            results.replaceChildren();
            const pendingOverviews = new Map();
            for (const item of items.slice(page * pageSize, (page + 1) * pageSize)) {
              const track = byId.get(item.id);
              const title = track ? trackName(track) : "Unavailable track";
              if (item.reason) {
                results.append(line(title, item.reason, null));
                continue;
              }
              const include = element("input", { type: "checkbox", checked: selected.has(item.id) });
              include.setAttribute("aria-label", `Apply cues to ${title}`);
              include.addEventListener("change", () => {
                if (include.checked) selected.add(item.id);
                else selected.delete(item.id);
                syncApply();
              });
              const details = item.markers.map(marker => marker.end == null
                ? `${marker.name} at ${cueTime(marker.time)}`
                : `${marker.name} from ${cueTime(marker.time)} to ${cueTime(marker.end)}`);
              if (item.replaced) details.unshift(`Replaces ${item.replaced} existing ${item.replaced === 1 ? "cue or loop" : "cues or loops"}`);
              const row = line(title, details.join(" · "), include);
              if (item.duration > 0) {
                const canvas = cueWaveform(track?.peaks, item.duration, item.markers);
                row.firstElementChild.append(canvas);
                if (track?.hasPeaks && !track.peaks) pendingOverviews.set(item.id, { canvas, item });
              }
              results.append(row);
            }
            if (pendingOverviews.size) {
              call("getTrackOverviews", { ids: [...pendingOverviews.keys()] }).then(overviews => {
                for (const [id, { canvas, item }] of pendingOverviews) {
                  if (canvas.isConnected && overviews[id]) {
                    canvas.replaceWith(cueWaveform(overviews[id], item.duration, item.markers));
                  }
                }
              }).catch(() => {});
            }
            if (items.length > pageSize) {
              previous.disabled = page === 0;
              next.disabled = (page + 1) * pageSize >= items.length;
              pageLabel.textContent = `${page * pageSize + 1}–${Math.min((page + 1) * pageSize, items.length)} of ${items.length}`;
            }
            results.scrollTop = 0;
          }
          const changePage = delta => { page += delta; drawPage(); };
          const previous = button("Previous page", () => changePage(-1));
          const next = button("Next page", () => changePage(1));
          const pageLabel = element("span", { className: "muted", role: "status" });
          if (items.length > pageSize) {
            const pagination = element("div", { className: "tools-cue-pages" }, [previous, pageLabel, next]);
            pagination.dataset.resultAction = "true";
            controls.prepend(pagination);
          }
          drawPage();
        }, preview);
      }, true);
      addMarker("Start", 0);
      addMarker("Mix in", 16);
      content.append(field("Apply to", scope), field("Anchor", anchor), anchorNameField, field("Offset units", units), template,
        element("label", { className: "tools-check" }, [overwrite, "Replace existing cue points"]));
      controls.append(add, preview);
    }

    function setListForm() {
      const requests = element("textarea", { rows: 5, placeholder: "Artist - Title, one request per line" });
      const name = element("input", { type: "text", value: "Matched set list" });
      content.append(field("Track requests or artist/title CSV", requests), field("Playlist name", name));
      requests.addEventListener("input", invalidateResults);
      const match = button("Match requests", () => {
        if (!requests.value.trim()) {
          setStatus("Paste at least one track request to match.", true);
          requests.focus();
          return;
        }
        resetResults();
        run("matchSetList", { text: requests.value }, matches => {
          const choices = new Map();
          if (!matches.length) {
            setStatus("No track requests found.");
            return;
          }
          let createdPlaylistId;
          async function openCreatedPlaylist() {
            if (createdPlaylistId && onOpenPlaylist) {
              await onOpenPlaylist(createdPlaylistId);
              openedPlaylist = true;
            } else {
              await onChanged();
            }
            dialog.close();
          }
          const save = resultButton("", event => {
            if (createdPlaylistId) {
              perform(openCreatedPlaylist, event.currentTarget);
              return;
            }
            if (!name.value.trim()) {
              setStatus("Enter a playlist name.", true);
              name.focus();
              return;
            }
            run("saveMatchedPlaylist", {
              name: name.value.trim(),
              trackIds: [...new Set(matches.map((_, index) => choices.get(index)).filter(Boolean))],
            }, async playlist => {
              createdPlaylistId = playlist.id;
              save.textContent = "Open created playlist";
              await openCreatedPlaylist();
            }, save);
          });
          function syncChoices() {
            if (createdPlaylistId) return;
            const count = new Set(choices.values()).size;
            save.disabled = !count;
            save.textContent = count ? `Create playlist · ${count} ${count === 1 ? "track" : "tracks"}` : "Create playlist";
            setStatus(`${choices.size} of ${matches.length} selected` +
              (choices.size < matches.length ? " · Unselected requests will be skipped" : ""));
          }
          let openReplacement;
          matches.forEach((item, index) => {
            const candidates = item.track
              ? [{ track: item.track, confidence: item.confidence }, ...item.alternatives]
              : [];
            const confident = item.track && !item.track.missing && item.confidence >= .90 &&
              item.confidence - (item.alternatives[0]?.confidence || 0) >= .05;
            if (confident) choices.set(index, item.track.id);
            const select = options([
              ["", "Skip this request"],
              ...candidates.map(candidate => [
                candidate.track.id, `${trackName(candidate.track)} · ${Math.round(candidate.confidence * 100)}%` +
                  (candidate.track.missing ? " · File missing" : ""),
              ]),
            ], confident ? item.track.id : "");
            const description = !item.track ? "No suggested match" : confident ? "" : "Review suggested matches";
            select.setAttribute("aria-label", `Match for ${item.query}`);
            select.addEventListener("change", () => {
              if (select.value) choices.set(index, select.value);
              else choices.delete(index);
              syncChoices();
            });
            const replace = button("Search library…", () => {
              if (openReplacement?.button === replace) {
                openReplacement.close();
                return;
              }
              openReplacement?.close();
              const close = () => {
                picker.node.remove();
                replace.setAttribute("aria-expanded", "false");
                openReplacement = null;
              };
              const picker = trackPicker(activeTracks, {
                label: `Replacement for ${item.query}`,
                selectedId: choices.get(index),
                onChange: id => {
                  if (!id) return;
                  if (![...select.options].some(option => option.value === id)) {
                    select.append(picker.select.selectedOptions[0].cloneNode(true));
                  }
                  select.value = id;
                  select.hidden = false;
                  choices.set(index, id);
                  syncChoices();
                  close();
                  select.focus();
                },
              });
              openReplacement = { button: replace, close };
              picker.node.id = `tools-setlist-replacement-${index}`;
              actions.append(picker.node);
              replace.setAttribute("aria-expanded", "true");
              replace.setAttribute("aria-controls", picker.node.id);
              picker.search.focus();
            });
            replace.disabled = !activeTracks.length;
            replace.setAttribute("aria-expanded", "false");
            select.hidden = !candidates.length;
            const actions = element("div", { className: "tools-setlist-actions" }, [select, replace]);
            results.append(line(item.query, description, actions));
          });
          syncChoices();
        }, match);
      }, true);
      controls.append(match);
    }

    function invalidateResults() {
      generation += 1;
      resetResults();
    }

    if (activeTool === "mix") mixForm();
    else if (activeTool === "cues") cueForm();
    else if (activeTool === "setlist") setListForm();
    else recipeForm();

    if (activeTool === "mix") {
      dialog.show();
      makePanelMovable(dialog, header);
    } else {
      dialog.showModal();
    }
    content.querySelector("input, select, textarea")?.focus({ preventScroll: true });
  };
})();
