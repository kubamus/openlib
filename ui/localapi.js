(() => {
  "use strict";

  function node(tag, properties = {}, children = []) {
    const element = document.createElement(tag);
    Object.assign(element, properties);
    element.append(...children);
    return element;
  }

  function button(text, onClick, className = "") {
    const control = node("button", { type: "button", textContent: text, className });
    control.addEventListener("click", onClick);
    return control;
  }

  function field(label, control) {
    return node("label", { className: "form-field" }, [
      node("span", { className: "form-label", textContent: label }), control,
    ]);
  }

  window.openLocalApi = function openLocalApi({ call, onClose }) {
    if (document.getElementById("local-api-dialog")?.open) return;
    if (!document.getElementById("local-api-style")) {
      document.head.append(node("link", { id: "local-api-style", rel: "stylesheet", href: "localapi.css" }));
    }
    const dialog = node("dialog", { id: "local-api-dialog" });
    const heading = node("h2", { id: "local-api-header", textContent: "Local API" });
    dialog.setAttribute("aria-labelledby", heading.id);
    const port = node("input", { type: "number", min: "1024", max: "65535", step: "1" });
    const endpoint = node("code");
    const status = node("p", { className: "muted", role: "status" });
    const notice = node("p", { className: "muted", role: "status" });
    const setNotice = (message, error = false) => {
      notice.textContent = message;
      notice.classList.toggle("status-error", error);
      notice.classList.toggle("muted", !error);
    };
    const token = node("input", { type: "text", readOnly: true, autocomplete: "off", spellcheck: false });
    const tokenField = field("API token", token);
    tokenField.hidden = true;
    let state = null;
    let busy = false;

    const close = button("Close", () => dialog.close(), "plain");
    const toggle = button("Enable API", () => run(() =>
      configure(!state.enabled, state.enabled ? state.port : readPort())), "primary");
    const apply = button("Apply port", () => run(() => configure(true, readPort())));
    const copy = button("Copy API token", () => run(async () => {
      const result = await call("localApiToken");
      token.value = result.token;
      tokenField.hidden = false;
      try {
        await navigator.clipboard.writeText(result.token);
        setNotice("API token copied.");
      } catch {
        token.focus();
        token.select();
        setNotice("Press your system copy shortcut to copy the selected token.");
      }
    }));

    function updateControls() {
      toggle.disabled = busy || !state;
      apply.disabled = busy || !state?.enabled || Number(port.value) === state.port;
      copy.disabled = busy || !state?.running;
      port.disabled = busy || !state;
    }

    function render(value) {
      state = value;
      port.value = String(state.port || (state.url ? new URL(state.url).port : 49312));
      const hasError = Boolean(state.error);
      status.classList.toggle("status-error", hasError);
      status.classList.toggle("muted", !hasError);
      status.textContent = state.error || (state.running ? "Running on this computer" : "Disabled");
      endpoint.textContent = state.url;
      endpoint.hidden = !state.running;
      toggle.textContent = state.enabled ? "Disable API" : "Enable API";
      if (!state.enabled) {
        token.value = "";
        tokenField.hidden = true;
      }
      updateControls();
    }

    async function configure(enabled, portNumber) {
      render(await call("localApiConfigure", { enabled, port: portNumber }));
    }

    function readPort() {
      const value = Number(port.value);
      if (!Number.isInteger(value) || value < 1024 || value > 65535) {
        throw new Error("Choose a port from 1024 to 65535.");
      }
      return value;
    }

    async function run(task) {
      if (busy) return;
      busy = true;
      setNotice("");
      updateControls();
      try {
        await task();
      } catch (error) {
        setNotice(error.message || String(error), true);
      } finally {
        busy = false;
        updateControls();
      }
    }

    const routeList = node("ul", { className: "local-api-routes" }, [
      ["GET", "/library", "catalog totals"],
      ["GET", "/tracks", "tracks with offset and limit"],
      ["GET", "/playlists", "playlists with offset and limit"],
      ["PATCH", "/tracks/{id}", "edit track metadata"],
      ["POST", "/playlists", "create a playlist"],
      ["PATCH", "/playlists/{id}", "edit a regular playlist"],
    ].map(([method, path, description]) =>
      node("li", {}, [node("code", { textContent: `${method} ${path}` }), ` · ${description}`])));
    port.addEventListener("input", updateControls);
    dialog.append(
      node("header", {}, [heading, close]),
      node("div", { className: "local-api-body" }, [
        node("p", { className: "muted", textContent: "Allow local scripts to read your library and edit metadata or playlists." }),
        field("Port", port), node("div", { className: "action-row" }, [toggle, apply, copy]),
        status, endpoint, tokenField, notice,
        node("h2", { textContent: "Requests" }),
        node("p", { className: "muted", textContent: "Use the base address above with a Bearer token in the Authorization header." }),
        routeList,
      ]),
    );
    document.body.append(dialog);
    dialog.addEventListener("close", () => {
      dialog.remove();
      onClose?.();
    }, { once: true });
    updateControls();
    dialog.showModal();
    run(async () => render(await call("localApiStatus"))).then(() => {
      if (dialog.open) toggle.focus({ preventScroll: true });
    });
  };
})();
