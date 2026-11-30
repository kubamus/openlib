(() => {
  "use strict";

  function node(tag, properties = {}, children = []) {
    const element = document.createElement(tag);
    Object.assign(element, properties);
    element.append(...children);
    return element;
  }

  function field(label, control) {
    return node("label", { className: "form-field" }, [
      node("span", { className: "form-label", textContent: label }), control,
    ]);
  }

  function select(choices) {
    return node("select", {}, choices.map(([value, textContent]) => node("option", { value, textContent })));
  }

  function resultLine(title, detail, control = null) {
    const text = node("span", { className: "tools-result-label" }, [
      node("strong", { textContent: title }),
      node("small", { textContent: detail, className: "muted" }),
    ]);
    return node("li", { className: "tools-result" }, control ? [text, control] : [text]);
  }

  window.openFileTools = function openFileTools({
    call, pick = window.openlib.pick, tracks, selectedIds = [], visibleIds = [], selectedTrackId,
    initialTool, initialScope, onChanged, onClose,
  }) {
    const prior = document.getElementById("library-tools-dialog");
    if (prior?.open) return;
    prior?.remove();
    if (!document.getElementById("library-tools-style")) {
      document.head.append(node("link", { id: "library-tools-style", rel: "stylesheet", href: "tools.css" }));
    }

    const scoped = selectedIds.length ? selectedIds : selectedTrackId ? [selectedTrackId] : [];
    const active = tracks.filter(track => !track.archived).map(track => track.id);
    const activeSet = new Set(active);
    const visibleSet = new Set(visibleIds);
    const missing = tracks.filter(track => track.missing && !track.archived).map(track => track.id);
    const missingSet = new Set(missing);
    const dialog = node("dialog", { id: "library-tools-dialog" });
    const title = node("h2", { id: "file-tools-heading", textContent: "Audio files" });
    dialog.setAttribute("aria-labelledby", title.id);
    const close = node("button", { type: "button", className: "plain", textContent: "Close" });
    const tool = select([
      ["tags", "Write file tags"],
      ["organize", "Organize and rename audio"], ["relink", "Relink missing tracks"],
    ]);
    if (initialTool) tool.value = initialTool;
    const scope = node("select");
    const pattern = select([
      ["artistAlbum", "Artist / Album / Artist - Title"],
      ["artist", "Artist / Artist - Title"],
      ["genre", "Genre / Artist - Title"],
      ["flat", "Artist - Title"],
    ]);
    const folderPath = node("span", { className: "tools-folder-path", textContent: "No folder selected" });
    const folder = node("button", { type: "button", textContent: "Choose folder…" });
    const folderLabel = node("span", { className: "form-label" });
    const folderRow = node("div", { className: "tools-folder-row" }, [folderPath, folder]);
    const folderField = node("div", { className: "form-field" }, [folderLabel, folderRow]);
    const patternField = field("Folder layout", pattern);
    const relinkMode = select([["scan", "Find matching files"], ["root", "Replace a folder or drive path"]]);
    const relinkModeField = field("Match replacements by", relinkMode);
    const oldRoot = node("input", { type: "text", spellcheck: false, placeholder: "/Volumes/Previous Drive/Music" });
    const oldRootField = field("Previous music folder path", oldRoot);
    const note = node("p", { className: "muted" });
    const status = node("p", { className: "muted", role: "status" });
    const setStatus = (message, error = false) => {
      status.textContent = message;
      status.classList.toggle("status-error", error);
      status.classList.toggle("muted", !error);
    };
    const results = node("ul", { className: "tools-results" });
    const summary = node("p", { className: "muted", role: "status", hidden: true });
    const preview = node("button", { type: "button", className: "primary", textContent: "Preview" });
    const confirmed = node("input", { type: "checkbox" });
    const confirmLabel = document.createTextNode("");
    const check = node("label", { className: "tools-check" }, [confirmed, confirmLabel]);
    const apply = node("button", { type: "button", className: "danger", textContent: "Confirm and apply", disabled: true });
    dialog.append(node("header", {}, [title, close]), node("div", { className: "tools-body" }, [
      field("Tool", tool), field("Apply to", scope), relinkModeField, oldRootField,
      folderField, patternField, note, node("div", { className: "action-row" }, [preview]),
      status, results, summary, check, node("div", { className: "action-row" }, [apply]),
    ]));
    document.body.append(dialog);
    const folders = { organize: "", relink: "" };
    let busy = false;
    let plan = null;
    let chosen = new Map();
    const tags = () => tool.value === "tags";
    const relink = () => tool.value === "relink";
    const eligible = ids => [...new Set(ids)].filter(id => relink() ? missingSet.has(id) : activeSet.has(id));
    const selected = () => eligible(scoped);
    const visible = () => eligible(visibleIds);
    const library = () => relink() ? missing : active;
    const scopeOptions = {
      selection: selected,
      visible,
      library,
    };
    const selectedScope = () => scopeOptions[scope.value]?.() || [];

    function setScope(preferred = scope.value) {
      const selection = selected();
      const current = visible();
      const all = library();
      const hidden = selection.filter(id => !visibleSet.has(id)).length;
      const selectionLabel = hidden ? `Selected tracks (${selection.length} · ${hidden} outside this view)`
        : `Selected tracks (${selection.length})`;
      const label = relink() ? "All missing tracks" : "All active tracks";
      scope.replaceChildren(...[
        ["", "Choose tracks…"],
        ...(selection.length ? [["selection", selectionLabel]] : []),
        ...(current.length ? [["visible", `Filtered results (${current.length})`]] : []),
        ["library", `${label} (${all.length})`],
      ].map(([value, textContent]) => node("option", { value, textContent })));
      scope.value = [...scope.options].some(option => option.value === preferred)
        ? preferred : selection.length ? "selection" : "";
    }

    function sync() {
      close.disabled = busy;
      for (const control of [tool, scope, pattern, folder, relinkMode, oldRoot, confirmed]) control.disabled = busy;
      preview.disabled = busy || (!tags() && !folders[tool.value]) || !selectedScope().length
        || (relink() && relinkMode.value === "root" && !oldRoot.value.trim());
      const pathKeys = [...chosen.values()].map(entry => entry.destination?.normalize("NFC").toLocaleLowerCase());
      const conflict = relink() && new Set(pathKeys).size !== pathKeys.length;
      apply.disabled = busy || !plan || !confirmed.checked || !chosen.size || conflict;
      apply.textContent = chosen.size ? `Apply to ${chosen.size} ${chosen.size === 1 ? "track" : "tracks"}` : "Apply changes";
      check.hidden = !chosen.size;
      apply.hidden = !chosen.size;
      summary.hidden = !plan;
      summary.textContent = conflict ? "Choose a different replacement for each track."
        : `${chosen.size} of ${plan?.count ?? 0} possible changes selected`;
      summary.classList.toggle("status-error", conflict);
      summary.classList.toggle("muted", !conflict);
      for (const input of results.querySelectorAll("input, select, button")) input.disabled = busy;
    }

    function reset() {
      plan = null;
      chosen = new Map();
      confirmed.checked = false;
      check.hidden = true;
      apply.hidden = true;
      results.replaceChildren();
      setStatus("");
      folderField.hidden = tags();
      patternField.hidden = tags() || relink();
      relinkModeField.hidden = !relink();
      oldRootField.hidden = !relink() || relinkMode.value !== "root";
      folderLabel.textContent = relink() ? "New music folder" : "Destination";
      const currentFolder = folders[tool.value];
      folderPath.textContent = currentFolder || "No folder selected";
      folderPath.title = currentFolder || "";
      folderPath.classList.toggle("has-path", Boolean(currentFolder));
      folder.textContent = currentFolder ? "Change folder…" : "Choose folder…";
      confirmLabel.data = relink() ? "Update the catalog to use these replacement files" : "Apply these changes to the original audio files";
      if (tags()) {
        note.textContent = "Write catalog metadata to MP3, FLAC, and M4A files. OpenLib saves a copy of each original before writing.";
      } else if (relink()) {
        note.textContent = relinkMode.value === "root"
          ? "Tracks keep the same relative path under the new music folder."
          : "OpenLib matches filenames and favors the closest folder layout. Choose among ties in the preview.";
      } else {
        note.textContent = "Review the new paths before moving files. OpenLib updates linked tracks and keeps playlist membership.";
      }
      sync();
    }

    async function run(operation, handle) {
      if (busy) return;
      busy = true;
      setStatus("Working…");
      sync();
      try {
        const result = await operation();
        if (dialog.open) await handle(result);
      } catch (error) {
        setStatus(error.message || String(error), true);
      } finally {
        busy = false;
        sync();
      }
    }

    close.addEventListener("click", () => dialog.close());
    dialog.addEventListener("cancel", event => { if (busy) event.preventDefault(); });
    dialog.addEventListener("close", () => {
      dialog.remove();
      onClose?.();
    }, { once: true });
    tool.addEventListener("change", () => {
      setScope(scope.value || "selection");
      reset();
    });
    [pattern, scope, relinkMode].forEach(control => control.addEventListener("change", reset));
    oldRoot.addEventListener("input", reset);
    confirmed.addEventListener("change", sync);
    folder.addEventListener("click", () => run(
      () => pick({ mode: "folder", title: relink() ? "Choose the new music folder" : "Choose a destination folder" }),
      ([value]) => {
        if (value) folders[tool.value] = value;
        reset();
      },
    ));
    preview.addEventListener("click", () => {
      reset();
      const payload = { ids: selectedScope(), root: folders[tool.value], pattern: pattern.value };
      if (relink() && relinkMode.value === "root") payload.oldRoot = oldRoot.value;
      run(() => call(tags() ? "previewTagWrite" : relink() ? "previewRelink" : "previewOrganize", payload), result => {
        const ambiguous = result.ambiguous || [];
        plan = { payload, count: result.entries.length + ambiguous.length };
        const narrow = scope.value === "selection" || relink();
        setStatus(`${result.entries.length} ready · ${ambiguous.length} need a choice · ${result.skipped.length} skipped`);
        let toggleAll;
        const syncSelection = () => {
          if (toggleAll) toggleAll.textContent = result.entries.every(entry => chosen.has(entry.id))
            ? "Clear ready changes" : "Include ready changes";
          confirmed.checked = false;
          sync();
        };
        if (result.entries.length > 1) {
          toggleAll = node("button", { type: "button", textContent: narrow ? "Clear ready changes" : "Include ready changes" });
          toggleAll.addEventListener("click", () => {
            const include = !result.entries.every(entry => chosen.has(entry.id));
            for (const input of results.querySelectorAll("[data-preview-entry]")) {
              input.checked = include;
            }
            for (const entry of result.entries) {
              if (include) chosen.set(entry.id, entry);
              else chosen.delete(entry.id);
            }
            syncSelection();
          });
          results.append(node("li", { className: "tools-result" }, [toggleAll]));
        }
        for (const entry of result.entries) {
          const checkbox = node("input", { type: "checkbox", checked: narrow });
          checkbox.dataset.previewEntry = entry.id;
          if (narrow) chosen.set(entry.id, entry);
          checkbox.setAttribute("aria-label", `Include ${entry.title}`);
          checkbox.addEventListener("change", () => {
            if (checkbox.checked) chosen.set(entry.id, entry);
            else chosen.delete(entry.id);
            syncSelection();
          });
          const line = resultLine(entry.title, entry.path, checkbox);
          const change = tags() ? Object.entries(entry.tags).map(([key, value]) => {
            const before = entry.previousTags && (entry.previousTags[key] || "Empty");
            return before ? `${key}: ${before} → ${value || "Empty"}` : `${key}: ${value || "Empty"}`;
          }) : [`New path: ${entry.destination}`];
          for (const textContent of change) {
            line.querySelector(".tools-result-label").append(node("small", { textContent }));
          }
          results.append(line);
        }
        for (const item of ambiguous) {
          const alternatives = select([["", "Choose replacement…"],
            ...item.choices.map((entry, index) => [String(index), entry.destination]),
          ]);
          alternatives.setAttribute("aria-label", `Replacement for ${item.title} at ${item.path}`);
          alternatives.addEventListener("change", () => {
            confirmed.checked = false;
            const entry = alternatives.value && item.choices[Number(alternatives.value)];
            if (entry) {
              chosen.set(item.id, entry);
              alternatives.title = entry.destination;
            } else {
              chosen.delete(item.id);
              alternatives.removeAttribute("title");
            }
            sync();
          });
          results.append(resultLine(item.title, `${item.path} · ${item.reason}`, alternatives));
        }
        for (const entry of result.skipped) results.append(resultLine(entry.title, entry.reason));
      });
    });
    apply.addEventListener("click", () => {
      if (!plan || !confirmed.checked) return;
      const payload = { ...plan.payload, entries: [...chosen.values()], confirmed: true };
      run(() => call(tags() ? "applyTagWrite" : relink() ? "applyRelink" : "applyOrganize", payload), async result => {
        reset();
        setStatus(relink()
          ? `${result.completed.length} relinked · Undo available`
          : `${result.completed.length} completed · ${result.errors.length} failed`, result.errors.length > 0 && !result.completed.length);
        for (const entry of result.completed) {
          const detail = entry.backup ? `Original saved to ${entry.backup}` : [entry.path, entry.warning].filter(Boolean).join(" · ");
          results.append(resultLine(entry.title, detail));
        }
        for (const entry of result.errors) results.append(resultLine(entry.title, entry.reason));
        if (result.completed.length) await onChanged?.();
      });
    });

    setScope(initialScope || "selection");
    reset();
    dialog.showModal();
    tool.focus({ preventScroll: true });
  };
})();
