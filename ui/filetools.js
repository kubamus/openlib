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

  window.openFileTools = function openFileTools({ call, tracks, selectedIds = [], selectedTrackId, playlist, initialTool, onChanged, onClose }) {
    const prior = document.getElementById("library-tools-dialog");
    if (prior?.open) return;
    prior?.remove();
    if (!document.getElementById("library-tools-style")) {
      document.head.append(node("link", { id: "library-tools-style", rel: "stylesheet", href: "tools.css" }));
    }

    const scoped = selectedIds.length ? selectedIds : selectedTrackId ? [selectedTrackId] : [];
    const active = tracks.filter(track => !track.archived).map(track => track.id);
    const missing = tracks.filter(track => track.missing && !track.archived).map(track => track.id);
    const missingSet = new Set(missing);
    const selectedMissing = selectedIds.filter(id => missingSet.has(id));
    const dialog = node("dialog", { id: "library-tools-dialog" });
    const title = node("h2", { id: "file-tools-heading", textContent: "Audio files" });
    dialog.setAttribute("aria-labelledby", title.id);
    const close = node("button", { type: "button", className: "plain", textContent: "Close" });
    const tool = select([
      ["tags", "Write file tags"], ["rekordbox", "Write tags and ratings for Rekordbox"],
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
    const note = node("p", { className: "muted" });
    const status = node("p", { className: "muted", role: "status" });
    const setStatus = (message, error = false) => {
      status.textContent = message;
      status.classList.toggle("status-error", error);
      status.classList.toggle("muted", !error);
    };
    const results = node("ul", { className: "tools-results" });
    const preview = node("button", { type: "button", className: "primary", textContent: "Preview" });
    const confirmed = node("input", { type: "checkbox" });
    const confirmLabel = document.createTextNode("");
    const check = node("label", { className: "tools-check" }, [confirmed, confirmLabel]);
    const apply = node("button", { type: "button", className: "danger", textContent: "Confirm and apply", disabled: true });
    const actions = node("div", { className: "action-row" }, [preview, apply]);
    dialog.append(node("header", {}, [title, close]), node("div", { className: "tools-body" }, [
      field("Tool", tool), field("Apply to", scope), folderField, patternField, note, actions, check, status, results,
    ]));
    document.body.append(dialog);
    const folders = { organize: "", relink: "" };
    let busy = false;
    let plan = null;
    let chosen = new Set();
    const rekordbox = () => tool.value === "rekordbox";
    const tags = () => tool.value === "tags" || rekordbox();
    const relink = () => tool.value === "relink";
    const selected = () => relink() ? selectedMissing : scoped;
    const library = () => relink() ? missing : active;
    const selectedScope = () => {
      if (scope.value === "playlist") return playlist.trackIds;
      return scope.value === "selection" ? selected() : library();
    };

    function setScope() {
      const selection = selected();
      const all = library();
      const label = relink() ? "All missing tracks" : "All active tracks";
      scope.replaceChildren(...[
        ...(rekordbox() && playlist ? [["playlist", `Playlist: ${playlist.name} (${playlist.trackIds.length})`]] : []),
        ...(selection.length ? [["selection", `Selected tracks (${selection.length})`]] : []),
        ["library", `${label} (${all.length})`],
      ].map(([value, textContent]) => node("option", { value, textContent })));
    }

    function sync() {
      close.disabled = busy;
      for (const control of [tool, scope, pattern, folder, confirmed]) control.disabled = busy;
      preview.disabled = busy || (!tags() && !folders[tool.value]) || !selectedScope().length;
      apply.disabled = busy || !plan || !confirmed.checked || !chosen.size;
      apply.textContent = plan && chosen.size ? `Confirm and apply (${chosen.size})` : "Confirm and apply";
      for (const input of results.querySelectorAll("input")) input.disabled = busy;
    }

    function reset() {
      plan = null;
      chosen = new Set();
      confirmed.checked = false;
      check.hidden = true;
      apply.hidden = true;
      results.replaceChildren();
      setStatus("");
      folderField.hidden = tags();
      patternField.hidden = tags() || relink();
      folderLabel.textContent = relink() ? "New music folder" : "Destination";
      const currentFolder = folders[tool.value];
      folderPath.textContent = currentFolder || "No folder selected";
      folderPath.title = currentFolder || "";
      folderPath.classList.toggle("has-path", Boolean(currentFolder));
      folder.textContent = currentFolder ? "Change folder…" : "Choose folder…";
      confirmLabel.data = rekordbox() ? "Update the Comment field in the original audio files"
        : relink() ? "Update the catalog to use these replacement files" : "Apply these changes to the original audio files";
      if (rekordbox()) {
        note.textContent = "Write tags and ratings as text in the Comment field of MP3, FLAC, and M4A files. OpenLib backs up each original. In Rekordbox, select the tracks and choose Reload Tag to refresh their Comments.";
      } else if (tags()) {
        note.textContent = "Write catalog metadata to MP3, FLAC, and M4A files. OpenLib saves a copy of each original before writing.";
      } else if (relink()) {
        note.textContent = "OpenLib matches filenames and favors the closest folder layout. Review the paths before applying. Your audio and playlist membership stay in place.";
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
      setScope();
      reset();
    });
    [pattern, scope].forEach(control => control.addEventListener("change", reset));
    confirmed.addEventListener("change", sync);
    folder.addEventListener("click", () => run(
      () => window.openlib.pick({ mode: "folder", title: relink() ? "Choose the new music folder" : "Choose a destination folder" }),
      ([value]) => {
        if (value) folders[tool.value] = value;
        reset();
      },
    ));
    preview.addEventListener("click", () => {
      reset();
      const payload = { ids: selectedScope(), root: folders[tool.value], pattern: pattern.value };
      if (rekordbox()) payload.rekordboxComments = true;
      run(() => call(tags() ? "previewTagWrite" : relink() ? "previewRelink" : "previewOrganize", payload), result => {
        plan = { payload, entries: result.entries };
        chosen = new Set(result.entries.map(entry => entry.id));
        setStatus(`${result.entries.length} ready · ${result.skipped.length} skipped`);
        for (const entry of result.entries) {
          const checkbox = node("input", { type: "checkbox", checked: true });
          checkbox.setAttribute("aria-label", `Include ${entry.title}`);
          checkbox.addEventListener("change", () => {
            if (checkbox.checked) chosen.add(entry.id);
            else chosen.delete(entry.id);
            sync();
          });
          const detail = rekordbox() ? `${entry.path} · Comment: ${entry.tags.comment}` : tags()
            ? `${entry.path} · ${Object.entries(entry.tags).map(([key, value]) => `${key}: ${value}`).join(" · ")}`
            : `${entry.path} → ${entry.destination}`;
          results.append(resultLine(entry.title, detail, checkbox));
        }
        for (const entry of result.skipped) results.append(resultLine(entry.title, entry.reason));
        check.hidden = !result.entries.length;
        apply.hidden = !result.entries.length;
      });
    });
    apply.addEventListener("click", () => {
      if (!plan || !confirmed.checked) return;
      const payload = { ...plan.payload, entries: plan.entries.filter(entry => chosen.has(entry.id)), confirmed: true };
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

    setScope();
    reset();
    dialog.showModal();
    tool.focus({ preventScroll: true });
  };
})();
