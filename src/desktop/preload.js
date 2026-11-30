// Loaded into the main frame before the workspace starts. The IPC protocol
// carries JSON, while media is streamed separately to the system player.
const pending = new Map();
let sequence = Date.now() * 1000;
function call(kind, params) {
  return new Promise((resolve, reject) => {
    const id = ++sequence;
    pending.set(id, { resolve, reject });
    try {
      window.ipc.postMessage(JSON.stringify({ id, kind, ...params }));
    } catch (error) {
      pending.delete(id);
      reject(error);
    }
  });
}
window.addEventListener('openlib:response', event => {
  const { id, value, error } = event.detail;
  const request = pending.get(id);
  if (!request) return;
  pending.delete(id);
  if (error) request.reject(new Error(error));
  else request.resolve(value);
});
window.addEventListener('openlib:prepare-close', async () => {
  let saved = true;
  try {
    await window.openlibSaveDraft?.();
  } catch {
    saved = false;
  }
  window.ipc.postMessage(JSON.stringify({ kind: 'closeReady', saved }));
});
Object.defineProperty(window, 'openlib', {
  value: Object.freeze({
    draftScope,
    run: (action, payload = {}) => call('run', { action, payload }),
    pick: (options = {}) => call('pick', { options }),
    copyText: text => call('copyText', { text }),
    revealFile: path => call('revealFile', { path }),
    audioURL: id => media + '/track/' + encodeURIComponent(id),
    coverURL: (id, stamp = '') => media + '/cover/' + encodeURIComponent(id) +
      (stamp ? '?v=' + encodeURIComponent(stamp) : ''),
  }),
});
