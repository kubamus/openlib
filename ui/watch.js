(() => {
  "use strict";

  const CHECK_STATUS_MS = 3500;
  let monitoring = false;

  function node(tag, properties = {}, children = []) {
    const element = document.createElement(tag);
    Object.assign(element, properties);
    element.append(...children);
    return element;
  }

  function button(title, run, className = "") {
    const control = node("button", { type: "button", textContent: title, className });
    control.addEventListener("click", run);
    return control;
  }

  window.monitorWatchFolder = function monitorWatchFolder({ call, onChanged }) {
    if (monitoring) return;
    monitoring = true;
    let revision = 0;
    async function check() {
      try {
        const status = await call("watchStatus");
        if (status.revision !== revision) {
          await onChanged();
          revision = status.revision;
        }
      } catch {
        // A later update can retry after the library is available.
      } finally {
        window.setTimeout(check, CHECK_STATUS_MS);
      }
    }
    check();
  };

  window.openWatchFolder = function openWatchFolder({ call, pick, onChanged = async () => {}, onClose }) {
    if (document.getElementById("watch-folder-dialog")?.open) return;
    if (!document.getElementById("watch-folder-style")) {
      document.head.append(node("link", { id: "watch-folder-style", rel: "stylesheet", href: "watch.css" }));
    }
    const dialog = node("dialog", { id: "watch-folder-dialog" });
    dialog.setAttribute("aria-labelledby", "watch-folder-heading");
    const heading = node("h2", { id: "watch-folder-heading", textContent: "Watch folder" });
    const close = button("Close", () => dialog.close(), "plain");
    const folder = node("p", { className: "watch-path" });
    const status = node("p", { className: "muted", role: "status" });
    const detail = node("p", { className: "muted", role: "status" });
    const setDetail = (message, error = false) => {
      detail.textContent = message;
      detail.classList.toggle("status-error", error);
      detail.classList.toggle("muted", !error);
    };
    const list = node("ul", { className: "watch-incoming" });
    list.setAttribute("aria-label", "Incoming tracks");
    const selected = new Set();
    let watcher = null;
    let incoming = [];
    let busy = false;
    let timer;

    const choose = button("Choose folder…", () => perform(async () => {
      const [path] = await pick({ mode: "folder", title: "Choose watch folder" });
      if (path) await call("watchConfigure", { path });
    }));
    const toggle = button("Pause", () => perform(() =>
      call("watchConfigure", { enabled: !watcher.enabled })));
    const scan = button("Scan now", () => perform(async () => {
      const result = await call("watchScan");
      if (result.lastImported) await onChanged();
    }));
    const review = button("Mark selected reviewed", () => perform(async () => {
      const result = await call("reviewIncoming", { ids: [...selected] });
      selected.clear();
      await onChanged();
      return `${result.reviewed} ${result.reviewed === 1 ? "track" : "tracks"} reviewed`;
    }), "primary");
    const selectAll = button("Select all", () => {
      if (selected.size === incoming.length) selected.clear();
      else incoming.forEach(track => selected.add(track.id));
      renderIncoming();
    });

    function updateControls() {
      choose.disabled = busy;
      toggle.disabled = busy || !watcher?.path;
      scan.disabled = busy || !watcher?.enabled;
      review.disabled = busy || !selected.size;
      review.textContent = selected.size ? `Mark ${selected.size} reviewed` : "Mark selected reviewed";
      selectAll.disabled = busy || !incoming.length;
      selectAll.textContent = selected.size && selected.size === incoming.length ? "Clear selection" : "Select all";
    }

    function renderStatus() {
      folder.textContent = watcher.path || "Choose a folder to import new music automatically.";
      choose.textContent = watcher.path ? "Change folder…" : "Choose folder…";
      toggle.textContent = watcher.enabled ? "Pause" : "Resume";
      const hasError = Boolean(watcher.error);
      status.classList.toggle("status-error", hasError);
      status.classList.toggle("muted", !hasError);
      if (watcher.error) status.textContent = watcher.error;
      else if (!watcher.path) status.textContent = "";
      else if (!watcher.enabled) status.textContent = "Paused";
      else if (watcher.pending) {
        status.textContent = `Watching · ${watcher.pending} ${watcher.pending === 1 ? "file" : "files"} waiting to settle or import`;
      } else if (watcher.scanning) status.textContent = "Scanning…";
      else status.textContent = "Watching for new audio";
      updateControls();
    }

    function renderIncoming() {
      const valid = new Set(incoming.map(track => track.id));
      for (const id of selected) if (!valid.has(id)) selected.delete(id);
      list.replaceChildren();
      if (!incoming.length) {
        list.append(node("li", { className: "muted", textContent: "No tracks waiting for review." }));
      }
      for (const track of incoming) {
        const title = [track.artist, track.title].filter(Boolean).join(" · ");
        const checkbox = node("input", { type: "checkbox", checked: selected.has(track.id) });
        checkbox.addEventListener("change", () => {
          if (checkbox.checked) selected.add(track.id);
          else selected.delete(track.id);
          updateControls();
        });
        const label = node("label", {}, [checkbox, node("span", { textContent: title || track.path })]);
        label.title = track.path;
        if (track.missing) label.append(node("small", { className: "muted", textContent: "Missing file" }));
        list.append(node("li", {}, [label]));
      }
      updateControls();
    }

    async function refresh(force = false) {
      const update = await call("watchStatus");
      if (!dialog.open) return;
      const changed = force || !watcher || update.revision !== watcher.revision;
      watcher = update;
      renderStatus();
      if (changed) {
        const tracks = await call("incomingTracks");
        if (!dialog.open) return;
        incoming = tracks;
        renderIncoming();
      }
    }

    async function perform(action) {
      if (busy) return;
      busy = true;
      setDetail("");
      updateControls();
      try {
        const message = await action();
        if (message) setDetail(message);
        await refresh(true);
      } catch (error) {
        setDetail(error.message || String(error), true);
      } finally {
        busy = false;
        updateControls();
      }
    }

    async function tick() {
      try {
        if (!busy) await refresh();
      } catch (error) {
        setDetail(error.message || String(error), true);
      } finally {
        if (dialog.open) timer = window.setTimeout(tick, CHECK_STATUS_MS);
      }
    }

    dialog.append(
      node("header", {}, [heading, close]),
      node("div", { className: "watch-body" }, [
        folder, node("div", { className: "action-row" }, [choose, toggle, scan]), status,
        node("div", { className: "watch-list-heading" }, [
          node("h2", { textContent: "Incoming tracks" }), selectAll,
        ]),
        list, detail,
      ]),
      node("footer", {}, [review]),
    );
    document.body.append(dialog);
    dialog.addEventListener("close", () => {
      window.clearTimeout(timer);
      dialog.remove();
      onClose?.();
    }, { once: true });
    updateControls();
    dialog.showModal();
    choose.focus({ preventScroll: true });
    tick();
  };
})();
