// The debug desktop binary injects this script with --smoke-test and uses a disposable catalog.
(() => {
  const assert = (value, message) => {
    if (!value) throw new Error(message);
  };
  const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
  async function until(test, label) {
    for (let attempt = 0; attempt < 160; attempt += 1) {
      if (await test()) return;
      await delay(100);
    }
    throw new Error(label + ' · ' + document.querySelector('#toast')?.textContent);
  }

  window.addEventListener('DOMContentLoaded', async () => {
    try {
      const initial = await openlib.run('state');
      assert(initial.tracks.length === 0, 'Smoke test catalog must start empty.');
      await until(() => document.querySelector('[data-ui=demo]'), 'Demo action did not render');
      assert(document.querySelector('#collection-title').textContent === 'All tracks', 'Workspace did not initialize.');

      document.querySelector('[data-ui=demo]').click();
      await until(() => document.querySelectorAll('#tracks [data-play]').length === 10, 'Demo tracks did not render');
      const { tracks } = await openlib.run('state');
      assert(tracks.length === 10, 'The demo should contain ten persisted tracks.');
      await until(async () => {
        const { tracks } = await openlib.run('state');
        const track = tracks.find(track => track.peaks?.length > 0);
        if (!track) return false;
        const detail = await openlib.run('getWaveform', {id: track.id});
        return detail.binsPerSecond === 100 && atob(detail.samples).length > 400;
      }, 'Background analysis did not produce a waveform');

      const artwork = new Image();
      artwork.src = openlib.coverURL(tracks[0].id);
      await until(() => artwork.complete && artwork.naturalWidth > 0, 'Cover route did not render');
      document.querySelector('#tracks [data-play]').click();
      const player = document.querySelector('#audio');
      await until(() => !player.paused && player.currentTime > 0, 'The native player did not start');
      player.currentTime = 7;
      await until(() => !player.seeking && player.currentTime >= 7, 'The native player did not seek');
      player.pause();
      const history = await openlib.run('playHistory');
      assert(history.length === 1, 'Playback should update the catalog history.');
      window.ipc.postMessage(JSON.stringify({kind: 'smokeReport'}));
    } catch (error) {
      window.ipc.postMessage(JSON.stringify({kind: 'smokeReport', error: String(error)}));
    }
  }, {once: true});
})();
