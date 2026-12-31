const $ = id => document.getElementById(id);
const systemTheme = matchMedia('(prefers-color-scheme: dark)');
const reduceMotion = matchMedia('(prefers-reduced-motion: reduce)');
let selectedTheme, selectedLangPref = 'system', resolvedLangHint;

const I18N = {
  en: {
    pod_left: 'Left',
    pod_right: 'Right',
    pod_case: 'Case',
    bat_charging: 'Charging',
    bat_in_ear: 'In ear',
    bat_in_case: 'In case',
    bat_lid_open: 'Lid open',
    bat_standby: 'Standby',
    bat_unknown: 'No data',
    cta_connect: 'Connect to PC',
    cta_release: 'Disconnect',
    cta_release_title: 'Keep Bluetooth pairing so iPhone can reconnect',
    cta_bt_settings: 'Open Bluetooth Settings',
    cta_connecting: 'Connecting…',
    cta_disconnecting: 'Disconnecting…',
    popup_close_aria: 'Close proximity popup',
    popup_batteries_aria: 'Battery levels',
    popup_connected: 'Connected to this PC',
    popup_disconnected_hint: 'Disconnected — ready to connect on iPhone',
    popup_unpaired_hint: 'Pair in Windows Bluetooth Settings first',
    popup_lid_open: 'Case open',
    popup_not_connected: 'Not connected',
    popup_action_failed: 'Action failed, please retry',
  },
  'zh-CN': {
    pod_left: '左耳',
    pod_right: '右耳',
    pod_case: '充电盒',
    bat_charging: '充电中',
    bat_in_ear: '佩戴中',
    bat_in_case: '在盒中',
    bat_lid_open: '已开盖',
    bat_standby: '待机',
    bat_unknown: '未上报',
    cta_connect: '连接到此电脑',
    cta_release: '断开此电脑',
    cta_release_title: '保留蓝牙配对，断开后可从 iPhone 连接',
    cta_bt_settings: '打开蓝牙设置',
    cta_connecting: '正在连接…',
    cta_disconnecting: '正在断开…',
    popup_close_aria: '关闭靠近弹窗',
    popup_batteries_aria: '电量',
    popup_connected: '已连接到此电脑',
    popup_disconnected_hint: '已断开，可在 iPhone 上连接',
    popup_unpaired_hint: '请先在 Windows 蓝牙设置中配对',
    popup_lid_open: '充电盒已打开',
    popup_not_connected: '未连接',
    popup_action_failed: '操作失败，请重试',
  },
};

function resolveLang(pref, hint) {
  if (pref === 'en') return 'en';
  if (pref === 'zh-CN' || (typeof pref === 'string' && pref.toLowerCase().startsWith('zh'))) return 'zh-CN';
  if (hint === 'en' || hint === 'zh-CN') return hint;
  return (navigator.language || '').toLowerCase().startsWith('zh') ? 'zh-CN' : 'en';
}

let currentLang = resolveLang('system');

function t(key, vars) {
  const dict = I18N[currentLang] || I18N.en;
  let text = dict[key] ?? I18N.en[key] ?? key;
  if (vars) {
    for (const [k, v] of Object.entries(vars)) {
      text = text.replaceAll('{' + k + '}', String(v));
    }
  }
  return text;
}

function applyI18nAttrs() {
  document.documentElement.lang = currentLang;
  document.querySelectorAll('[data-i18n]').forEach(el => {
    el.textContent = t(el.dataset.i18n);
  });
  document.querySelectorAll('[data-i18n-title]').forEach(el => {
    el.title = t(el.dataset.i18nTitle);
  });
  document.querySelectorAll('[data-i18n-aria]').forEach(el => {
    el.setAttribute('aria-label', t(el.dataset.i18nAria));
  });
  document.querySelectorAll('[data-i18n-placeholder]').forEach(el => {
    el.placeholder = t(el.dataset.i18nPlaceholder);
  });
}

function setLangUI(pref, hint) {
  selectedLangPref = ['en', 'zh-CN'].includes(pref) ? pref : 'system';
  if (hint === 'en' || hint === 'zh-CN') resolvedLangHint = hint;
  currentLang = resolveLang(selectedLangPref, resolvedLangHint);
  applyI18nAttrs();
}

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
  const status = t(part.charging ? 'bat_charging' : part.in_ear ? 'bat_in_ear' : part.in_case ? 'bat_in_case'
    : part.lid_open ? 'bat_lid_open' : known ? 'bat_standby' : 'bat_unknown');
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
      button.textContent = t(release ? 'cta_release' : action === 'connect' ? 'cta_connect' : 'cta_bt_settings');
      button.title = release ? t('cta_release_title') : '';
    } else {
      button.textContent = t(release ? 'cta_disconnecting' : 'cta_connecting');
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
    button.textContent = t(action === 'release' ? 'cta_disconnecting' : 'cta_connecting');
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
