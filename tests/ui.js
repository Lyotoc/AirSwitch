// Injected before the production page. Every application message goes through
// the same Rust Page::parse used by the desktop event loop.
window.actions = [];
(() => {
  const send = value => window.ipc.postMessage(value);
  const fail = error => send('failed:' + (error?.stack || String(error)));
  window.addEventListener('error', event => fail(event.error || event.message));
  window.addEventListener('unhandledrejection', event => fail(event.reason));
  const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
  const by = id => document.getElementById(id);
  const query = selector => document.querySelector(selector);
  const all = selector => [...document.querySelectorAll(selector)];
  const compact = scenario.startsWith('small-');
  const shot = async name => {
    await delay(95);
    await new Promise(resolve => { window.captured = resolve; send('capture:' + name); });
  };
  const media = async reduced => {
    await new Promise(resolve => { window.emulated = resolve; send(reduced ? 'reduce' : 'normal'); });
    await delay(85);
    assert(matchMedia('(prefers-reduced-motion: reduce)').matches === reduced, 'motion preference');
  };
  function fits(container) {
    assert(container.scrollWidth <= container.clientWidth + 1, 'horizontal overflow');
    assert(container.scrollHeight <= container.clientHeight + 1,
      'first screen overflow ' + container.scrollHeight + '/' + container.clientHeight);
  }
  function shows(el) {
    const box = measure(el);
    assert(box.width > 0 && box.height > 0 && box.left >= 0 && box.right <= innerWidth
      && box.top >= 0 && box.bottom <= innerHeight, el.id + ' out of bounds');
    const hit = document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2);
    assert(hit === el || el.contains(hit), el.id + ' obscured');
  }
  const keyboardEvent = key => new KeyboardEvent('keydown', {key, bubbles:true, cancelable:true});
  const checkSwitch = async button => {
    button.click();
    button.click();
    await action('release');
    window.__onToast?.('test');
    assert(button.disabled, 'duplicate click or toast cleared busy state');
    window.__onSwitchResult({ok:false, connected:true, message:'模拟断开失败'});
    assert(!button.disabled && button.dataset.action === 'release', 'failure must allow retry');
    button.click();
    await action('release');
    window.__onSwitchResult({ok:true, connected:false, message:'已断开'});
    button.click();
    await action('connect');
    window.__onSwitchResult({ok:true, connected:true, message:'已连接'});
    assert(!button.disabled && button.dataset.action === 'release', 'reconnect did not settle');
  };
  let checks = 0;
  function assert(condition, why) {
    if (!condition) throw Error(why);
    checks++;
  }
  async function action(expected) {
    for (let i = 0; i < 80 && actions.length === 0; i++) await delay(25);
    const message = actions.shift();
    assert(message?.action === expected, 'Expected ' + expected + ', got ' + message?.action);
    return message;
  }
  const anim = id => document.getAnimations().find(a => a.id === id);
  const measure = el => el.getBoundingClientRect();
  const inspect = () => {
    const tab = query('.tab-view.active') || by('sheet');
    send(innerWidth + 'x' + innerHeight + ' scroll=' + tab.scrollWidth + 'x' + tab.scrollHeight
      + ' client=' + tab.clientWidth + 'x' + tab.clientHeight);
  };
  const longName = '小宇的 AirPods 4（主动降噪版） 🎧 '.repeat(6);

  window.addEventListener('load', async () => {
    try {
      const popup = scenario.endsWith('popup');
      await action(popup ? 'popup_ready' : 'request_state');
      await media(false);
      if (popup) await testPopup();
      else await testDashboard();
      await delay(60);
      assert(actions.length === 0, 'Unexpected IPC ' + actions[0]?.action);
      send(checks + ' assertions');
      send('passed');
    } catch (error) { fail(error); }
  });

  async function testPopup() {
    const apply = window.__updatePopup, data = fixture;
    const sheet = by('sheet'), art = by('devices'), cta = by('ctaBtn');
    assert(sheet.hidden, 'popup visible before reveal');
    data.theme = 'light';
    if (compact) data.device_name = longName;
    apply(data, true);
    const motion = anim('reveal'), timer = anim('countdown');
    assert(motion && timer && !cta.disabled && cta.offsetHeight >= 44 && measure(cta).height > 40,
      'action not ready at reveal ' + [!!motion, !!timer, cta.disabled, cta.offsetHeight, measure(cta).height]);
    timer.pause();
    timer.currentTime = 1400;
    motion.pause();
    await delay(500);
    inspect();
    fits(sheet);
    shows(cta);
    shows(by('closeBtn'));
    assert(measure(art).top > measure(by('statusSub')).bottom
      && measure(art).bottom <= measure(by('batteries')).top, 'art overlaps text');
    assert(by('deviceTitle').textContent === data.device_name, 'missing device title');
    const frames = new Set();
    for (let frame = 0; frame < 64; frame++) {
      motion.currentTime = (frame + .5) * motion.effect.getTiming().duration / 64;
      const position = getComputedStyle(art).backgroundPosition.split(' ').map(parseFloat);
      assert(Math.round(position[0] * 7 / 100) === frame % 8
        && Math.round(position[1] * 7 / 100) === Math.floor(frame / 8), 'wrong cell ' + frame);
      frames.add(position.join());
      if (!compact && [0,18,34,48].includes(frame)) await shot('motion-' + frame);
    }
    assert(frames.size === 64, 'missing poses');
    const atlas = new Image();
    atlas.src = getComputedStyle(art).backgroundImage.slice(5, -2);
    await atlas.decode();
    assert(atlas.width === 4032 && atlas.height === 1680, 'wrong sheet dimensions');
    const canvas = document.createElement('canvas');
    canvas.width = atlas.width / 8;
    canvas.height = atlas.height / 8;
    const ctx = canvas.getContext('2d', {willReadFrequently:true});
    for (let f = 0; f < 64; f++) {
      const {width:w,height:h} = canvas;
      ctx.clearRect(0,0,w,h);
      ctx.drawImage(atlas, -(f % 8)*w, -Math.floor(f / 8)*h);
      const pixels = ctx.getImageData(0,0,w,h).data;
      let clipped = false, size = 0, separate = 0, previous = false;
      for (let x = 0; x < w; x++) {
        let occupied = false;
        for (let y = 0; y < h; y++) {
          if (pixels[4*(y*w+x)+3] <= 80) continue;
          size++;
          occupied = true;
          if (x < 2 || y < 2 || x >= w-2 || y >= h-2) clipped = true;
        }
        if (occupied && !previous) separate++;
        previous = occupied;
      }
      assert(!clipped && size > 8000, 'empty or clipped frame ' + f);
      if (f === 0 || f === 63) assert(separate === (f ? 3 : 1), 'case and pods not separated');
    }
    motion.finish();
    await delay(350);
    assert(!art.classList.contains('playing') && art.dataset.led === 'amber', 'charging LED or still missing');
    await shot(scenario + '-light');
    data.theme = 'dark';
    apply(data);
    await shot(scenario + '-dark');
    assert(!anim('reveal') && anim('countdown') === timer, 'state pushed a new animation');
    assert(all('.pct').map(el => el.textContent).join() === '90%,80%,60%', 'battery levels');
    sheet.dispatchEvent(new MouseEvent('mouseleave'));
    assert(timer.playState === 'running', 'timer not running');
    sheet.dispatchEvent(new MouseEvent('mouseenter'));
    assert(timer.playState === 'paused', 'hover did not pause');
    sheet.dispatchEvent(new MouseEvent('mouseleave'));
    document.dispatchEvent(keyboardEvent('Tab'));
    assert(timer.playState === 'paused', 'keyboard focus lost timeout');
    await checkSwitch(cta);
    document.dispatchEvent(keyboardEvent('Escape'));
    await action('hide_popup');
    assert(sheet.hidden, 'Escape did not dismiss');

    data.left.level = null;
    data.right.level = 0;
    data.case.charging = false;
    data.case.lid_open = false;
    data.connected = false;
    data.popup_auto_hide_secs = 2;
    data.theme = 'system';
    data.language = 'en';
    apply(data,true);
    const replayed = anim('reveal');
    assert(replayed && replayed !== motion && anim('countdown') !== timer, 'explicit reveal did not replay');
    assert(document.documentElement.lang === 'en', 'popup en lang mismatch');
    assert(all('.pod-label').map(el => el.textContent).join() === 'Left,Right,Case', 'popup en labels');
    assert(!/open|打开/i.test(by('statusSub').textContent), 'false lid-open status');
    fits(sheet);
    shows(cta);
    data.language = 'zh-CN';
    apply(data);
    assert(document.documentElement.lang === 'zh-CN', 'popup zh lang mismatch');
    assert(all('.pod-label').map(el => el.textContent).join() === '左耳,右耳,充电盒', 'popup zh labels');
    assert(all('.pct')[0].textContent === '—' && all('.pct')[1].textContent === '0%', 'missing vs zero');
    assert(art.dataset.led === 'green', 'case LED did not update');
    await media(true);
    assert(!anim('reveal') && document.documentElement.dataset.theme === 'dark', 'live media change');
    apply(data,true);
    assert(!anim('reveal') && anim('countdown').effect.getTiming().duration === 2000, 'reduced motion timer');
    await shot(scenario + '-reduced');
    by('closeBtn').click();
    await action('hide_popup');
    data.paired = false;
    apply(data,true);
    cta.click();
    await action('open_bluetooth_settings');
    anim('countdown').finish();
    await action('hide_popup');
    assert(sheet.hidden, 'countdown did not dismiss');
    if (!compact && recordFrames) {
      await media(false);
      apply({...data, theme:'light', device_name:'AirPods 4', paired:true,
        popup_auto_hide_secs:6, left:{level:90, in_case:true}, right:{level:80, in_case:true},
        case:{level:60, charging:true, lid_open:true}}, true);
      const tracks = ['sheet-in','reveal','countdown'].map(anim);
      tracks.forEach(track => track.pause());
      for (let i = 0; i < 64; i++) {
        tracks.forEach(track => { track.currentTime = (i + .5) * 1440 / 64; });
        await shot('frame-' + String(i).padStart(2, '0'));
      }
      tracks[1].finish();
      await delay(250);
      await shot('frame-64');
      window.__dismissPopup();
    }
  }

  async function testDashboard() {
    const apply = window.__updateAppState;
    const data = fixture;
    const snap = data.snapshot;
    if (compact) snap.device_name = longName;
    const tabs = all('[role="tab"]');
    const device = by('view-device'), btn = by('btnPrimary');
    const modes = all('.mode-btn');
    for (const theme of ['light', 'dark']) {
      data.config.theme = theme;
      apply(data);
      await delay(375);
      inspect();
      assert(document.documentElement.dataset.theme === theme, 'theme mismatch');
      fits(device);
      shows(btn);
      shows(by('btnPreviewPopup'));
      modes.forEach(shows);
      assert(by('deviceName').title === snap.device_name, 'lost device name');
      assert(btn.dataset.action === 'release', 'incorrect initial CTA');
      if (scenario === 'medium-dashboard' || scenario === 'standard-dashboard') return;
      await shot(scenario + '-' + theme);
    }
    assert(all('.ring .pct').map(el => el.textContent).join() === '90%,80%,60%', 'dashboard battery order');
    by('btnPreviewPopup').click();
    await action('preview_popup');
    by('btnRefresh').click();
    by('btnRefresh').click();
    await action('refresh');
    window.__onRefresh();
    assert(!by('btnRefresh').disabled, 'refresh stuck');
    await checkSwitch(btn);
    query('[data-mode="anc"]').click();
    assert((await action('set_mode')).mode === 'anc', 'mode action');
    snap.aap.can_control_on_host = false;
    snap.aap.state = 'unavailable_on_windows';
    snap.aap.reason = '当前系统未开放 L2CAP 通道。';
    snap.left.level = null;
    snap.right.level = 0;
    snap.case.charging = false;
    snap.case.level = 10;
    snap.rssi = -127;
    snap.connected = false;
    data.config.theme = 'light';
    apply(data);
    by('hudToast').classList.remove('show');
    assert(!by('deviceMeta').textContent.includes('-127'), 'sentinel RSSI shown');
    assert(all('.battery').map(el => el.dataset.tone).join() === 'unknown,low,low', 'level colors');
    assert(all('.pct').map(el => el.textContent).join() === '—,0%,10%', 'missing vs zero');
    assert(all('.level').slice(0,2).every(el => getComputedStyle(el).visibility === 'hidden'), 'zero ring dot');
    assert(modes.every(el => el.disabled && el.getAttribute('aria-pressed') === 'false'), 'false AAP success');
    assert(!by('btnSecondaryRelease').hidden, 'lost force-release action');
    assert(btn.dataset.action === 'connect', 'stale action after disconnect');
    fits(device);
    await delay(550);
    await shot(scenario + '-offline');
    by('btnSecondaryRelease').click();
    await action('release');
    window.__onSwitchResult({ok:true,connected:false,message:'已断开'});
    by('aapStateLabel').click();
    await delay(75);
    assert(!by('aapFootnote').hidden && by('aapFootnote').textContent === snap.aap.reason, 'missing explanation');
    by('aapStateLabel').click();
    await delay(75);
    assert(by('aapFootnote').hidden, 'explanation did not collapse');
    snap.target_address = null;
    apply(data);
    btn.click();
    await action('open_bluetooth_settings');
    by('hudToast').classList.remove('show');
    tabs[0].dispatchEvent(keyboardEvent('ArrowRight'));
    assert(tabs[1].tabIndex === 0 && tabs[0].tabIndex === -1, 'tab keyboard navigation');
    await delay(310);
    await shot(scenario + '-shortcuts');
    assert(!by('endpointList').outerHTML.includes(data.config.api_token), 'hidden token exposed');
    by('btnToggleToken').click();
    assert(by('endpointList').textContent.includes(data.config.api_token), 'show token');
    query('[data-auth-mode="bearer"]').click();
    assert(by('recipeSteps').textContent.includes('Authorization'), 'Bearer instructions not updated');
    by('btnTestApi').click();
    assert((await action('test_http_api')).host === data.lan_ips[0], 'test IP');
    window.__onHttpTestResult({ok:false,detail:'测试超时'});
    assert(!by('btnTestApi').disabled && by('httpTestResult').classList.contains('err'), 'HTTP error');
    by('btnResetToken').click();
    assert(/确认|Confirm/.test(by('btnResetToken').textContent), 'destructive action without confirmation');
    tabs[1].dispatchEvent(keyboardEvent('End'));
    assert(!by('tokenPreview').textContent.includes(data.config.api_token), 'token left visible');
    assert(tabs[2].getAttribute('aria-selected') === 'true', 'settings hidden');
    await delay(310);
    await shot(scenario + '-settings');
    assert(all('input, select').every(el => el.getAttribute('aria-label')), 'unnamed control');
    for (const name of ['settings','shortcuts']) {
      const section = by('view-' + name);
      tabs.find(tab => tab.dataset.tab === name).click();
      assert(section.scrollWidth <= section.clientWidth + 1, name + ' overflow');
      section.scrollTop = section.scrollHeight;
      assert(section.scrollTop > 0, name + ' cannot scroll');
      section.scrollTop = 0;
    }
    tabs[2].click();
    by('btnPreviewSettings').click();
    await action('preview_popup');
    const seconds = by('cfgPopupHide'), save = by('btnSaveAll');
    function edit(el,value) {
      el.value = value;
      el.dispatchEvent(new Event('input',{bubbles:true}));
    }
    edit(seconds, 1);
    save.click();
    assert(!seconds.validity.valid && !by('view-settings').inert, 'invalid duration saved');
    edit(seconds, 8);
    by('cfgPopupEnabled').click();
    query('[data-theme-val="dark"]').click();
    apply(data);
    assert(seconds.value === '8' && !by('cfgPopupEnabled').checked, 'BLE replaced draft');
    assert(document.documentElement.dataset.theme === 'dark', 'theme draft overwritten');
    assert(tabs[2].hasAttribute('data-draft'), 'unsaved tab missing');
    tabs[0].click();
    fits(device);
    tabs[2].click();
    save.click();
    const request = await action('save_config');
    assert(request.config.popup_auto_hide_secs === 8 && !request.config.popup_enabled
      && request.config.theme === 'dark', 'invalid config');
    assert(by('view-settings').inert, 'save not awaiting acknowledgement');
    window.__onConfigResult({ok:false, message:'无法保存'});
    assert(seconds.value === '8' && by('saveBar').classList.contains('show'), 'draft lost on error');
    by('btnDiscard').click();
    assert(seconds.value === String(data.config.popup_auto_hide_secs)
      && document.documentElement.dataset.theme === 'light', 'cancel did not revert');
    query('[data-theme-val="system"]').click();
    const next = await action('save_config');
    assert(next.config.theme === 'system', 'theme did not auto-save');
    assert(Object.keys(next.config).length === 1, 'unrelated fields included in theme change');
    window.__onConfigResult({ok:true, config:{...data.config,...next.config}});
    assert(!by('view-settings').inert && !by('saveBar').classList.contains('show'), 'save stuck');
    const langSel = by('cfgLanguage');
    langSel.value = 'en';
    langSel.dispatchEvent(new Event('change', {bubbles:true}));
    const langReq = await action('save_config');
    assert(langReq.config.language === 'en', 'language did not auto-save');
    assert(document.documentElement.lang === 'en' && tabs[0].textContent === 'Device', 'en i18n did not apply');
    window.__onConfigResult({ok:true, config:{...data.config,...langReq.config}});
    tabs[0].click();
    fits(device);
    shows(btn);
    modes.forEach(shows);
    await shot(scenario + '-en');
    tabs[2].click();
    langSel.value = 'zh-CN';
    langSel.dispatchEvent(new Event('change', {bubbles:true}));
    const zhReq = await action('save_config');
    assert(zhReq.config.language === 'zh-CN', 'zh-CN did not auto-save');
    assert(document.documentElement.lang === 'zh-CN' && tabs[0].textContent === '设备', 'zh-CN i18n did not apply');
    window.__onConfigResult({ok:true, config:{...data.config,...zhReq.config}});
    await media(true);
    assert(document.documentElement.dataset.theme === 'dark', 'live system color scheme');
    snap.recent_logs = [{timestamp:'2026-01-01T00:00:00Z', message:'<b>🎧</b>'}];
    data.config_path = '<i>folder</i>';
    apply(data);
    query('.diag-disclosure summary').click();
    await delay(90);
    assert(!query('#diagMeta i, #logList b') && by('logList').textContent.includes('<b>'), 'diagnostic markup executed');
    tabs[2].dispatchEvent(keyboardEvent('Home'));
    assert(tabs[0].tabIndex === 0, 'Home did not return to device tab');
  }
})();
