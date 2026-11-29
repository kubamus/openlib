(() => {
  "use strict";

  function node(tag, properties = {}, children = []) {
    const element = document.createElement(tag);
    Object.assign(element, properties);
    element.append(...children);
    return element;
  }

  window.openDuplicateReview = function openDuplicateReview({ call, onChanged, onClose }) {
    const existing = document.getElementById("library-tools-dialog");
    if (existing?.open) return;
    existing?.remove();
    if (!document.getElementById("library-tools-style")) {
      document.head.append(node("link", { id: "library-tools-style", rel: "stylesheet", href: "tools.css" }));
    }
    const dialog = node("dialog", { id: "library-tools-dialog" });
    const title = node("h2", { id: "duplicates-heading", textContent: "Review duplicates" });
    dialog.setAttribute("aria-labelledby", title.id);
    const close = node("button", { type: "button", className: "plain", textContent: "Close" });
    const scanAudio = node("button", {
      type: "button",
      textContent: "Scan audio signatures",
      title: "Compare decoded audio to detect re-encoded copies with different filenames or tags",
    });
    const status = node("p", { className: "muted", role: "status", textContent: "Scanning duplicate tracks…" });
    const setStatus = (message, error = false) => {
      status.textContent = message;
      status.classList.toggle("status-error", error);
      status.classList.toggle("muted", !error);
    };
    const view = node("div", { className: "tools-body" });
    dialog.append(node("header", {}, [title, close]), node("div", { className: "tools-body" }, [
      node("div", { className: "action-row" }, [scanAudio]), status, view,
    ]));
    document.body.append(dialog);
    let busy = false;
    let scannedAudio = false;
    close.addEventListener("click", () => dialog.close());
    dialog.addEventListener("cancel", event => { if (busy) event.preventDefault(); });
    dialog.addEventListener("close", () => {
      dialog.remove();
      onClose?.();
    }, { once: true });
    dialog.showModal();
    scanAudio.focus({ preventScroll: true });

    function render(groups) {
      view.replaceChildren();
      if (!groups.length) {
        setStatus(scannedAudio
          ? "No unresolved duplicate groups."
          : "No unresolved duplicate groups. Try Scan audio signatures to check for re-encoded copies.");
        return;
      }
      setStatus(`${groups.length} duplicate ${groups.length === 1 ? "group" : "groups"}`);
      const groupSelect = node("select", {}, groups.map((group, index) => {
        const title = group.tracks[0].title;
        return node("option", { value: String(index), textContent: `${title} · ${group.tracks.length} tracks · ${group.reason}` });
      }));
      groupSelect.setAttribute("aria-label", "Duplicate group");
      const groupBody = node("div", { className: "tools-body" });
      view.append(groupSelect, groupBody);

      function renderGroup() {
        groupBody.replaceChildren();
        const group = groups[Number(groupSelect.value)];
        const groupsTracks = group.tracks;
        const preferred = groupsTracks.find(track => !track.missing) || groupsTracks[0];
        const choices = node("ul", { className: "tools-results" });
        for (const track of groupsTracks) {
          const input = node("input", { type: "radio", name: "openlib-duplicate-keeper", value: track.id,
            checked: track.id === preferred.id });
          const name = [track.artist, track.title].filter(Boolean).join(" · ");
          input.setAttribute("aria-label", `Keep ${name} at ${track.path}`);
          const cueLabel = `${track.cues.length} ${track.cues.length === 1 ? "cue" : "cues"}`;
          const rating = track.rating > 0 ? `${track.rating} / 5 stars` : "Unrated";
          const subtitle = [track.path, track.missing && "Missing audio", rating, cueLabel].filter(Boolean).join(" · ");
          const label = node("label", { className: "tools-result" }, [input, node("span", { className: "tools-result-label" }, [
            node("strong", { textContent: name }), node("small", { className: "muted", textContent: subtitle }),
          ])]);
          choices.append(node("li", {}, [label]));
        }
        const metadata = node("input", { type: "checkbox", checked: true });
        const confirm = node("input", { type: "checkbox" });
        const merge = node("button", { type: "button", className: "primary", disabled: true,
          textContent: "Keep selected track and archive duplicates" });
        confirm.addEventListener("change", () => { merge.disabled = !confirm.checked; });
        const controls = node("div", { className: "action-row" }, [merge]);
        const matchDetail = group.method === "file"
          ? "These files are identical. Static playlists will point to the track you keep."
          : "Compare these versions before merging. Static playlists will point to the track you keep, and cue and beatgrid timing stays with its original version.";
        const copyLabel = group.method === "file"
          ? "Keep all tags and fill missing rating, cues, and beatgrid"
          : "Keep all tags and fill a missing rating";
        groupBody.append(node("p", { className: "muted", textContent: matchDetail }),
          choices, node("label", { className: "tools-check" }, [metadata, copyLabel]),
          node("label", { className: "tools-check" }, [confirm, "Archive the other catalog entries and keep their files"]), controls);
        merge.addEventListener("click", async () => {
          if (busy || !confirm.checked) return;
          const keeperId = choices.querySelector("input:checked")?.value;
          if (!keeperId) return;
          const duplicateIds = groupsTracks.map(track => track.id).filter(id => id !== keeperId);
          const inputs = [groupSelect, close, scanAudio, merge, ...groupBody.querySelectorAll("input")];
          busy = true;
          inputs.forEach(input => { input.disabled = true; });
          setStatus("Reconciling duplicates…");
          try {
            const result = await call("reconcileDuplicates", {
              keeperId, duplicateIds, copyMetadata: metadata.checked, copyTiming: group.method === "file",
              audio: group.method === "audio", confirmed: true,
            });
            const reviewed = new Set(duplicateIds);
            const remaining = groups.map(group => ({
              ...group, tracks: group.tracks.filter(track => !reviewed.has(track.id)),
            })).filter(group => group.tracks.length > 1);
            render(remaining);
            setStatus(`Archived ${result.archived} · Updated ${result.playlists} ${result.playlists === 1 ? "playlist" : "playlists"} · Undo available`);
            if (onChanged) await onChanged();
          } catch (error) {
            setStatus(error.message || String(error), true);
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

    async function scan(audio = false) {
      if (busy) return;
      busy = true;
      scannedAudio = audio;
      scanAudio.disabled = true;
      view.replaceChildren();
      setStatus(audio ? "Scanning audio signatures. Large libraries can take a while." : "Scanning duplicate tracks…");
      try {
        const groups = await call("duplicateGroups", { audio });
        if (dialog.open) render(groups);
      } catch (error) {
        if (dialog.open) setStatus(error.message || String(error), true);
      } finally {
        busy = false;
        scanAudio.disabled = false;
      }
    }
    scanAudio.addEventListener("click", () => scan(true));
    void scan();
  };
})();
