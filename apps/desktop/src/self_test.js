// Desktop-shell self-test, evaluated in the main webview by `self_test.rs`
// once the bundled UI has loaded. Everything goes through
// `__TAURI_INTERNALS__.invoke`, i.e. the production IPC + ACL path.
(async () => {
  'use strict';
  const CFG = window.__MK_SELFTEST_CONFIG || {};
  const T = window.__TAURI_INTERNALS__;
  const results = [];
  const check = (name, ok, detail) => results.push({ name, ok: ok === true, detail: detail === undefined ? null : detail });
  // Not verifiable on this machine for reasons outside the shell (reported, not failed).
  const skip = (name, reason) => results.push({ name, ok: true, skip: true, detail: reason });
  const errStr = (e) => (e && typeof e === 'object' && 'message' in e ? String(e.message) : typeof e === 'string' ? e : JSON.stringify(e));
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const withTimeout = (p, ms, what) =>
    Promise.race([p, new Promise((_, rej) => setTimeout(() => rej(new Error((what || 'operation') + ' timed out')), ms))]);
  const waitFor = async (pred, ms) => {
    const end = Date.now() + ms;
    for (;;) {
      try {
        if (pred()) return true;
      } catch (_) {
        /* not yet */
      }
      if (Date.now() > end) return false;
      await sleep(50);
    }
  };
  const report = (extra) =>
    T.invoke('plugin:event|emit', { event: 'selftest:report', payload: Object.assign({ results }, extra || {}) });

  if (!T || typeof T.invoke !== 'function') {
    check('ipc: __TAURI_INTERNALS__ present', false, 'missing');
    return;
  }

  const invoke = (cmd, args) => T.invoke(cmd, args || {});
  const attempt = async (cmd, args) => {
    try {
      return { ok: true, value: await invoke(cmd, args) };
    } catch (e) {
      return { ok: false, error: errStr(e) };
    }
  };
  // Expect success; `verify(value)` returns true or a failure description.
  const expectOk = async (name, cmd, args, verify) => {
    const r = await attempt(cmd, args);
    if (!r.ok) return check(name, false, r.error), undefined;
    const v = verify ? verify(r.value) : true;
    check(name, v === true, v === true ? (r.value === null || r.value === undefined ? null : r.value) : v);
    return r.value;
  };
  const expectErr = async (name, cmd, args, re) => {
    const r = await attempt(cmd, args);
    check(name, !r.ok && (!re || re.test(r.error)), r.ok ? 'unexpectedly succeeded: ' + JSON.stringify(r.value) : r.error);
  };

  // Events: record every payload per event name.
  const events = {};
  const listen = async (event) => {
    events[event] = events[event] || [];
    const handler = T.transformCallback((ev) => events[event].push(ev.payload));
    await invoke('plugin:event|listen', { event, target: { kind: 'Any' }, handler });
  };

  // Shell-side helpers (self_test.rs `run_action`).
  let seq = 0;
  const pending = new Map();
  await invoke('plugin:event|listen', {
    event: 'selftest:action-result',
    target: { kind: 'Any' },
    handler: T.transformCallback((ev) => {
      const p = pending.get(ev.payload.id);
      if (!p) return;
      pending.delete(ev.payload.id);
      ev.payload.ok ? p.resolve(ev.payload.value) : p.reject(new Error(ev.payload.error));
    }),
  });
  const action = (name, args) =>
    new Promise((resolve, reject) => {
      const id = ++seq;
      pending.set(id, { resolve, reject });
      invoke('plugin:event|emit', { event: 'selftest:action', payload: { id, name, args: args === undefined ? null : args } }).catch(reject);
      setTimeout(() => pending.delete(id) && reject(new Error('action ' + name + ' timed out')), 45000);
    });

  const ACL_DENIED = /not allowed|denied/i;

  // ── voice helpers ───────────────────────────────────────────────────────
  const waitForAsync = async (pred, ms, every) => {
    const end = Date.now() + ms;
    for (;;) {
      try {
        if (await pred()) return true;
      } catch (_) {
        /* not yet */
      }
      if (Date.now() > end) return false;
      await sleep(every || 100);
    }
  };
  const waitEl = async (find, ms, what) => {
    let el = null;
    await waitFor(() => (el = find()), ms);
    if (!el) throw new Error((what || 'element') + ' not found within ' + ms + ' ms');
    return el;
  };
  // Type into a Leptos-bound <input> (its `on:input` handler updates the signal).
  const typeInto = (el, value) => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(el, value);
    el.dispatchEvent(new Event('input', { bubbles: true }));
  };
  const pressKey = (key, opts) =>
    window.dispatchEvent(new KeyboardEvent('keydown', Object.assign({ key, bubbles: true, cancelable: true }, opts || {})));
  const cssStr = (s) => '"' + String(s).replace(/["\\]/g, '\\$&') + '"';
  // 200 ms of a 1 kHz tone as a 48 kHz mono 16-bit WAV, base64 (a soundboard clip).
  const wavClip = () => {
    const rate = 48000, n = rate / 5;
    const d = new DataView(new ArrayBuffer(44 + n * 2));
    const str = (o, s) => [...s].forEach((c, i) => d.setUint8(o + i, c.charCodeAt(0)));
    str(0, 'RIFF'); d.setUint32(4, 36 + n * 2, true); str(8, 'WAVE'); str(12, 'fmt ');
    d.setUint32(16, 16, true); d.setUint16(20, 1, true); d.setUint16(22, 1, true); d.setUint32(24, rate, true);
    d.setUint32(28, rate * 2, true); d.setUint16(32, 2, true); d.setUint16(34, 16, true);
    str(36, 'data'); d.setUint32(40, n * 2, true);
    for (let i = 0; i < n; i++) d.setInt16(44 + i * 2, Math.round(Math.sin((2 * Math.PI * 1000 * i) / rate) * 12000), true);
    let bin = '';
    new Uint8Array(d.buffer).forEach((b) => (bin += String.fromCharCode(b)));
    return btoa(bin);
  };

  // Auto-updates (updater.rs) through the real IPC/ACL path. With a fake
  // update server from self-test.sh (CFG.update): the automatic check, the
  // pill, channel switching, a tampered artifact rejected by the signature
  // check, then a real download → verify → install into a copy of an
  // "installed app" driven through the UI, and the restart request.
  // Without one the updater must be disabled (like a build with the
  // placeholder key) and show nothing.
  async function updateChecks() {
    const U = CFG.update;
    await expectErr('acl: updater plugin not callable from the UI (only via the update_* commands)', 'plugin:updater|check', {}, ACL_DENIED);
    await expectErr('acl: updater plugin install not callable from the UI', 'plugin:updater|download_and_install', {}, ACL_DENIED);
    const st = await expectOk('update: update_status', 'update_status', {}, (v) =>
      v && typeof v.enabled === 'boolean' && typeof v.current_version === 'string' ? true : JSON.stringify(v)
    );
    if (!U) {
      await sleep(3000); // longer than the self-test's first-check delay
      check(
        'update: without a configured key/endpoint the updater is disabled and the UI shows nothing',
        !!st && st.enabled === false && !document.querySelector('.update-pill'),
        st
      );
      await expectErr('update: update_check refuses while disabled', 'update_check', {}, /not configured/);
      await expectErr('update: update_install refuses while disabled', 'update_install', {}, /no update/);
      return;
    }
    check(
      'update: enabled with the test key, stable channel, automatic checks on by default',
      !!st && st.enabled === true && st.channel === 'stable' && st.auto_check === true,
      st
    );
    await listen('update-progress');
    await listen('update-ready');
    const pillEl = () => document.querySelector('.update-pill');
    const shown = await waitFor(() => pillEl() && pillEl().textContent.includes('v' + U.stable), 20000);
    check(
      'update: the automatic check found ' + U.stable + ' and the UI shows the "Update available" pill',
      shown,
      pillEl() ? pillEl().textContent : (await attempt('update_status')).value
    );
    let files = await action('update-files');
    check('update: nothing downloaded or installed before the user asked', files.target_is_original && !files.requests.some((r) => r.startsWith('/artifacts/')), files);

    // Beta channel: its artifact was tampered with after signing.
    await expectOk('update: switch to the beta channel', 'update_set_prefs', { auto_check: true, channel: 'beta' }, (v) =>
      v && v.channel === 'beta' && v.available === null ? true : JSON.stringify(v)
    );
    await expectOk('update: the beta channel offers ' + U.beta, 'update_check', {}, (v) =>
      v && v.version === U.beta && v.channel === 'beta' ? true : JSON.stringify(v)
    );
    files = await action('update-files');
    check('update: each channel reads its own manifest', files.requests.includes('/stable/latest.json') && files.requests.includes('/beta/latest.json'), files.requests);
    await expectErr('update: a tampered artifact is rejected by the signature check', 'update_install', {}, /signature|verif/i);
    files = await action('update-files');
    check(
      'update: the tampered artifact was downloaded but never installed',
      files.requests.includes('/artifacts/tampered.AppImage') && files.target_is_original === true,
      files
    );
    await expectOk('update: status reports the failure', 'update_status', {}, (v) => (v.phase === 'error' && /signature|verif/i.test(v.error || '') ? true : JSON.stringify(v)));
    await expectErr('update: update_restart refused while nothing is installed', 'update_restart', {}, /no update is ready/);

    // Preferences persist; back to stable.
    await expectOk('update: turn automatic checks off', 'update_set_prefs', { auto_check: false, channel: 'stable' }, (v) =>
      v.auto_check === false && v.channel === 'stable' ? true : JSON.stringify(v)
    );
    await expectOk('update: preference kept', 'update_status', {}, (v) => (v.auto_check === false ? true : JSON.stringify(v)));
    await expectOk('update: automatic checks back on', 'update_set_prefs', { auto_check: true, channel: 'stable' });
    await expectOk('update: the stable channel offers ' + U.stable + ' again', 'update_check', {}, (v) =>
      v && v.version === U.stable ? true : JSON.stringify(v)
    );

    // Install through the UI: pill → release notes → "Download & install".
    const pillBack = await waitFor(() => pillEl() && pillEl().textContent.includes('v' + U.stable), 5000);
    check('update: pill shows the stable update again', pillBack, pillEl() && pillEl().textContent);
    if (!pillBack) return;
    pillEl().click();
    const pop = await waitFor(() => document.querySelector('.update-popover .update-notes'), 3000);
    const notes = pop ? document.querySelector('.update-popover .update-notes') : null;
    check(
      'update: the popover shows the release notes as plain text',
      !!notes && notes.textContent.includes('Self-test release notes') && notes.textContent.includes('<b>not HTML</b>') && !notes.querySelector('b'),
      notes && notes.innerHTML
    );
    const btn = document.querySelector('.update-popover .update-install');
    check('update: "Download & install" button present', !!btn);
    if (!btn) return;
    events['update-progress'].length = 0; // drop the tampered download's
    btn.click();
    const ready = await waitFor(() => events['update-ready'].length > 0, 30000);
    check('update: download → signature verified → installed → update-ready', ready, events['update-ready'].slice());
    const prog = events['update-progress'];
    const last = prog[prog.length - 1];
    check(
      'update: update-progress events {downloaded, total} while downloading',
      prog.length >= 2 &&
        prog.every((p, i) => typeof p.downloaded === 'number' && (i === 0 || p.downloaded >= prog[i - 1].downloaded)) &&
        !!last && last.total > 0 && last.downloaded === last.total,
      { count: prog.length, first: prog[0], last }
    );
    files = await action('update-files');
    check(
      'update: the verified update was installed into the "installed app" copy (not over the running binary)',
      files.target_is_good === true && !!last && files.target_len === last.total,
      files
    );
    await expectOk('update: status is ready', 'update_status', {}, (v) => (v.phase === 'ready' ? true : JSON.stringify(v)));
    check('update: nothing restarted on its own', (await action('update-restarts')) === 0);
    const restartBtn = await waitFor(() => document.querySelector('.update-popover .update-restart'), 3000);
    check(
      'update: the UI offers "Restart to update"',
      restartBtn && pillEl() && pillEl().classList.contains('ready'),
      pillEl() && pillEl().textContent
    );
    if (restartBtn) {
      document.querySelector('.update-popover .update-restart').click();
      const restarted = await waitForAsync(async () => (await action('update-restarts')) === 1, 5000, 200);
      check('update: "Restart to update" asks the shell to restart (recorded in the self-test)', restarted);
    }
    await expectOk('update: a check while an update is installed changes nothing', 'update_check', {}, (v) =>
      v && v.version === U.stable ? true : JSON.stringify(v)
    );
    // close the popover
    pressKey('Escape');
  }

  // Engine selection, the native engine's IPC surface and — with a throwaway
  // server + voice peer from self-test.sh — a real call through its SFU,
  // joined through the UI like a user would.
  async function voiceChecks(hasRtc) {
    const engine = document.documentElement.getAttribute('data-voice-engine');
    if (!hasRtc) {
      check('voice: no RTCPeerConnection in this webview → the UI selected the native engine', engine === 'native', engine);
    } else if (CFG.forceNative) {
      check('voice: "Use native audio engine" selects the native engine although the webview has WebRTC', engine === 'native', engine);
    } else {
      check('voice: the webview has WebRTC → the UI selected the WebRTC engine', engine === 'web', engine);
      skip('voice: native engine call through the SFU', 'the webview has WebRTC (MIACKALVIN_SELF_TEST_FORCE_NATIVE=1 tests the native engine)');
      return;
    }
    if (engine !== 'native') return;

    // ── the shell's native engine over IPC (no server needed) ──
    const ZERO = '00000000-0000-0000-0000-000000000000';
    const caps = await expectOk('voice ipc: voice_capabilities reports an audio-only engine', 'voice_capabilities', {}, (v) =>
      v && v.capabilities && v.capabilities.audio === true && v.capabilities.video === false && v.capabilities.screen_share === false
        ? true
        : 'unexpected ' + JSON.stringify(v)
    );
    const warning = caps && caps.audio && caps.audio.warning;
    check(
      'voice ipc: no audio devices in the sandbox → silent I/O plus a warning for the UI (sound hardware never opened)',
      !!caps && caps.audio.input === 'silent' && caps.audio.output === 'silent' && typeof warning === 'string' && warning.length > 0,
      caps && caps.audio
    );
    await expectErr('voice ipc: output volume out of range rejected', 'voice_set_output_volume', { volume: 5 }, /between 0 and 2/);
    await expectErr('voice ipc: negative user volume rejected', 'voice_set_user_volume', { user_id: ZERO, volume: -1 }, /between 0 and 2/);
    await expectErr('voice ipc: malformed user id rejected', 'voice_set_user_volume', { user_id: 'nope', volume: 1 });
    // Settings "Let's check" on the native path: levels stream until stopped.
    await listen('voice-mic-level');
    await expectOk('voice ipc: mic test starts', 'voice_mic_test_start', { input_device: null, output_device: null, loopback: true, noise_suppression: true, output_volume: 1 });
    {
      const got = await waitFor(() => (events['voice-mic-level'] || []).length >= 2, 3000);
      const lv = (events['voice-mic-level'] || []).slice(0, 3);
      check('voice ipc: mic test streams finite levels', got && lv.every((v) => typeof v === 'number' && v >= -100 && v <= 0), lv);
    }
    await expectOk('voice ipc: mic test stops', 'voice_mic_test_stop', {});
    await expectErr('voice ipc: mic test rejects an out-of-range volume', 'voice_mic_test_start', { input_device: null, output_device: null, loopback: false, noise_suppression: false, output_volume: 9 }, /between 0 and 2/);
    await expectErr('voice ipc: control characters in a device id rejected', 'voice_set_input_device', { device_id: 'a\nb' }, /invalid device id/);
    await expectErr('voice ipc: VAD threshold out of range rejected', 'voice_set_vad_threshold', { threshold_db: 20 }, /threshold/);
    await expectErr('voice ipc: clip over 1 MiB rejected', 'voice_play_clip', { bytes: 'A'.repeat(1400000), volume: 1 }, /too large/);
    await expectErr('voice ipc: clip that is not base64 rejected', 'voice_play_clip', { bytes: '%%%%', volume: 1 }, /base64/);
    await expectErr('voice ipc: oversized SDP rejected', 'voice_signal', { signal: { type: 'answer', sdp: 'x'.repeat(200 * 1024) } }, /too large/);
    await expectErr(
      'voice ipc: non-STUN/TURN ICE server rejected',
      'voice_join',
      { opts: { channel_id: ZERO, user_id: ZERO, ice_servers: [{ urls: ['https://evil.example/'] }], bitrate: 64000 } },
      /stun/
    );
    await expectErr('voice ipc: settings with an out-of-range volume rejected', 'voice_apply_settings', { settings: { output_volume: 3 } }, /between 0 and 2/);
    await expectOk('voice ipc: voice_stats while idle', 'voice_stats', {}, (v) =>
      v && v.state !== 'connected' && v.output && typeof v.output.frames === 'number' ? true : JSON.stringify(v)
    );

    const V = CFG.voice;
    if (!V) {
      skip('voice: call through the server SFU', 'no throwaway server in this run (self-test.sh starts one when Postgres answers on :55432)');
      return;
    }
    if (V.error || !V.server) {
      check('voice: setup written by the voice peer', false, V);
      return;
    }
    const stats = () => invoke('voice_stats');

    // ── sign in as user A through the sign-in screen ──
    const urlInput = await waitEl(() => document.querySelector('.auth input[autocomplete="url"]'), 10000, 'instance address field');
    typeInto(urlInput, V.server);
    urlInput.form.requestSubmit();
    const userInput = await waitEl(() => document.querySelector('.auth input[autocomplete="username"]'), 15000, 'username field');
    typeInto(userInput, V.a.username);
    typeInto(document.querySelector('.auth input[autocomplete="current-password"]'), V.a.password);
    userInput.form.requestSubmit();
    const signedIn = await waitFor(() => document.querySelector('nav.rail') && !document.querySelector('.auth'), 20000);
    check('voice: signed in to the throwaway server through the UI', signedIn, { server: V.server, text: signedIn ? null : document.body.innerText.slice(0, 300) });
    if (!signedIn) return;

    // ── Voice & Video settings (native engine section; RNNoise would eat the test tone) ──
    pressKey(',', { ctrlKey: true });
    const nav = await waitEl(() => [...document.querySelectorAll('.settings-nav nav button')].find((b) => b.textContent.trim() === 'Voice & Video'), 5000, 'Voice & Video settings');
    nav.click();
    const engineSwitch = await waitEl(
      () => document.querySelector('.settings button[role="switch"][aria-label="Use native audio engine (desktop)"]'),
      5000,
      'native engine switch'
    );
    check(
      'voice settings: "Use native audio engine (desktop)" is on' + (hasRtc ? '' : ' and locked (no WebRTC in this webview)'),
      engineSwitch.getAttribute('aria-checked') === 'true' && (hasRtc || engineSwitch.disabled),
      { checked: engineSwitch.getAttribute('aria-checked'), disabled: engineSwitch.disabled, status: (document.querySelector('.vs-engine-status') || {}).textContent }
    );
    const shownWarning = await waitFor(() => (document.querySelector('.vs-engine-warning') || {}).textContent === warning, 3000);
    check('voice settings: the missing-audio-device warning is shown', shownWarning, (document.querySelector('.vs-engine-warning') || {}).textContent);
    const ns = document.querySelector('.settings button[role="switch"][aria-label="Noise suppression"]');
    if (ns && ns.getAttribute('aria-checked') === 'true') ns.click();
    check('voice settings: noise suppression switched off (the preference reaches the native engine)', !!ns && (await waitFor(() => ns.getAttribute('aria-checked') === 'false', 2000)));
    pressKey('Escape');
    await waitFor(() => !document.querySelector('.settings'), 3000);

    // ── join the voice channel the way a user does: guild → voice channel ──
    const guildBtn = await waitEl(() => document.querySelector('nav.rail button.rail-btn[data-tooltip=' + cssStr(V.guild.name) + ']'), 15000, 'guild in the server rail');
    guildBtn.click();
    const channel = await waitEl(
      () => [...document.querySelectorAll('.channel-item')].find((b) => (b.querySelector('.name') || {}).textContent === V.voice_channel.name),
      10000,
      'voice channel in the sidebar'
    );
    channel.click();
    check(
      'voice: the no-audio-device warning is shown (toast) when joining',
      await waitFor(() => document.body.innerText.includes(warning), 5000)
    );
    const connected =await waitForAsync(async () => (await stats()).state === 'connected', 25000);
    check('voice: the native engine connects to the SFU (ICE + DTLS) after joining from the sidebar', connected, await stats());
    if (!connected) return;
    const tiles = await waitFor(() => document.querySelectorAll('.call .tile').length >= 2, 10000);
    check('voice: the call view shows both participants', tiles, [...document.querySelectorAll('.call .tile')].map((t) => t.getAttribute('aria-label')));

    // ── audio both ways ──
    const heard = await waitForAsync(async () => (await stats()).output.loud_frames >= 50, 15000);
    const s1 = await stats();
    check("voice: the desktop app receives and plays B's tone (≥ 1 s audible output)", heard, s1.output);
    check('voice: packets flow both ways', s1.packets_received > 50 && s1.packets_sent > 50, { sent: s1.packets_sent, received: s1.packets_received });
    const ring = await waitFor(() => document.querySelector('.call .tile.speaking[aria-label=' + cssStr(V.b.display_name) + ']'), 10000);
    check("voice: B's tile shows the speaking ring (SFU speaking events → UI)", !!ring);
    check('voice: the desktop app transmits its own (test-tone) microphone', s1.transmitting === true && s1.input_level_db > -30, {
      transmitting: s1.transmitting,
      input_level_db: s1.input_level_db,
    });
    let peer = null;
    const peerHeard = await waitForAsync(async () => {
      peer = await action('voice-peer');
      return peer.loud_frames >= 50 && peer.heard_a_speaking && peer.a_in_channel;
    }, 15000, 250);
    check("voice: B receives the desktop app's audio through the SFU (≥ 1 s audible) and sees A speaking", peerHeard, peer);

    // ── audio-only UI ──
    const cam = document.querySelector(".call-controls button[aria-label=\"Video isn't available with the native audio engine\"]");
    const scr = document.querySelector(".call-controls button[aria-label=\"Screen sharing isn't available with the native audio engine\"]");
    check('voice ui: camera and screen-share buttons are disabled with an explanation', !!cam && cam.disabled && !!scr && scr.disabled, {
      camera: cam && cam.outerHTML.slice(0, 160),
      screen: scr && scr.outerHTML.slice(0, 160),
    });

    // ── soundboard clip through the native mixer ──
    const c0 = s1.clips;
    await expectOk('voice: voice_play_clip plays a WAV clip during the call', 'voice_play_clip', { bytes: wavClip(), volume: 0.5 });
    check('voice: the clip was accepted by the engine', (await stats()).clips === c0 + 1);

    // ── push-to-talk: the global shortcut drives the native engine ──
    const K_CTRL = 0xffe3, K_SHIFT = 0xffe1, K_F9 = 0xffc6;
    await expectOk('voice ptt: register Control+Shift+F9', 'set_ptt_shortcut', { accelerator: 'Control+Shift+F9' });
    await invoke('voice_set_input_mode', { mode: 'push_to_talk' });
    const quiet = await waitForAsync(async () => (await stats()).transmitting === false, 5000, 50);
    check('voice ptt: push-to-talk mode stops transmitting while the key is up', quiet);
    let sawTx = false;
    let polling = true;
    const poller = (async () => {
      while (polling) {
        try {
          if ((await stats()).transmitting) sawTx = true;
        } catch (_) {
          /* keep polling */
        }
        await sleep(20);
      }
    })();
    try {
      await action('press-keys', [K_CTRL, K_SHIFT, K_F9]);
      await waitFor(() => sawTx, 1500);
    } finally {
      polling = false;
      await poller;
    }
    check('voice ptt: the global shortcut (real X key events → ptt event → UI → voice_set_ptt) makes the engine transmit', sawTx);
    check('voice ptt: releasing the key stops transmitting again', await waitForAsync(async () => (await stats()).transmitting === false, 3000, 50));
    await invoke('voice_set_input_mode', { mode: 'voice_activity' });
    await invoke('set_ptt_shortcut', { accelerator: null });

    // ── B leaves (leave chime through the engine), then A leaves through the UI ──
    const clipsBefore = (await stats()).clips;
    await action('voice-peer-leave');
    const gone = await waitFor(() => !document.querySelector('.call .tile[aria-label=' + cssStr(V.b.display_name) + ']'), 10000);
    check("voice: B leaving removes their tile", gone);
    check('voice: the leave chime goes through the native engine (voice_play_clip)', await waitForAsync(async () => (await stats()).clips > clipsBefore, 5000));
    const leave = document.querySelector('.call-controls button[aria-label="Leave call"]');
    if (leave) leave.click();
    check('voice: leaving through the UI closes the native session', !!leave && (await waitForAsync(async () => (await stats()).state === 'closed', 5000)), await stats());
  }

  try {
    // ── UI boot under the production CSP ────────────────────────────────
    const booted = await waitFor(() => !document.getElementById('boot') && document.querySelector('.auth'), 30000);
    check('ui: Leptos app mounted (boot splash replaced by the sign-in screen)', booted, {
      url: location.href,
      title: document.title,
      ms: Math.round(performance.now()),
    });
    check('ui: served from the app origin', /^(tauri:\/\/localhost|https?:\/\/tauri\.localhost)(\/|$)/.test(location.href), location.href);
    check('ui: secure context', window.isSecureContext === true);
    check('ui: window.__TAURI__ not exposed (withGlobalTauri = false)', typeof window.__TAURI__ === 'undefined');
    check('ui: Object.prototype frozen (freezePrototype)', Object.isFrozen(Object.prototype));

    const csp = window.__MK_SELFTEST_CSP;
    check('csp: violation collector installed at document start', Array.isArray(csp));
    const seen = Array.isArray(csp) ? csp : [];
    check('csp: no violations while loading and booting the UI', seen.length === 0, seen.slice(0, 10));

    let policy = null;
    try {
      policy = (await fetch('/', { cache: 'no-store' })).headers.get('content-security-policy');
    } catch (e) {
      policy = 'fetch failed: ' + errStr(e);
    }
    const p = policy || '';
    check(
      "csp: policy served with the app (script-src 'self' + 'wasm-unsafe-eval', no 'unsafe-eval'/'unsafe-inline' scripts, object-src 'none')",
      /script-src [^;]*'self'/.test(p) &&
        /script-src [^;]*'wasm-unsafe-eval'/.test(p) &&
        !/script-src [^;]*'unsafe-(eval|inline)'/.test(p) &&
        /object-src 'none'/.test(p) &&
        /frame-ancestors 'none'/.test(p),
      policy
    );

    const before = seen.length;
    let evalBlocked = false;
    try {
      new Function('return 1')();
    } catch (e) {
      evalBlocked = e instanceof EvalError || /eval|refused|policy/i.test(String(e));
    }
    check('csp: string-to-code (new Function) blocked', evalBlocked);
    window.__mkInlineRan = false;
    const s = document.createElement('script');
    s.textContent = 'window.__mkInlineRan = true;';
    document.head.appendChild(s);
    s.remove();
    check('csp: injected inline <script> not executed', window.__mkInlineRan === false);
    await waitFor(() => seen.length >= before + 2, 2000);
    check('csp: the two probes were reported as violations (collector works)', seen.length >= before + 2, seen.slice(before));

    // ── WebRTC / media (WebKitGTK settings + permission policy) ─────────
    const wk = CFG.platform === 'linux' ? await action('webkit') : null;
    if (CFG.platform === 'linux') {
      check(
        'webkit: shell enabled WebRTC, media stream and MSE in the WebKitGTK settings',
        !!wk && wk.webrtc === true && wk.media_stream === true && wk.mediasource === true,
        wk
      );
    }
    check(
      'media: navigator.mediaDevices.getUserMedia available',
      !!(navigator.mediaDevices && typeof navigator.mediaDevices.getUserMedia === 'function')
    );
    const hasRtc = typeof RTCPeerConnection === 'function';
    if (!hasRtc && wk && wk.webrtc === true && !CFG.requireWebRtc) {
      skip(
        'webrtc: RTCPeerConnection available',
        'the system WebKitGTK was built without WebRTC: RTCPeerConnection is missing although enable-webrtc is on ' +
          '(set MIACKALVIN_SELF_TEST_REQUIRE_WEBRTC=1 to fail instead)'
      );
    } else {
      check('webrtc: RTCPeerConnection available', hasRtc);
    }
    if (hasRtc) try {
      const pc = new RTCPeerConnection();
      pc.addTransceiver('audio');
      pc.addTransceiver('video');
      pc.createDataChannel('selftest');
      const offer = await withTimeout(pc.createOffer(), 10000, 'createOffer');
      await withTimeout(pc.setLocalDescription(offer), 10000, 'setLocalDescription');
      const sdp = offer.sdp || '';
      check(
        'webrtc: local offer with Opus audio, video and a data channel',
        /^m=audio /m.test(sdp) && /opus\/48000/i.test(sdp) && /^m=video /m.test(sdp) && /^m=application /m.test(sdp),
        sdp.split(/\r?\n/).filter((l) => /^m=|rtpmap:\d+ (opus|VP8|VP9|H264)/i.test(l)).join(' | ')
      );
      pc.close();
    } catch (e) {
      check('webrtc: local offer with Opus audio, video and a data channel', false, errStr(e));
    }
    try {
      const stream = await withTimeout(navigator.mediaDevices.getUserMedia({ audio: true, video: true }), 15000, 'getUserMedia');
      const tracks = stream.getTracks();
      check(
        'media: getUserMedia(audio+video) granted by the shell permission policy',
        stream.getAudioTracks().length > 0 && stream.getVideoTracks().length > 0,
        tracks.map((t) => t.kind + ':' + t.label)
      );
      tracks.forEach((t) => t.stop());
    } catch (e) {
      check('media: getUserMedia(audio+video) granted by the shell permission policy', false, (e && e.name) + ': ' + errStr(e));
    }
    try {
      const devices = await navigator.mediaDevices.enumerateDevices();
      check('media: enumerateDevices lists input devices', devices.some((d) => d.kind === 'audioinput'), devices.map((d) => d.kind + ':' + d.label));
    } catch (e) {
      check('media: enumerateDevices lists input devices', false, errStr(e));
    }
    if (CFG.platform === 'linux') {
      const log = await action('permission-log');
      check(
        'permissions: the media request went through the shell policy (allowed)',
        log.some((l) => /UserMediaPermissionRequest:allow$/.test(l)),
        log
      );
      // Any other permission request is denied. Pointer lock needs a user gesture
      // before WebKit even asks, so request it from a real (XTEST) click.
      const overlay = document.createElement('div');
      overlay.style.cssText = 'position:fixed;inset:0;z-index:2147483647;background:transparent';
      const outcome = new Promise((resolve) => {
        document.addEventListener('pointerlockerror', () => resolve('denied'), { once: true });
        document.addEventListener('pointerlockchange', () => resolve(document.pointerLockElement ? 'granted' : 'released'), { once: true });
      });
      let clicked = false;
      overlay.addEventListener(
        'click',
        () => {
          clicked = true;
          const r = overlay.requestPointerLock();
          if (r && typeof r.then === 'function') r.catch(() => {});
        },
        { once: true }
      );
      document.body.appendChild(overlay);
      let res;
      try {
        await action('click');
        res = await withTimeout(outcome, 3000, 'pointer lock');
      } catch (e) {
        res = errStr(e);
      }
      overlay.remove();
      if (document.pointerLockElement) document.exitPointerLock();
      const after = await action('permission-log');
      check(
        'permissions: other requests are denied by the shell policy (pointer lock from a real click)',
        clicked && res === 'denied' && after.some((l) => /PointerLockPermissionRequest:deny$/.test(l)),
        { clicked, res, log: after }
      );
    }
    try {
      // Notification is the notification plugin's bridge to native notifications (granted on desktop).
      const perm = await withTimeout(Notification.requestPermission(), 5000, 'requestPermission');
      check('notifications: Notification API bridged to the native notification plugin', perm === 'granted', perm);
    } catch (e) {
      check('notifications: Notification API bridged to the native notification plugin', false, errStr(e));
    }

    // ── Capability / ACL ────────────────────────────────────────────────
    {
      const r = await attempt('self_test_unlisted');
      check(
        'acl: registered app command without a permission is rejected before reaching the handler',
        !r.ok && r.error !== 'reached',
        r.ok ? 'reached the handler: ' + JSON.stringify(r.value) : r.error
      );
    }
    await expectErr('acl: opener plugin not callable from the UI (only via open_external)', 'plugin:opener|open_url', {}, ACL_DENIED);
    await expectErr('acl: global-shortcut plugin not callable from the UI', 'plugin:global-shortcut|unregister_all', {}, ACL_DENIED);
    await expectErr('acl: deep-link scheme registration not callable from the UI', 'plugin:deep-link|register', {}, ACL_DENIED);
    await expectErr('acl: unknown command rejected', 'no_such_command');
    await expectOk('acl: granted plugin permission works (autostart:allow-is-enabled)', 'plugin:autostart|is_enabled', {}, (v) =>
      typeof v === 'boolean' ? true : 'expected a boolean'
    );

    // ── Keychain ────────────────────────────────────────────────────────
    const status = await expectOk('keychain: keychain_status', 'keychain_status', {}, (v) =>
      v && typeof v.backend === 'string' && typeof v.persistent === 'boolean' ? true : 'malformed status'
    );
    if (status && CFG.expectKeychain) {
      check('keychain: expected backend active (' + CFG.expectKeychain + ')', status.backend === CFG.expectKeychain, status);
    }
    if (status) {
      check(
        'keychain: warning present exactly when tokens are not persistent',
        status.persistent ? status.warning === null : typeof status.warning === 'string' && status.warning.length > 0,
        status.warning
      );
    }
    if (status && status.warning) {
      const shown = await waitFor(() => document.body.innerText.includes(status.warning), 5000);
      check('ui: the keychain warning is shown to the user (toast)', shown);
    }
    const key = 'selftest:' + Date.now() + ':' + Math.random().toString(36).slice(2);
    await expectOk('keychain: unknown key reads as null', 'secret_get', { key }, (v) => (v === null ? true : 'got ' + JSON.stringify(v)));
    await expectOk('keychain: secret_set', 'secret_set', { key, value: 'tok-1 ✓ ünïcode' });
    await expectOk('keychain: secret_get returns the stored value', 'secret_get', { key }, (v) => (v === 'tok-1 ✓ ünïcode' ? true : 'got ' + JSON.stringify(v)));
    await expectOk('keychain: overwrite', 'secret_set', { key, value: 'tok-2' });
    await expectOk('keychain: secret_get returns the new value', 'secret_get', { key }, (v) => (v === 'tok-2' ? true : 'got ' + JSON.stringify(v)));
    await expectOk('keychain: secret_delete', 'secret_delete', { key });
    await expectOk('keychain: deleted key reads as null', 'secret_get', { key }, (v) => (v === null ? true : 'got ' + JSON.stringify(v)));
    await expectOk('keychain: deleting a missing key is a no-op', 'secret_delete', { key });
    await expectErr('keychain: empty key rejected', 'secret_set', { key: '', value: 'x' }, /invalid key/);
    await expectErr('keychain: control characters in key rejected', 'secret_get', { key: 'a\nb' }, /invalid key/);
    await expectErr('keychain: oversized value rejected', 'secret_set', { key, value: 'x'.repeat(5000) }, /too large/);
    await expectErr('keychain: empty value rejected', 'secret_set', { key, value: '' }, /empty value/);

    // ── Push-to-talk global shortcut (real X key events via XTEST) ──────
    await listen('ptt');
    const CTRL = 0xffe3, SHIFT = 0xffe1, F9 = 0xffc6;
    await expectOk('ptt: register Control+Shift+F9', 'set_ptt_shortcut', { accelerator: 'Control+Shift+F9' });
    await expectOk('ptt: re-registering the same shortcut is a no-op', 'set_ptt_shortcut', { accelerator: 'Control+Shift+F9' });
    try {
      await action('press-keys', [CTRL, SHIFT, F9]);
      const got = await waitFor(() => events.ptt.includes(true) && events.ptt.includes(false), 3000);
      check('ptt: key press / release on the X display emit ptt true / false', got && events.ptt[0] === true, events.ptt.slice());
    } catch (e) {
      check('ptt: key press / release on the X display emit ptt true / false', false, errStr(e));
    }
    await expectErr('ptt: invalid accelerator rejected', 'set_ptt_shortcut', { accelerator: 'Control+Shift+Nope' }, /invalid shortcut/);
    try {
      events.ptt.length = 0;
      await action('press-keys', [CTRL, SHIFT, F9]);
      const fired = await waitFor(() => events.ptt.length > 0, 1500);
      check('ptt: invalid accelerator left the existing shortcut registered', fired, events.ptt.slice());
    } catch (e) {
      check('ptt: invalid accelerator left the existing shortcut registered', false, errStr(e));
    }
    // Another application already holds Control+Shift+F10.
    const F10 = 0xffc7;
    try {
      await action('grab-key', F10);
      await expectErr(
        'ptt: a shortcut held by another application is reported as an error',
        'set_ptt_shortcut',
        { accelerator: 'Control+Shift+F10' },
        /couldn't register shortcut/
      );
      events.ptt.length = 0;
      await action('press-keys', [CTRL, SHIFT, F9]);
      const fired = await waitFor(() => events.ptt.includes(true) && events.ptt.includes(false), 2000);
      check('ptt: the previous shortcut is restored after a failed registration', fired, events.ptt.slice());
    } catch (e) {
      check('ptt: conflicting shortcut', false, errStr(e));
    } finally {
      await action('release-grab').catch(() => {});
    }
    await expectOk('ptt: UI accelerator format accepted (Control+Alt+Shift+Super+KeyV)', 'set_ptt_shortcut', {
      accelerator: 'Control+Alt+Shift+Super+KeyV',
    });
    await expectOk('ptt: clear', 'set_ptt_shortcut', { accelerator: null });
    try {
      events.ptt.length = 0;
      await action('press-keys', [CTRL, SHIFT, F9]);
      const fired = await waitFor(() => events.ptt.length > 0, 1000);
      check('ptt: no events after clearing', !fired, events.ptt.slice());
    } catch (e) {
      check('ptt: no events after clearing', false, errStr(e));
    }

    // ── Tray ────────────────────────────────────────────────────────────
    await listen('tray-action');
    const tray = () => action('tray');
    await expectOk('tray: set_tray_status with the UI payload {unread: true, mentions: 0}', 'set_tray_status', { unread: true, mentions: 0 });
    let t = await tray();
    check('tray: tray icon exists', t.tray === true, t);
    check('tray: unread → dot indicator + tooltip', t.indicator === 'unread' && t.tooltip === 'Miackalvin — unread messages', t);
    await expectOk('tray: set_tray_status with counts {unread: 5, mentions: 2}', 'set_tray_status', { unread: 5, mentions: 2 });
    t = await tray();
    check('tray: mentions → mention indicator + tooltip', t.indicator === 'mention' && t.tooltip === 'Miackalvin — 2 mentions', t);
    await expectOk('tray: clear', 'set_tray_status', { unread: false, mentions: 0 });
    t = await tray();
    check('tray: cleared → plain icon', t.indicator === 'none' && t.tooltip === 'Miackalvin', t);
    await expectErr('tray: malformed payload rejected', 'set_tray_status', { unread: 'lots', mentions: -1 });
    await action('tray-menu', 'mute');
    await action('tray-menu', 'deafen');
    check(
      'tray: menu actions reach the UI as tray-action events',
      await waitFor(() => events['tray-action'].length >= 2, 2000),
      events['tray-action'].slice()
    );
    check('tray: payloads are toggle-mute / toggle-deafen', JSON.stringify(events['tray-action']) === '["toggle-mute","toggle-deafen"]');
    // Undo them (undeafen, then unmute) so the voice call below isn't muted.
    await action('tray-menu', 'deafen');
    await action('tray-menu', 'mute');

    // ── Close to tray ───────────────────────────────────────────────────
    try {
      const visibleAfterClose = await action('close-main');
      check('window: closing the main window hides it to the tray (app keeps running)', visibleAfterClose === false, visibleAfterClose);
      await action('tray-menu', 'show');
      check('window: tray "Open Miackalvin" shows it again', await action('main-visible'), null);
    } catch (e) {
      check('window: close to tray', false, errStr(e));
    }

    // ── Autostart (writes only inside the throwaway HOME) ───────────────
    await expectOk('autostart: enable', 'plugin:autostart|enable');
    await expectOk('autostart: reports enabled', 'plugin:autostart|is_enabled', {}, (v) => (v === true ? true : 'got ' + v));
    {
      const entries = await action('autostart-entry');
      check(
        'autostart: login entry starts the app minimised to the tray',
        entries.length === 1 && /^Exec=.*--minimized/m.test(entries[0].text),
        entries
      );
    }
    await expectOk('autostart: disable', 'plugin:autostart|disable');
    await expectOk('autostart: reports disabled', 'plugin:autostart|is_enabled', {}, (v) => (v === false ? true : 'got ' + v));

    // ── open_external ───────────────────────────────────────────────────
    for (const bad of ['javascript:alert(1)', ' JavaScript:alert(1)', 'file:///etc/passwd', 'data:text/html,<script>alert(1)</script>', 'tauri://localhost/', 'ftp://example.com/']) {
      await expectErr('open_external: rejects ' + JSON.stringify(bad), 'open_external', { url: bad }, /scheme not allowed|invalid url/);
    }
    await expectOk('open_external: accepts https', 'open_external', { url: 'https://example.com/a b?q="x"' });
    await expectOk('open_external: accepts mailto', 'open_external', { url: 'mailto:someone@example.com' });
    const opened = await action('opened');
    check(
      'open_external: only the accepted links reached the (stubbed) system opener, normalised',
      JSON.stringify(opened) === JSON.stringify(['https://example.com/a%20b?q=%22x%22', 'mailto:someone@example.com']),
      opened
    );

    // ── Deep links + single instance ────────────────────────────────────
    await listen('deep-link');
    const dl = await expectOk('deep-link: deep_link_take', 'deep_link_take', {}, (v) => (Array.isArray(v) ? true : 'not an array'));
    if (CFG.coldLink) {
      const log = await action('deep-links');
      check(
        'deep-link: launch argument delivered to the UI once via deep_link_take (cold start)',
        log.taken.filter((l) => l === CFG.coldLink).length === 1,
        { expected: CFG.coldLink, takenNow: dl, log }
      );
      check('deep-link: the UI itself took the cold-start link at boot', Array.isArray(dl) && dl.length === 0, dl);
    }
    try {
      const code = await action('second-instance', ['miackalvin://invite/abc']);
      check('single-instance: second launch forwards its arguments and exits 0', code === 0, code);
      const got = await waitFor(() => events['deep-link'].includes('miackalvin://invite/abc'), 5000);
      check('deep-link: miackalvin://invite/abc from a second instance reaches the UI', got, events['deep-link'].slice());
      events['deep-link'].length = 0;
      for (const bad of ['miackalvin://invite/../../etc/passwd', 'miackalvin://evil/abc', 'miackalvin://invite/a%20b']) {
        const c = await action('second-instance', [bad]);
        check('single-instance: second launch with ' + bad + ' exits 0', c === 0, c);
      }
      const leaked = await waitFor(() => events['deep-link'].length > 0, 1500);
      check('deep-link: malformed links are dropped', !leaked, events['deep-link'].slice());
      const again = await attempt('deep_link_take');
      check('deep-link: nothing queued once the UI has taken over', again.ok && Array.isArray(again.value) && again.value.length === 0, again);
    } catch (e) {
      check('deep-link / single-instance', false, errStr(e));
    }

    // ── Auto-updates against the local fake update server ──
    try {
      await updateChecks();
    } catch (e) {
      check('update: checks ran to completion', false, errStr(e) + (e && e.stack ? '\n' + e.stack : ''));
    }

    // ── Voice: engine selection, native engine IPC, a real call through the SFU ──
    try {
      await voiceChecks(hasRtc);
    } catch (e) {
      check('voice: checks ran to completion', false, errStr(e) + (e && e.stack ? '\n' + e.stack : ''));
    }

    // ── Navigation guard (last: a failure navigates away and the watchdog reports it) ──
    location.assign('https://example.org/escaped-link');
    await sleep(1500);
    check('navigation: webview stays on the app when a page tries to navigate away', /^(tauri:|https?:\/\/tauri\.localhost)/.test(location.href), location.href);
    const opened2 = await action('opened');
    check('navigation: the escaped link is handed to the system browser instead', opened2.includes('https://example.org/escaped-link'), opened2);
  } catch (e) {
    check('self-test script', false, errStr(e) + (e && e.stack ? '\n' + e.stack : ''));
  }
  await report({ config: CFG, userAgent: navigator.userAgent });
})();
