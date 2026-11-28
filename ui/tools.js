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
    ["recipes", "Batch recipes", "Preview and apply bulk metadata cleanup across tracks with full Undo support."],
    ["cues", "Cue generator", "Generate beat-aligned hot cues and loops from a reusable template."],
    ["mix", "Mixable tracks", "Find harmonically compatible tracks within your BPM tolerance."],
    ["setlist", "Set list matcher", "Match pasted track requests or CSV rows against your local library."],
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

  function button(text, action, primary = false) {
    const node = element("button", { type: "button", textContent: text, className: primary ? "primary" : "" });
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

  window.openLibraryTools = function openLibraryTools({
    call, tracks, selectedTrackId, selectedIds = [], onChanged = async () => {}, onPlay,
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
    const header = element("header", {}, [heading, button("Close", () => dialog.close())]);
    const content = element("div", { className: "tools-body" });
    const hint = element("p", { className: "tools-hint" });
    const status = element("p", { className: "muted", role: "status" });
    let activeTool = toolDefinitions.some(([id]) => id === initialTool) ? initialTool : "recipes";
    const tabButtons = [];
    const tabs = element("div", { className: "tools-tabs" }, toolDefinitions.map(([id, label]) => {
      const tab = element("button", { type: "button", className: "tools-tab", textContent: label });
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
    const results = element("ul", { className: "tools-results" });
    const controls = element("div", { className: "action-row" });
    dialog.append(header, element("div", { className: "tools-body" }, [
      tabs, hint, content, controls, status, results,
    ]));
    document.body.append(dialog);
    dialog.addEventListener("close", () => dialog.remove(), { once: true });
    let generation = 0;
    let busy = false;

    async function run(action, payload, showResult, trigger) {
      if (busy) return;
      const view = generation;
      status.textContent = "Working…";
      busy = true;
      trigger.disabled = true;
      tabButtons.forEach(tab => { tab.disabled = true; });
      try {
        const result = await call(action, payload);
        if (view === generation && dialog.open) await showResult(result);
      } catch (error) {
        if (view === generation && dialog.open) status.textContent = error.message || String(error);
      } finally {
        busy = false;
        trigger.disabled = false;
        tabButtons.forEach(tab => { tab.disabled = false; });
      }
    }

    function resetResults() {
      status.textContent = "";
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
      const fields = field("Track field", fieldSelect);
      const updateForm = () => {
        findField.hidden = operation.value !== "replace";
        valueField.hidden = !["replace", "prefix", "suffix"].includes(operation.value);
        fields.hidden = operation.value === "splitArtist";
        invalidateResults();
      };
      operation.addEventListener("change", updateForm);
      [fieldSelect, scope, find, value].forEach(item => item.addEventListener("input", invalidateResults));
      content.append(field("Apply to", scope), field("Recipe", operation), fields, findField, valueField);
      const preview = button("Preview changes", () => {
        resetResults();
        run("previewRecipe", {
          ids: scope.value === "selection" ? selectedIds : [], operation: operation.value,
          field: fieldSelect.value, find: find.value, value: value.value,
        }, updates => {
          status.textContent = updates.length ? `${updates.length} tracks have changes` : "No changes found";
          const selected = new Set(updates.map(item => item.id));
          for (const item of updates) {
            const checkbox = element("input", { type: "checkbox", checked: true });
            checkbox.setAttribute("aria-label", `Include edit to ${item.title}`);
            checkbox.addEventListener("change", () => {
              if (checkbox.checked) selected.add(item.id);
              else selected.delete(item.id);
              apply.disabled = selected.size === 0;
            });
            const detail = Object.entries(item.changes).map(([key, after]) =>
              `${key} · ${item.before[key] || "(empty)"} → ${after || "(empty)"}`).join("  |  ");
            results.append(line(item.title, detail, checkbox));
          }
          if (!updates.length) return;
          const apply = resultButton("Apply checked changes", () => run("applyRecipe", {
            updates: updates.filter(item => selected.has(item.id)),
          }, async result => {
            resetResults();
            status.textContent = `${result.updated} tracks updated. Undo is available in the library.`;
            await onChanged();
            dialog.close();
          }, apply));
        }, preview);
      }, true);
      controls.append(preview);
      updateForm();
    }

    function mixForm() {
      const candidates = tracks.filter(track => track.bpm > 0 && !track.archived);
      const reference = options(candidates.map(track => [track.id, trackName(track)]), selectedTrackId);
      const tolerance = element("input", { type: "number", value: "6", min: "0.1", max: "100", step: "0.5" });
      const harmonic = element("input", { type: "checkbox", checked: true });
      content.append(field("Reference track", reference), field("BPM tolerance (%)", tolerance),
        element("label", { className: "tools-check" }, [harmonic, "Harmonic matches only"]));
      const search = button("Find tracks", () => {
        resetResults();
        run("mixableTracks", { id: reference.value, tolerance: Number(tolerance.value),
          harmonicOnly: harmonic.checked }, matches => {
          status.textContent = matches.length ? `${matches.length} tracks match` : "No tracks match these settings";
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
      if (!candidates.length) status.textContent = "Add BPM values or analyze a track to find matches.";
      controls.append(search);
    }

    function cueForm() {
      const eligible = tracks.filter(track => !track.archived);
      const scope = options([
        ...(selectedIds.length ? [["selection", `Selected tracks (${selectedIds.length})`]] : []),
        ["library", `All active tracks (${eligible.length})`],
      ]);
      const units = options([["beats", "Beats"], ["seconds", "Seconds"]]);
      const overwrite = element("input", { type: "checkbox" });
      const template = element("div", { className: "tools-body" });
      const rows = [];
      const add = button("Add marker", () => addMarker("", rows.length * 16));
      function addMarker(nameValue, offsetValue) {
        const name = element("input", { type: "text", value: nameValue });
        const offset = element("input", { type: "number", value: String(offsetValue), step: "any" });
        const length = element("input", { type: "number", min: "0", step: "any", placeholder: "None" });
        const entry = { name, offset, length };
        const remove = button("Remove", () => {
          rows.splice(rows.indexOf(entry), 1);
          row.remove();
          add.disabled = false;
          generate.disabled = !rows.length || !eligible.length;
        });
        const row = element("div", { className: "tools-cue-row" }, [
          field("Name", name), field("Offset", offset), field("Loop length", length), remove,
        ]);
        rows.push(entry);
        template.append(row);
        add.disabled = rows.length >= 8;
        generate.disabled = !eligible.length;
      }
      const generate = button("Generate cues", () => {
        const markers = rows.map(({ name, offset, length }, slot) => ({
          name: name.value.trim() || `Cue ${slot + 1}`, offset: Number(offset.value),
          units: units.value, slot, ...(length.value && { length: Number(length.value) }),
        }));
        resetResults();
        run("generateCues", {
          ids: scope.value === "selection" ? selectedIds : eligible.map(track => track.id),
          template: markers, overwrite: overwrite.checked,
        }, async result => {
          status.textContent = `${result.generated} cues generated across ${result.updated} tracks`;
          for (const item of result.skipped || []) {
            const track = tracks.find(track => track.id === item.id);
            results.append(line(track ? trackName(track) : "Skipped track", item.reason, null));
          }
          if (result.updated) await onChanged();
        }, generate);
      }, true);
      addMarker("Start", 0);
      addMarker("Mix in", 16);
      content.append(field("Apply to", scope), field("Offset units", units), template,
        element("label", { className: "tools-check" }, [overwrite, "Replace existing cue points"]));
      controls.append(add, generate);
    }

    function setListForm() {
      const requests = element("textarea", { rows: 5, placeholder: "Artist - Title, one request per line" });
      const name = element("input", { type: "text", value: "Matched set list" });
      content.append(field("Track requests or artist/title CSV", requests), field("Playlist name", name));
      requests.addEventListener("input", invalidateResults);
      const match = button("Match requests", () => {
        resetResults();
        run("matchSetList", { text: requests.value }, matches => {
          const choices = new Map();
          status.textContent = `${matches.filter(item => item.track).length} of ${matches.length} requests matched`;
          if (!matches.some(item => item.track)) {
            for (const item of matches) results.append(line(item.query, "No match", null));
            return;
          }
          const save = resultButton("Create playlist", () => run("saveMatchedPlaylist", {
            name: name.value,
            trackIds: [...choices.entries()].sort(([first], [second]) => first - second).map(([, id]) => id),
          }, async () => {
            await onChanged();
            dialog.close();
          }, save));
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
      const def = toolDefinitions.find(([id]) => id === activeTool);
      hint.textContent = def ? def[2] : "";
      for (const tab of tabButtons) {
        const isCurrent = tab.dataset.toolTab === activeTool;
        tab.classList.toggle("active", isCurrent);
        tab.setAttribute("aria-selected", String(isCurrent));
      }
      if (activeTool === "mix") mixForm();
      else if (activeTool === "cues") cueForm();
      else if (activeTool === "setlist") setListForm();
      else recipeForm();
    }

    show();
    dialog.showModal();
  };
})();
