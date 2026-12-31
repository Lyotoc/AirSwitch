const $ = id => document.getElementById(id);
const systemTheme = matchMedia('(prefers-color-scheme: dark)');
const reduceMotion = matchMedia('(prefers-reduced-motion: reduce)');
let selectedTheme;
function setThemeUI(value) {
  selectedTheme = ['light', 'dark'].includes(value) ? value : 'system';
  document.documentElement.dataset.theme = selectedTheme === 'system'
    ? (systemTheme.matches ? 'dark' : 'light') : selectedTheme;
  document.querySelectorAll('#themeSeg button').forEach(button => {
    const selected = button.dataset.themeVal === selectedTheme;
    button.classList.toggle('active', selected);
    button.setAttribute('aria-pressed', String(selected));
  });
}
systemTheme.addEventListener('change', () => setThemeUI(selectedTheme));
setThemeUI('system');

function post(action, payload = {}) {
  window.ipc.postMessage(JSON.stringify({ action, ...payload }));
}

function battery(part) {
  const level = part.level;
  const known = Number.isFinite(level);
  const tone = !known ? 'unknown' : part.charging ? 'normal' : level <= 20 ? 'low' : level <= 40 ? 'mid' : 'normal';
  const status = part.charging ? '充电中' : part.in_ear ? '佩戴中' : part.in_case ? '在盒中'
    : part.lid_open ? '已开盖' : known ? '待机' : '未上报';
  return {level, known, tone, status, text: known ? level + '%' : '—'};
}

function updateDevices(state) {
  const {level,charging} = state.case;
  $('devices').dataset.led = charging ? 'amber' : !level ? 'off' : level <= 20 ? 'amber' : 'green';
}

// A state push can arrive before the Bluetooth call returns. Only its own
// completion releases this button. Unrelated notifications leave it alone.
function switchControl(button, onResult, secondary) {
  let busy = false;
  function render() {
    const action = button.dataset.action;
    const release = action === 'release';
    if (!busy) {
      button.textContent = release ? '断开此电脑' : action === 'connect' ? '连接到此电脑' : '打开蓝牙设置';
      button.title = release ? '保留蓝牙配对，断开后可从 iPhone 连接' : '';
    }
    button.disabled = busy;
    button.setAttribute('aria-busy', String(busy));
    if (secondary) {
      secondary.hidden = action !== 'connect';
      secondary.disabled = busy;
    }
  }
  function submit(action) {
    if (busy) return;
    if (action === 'open_bluetooth_settings') return post(action);
    busy = true;
    button.textContent = action === 'release' ? '正在断开…' : '正在连接…';
    render();
    post(action);
  }
  button.addEventListener('click', () => submit(button.dataset.action));
  secondary?.addEventListener('click', () => submit('release'));
  window.__onSwitchResult = result => {
    busy = false;
    if (result.ok) button.dataset.action = result.connected ? 'release' : 'connect';
    render();
    onResult(result);
  };
  return (connected, paired) => {
    button.dataset.action = connected ? 'release' : paired ? 'connect' : 'open_bluetooth_settings';
    render();
  };
}
