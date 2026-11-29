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
    call, tracks, selectedTrackId, selectedIds = [], onChanged = async () => {}, onPlay, onClose,
    initialTool = "recipes",
  }) {
    const existing = document.getElementById("library-tools-dialog");
    if (existing?.open) return;
    existing?.remove();
    if (!document.getElementById("library-tools-style")) {
      document.head.append(element("link", { id: "library-tools-style", rel: "stylesheet", href: "tools.css" }));
    }
    const dialog = element("dialog", { id: "library-tools-dialog" });
    const heading = element("h2", { id: "library-tools-heading", textContent: "Prep & cleanup tools" });
    dialog.setAttribute("aria-labelledby", heading.id);
    const header = element("header", {}, [heading, button("Close", () => dialog.close(), false, "plain")]);
    const content = element("div", { id: "tools-panel", className: "tools-body" });
    content.setAttribute("role", "tabpanel");
    const status = element("p", { className: "muted", role: "status" });
    const setStatus = (message, error = false) => {
      status.textContent = message;
      status.classList.toggle("status-error", error);
      status.classList.toggle("muted", !error);
    };
    let activeTool = toolDefinitions.some(([id]) => id === initialTool) ? initialTool : "recipes";
    const tabButtons = [];
    const tabs = element("div", { className: "tools-tabs" }, toolDefinitions.map(([id, label]) => {
      const tab = element("button", { type: "button", id: `tools-tab-${id}`, className: "tools-tab", textContent: label });
      tab.setAttribute("role", "tab");
      tab.setAttribute("aria-controls", "tools-panel");
      tab.dataset.toolTab = id;
      tab.addEventListener("click", () => {
        if (busy || activeTool === id) return;
        activeTool = id;
        show();
      });
      tabButtons.push(tab);
      return tab;
    }));
    tabs.setAttribute("role", "tablist");
    tabs.setAttribute("aria-label", "Preparation tools");
    tabs.addEventListener("keydown", event => {
      if (busy) return;
      const idx = tabButtons.indexOf(document.activeElement);
      if (idx < 0) return;
      let nextIdx = -1;
      if (event.key === "ArrowRight") nextIdx = (idx + 1) % tabButtons.length;
      else if (event.key === "ArrowLeft") nextIdx = (idx - 1 + tabButtons.length) % tabButtons.length;
      else if (event.key === "Home") nextIdx = 0;
      else if (event.key === "End") nextIdx = tabButtons.length - 1;
      if (nextIdx < 0) return;
      event.preventDefault();
      activeTool = tabButtons[nextIdx].dataset.toolTab;
      show();
      tabButtons[nextIdx].focus();
    });
    const results = element("ul", { className: "tools-results" });
    const controls = element("div", { className: "action-row" });
    dialog.append(header, element("div", { className: "tools-body" }, [
      tabs, content, controls, status, results,
    ]));
    document.body.append(dialog);
    dialog.addEventListener("close", () => {
      dialog.remove();
      onClose?.();
    }, { once: true });
    let generation = 0;
    let busy = false;

    async function run(action, payload, showResult, trigger) {
      if (busy) return;
      const view = generation;
      setStatus("Working…");
      busy = true;
      trigger.disabled = true;
      tabButtons.forEach(tab => { tab.disabled = true; });
      try {
        const result = await call(action, payload);
        if (view === generation && dialog.open) await showResult(result);
      } catch (error) {
        if (view === generation && dialog.open) setStatus(error.message || String(error), true);
      } finally {
        busy = false;
        trigger.disabled = false;
        tabButtons.forEach(tab => { tab.disabled = false; });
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
      const scope = options([
        ...(selectedIds.length ? [["selection", `Selected tracks (${selectedIds.length})`]] : []),
        ["library", "All active tracks"],
      ]);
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
          ids: scope.value === "selection" ? selectedIds : [], operation: operation.value,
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
      controls.append(preview);
      updateForm();
    }

    function mixForm() {
      const candidates = tracks.filter(track => track.bpm > 0 && !track.archived);
      const reference = options(
        candidates.length ? candidates.map(track => [track.id, trackName(track)]) : [["", "No tracks with BPM"]],
        selectedTrackId,
      );
      reference.disabled = !candidates.length;
      const tolerance = element("input", { type: "number", value: "6", min: "0.1", max: "100", step: "0.5" });
      const harmonic = element("input", { type: "checkbox", checked: true });
      content.append(field("Reference track", reference), field("BPM tolerance (%)", tolerance),
        element("label", { className: "tools-check" }, [harmonic, "Harmonic matches only"]));
      const search = button("Find tracks", () => {
        resetResults();
        run("mixableTracks", { id: reference.value, tolerance: Number(tolerance.value),
          harmonicOnly: harmonic.checked }, matches => {
          setStatus(matches.length
            ? `${matches.length} ${matches.length === 1 ? "track matches" : "tracks match"}`
            : "No tracks match these settings");
          for (const match of matches) {
            const play = onPlay ? button("Play", () => {
              onPlay(match.track.id);
              dialog.close();
            }) : null;
            results.append(line(trackName(match.track),
              [match.track.key, `${match.effectiveBpm} BPM`, `${match.tempoDifference}% tempo change`, match.keyMatch]
                .filter(Boolean).join(" · "), play));
          }
        }, search);
      }, true);
      search.disabled = !candidates.length;
      [reference, tolerance, harmonic].forEach(item => item.addEventListener("input", invalidateResults));
      if (!candidates.length) setStatus("Add BPM values or analyze a track to find matches.");
      controls.append(search);
    }

    function cueForm() {
      const eligible = tracks.filter(track => !track.archived);
      const byId = new Map(tracks.map(track => [track.id, track]));
      const scope = options([
        ...(selectedIds.length ? [["selection", `Selected tracks (${selectedIds.length})`]] : []),
        ["library", `All active tracks (${eligible.length})`],
      ]);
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
          preview.disabled = !rows.length || !eligible.length;
          invalidateResults();
        }, false, "plain");
        remove.setAttribute("aria-label", `Remove marker ${nameValue || rows.length + 1}`);
        const row = element("div", { className: "tools-cue-row" }, [
          field("Name", name), offsetField, lengthField, remove,
        ]);
        rows.push(entry);
        template.append(row);
        add.disabled = rows.length >= 8;
        preview.disabled = !eligible.length;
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
          ids: scope.value === "selection" ? selectedIds : eligible.map(track => track.id),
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
          const matchedCount = matches.filter(item => item.track).length;
          setStatus(`${matchedCount} of ${matches.length} ${matches.length === 1 ? "request" : "requests"} matched`);
          if (!matchedCount) {
            for (const item of matches) results.append(line(item.query, "No match", null));
            return;
          }
          const save = resultButton("Create playlist", () => {
            if (!name.value.trim()) {
              setStatus("Enter a playlist name.", true);
              name.focus();
              return;
            }
            run("saveMatchedPlaylist", {
              name: name.value.trim(),
              trackIds: [...choices.entries()].sort(([first], [second]) => first - second).map(([, id]) => id),
            }, async () => {
              await onChanged();
              dialog.close();
            }, save);
          });
          matches.forEach((item, index) => {
            if (!item.track) {
              results.append(line(item.query, "No match", null));
              return;
            }
            const candidates = [{ track: item.track, confidence: item.confidence }, ...item.alternatives];
            choices.set(index, item.track.id);
            const select = options([
              ...candidates.map(candidate => [
                candidate.track.id, `${trackName(candidate.track)} · ${Math.round(candidate.confidence * 100)}%`,
              ]),
              ["", "Skip"],
            ], item.track.id);
            select.setAttribute("aria-label", `Match for ${item.query}`);
            select.addEventListener("change", () => {
              if (select.value) choices.set(index, select.value);
              else choices.delete(index);
              save.disabled = !choices.size;
            });
            results.append(line(item.query, item.track.missing ? "Audio file is missing" : "", select));
          });
        }, match);
      }, true);
      controls.append(match);
    }

    function invalidateResults() {
      generation += 1;
      resetResults();
    }

    function show() {
      generation += 1;
      content.replaceChildren();
      controls.replaceChildren();
      resetResults();
      for (const tab of tabButtons) {
        const isCurrent = tab.dataset.toolTab === activeTool;
        tab.classList.toggle("active", isCurrent);
        tab.setAttribute("aria-selected", String(isCurrent));
        tab.tabIndex = isCurrent ? 0 : -1;
        if (isCurrent) content.setAttribute("aria-labelledby", tab.id);
      }
      if (activeTool === "mix") mixForm();
      else if (activeTool === "cues") cueForm();
      else if (activeTool === "setlist") setListForm();
      else recipeForm();
    }

    show();
    dialog.showModal();
    tabButtons.find(tab => tab.dataset.toolTab === activeTool)?.focus({ preventScroll: true });
  };
})();
