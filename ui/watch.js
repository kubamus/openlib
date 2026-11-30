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

  window.openWatchFolder = function openWatchFolder({ call, pick, onChanged = async () => {}, onOpenIncoming, onClose }) {
    if (document.getElementById("watch-folder-dialog")?.open) return;
    if (!document.getElementById("watch-folder-style")) {
      document.head.append(node("link", { id: "watch-folder-style", rel: "stylesheet", href: "watch.css" }));
    }
    const dialog = node("dialog", { id: "watch-folder-dialog" });
    dialog.setAttribute("aria-labelledby", "watch-folder-heading");
    const heading = node("h2", { id: "watch-folder-heading", textContent: "Watch folder settings" });
    const close = button("Close", () => dialog.close(), "plain");
    const folder = node("p", { className: "watch-path" });
    const status = node("p", { className: "muted", role: "status" });
    const detail = node("p", { className: "muted", role: "status" });
    const setDetail = (message, error = false) => {
      detail.textContent = message;
      detail.classList.toggle("status-error", error);
      detail.classList.toggle("muted", !error);
    };
    let watcher = null;
    let busy = false;
    let openingIncoming = false;
    let timer;

    const choose = button("Choose folder…", () => perform(async () => {
      const [path] = await pick({ mode: "folder", title: "Choose watch folder" });
      if (path) {
        await call("watchConfigure", { path });
        await onChanged();
      }
    }));
    const toggle = button("Pause", () => perform(async () => {
      await call("watchConfigure", { enabled: !watcher.enabled });
      await onChanged();
    }));
    const scan = button("Scan now", () => perform(async () => {
      const result = await call("watchScan");
      if (result.error) throw new Error(result.error);
      if (result.lastImported) {
        await onChanged();
        return `Imported ${result.lastImported} ${result.lastImported === 1 ? "track" : "tracks"} into Incoming`;
      }
      if (result.pending) return "New files will be imported once they finish copying.";
      return result.scanning ? "A scan is running." : "No new audio files found.";
    }));
    const openIncoming = button("Open Incoming", async () => {
      openingIncoming = true;
      dialog.close();
      await onOpenIncoming?.();
    }, "primary");
    openIncoming.hidden = !onOpenIncoming;

    function updateControls() {
      choose.disabled = busy;
      toggle.disabled = busy || !watcher?.path;
      scan.disabled = busy || !watcher?.enabled;
      openIncoming.disabled = busy;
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

    async function refresh() {
      const update = await call("watchStatus");
      if (!dialog.open) return;
      watcher = update;
      renderStatus();
    }

    async function perform(action) {
      if (busy) return;
      busy = true;
      setDetail("");
      updateControls();
      try {
        const message = await action();
        if (message) setDetail(message);
        await refresh();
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
        node("p", { className: "muted", textContent: "New tracks appear in Incoming for auditioning, tagging, and review." }),
        detail,
      ]),
      ...(onOpenIncoming ? [node("footer", {}, [openIncoming])] : []),
    );
    document.body.append(dialog);
    dialog.addEventListener("close", () => {
      window.clearTimeout(timer);
      dialog.remove();
      if (!openingIncoming) onClose?.();
    }, { once: true });
    updateControls();
    dialog.showModal();
    choose.focus({ preventScroll: true });
    tick();
  };
})();
