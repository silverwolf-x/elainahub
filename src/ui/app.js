const PAGES = {
  overview: [() => t('概览'), overviewPage],
  channels: [() => t('渠道'), channelsPage],
  models: [() => t('模型'), modelsPage],
  requests: [() => t('请求'), requestsPage],
  plugins: [() => t('插件'), pluginsPage],
  connect: [() => t('接入'), connectPage],
};
const to = (page, ...args) => '#/' + [page, ...args].map(encodeURIComponent).join('/');
const go = (...where) => {
  location.hash = to(...where);
};
let route = { page: 'channels', args: [] };

// 换不成就留着原来的口令：刷新页面或点了旧链接时，这个标签页可能本来就进得去。进不去会显示锁定页。
async function enter(ticket) {
  try {
    const reply = await fetch('/api/session', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ ticket }), signal: AbortSignal.timeout(15000) });
    const data = await reply.json();
    if (!reply.ok) throw new Error(said({ zh: data.error.message_zh, en: data.error.message_en }));
    token = data.token;
    vault.setItem('token', token);
  } catch (error) {
    console.warn(error);
  }
}

function follow() {
  const secret = /^#t=(.+)$/.exec(location.hash);
  if (secret) {
    token = decodeURIComponent(secret[1]);
    vault.setItem('token', token);
    history.replaceState(null, '', location.pathname);
    if (state || locked) unlock();
  }
  const once = /^#o=([0-9a-f]+)(\/.*)?$/.exec(location.hash);
  if (once) {
    history.replaceState(null, '', location.pathname + (once[2] ? '#' + once[2] : ''));
    entering = enter(once[1]);
    if (state || locked) unlock();
  }
  const [page, ...args] = location.hash.replace(/^#\/?/, '').split('/').map(part => {
    try {
      return decodeURIComponent(part);
    } catch {
      return part;
    }
  });
  const known = Object.hasOwn(PAGES, page);
  const next = known ? page : route.page;
  if (next !== route.page) document.getElementById('main').scrollTop = 0;
  route = { page: next, args: known ? args.filter(Boolean) : [] };
  localStorage.setItem('page', next);
  if (route.page === 'requests' && route.args[0]) openRequest(route.args[0]);
  else for (const dialog of [...dialogs]) closeDialog(dialog);
  draw();
}

const dismissed = new Set();
function notices() {
  if (locked) return [];
  const banners = (state?.banners || []).filter(banner => !dismissed.has(banner.code + banner.time_ms)).map(banner => h('div.note', { key: banner.code, class: banner.level === 'warn' ? '' : banner.level, role: banner.level === 'error' ? 'alert' : 'status' },
    h('div', said({ zh: banner.message_zh, en: banner.message_en })), h('button', { 'aria-label': t('关闭提示'), onclick: () => {
      dismissed.add(banner.code + banner.time_ms);
      draw();
    } }, '✕')));
  const lost = !online && h('div.note', { key: 'offline', role: 'status' }, h('div', t('和 elainahub 的连接断了，正在重连。下面的数字可能是旧的。')));
  const troubles = !dialogs.length && leftovers;
  return [lost, banners, troubles];
}

async function unlock() {
  locked = false;
  await refresh();
}
function lockScreen() {
  return h('form.box.empty', { onsubmit: event => {
    event.preventDefault();
    token = (typed('unlock', 'token') || '').trim().replace(/^.*#t=/, '');
    vault.setItem('token', token);
    drafts.delete('unlock');
    unlock();
  } }, h('h2', t('要口令才能看')), h('p', t('请从 elainahub 的窗口或托盘打开这个页面。用手机的话，把「接入 → 设置」里复制的链接粘到这里。窗口的口令每次重启都会变，手机的不会。')),
  h('div.row', input('unlock', 'token', { type: 'password', 'aria-label': t('口令'), placeholder: t('口令或整条链接'), required: true }), h('button.primary', t('打开'))));
}

const languagePicker = () => h('select', { 'aria-label': t('界面语言'), value: localStorage.getItem('lang') || '', onchange: event => {
  if (event.target.value) localStorage.setItem('lang', event.target.value);
  else localStorage.removeItem('lang');
  setLanguage();
  draw();
} }, h('option', { value: '' }, t('跟随系统')), h('option', { value: 'zh' }, '中文'), h('option', { value: 'en' }, 'English'));

function paint() {
  round += 1;
  seen.clear();
  const [, body] = PAGES[route.page];
  const page = locked ? lockScreen()
    : state ? guarded('page-' + route.page, () => h('div.page', { key: route.page }, body(route.args)))
      : ops.get('state')?.error ? h('div', h('button', { onclick: refresh }, t('重试')))
        : h('p.dim', { role: 'status' }, t('正在读取…'));
  const inside = dialogs.map(dialog => [dialog, guarded('dialog', dialog.body)]);
  for (const [key, op] of ops) {
    if (!op.error) continue;
    if (seen.has(key)) op.shown = true;
    else if (op.shown) ops.delete(key);
  }
  leftovers = [...ops.entries()].filter(([key, op]) => op.error && !seen.has(key)).map(([key]) => trouble(key));
  morph(document.getElementById('nav'), [h('b', 'elainahub'), ...Object.entries(PAGES).map(([name, [label]]) => h('a', { href: to(name), 'aria-current': name === route.page && 'page' }, label())),
    h('div.foot', h('span', state ? 'v' + state.version : ''))]);
  morph(document.getElementById('notices'), kids(notices()).filter(node => node.nodeType === 1));
  morph(document.getElementById('page'), [page]);
  paintDialogs(inside);
  if (route.page === 'requests') placeLog();
  forget();
}

addEventListener('hashchange', follow);
addEventListener('resize', draw);
addEventListener('error', event => {
  ops.set('page-error', { error: t('界面出错了：{0}', event.message) });
  draw();
});
addEventListener('unhandledrejection', event => {
  ops.set('page-error', { error: t('界面出错了：{0}', explain(event.reason)) });
  draw();
});
matchMedia('(max-width:640px)').addEventListener('change', draw);
setInterval(() => document.hidden || draw(), 15000);

setLanguage();
route.page = Object.hasOwn(PAGES, localStorage.getItem('page')) ? localStorage.getItem('page') : 'channels';
follow();
refresh();
live();
