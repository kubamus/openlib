(() => {
  "use strict";

  function node(tag, properties = {}, children = []) {
    const element = document.createElement(tag);
    Object.assign(element, properties);
    element.append(...children);
    return element;
  }

  window.openDuplicateReview = function openDuplicateReview({ call, onChanged }) {
    const existing = document.getElementById("library-tools-dialog");
    if (existing?.open) return;
    existing?.remove();
    if (!document.getElementById("library-tools-style")) {
      document.head.append(node("link", { id: "library-tools-style", rel: "stylesheet", href: "tools.css" }));
    }
    const dialog = node("dialog", { id: "library-tools-dialog" });
    const title = node("h2", { id: "duplicates-heading", textContent: "Review duplicates" });
    dialog.setAttribute("aria-labelledby", title.id);
    const close = node("button", { type: "button", textContent: "Close" });
    const status = node("p", { className: "muted", role: "status", textContent: "Scanning duplicate tracks…" });
    const view = node("div", { className: "tools-body" });
    dialog.append(node("header", {}, [title, close]), node("div", { className: "tools-body" }, [status, view]));
    document.body.append(dialog);
    let busy = false;
    close.addEventListener("click", () => dialog.close());
    dialog.addEventListener("cancel", event => { if (busy) event.preventDefault(); });
    dialog.addEventListener("close", () => dialog.remove(), { once: true });
    dialog.showModal();

    function render(groups) {
      view.replaceChildren();
      if (!groups.length) {
        status.textContent = "No unresolved duplicate groups.";
        return;
      }
      status.textContent = `${groups.length} duplicate ${groups.length === 1 ? "group" : "groups"}`;
      const groupSelect = node("select", {}, groups.map((group, index) => {
        const title = group.tracks[0].title;
        return node("option", { value: String(index), textContent: `${title} · ${group.tracks.length} tracks · ${group.reason}` });
      }));
      groupSelect.setAttribute("aria-label", "Duplicate group");
      const groupBody = node("div", { className: "tools-body" });
      view.append(groupSelect, groupBody);

      function renderGroup() {
        groupBody.replaceChildren();
        const groupsTracks = groups[Number(groupSelect.value)].tracks;
        const preferred = groupsTracks.find(track => !track.missing) || groupsTracks[0];
        const choices = node("ul", { className: "tools-results" });
        for (const track of groupsTracks) {
          const input = node("input", { type: "radio", name: "openlib-duplicate-keeper", value: track.id,
            checked: track.id === preferred.id });
          const name = [track.artist, track.title].filter(Boolean).join(" · ");
          input.setAttribute("aria-label", `Keep ${name} at ${track.path}`);
          const subtitle = [track.path, track.missing && "Missing audio", `${track.cues.length} cues`].filter(Boolean).join(" · ");
          const label = node("label", { className: "tools-result" }, [input, node("span", { className: "tools-result-label" }, [
            node("strong", { textContent: name }), node("small", { className: "muted", textContent: subtitle }),
          ])]);
          choices.append(node("li", {}, [label]));
        }
        const metadata = node("input", { type: "checkbox" });
        const confirm = node("input", { type: "checkbox" });
        const merge = node("button", { type: "button", className: "primary", disabled: true,
          textContent: "Keep selected track and archive duplicates" });
        confirm.addEventListener("change", () => { merge.disabled = !confirm.checked; });
        const controls = node("div", { className: "action-row" }, [merge]);
        groupBody.append(node("p", { className: "muted", textContent: "Choose the track to keep. Static playlists will point to it." }),
          choices, node("label", { className: "tools-check" }, [metadata, "Copy tags and fill empty cue and beatgrid fields"]),
          node("label", { className: "tools-check" }, [confirm, "Archive the other catalog entries and keep their files"]), controls);
        merge.addEventListener("click", async () => {
          if (busy || !confirm.checked) return;
          const keeperId = choices.querySelector("input:checked")?.value;
          if (!keeperId) return;
          const duplicateIds = groupsTracks.map(track => track.id).filter(id => id !== keeperId);
          const inputs = [groupSelect, close, merge, ...groupBody.querySelectorAll("input")];
          busy = true;
          inputs.forEach(input => { input.disabled = true; });
          status.textContent = "Reconciling duplicates…";
          try {
            const result = await call("reconcileDuplicates", {
              keeperId, duplicateIds, copyMetadata: metadata.checked, confirmed: true,
            });
            const reviewed = new Set(duplicateIds);
            const remaining = groups.map(group => ({
              ...group, tracks: group.tracks.filter(track => !reviewed.has(track.id)),
            })).filter(group => group.tracks.length > 1);
            render(remaining);
            status.textContent = `Archived ${result.archived} · Updated ${result.playlists} playlists · Undo available`;
            if (onChanged) await onChanged();
          } catch (error) {
            status.textContent = error.message || String(error);
          } finally {
            busy = false;
            inputs.forEach(input => { input.disabled = false; });
            merge.disabled = !confirm.checked;
          }
        });
      }
      groupSelect.addEventListener("change", renderGroup);
      renderGroup();
    }

    Promise.resolve().then(() => call("duplicateGroups", {})).then(groups => {
      if (dialog.open) render(groups);
    }).catch(error => {
      if (dialog.open) status.textContent = error.message || String(error);
    });
  };
})();
