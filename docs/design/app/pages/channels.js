// 渠道：列表、详情、账号编辑器。
const { h, icon, fmt, store } = E;
const PROTOCOLS = ['chat', 'responses', 'messages', 'gemini'];
const ROTATIONS = [
  ['round', '轮询', '轮流用'],
  ['random', '随机', '随机挑一个'],
  ['quota', '余量优先', '剩余多的先用'],
  ['idle', '最少并发', '在途少的先用'],
];
const SITES = { 'new-api': 'New API', sub2api: 'Sub2API' };
const OFFICIAL = /(^|\.)(openai\.com|chatgpt\.com|anthropic\.com|googleapis\.com)$/;

const channel = id => store.get('channels').find(one => String(one.id) === String(id));
const path = id => 'channels.' + id;
const rotationOf = ch => ROTATIONS.some(one => one[0] === ch.rotation) ? ch.rotation : 'round';
const wait = ms => new Promise(done => setTimeout(done, ms));
const save = (where, patch, text) => E.toast(text, { undo: store.update(where, patch) });
const unset = value => value === null || value === undefined || value === '';
const overridden = (ch, key) => !unset(ch[key]) && ch[key] !== store.get('settings')[key];
const effective = (ch, key) => unset(ch[key]) ? store.get('settings')[key] : ch[key];
const usable = ch => ch.accounts.filter(one => one.on && one.state === 'ok');
const keyed = (node, key) => { (node.input || node).dataset.key = key; return node; };
const word = ch => ch.accounts.length && ch.accounts.every(one => one.auth === 'apikey') ? '密钥' : '账号';
const hostOf = url => { try { return new URL(url).hostname; } catch { return ''; } };
const today = () => {
  const from = new Date().setHours(0, 0, 0, 0);
  return store.get('requests').filter(one => one.at >= from);
};
const byId = (rows, key) => new Map(E.data.group(rows, key).map(one => [String(one.id), one]));
// 点哪里就去哪里：请求页按渠道筛；红格子直接打开那一条失败请求。
const seeRequests = id => E.go('requests', 'channel', id);
const seeRecent = (id, event) => {
  const dot = event.target.closest('.dots>i.x');
  if (!dot) return seeRequests(id);
  // 和 E.data.recent 同一份名单：最新的在前，取 12 个，画的时候旧的在左。
  const done = store.get('requests').filter(one => one.channel === id && (one.state === 'done' || one.state === 'error')).slice(0, 12).reverse();
  const hit = done[[...dot.parentNode.children].indexOf(dot) - (dot.parentNode.children.length - done.length)];
  hit ? E.go('requests', hit.id) : seeRequests(id);
};
// 详情页里的目标：滚过去，短暂描边。
const reveal = (root, part, accounts = []) => {
  const nodes = accounts.length ? accounts.map(one => root.querySelector('[data-account="' + CSS.escape(one) + '"]')).filter(Boolean) : [root.querySelector('[data-ch="' + part + '"]')].filter(Boolean);
  if (!nodes.length) return;
  nodes[0].scrollIntoView({ block: 'center' });
  nodes.forEach(one => one.classList.add('ch-hit'));
  setTimeout(() => nodes.forEach(one => one.classList.remove('ch-hit')), 1600);
};
const revealed = new Set();
const click = run => event => {
  if (event.defaultPrevented || event.target.closest('button,a,input,select,textarea,label,[role=switch],[role=checkbox],[role=button]')) return;
  run();
};

// 地址：补协议、剥掉端点和 /v1。规则见 notes/auth.md。
function normalize(text) {
  let url = String(text || '').trim();
  if (!url) return { error: '填一个地址' };
  if (url.endsWith('#')) return { url };
  const local = /^(localhost|[^/]*\.local|127\.|0\.0\.0\.0|\[::1\]|10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.)/i;
  if (!/^[a-z][a-z0-9+.-]*:\/\//i.test(url)) url = (local.test(url) ? 'http://' : 'https://') + url;
  let parsed;
  try { parsed = new URL(url); } catch { return { error: '地址写错了，例如 api.example.com' }; }
  if (!/^https?:$/.test(parsed.protocol)) return { error: '只支持 http 和 https' };
  if (parsed.username) return { error: '地址里不能带用户名和密码' };
  let rest = parsed.pathname.replace(/\/+$/, '');
  for (let last = ''; last !== rest;) {
    last = rest;
    rest = rest.replace(/\/(chat\/completions|completions|responses|messages\/count_tokens|messages|embeddings|models(\/[^/]+)?)$/, '').replace(/\/+$/, '');
  }
  return { url: parsed.origin + rest.replace(/\/v1(beta)?$/, '') };
}
const ENDPOINT = { chat: '/v1/chat/completions', responses: '/v1/responses', messages: '/v1/messages', gemini: '/v1beta/models' };
const endpoint = ch => {
  if (ch.url.endsWith('#')) return ch.url.slice(0, -1);
  const protocol = ch.protocols[0] || 'chat';
  if (/chatgpt\.com/.test(ch.url)) return ch.url + '/responses';
  const base = ch.url.replace(/\/+$/, '').replace(/\/v1(beta)?$/, '');
  return base + (/\/v\d+$/.test(base) ? ENDPOINT[protocol].replace(/^\/v1(beta)?/, '') : ENDPOINT[protocol]);
};

/* ---------- 测试：接口、首字、隐藏提示词、模型指纹 ---------- */
const TOTAL = 300;
const tests = new Map();
const watchers = new Set();
const announce = () => watchers.forEach(one => one.node.isConnected || one.fresh ? (one.fresh = false, one.run()) : watchers.delete(one));
const watch = (node, run) => { watchers.add({ node, run, fresh: true }); run(); return node; };
const stopTest = id => {
  const test = tests.get(id);
  if (!test) return;
  clearInterval(test.timer);
  tests.delete(id);
  store.update(path(id), {});
  announce();
  test.done(null);
};
const outcome = ch => {
  const claimed = ch.testModel || ch.models[0] || '';
  const verdict = ch.verdict === 'mismatch' ? 'mismatch' : ch.verdict === 'unknown' || ch.kind === 'local' ? 'unknown' : 'match';
  const others = [...new Set([...ch.models, 'claude-sonnet-4-5', 'glm-5', 'qwen4-max'])].filter(one => one !== claimed);
  const top = verdict === 'match' ? [[claimed, 91.4], [others[0], 6.2], [others[1], 1.1]]
    : verdict === 'mismatch' ? [['deepseek-v4', 72.3], ['glm-5', 14], ['qwen4-max', 6.8]]
      : [['qwen4-32b', 41.2], ['llama-5-70b', 22.7], ['glm-5', 9.4]];
  return { claimed, verdict, top, claimedAt: verdict === 'mismatch' ? [19, 0.2] : null, firstMs: verdict === 'mismatch' ? 6800 : 1400 };
};
const resultOf = ch => ch.test || (ch.verdict && ch.verdict !== 'untested' ? outcome(ch) : null);
function startTest(id) {
  if (tests.has(id)) return Promise.resolve(null);
  return new Promise(done => {
    const ch = channel(id);
    let seed = id * 7919 + (Date.now() % 9973);
    const test = { at: Date.now(), step: 0, numbers: [], done, plan: outcome(ch) };
    test.timer = setInterval(() => {
      const now = channel(id);
      if (!now) return stopTest(id);
      const ms = Date.now() - test.at;
      if (ms > 700 && !usable(now).length) {
        clearInterval(test.timer);
        tests.delete(id);
        store.update(path(id), { testedAt: Date.now(), testError: now.accounts.length ? '没有可用的' + word(now) + '，先处理下面标红的那一行' : '还没有添加账号或密钥' });
        announce();
        return done('error');
      }
      test.step = ms > 2100 ? 3 : ms > 1400 ? 2 : ms > 700 ? 1 : 0;
      if (test.step === 3) for (let i = 0; i < 9 && test.numbers.length < TOTAL; i++) test.numbers.push((seed = (seed * 1103515245 + 12345) % 2147483648) % 355 + 1);
      if (test.numbers.length >= TOTAL) {
        clearInterval(test.timer);
        tests.delete(id);
        store.update(path(id), { verdict: test.plan.verdict, test: test.plan, testedAt: Date.now(), testError: null });
        announce();
        return done(test.plan.verdict);
      }
      announce();
    }, 110);
    tests.set(id, test);
    store.update(path(id), { testError: null });
    announce();
  });
}
async function testMany(ids) {
  E.toast('正在测试 ' + ids.length + ' 个渠道');
  const results = (await Promise.all(ids.map(async (id, index) => { await wait(index * 250); return startTest(id); }))).filter(Boolean);
  const count = name => results.filter(one => one === name).length;
  E.toast('测完 ' + results.length + ' 个：匹配 ' + count('match') + '，不匹配 ' + count('mismatch') + '，不在库 ' + count('unknown') + '，失败 ' + count('error'));
}
const testingPill = id => {
  const text = h('span.num');
  const node = h('span.ch-testing', E.spinner(), text);
  return watch(node, () => { const test = tests.get(id); if (test) text.textContent = test.step < 3 ? '测试中' : test.numbers.length + ' / ' + TOTAL; });
};
async function redetect(ids) {
  await wait(900);
  for (const id of ids) {
    const ch = channel(id);
    if (ch) store.update(path(id), { detectedAt: Date.now(), ratio: ch.ratio ? { ...ch.ratio, at: Date.now() } : ch.ratio });
  }
  const one = ids.length === 1 && channel(ids[0]);
  E.toast(one ? '检测完：接口 ' + one.protocols.length + ' 个，模型 ' + one.models.length + ' 个' : '重新检测了 ' + ids.length + ' 个渠道');
}

/* ---------- 列表 ---------- */
const ui = { q: '', protocol: '', state: '', tag: '', picked: new Set(), closed: new Set() };
const trouble = ch => {
  if (!ch.accounts.length) return ['red', '没有账号'];
  const count = state => ch.accounts.filter(one => one.on && one.state === state).length;
  if (count('invalid')) return ['red', count('invalid') + ' 个密钥无效'];
  if (count('expired')) return ['red', count('expired') + ' 个登录过期'];
  if (count('cooling')) return ['yel', count('cooling') + ' 个冷却中'];
  return null;
};
const STATES = [
  { value: 'on', text: '已启用', test: ch => ch.on },
  { value: 'off', text: '已停用', test: ch => !ch.on },
  { value: 'bad', text: '有异常', test: ch => !!trouble(ch) },
  { value: 'mismatch', text: '指纹不匹配', test: ch => ch.verdict === 'mismatch' },
  { value: 'hidden', text: '有隐藏提示词', test: ch => ch.hidden > 0 },
];
const matches = ch => {
  const q = ui.q.trim().toLowerCase();
  return (!q || [ch.name, ch.url, ch.note, ...(ch.tags || []), ...ch.models, ...ch.accounts.map(one => one.name)].some(one => String(one || '').toLowerCase().includes(q)))
    && (!ui.protocol || ch.protocols.includes(ui.protocol))
    && (!ui.state || STATES.find(one => one.value === ui.state).test(ch))
    && (!ui.tag || (ch.tags || []).includes(ui.tag));
};
const balanceText = ch => {
  if (/oauth/.test(ch.kind)) return '订阅';
  if (!ch.balance) return '—';
  const { value, currency } = ch.balance;
  return currency && currency !== 'USD' && currency !== '$' ? (currency === 'CNY' ? '¥' : currency + ' ') + value.toFixed(2) : '$' + value.toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 });
};
// 渠道行里的余额是竖排数字；详情页的大数字仍用 balanceText。
const balanceCell = ch => /oauth/.test(ch.kind) ? h('span.dim', '订阅') : E.amount('money', ch.balance?.value, { col: 'ch-balance', sign: ['USD', '$', undefined].includes(ch.balance?.currency) ? '$' : ch.balance.currency === 'CNY' ? '¥' : ch.balance.currency });
const cacheText = stats => stats && stats.cacheRate !== null && stats.cacheRate !== undefined ? fmt.percent(stats.cacheRate) : '—';
const cacheTone = stats => stats && stats.cacheRate !== null && stats.cacheRate !== undefined ? E.level.cache(stats.cacheRate) : '';
// 列表的列：表头、渠道行、站点行共用一套格子。data-l 是窄屏没有表头时的小标题。
const HEADS = [['name', '渠道'], ['face', '接口'], ['accounts', '账号', '可用 / 全部'], ['models', '模型', '模型数'], ['balance', '余额'], ['cost', '今天', '今天花费，按官方价'], ['rate', '缓存率', '今天'], ['recent', '最近', '最近 12 次请求，右边最新']];
const listHead = () => h('div.ch-row.ch-heads', h('span'), h('span'), h('span'), HEADS.map(([id, text, tip]) => h('span.ch-c-' + id, tip ? E.tip(h('span', text), tip) : text)), h('span'));
const cells = (protocols, accounts, models, balance, stats, last, to = {}) => {
  const ok = accounts.filter(one => one.on && one.state === 'ok').length;
  const cell = (id, text, node, tone) => to[id]
    ? h('button.ch-go.ch-c-' + id, { type: 'button', class: tone, 'data-l': text, 'data-key': to[id][2], title: to[id][0], onclick: to[id][1] }, node)
    : h('span.ch-c-' + id, { class: tone, 'data-l': text }, node);
  return [cell('face', null, E.protocols(protocols)),
    cell('accounts', '账号', h('span.ch-of', h('i', { style: E.slot('ch-ok', String(ok)) }, String(ok)), h('s', '/'), h('i', { style: E.slot('ch-all', String(accounts.length)) }, String(accounts.length))), !ok ? 'red' : ok < accounts.length ? 'yel' : ''),
    cell('models', '模型', fmt.num(models)), cell('balance', '余额', balance),
    cell('cost', '今天', E.amount('money', stats && stats.cost ? stats.cost : null, { col: 'ch-cost' })),
    cell('rate', '缓存率', E.amount('percent', stats?.cacheRate, { col: 'ch-rate' }), cacheTone(stats)), to.recent ? cell('recent', null, last) : last];
};
const protocolPills = ch => h('span.ch-protocols', PROTOCOLS.filter(one => ch.protocols.includes(one)).map(one => E.protocol(one)));
const toggle = (ch, on) => save(path(ch.id), { on }, (on ? '已启用 ' : '已停用 ') + ch.name);
const dropChannels = ids => {
  const all = store.get('channels');
  const gone = all.filter(one => ids.includes(one.id));
  gone.forEach(one => stopTest(one.id));
  const undo = store.update('channels', all.filter(one => !ids.includes(one.id)));
  ids.forEach(id => ui.picked.delete(id));
  E.toast(gone.length === 1 ? '已删除 ' + gone[0].name : '已删除 ' + gone.length + ' 个渠道', { undo });
};
const pick = (id, on) => { on ? ui.picked.add(id) : ui.picked.delete(id); repaint(); };
let repaint = () => {};

// 第二行：先说问题，再说倍率、隐藏提示词，最后是地址。
function noteOf(ch) {
  const bad = trouble(ch);
  const marked = ch.accounts.filter(one => one.on && one.state !== 'ok').map(one => one.id);
  return [bad && h('button.ch-go.ch-warn.' + bad[0], { type: 'button', title: '看是哪个账号', onclick: () => E.go('channels', ch.id, 'accounts', marked.join(',')) }, bad[1]), ch.ratio && E.tip(h('span', '×' + Number(ch.ratio.value).toFixed(2)), '上游倍率，读自 ' + ch.ratio.source + '，' + fmt.ago(ch.ratio.at)),
    ch.hidden ? E.tip(h('span.yel', '隐藏 +' + fmt.num(ch.hidden)), '上游多塞了约 ' + fmt.num(ch.hidden) + ' token 的隐藏提示词') : null,
    ch.site ? h('span.cut', ch.site.name) : h('span.cut', { title: ch.url }, String(ch.url || '').replace(/^https?:\/\//, ''))];
}
const FINGER = { match: ['grn', '指纹匹配'], mismatch: ['red', '指纹不匹配'], unknown: ['dim', '指纹库里没有'], untested: ['dim', '指纹未测'] };
const finger = ch => { const [tone, tip] = FINGER[ch.verdict] || FINGER.untested; return E.tip(h('span.ch-finger-mark', { class: tone }, icon('fingerprint', tip)), tip); };
const lead = (ch, handle) => [E.checkbox({ on: ui.picked.has(ch.id), label: '选中 ' + ch.name, onchange: on => pick(ch.id, on) }), handle];
function rowTargets(ch) {
  const part = (name, tip) => [tip, () => E.go('channels', ch.id, name), name + '-' + ch.id];
  const list = (tip, run = () => seeRequests(ch.id), key) => [tip, run, key + '-' + ch.id];
  return { face: part('api', '看接口'), accounts: part('accounts', '看账号'), models: part('models', '看模型'),
    balance: /oauth/.test(ch.kind) ? [ '看账号额度', () => E.go('channels', ch.id, 'accounts'), 'balance-' + ch.id] : part('balance', '看余额'),
    cost: list('看这个渠道的请求', undefined, 'cost'), rate: list('看这个渠道的请求', undefined, 'rate'),
    recent: list('看请求，红格打开那条失败', event => seeRecent(ch.id, event), 'recent') };
}
function channelRow(ch, handle, stats) {
  return h('div.ch-row', { class: (ui.picked.has(ch.id) ? 'ch-on ' : '') + (ch.on ? '' : 'ch-off'), onclick: click(() => E.go('channels', ch.id)) },
    lead(ch, handle), E.provider(ch.provider, 'lg'),
    h('div.ch-main',
      h('div.ch-title', h('a.ch-name.cut', { href: E.link('channels', ch.id), title: ch.name }, ch.name), tests.has(ch.id) ? testingPill(ch.id) : finger(ch)),
      h('div.ch-note', noteOf(ch))),
    cells(ch.protocols, ch.accounts, ch.models.length, balanceCell(ch), stats.get(String(ch.id)), E.dots(E.data.recent(ch.id, 12), 12), rowTargets(ch)),
    E.switch({ on: ch.on, label: '启用 ' + ch.name, onchange: on => toggle(ch, on) }));
}
const siteOf = id => store.get('channels').filter(one => one.site && one.site.id === id);
const patchSite = (id, patch) => store.update('channels', all => all.map(one => one.site && one.site.id === id ? { ...one, site: { ...one.site, ...patch } } : one));
const syncSite = async site => {
  await wait(1100);
  patchSite(site.id, { at: Date.now() });
  E.toast(site.name + ' 已同步：' + siteOf(site.id).length + ' 个分组，没有变化');
};
function siteLogin(site) {
  const sub = site.type === 'sub2api';
  const first = E.input({ label: sub ? '账号' : '用户 ID', placeholder: sub ? '邮箱' : '站点“个人设置”里的数字' });
  const second = E.input({ type: 'password', label: sub ? '密码' : '访问令牌', placeholder: sub ? '' : '站点“个人设置”里生成' });
  const field = E.field({ label: sub ? '密码' : '访问令牌', help: sub ? '只用一次，不保存。' : '用来读分组、倍率和余额。', control: second });
  const box = E.dialog({
    title: '重新登录 ' + site.name, width: 420,
    body: h('div.col.ch-form', E.field({ label: sub ? '账号' : '用户 ID', control: first }), field),
    foot: [E.button({ text: '取消', onclick: () => box.close() }), E.button({
      text: '登录', kind: 'primary', onclick: async () => {
        if (!String(second.val || '').trim()) return field.error('不能为空');
        await wait(900);
        const undo = patchSite(site.id, { expired: false, at: Date.now() });
        box.close();
        E.toast('已登录 ' + site.name, { undo });
      },
    })],
  });
}
function siteHead(site, rows) {
  const open = !ui.closed.has(site.id);
  const all = siteOf(site.id);
  const every = all.every(one => ui.picked.has(one.id));
  const flip = () => { open ? ui.closed.add(site.id) : ui.closed.delete(site.id); repaint(); };
  return h('div.ch-row.ch-site-head', { onclick: click(flip) },
    E.checkbox({ on: every, some: !every && all.some(one => ui.picked.has(one.id)), label: '全选 ' + site.name, onchange: on => { all.forEach(one => on ? ui.picked.add(one.id) : ui.picked.delete(one.id)); repaint(); } }),
    h('button.ch-fold', { type: 'button', 'aria-expanded': String(open), 'aria-label': (open ? '收起 ' : '展开 ') + site.name, 'data-key': 'fold-' + site.id, onclick: flip }, icon(open ? 'down' : 'next')),
    E.provider('site', 'lg'),
    h('div.ch-main',
      h('div.ch-title', h('b.ch-name.cut', { title: site.name }, site.name), h('span.ch-kind', SITES[site.type] || site.type)),
      h('div.ch-note', site.expired ? h('span.red', '登录过期，已停止同步') : h('span', site.at ? fmt.ago(site.at) + '同步' : '还没同步'), h('span.cut', { title: site.url }, String(site.url || '').replace(/^https?:\/\//, '')))),
    cells([...new Set(all.flatMap(one => one.protocols))], all.flatMap(one => one.accounts), new Set(all.flatMap(one => one.models)).size, balanceCell({ kind: 'site', balance: site.balance }), E.data.stats(rows.filter(one => all.some(ch => ch.id === one.channel))),
      h('span.ch-site-tools', E.iconButton({ icon: 'refresh', label: '同步 ' + site.name, kind: 'ghost', size: 'sm', onclick: () => syncSite(site) }),
        E.iconButton({ icon: 'login', key: 'site-login-' + site.id, label: '重新登录 ' + site.name, kind: 'ghost', size: 'sm', onclick: () => siteLogin(site) }))));
}
// 站点表头插在它第一个分组前面；分组本身就是普通渠道。O(n)
function listItems(shown) {
  const seen = new Set();
  return shown.flatMap(ch => {
    if (!ch.site) return [ch];
    const first = !seen.has(ch.site.id);
    seen.add(ch.site.id);
    return [...(first ? [{ id: 'site-' + ch.site.id, head: ch.site }] : []), ...(ui.closed.has(ch.site.id) ? [] : [ch])];
  });
}

function bulkBar(shown) {
  const ids = [...ui.picked].filter(id => channel(id));
  if (!ids.length) return null;
  const every = shown.every(one => ui.picked.has(one.id));
  const set = on => {
    const undo = store.update('channels', all => all.map(one => ids.includes(one.id) ? { ...one, on } : one));
    E.toast((on ? '已启用 ' : '已停用 ') + ids.length + ' 个渠道', { undo });
  };
  return h('div.ch-bulk', { role: 'toolbar', 'aria-label': '批量操作' },
    E.checkbox({ on: every, some: !every, label: '全选', onchange: on => { shown.forEach(one => on ? ui.picked.add(one.id) : ui.picked.delete(one.id)); if (!on) ui.picked.clear(); repaint(); } }),
    h('b', '已选 ' + ids.length),
    E.button({ text: '启用', icon: 'power', size: 'sm', onclick: () => set(true) }),
    E.button({ text: '停用', icon: 'pause', size: 'sm', onclick: () => set(false) }),
    E.button({ text: '测试', icon: 'test', size: 'sm', onclick: () => { testMany(ids); } }),
    E.button({ text: '重新检测', icon: 'refresh', size: 'sm', tip: '重新读取接口、模型和倍率', onclick: () => redetect(ids) }),
    E.button({ text: '批量编辑', key: 'bulk-edit', icon: 'edit', size: 'sm', kind: 'primary', onclick: () => bulkEdit(ids) }),
    E.button({ text: '删除', icon: 'trash', size: 'sm', kind: 'danger', onclick: () => dropChannels(ids) }),
    h('span.grow'), E.iconButton({ icon: 'close', label: '取消选择', kind: 'ghost', size: 'sm', onclick: () => { ui.picked.clear(); repaint(); } }));
}

function bulkEdit(ids) {
  const list = ids.map(channel).filter(Boolean);
  const draft = {};
  const settings = store.get('settings');
  const number = (key, unit) => ({ start: () => effective(list[0], key) || 0, node: (value, set) => E.input({ type: 'number', value, unit, label: key, width: 150, oninput: next => set(Math.max(0, Number(next) || 0)) }), write: value => ({ [key]: value }), show: ch => unset(ch[key]) ? (key in settings ? '沿用全局' : '不限') : ch[key] || '不限' });
  const fields = [
    { id: 'rotation', name: '调度策略', help: '同一优先级里怎么挑账号', start: () => rotationOf(list[0]), show: ch => ROTATIONS.find(one => one[0] === rotationOf(ch))[1], node: (value, set) => E.segmented({ value, label: '调度策略', options: ROTATIONS.map(([id, text]) => ({ value: id, text })), onchange: set }), write: value => ({ rotation: value }) },
    { id: 'sticky', name: '粘性会话', help: '同一会话固定用同一个账号', start: () => !!effective(list[0], 'sticky'), show: ch => effective(ch, 'sticky') ? '开' : '关', node: (value, set) => E.switch({ on: value, label: '粘性会话', onchange: set }), write: value => ({ sticky: value }) },
    { id: 'stickyMin', name: '粘性时间', help: '多久没用就放开', ...number('stickyMin', '分钟') },
    { id: 'limit', name: '并发上限', help: '每个账号同时处理的请求数，0 = 不限', ...number('limit', '个') },
    { id: 'rpm', name: 'RPM 上限', help: '每个账号每分钟的请求数，0 = 不限', ...number('rpm', '次/分') },
    { id: 'proxy', name: '代理', help: '空 = 沿用全局，direct = 直连', start: () => list[0].proxy || '', show: ch => ch.proxy || '沿用全局', node: (value, set) => E.input({ value, label: '代理', mono: true, placeholder: settings.proxy || 'http://127.0.0.1:7890', oninput: set }), write: value => ({ proxy: value.trim() }) },
    { id: 'timeoutFirst', name: '首字超时', help: '多久没出第一个字就换下一个', ...number('timeoutFirst', '秒') },
    { id: 'timeoutIdle', name: '静默超时', help: '中途多久没有新内容就断开', ...number('timeoutIdle', '秒') },
    { id: 'tags', name: '添加标签', help: '加在原来的标签后面', start: () => '', show: ch => (ch.tags || []).join('、') || '没有', node: (value, set) => E.input({ value, label: '标签', placeholder: '例如 备用', oninput: set }), write: (value, ch) => value.trim() ? { tags: [...new Set([...(ch.tags || []), value.trim()])] } : {} },
  ];
  const go = E.button({ text: '写入', kind: 'primary', onclick: () => {
    const chosen = fields.filter(one => one.id in draft);
    const undo = store.update('channels', all => all.map(ch => ids.includes(ch.id) ? Object.assign({ ...ch }, ...chosen.map(one => one.write(draft[one.id], ch))) : ch));
    box.close();
    E.toast('已写入 ' + list.length + ' 个渠道，' + chosen.length + ' 项', { undo });
  } });
  const count = h('span.dim');
  const tally = () => {
    const size = Object.keys(draft).length;
    go.disabled = !size;
    count.textContent = size ? list.length + ' 个渠道 · ' + size + ' 项' : '勾上要改的项';
  };
  const rows = fields.map(field => {
    const slot = h('div.ch-bulk-control');
    const kinds = [...new Set(list.map(ch => String(field.show(ch))))];
    const box2 = E.checkbox({ on: false, label: field.name, text: field.name, onchange: on => {
      if (on) { draft[field.id] = field.start(); slot.replaceChildren(field.node(draft[field.id], value => { draft[field.id] = value; })); } else { delete draft[field.id]; slot.replaceChildren(); }
      tally();
    } });
    return h('div.ch-bulk-field', h('div.row', box2, h('span.grow'), E.pill({ text: kinds.length > 1 ? kinds.length + ' 种值' : kinds[0], tone: kinds.length > 1 ? 'yel' : '', tip: kinds.length > 1 ? kinds.join('、') : '现在的值' })), h('div.ch-help', field.help), slot);
  });
  const box = E.drawer({ title: '批量编辑', width: 440, body: h('div', h('p.ch-help.ch-lead', '勾上的写进去，没勾的保持各自原来的值。'), rows), foot: [go, E.button({ text: '取消', onclick: () => box.close() }), count] });
  tally();
}

function renderList(root) {
  const slot = h('div.ch-list-body');
  const draw = () => {
    const all = store.get('channels');
    for (const id of ui.picked) if (!all.some(one => one.id === id)) ui.picked.delete(id);
    const shown = all.filter(matches);
    const rows = today();
    const stats = byId(rows, 'channel');
    const accounts = byId(rows, 'account');
    const filtered = shown.length !== all.length;
    if (!all.length) return E.empty({ icon: 'channels', title: '还没有渠道', text: '添加一个官方账号、API 密钥或中转站。', action: E.button({ text: '添加渠道', icon: 'plus', kind: 'primary', onclick: () => E.go('add') }) });
    return h('div.col',
      bulkBar(shown),
      h('p.ch-hint', icon('priority'), '同一个模型有多个渠道时，先用排在上面的，不可用才往下。拖动改顺序。', filtered && h('span.dim', '　显示 ' + shown.length + ' / ' + all.length)),
      shown.length ? h('div.ch-table', listHead(), E.sortable({
        label: '渠道顺序', items: listItems(shown), key: one => one.id,
        render: (ch, { handle }) => ch.head ? siteHead(ch.head, rows) : channelRow(ch, handle, stats),
        onsort: sorted => {
          const items = sorted.filter(one => !one.head);
          let next = 0;
          const seen = new Set(items.map(one => one.id));
          E.toast('已改顺序', { undo: store.update('channels', now => now.map(one => seen.has(one.id) ? items[next++] : one)) });
        },
      })) : E.empty({ icon: 'search', title: '没有符合的渠道', text: '换个词，或清除筛选。', action: E.button({ text: '清除筛选', onclick: () => { ui.q = ui.protocol = ui.state = ui.tag = ''; E.refresh(); } }) }));
  };
  const view = E.view(['channels', 'requests'], draw);
  let current = view;
  repaint = () => { const next = E.view(['channels', 'requests'], draw); current.replaceWith(next); current = next; };
  slot.append(view);
  const tags = [...new Set(store.get('channels').flatMap(one => one.tags || []))];
  const filter = (key, label, options) => {
    const node = E.select({ value: ui[key] || undefined, label, placeholder: label, width: 150, options: [{ value: '', text: label }, ...options], onchange: value => { ui[key] = value; if (!value) node.set(undefined); repaint(); } });
    return node;
  };
  root.append(
    E.header({ title: '渠道', sub: String(store.get('channels').length), actions: [
      E.button({ text: '导入站点', icon: 'import', tip: '把 New API 或 Sub2API 站点整个导进来', onclick: () => E.go('site') }),
      E.button({ text: '添加渠道', icon: 'plus', kind: 'primary', onclick: () => E.go('add') })] }),
    h('div.page.ch-page',
      h('div.ch-tools',
        E.input({ value: ui.q, label: '搜索渠道', placeholder: '名称、地址、模型或账号', icon: 'search', clear: true, width: 280, oninput: value => { ui.q = value; repaint(); } }),
        filter('protocol', '所有接口', [['chat', 'Chat Completions'], ['responses', 'Responses'], ['messages', 'Messages'], ['gemini', 'Gemini']].map(([value, text]) => ({ value, text }))),
        filter('state', '所有状态', STATES.map(({ value, text }) => ({ value, text }))),
        tags.length > 0 && filter('tag', '所有标签', tags.map(value => ({ value, text: value })))),
      slot));
  return () => { repaint = () => {}; };
}

/* ---------- 详情：账号与密钥 ---------- */
const picks = new Map();
const picksOf = id => picks.get(id) || picks.set(id, new Set()).get(id);
const accountPath = (cid, aid) => path(cid) + '.accounts.' + aid;
const priorities = ch => [...new Set(ch.accounts.map(one => one.priority || 1))].sort((a, b) => a - b);
const join = names => names.length > 3 ? names.slice(0, 3).join('、') + ' 等 ' + names.length + ' 个' : names.length < 2 ? names.join('') : names.slice(0, -1).join('、') + ' 和 ' + names[names.length - 1];
const left = one => one.quota ? 100 - Math.max(one.quota.h5 || 0, one.quota.d7 || 0) : 100;
function plan(ch) {
  const ready = usable(ch);
  const skipped = ch.accounts.length - ready.length;
  if (!ready.length) return { bad: true, text: ch.accounts.length ? '没有可用的' + word(ch) + '，请求会转给下一个渠道。' : '还没有账号，请求会转给下一个渠道。' };
  const steps = priorities(ch).map(level => ready.filter(one => (one.priority || 1) === level)).filter(one => one.length).map(group => {
    const names = join(group.map(one => one.name));
    if (group.length === 1) return names;
    const best = group.reduce((a, b) => left(b) > left(a) ? b : a);
    return { round: names + ' 轮流', random: names + ' 里随机一个', quota: names + ' 里剩余额度最多的（现在是 ' + best.name + '）', idle: names + ' 里最空闲的' }[rotationOf(ch)];
  });
  const sticky = effective(ch, 'sticky') && ready.length > 1 ? '同一会话 ' + effective(ch, 'stickyMin') + ' 分钟内固定用同一个。' : '';
  return { text: '先用 ' + steps[0] + steps.slice(1).map((one, index) => '；' + (index ? '再不行' : '都不可用时') + '用 ' + one).join('') + '。' + sticky + (skipped ? '现在跳过 ' + skipped + ' 个。' : '') };
}
function rotationPicker(ch) {
  const now = rotationOf(ch);
  const set = value => value !== now && save(path(ch.id), { rotation: value }, '调度策略改成 ' + ROTATIONS.find(one => one[0] === value)[1]);
  return h('div.ch-rotations', { role: 'radiogroup', 'aria-label': '调度策略' }, ROTATIONS.map(([value, text, help], index) => h('button.ch-rotation', {
    type: 'button', role: 'radio', 'aria-checked': String(value === now), tabindex: value === now ? 0 : -1, 'data-key': 'rotation-' + value, onclick: () => set(value),
    onkeydown: event => {
      const step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[event.key];
      if (!step) return;
      event.preventDefault();
      const next = ROTATIONS[(index + step + ROTATIONS.length) % ROTATIONS.length][0];
      set(next);
      setTimeout(() => { const node = document.querySelector('[data-key="rotation-' + next + '"]'); if (node) node.focus(); });
    },
  }, h('b', text), h('span', help))));
}
async function testAccount(cid, aid) {
  await wait(800);
  const ch = channel(cid);
  const one = ch && ch.accounts.find(item => item.id === aid);
  if (!one) return;
  if (one.state === 'expired') return E.toast(one.name + '：401，登录过期', { tone: 'red', action: { text: '处理', onclick: () => editAccount(cid, aid) } });
  if (one.state === 'invalid') return E.toast(one.name + '：401，密钥无效', { tone: 'red', action: { text: '处理', onclick: () => editAccount(cid, aid) } });
  if (one.state === 'cooling') return E.toast(one.name + '：429，还在冷却，' + fmt.until(one.until) + '恢复', { tone: 'yel' });
  E.toast(one.name + ' 正常，首字 ' + fmt.ms(900 + aid.length * 130));
}
const patchAccounts = (cid, ids, change) => store.update(path(cid), ch => ({ ...ch, accounts: ch.accounts.map(one => ids.includes(one.id) ? { ...one, ...change } : one) }));
function dropAccounts(ch, ids) {
  const names = ch.accounts.filter(one => ids.includes(one.id)).map(one => one.name);
  const undo = store.update(path(ch.id), now => ({ ...now, accounts: now.accounts.filter(one => !ids.includes(one.id)) }));
  ids.forEach(id => picksOf(ch.id).delete(id));
  E.toast(names.length === 1 ? '已删除 ' + names[0] : '已删除 ' + names.length + ' 个', { undo });
}
function addKeys(ch) {
  const input = E.input({ label: 'API Key', rows: 5, mono: true, placeholder: 'sk-…\nsk-…' });
  const field = E.field({ label: 'API Key', help: '一行一个，重复的会跳过。', control: input });
  const level = E.input({ type: 'number', value: 1, label: '优先级', width: 100 });
  const box = E.dialog({ title: '添加 API Key', width: 460, body: h('div.col.ch-form', field, E.field({ label: '优先级', help: '数字小的先用。', control: level, row: true })), foot: [
    E.button({ text: '取消', onclick: () => box.close() }),
    E.button({ text: '添加', kind: 'primary', onclick: () => {
      const known = new Set(ch.accounts.map(one => one.secret && one.secret.key));
      const lines = String(input.val || '').split(/\s+/).filter(Boolean);
      const keys = [...new Set(lines)].filter(one => !known.has(one));
      if (!lines.length) return field.error('先粘贴密钥');
      if (keys.some(one => one.length < 8)) return field.error('有一行太短，不像密钥');
      if (!keys.length) return field.error('这些密钥都已经有了');
      const fresh = keys.map((key, index) => ({ id: 'n' + Date.now().toString(36) + index, name: '密钥 …' + key.slice(-4), auth: 'apikey', plan: null, priority: Math.max(1, Math.round(level.val) || 1), on: true, state: 'ok', until: null, secret: { key }, expiresAt: null, limit: 0, quota: null, balance: null, group: ui.group || undefined }));
      const undo = store.update(path(ch.id), now => ({ ...now, accounts: [...now.accounts, ...fresh] }));
      box.close();
      E.toast('已添加 ' + fresh.length + ' 个密钥', { undo });
    } })] });
}
const quotaBars = quota => h('div.ch-quota', [['5h', quota.h5, quota.h5At], ['7d', quota.d7, quota.d7At]].map(([text, used, at]) => E.tip(h('div.ch-quota-row', h('span.dim', text), E.bar(used, used >= 95 ? 'red' : used >= 80 ? 'yel' : ''), h('span.num', E.amount('percent', used))), '已用 ' + Math.round(used) + '%，' + (at ? fmt.until(at) + '重置' : '重置时间未知'))));
const stateNote = one => !one.on ? '' : one.state === 'cooling' ? (one.until ? fmt.until(one.until) + '恢复' : '') : one.auth === 'oauth' && one.expiresAt ? (one.expiresAt > Date.now() ? '令牌 ' + fmt.until(one.expiresAt) + '到期' : '令牌已到期') : one.auth === 'setup-token' ? '长期令牌' : '';
const secretHint = one => { const secret = one.secret || {}; return one.email || (secret.key ? fmt.mask(secret.key) : secret.account_id || secret.token && fmt.mask(secret.token) || ''); };
function accountRow(ch, one, handle, stats) {
  const at = accountPath(ch.id, one.id);
  const sum = stats.get(ch.id + '/' + one.id);
  const chosen = picksOf(ch.id);
  const level = keyed(E.input({ type: 'number', value: one.priority || 1, label: one.name + ' 的优先级', width: 62, onchange: value => {
    const next = Math.min(99, Math.max(1, Math.round(value) || 1));
    if (next !== one.priority) save(at, { priority: next }, one.name + ' 改到优先级 ' + next); else level.set(next);
  } }), 'priority-' + one.id);
  return h('div.ch-account', { 'data-account': one.id, class: (chosen.has(one.id) ? 'ch-on ' : '') + (one.on ? '' : 'ch-off'), onclick: click(() => editAccount(ch.id, one.id)) },
    E.checkbox({ on: chosen.has(one.id), label: '选中 ' + one.name, onchange: on => { on ? chosen.add(one.id) : chosen.delete(one.id); repaint(); } }), handle, level,
    h('div.ch-main', h('div.ch-title', h('button.ch-name.cut', { type: 'button', title: one.name, 'data-key': 'name-' + one.id, onclick: () => editAccount(ch.id, one.id) }, one.name), E.auth(one.auth), E.plan(one.plan), one.group && E.pill({ text: one.group, icon: 'tag', tip: '站点分组' })), h('div.ch-url.cut.mono', secretHint(one))),
    h('div.ch-state', E.state(one), h('span.dim', stateNote(one))),
    one.quota ? quotaBars(one.quota) : h('div.ch-quota.dim', unset(one.balance) ? '按量计费' : ['余额 ', E.amount('money', Number(one.balance.value ?? one.balance), { col: 'ch-acc-balance' })]),
    h('span.num.ch-cost', E.amount('money', sum ? sum.cost : null, { col: 'ch-acc-cost' })),
    h('span.num.ch-rate', { class: cacheTone(sum) }, E.amount('percent', sum?.cacheRate)),
    h('span.ch-actions',
      E.iconButton({ icon: 'test', label: '测试 ' + one.name, kind: 'ghost', size: 'sm', onclick: () => testAccount(ch.id, one.id) }),
      E.iconButton({ icon: 'edit', key: 'edit-' + one.id, label: '编辑 ' + one.name, kind: 'ghost', size: 'sm', onclick: () => editAccount(ch.id, one.id) }),
      E.switch({ on: one.on, label: '启用 ' + one.name, onchange: on => save(at, { on }, (on ? '已启用 ' : '已停用 ') + one.name) })));
}
function accountBulk(ch, shown) {
  const chosen = picksOf(ch.id);
  const ids = [...chosen].filter(id => ch.accounts.some(one => one.id === id));
  if (!ids.length) return null;
  const level = E.input({ type: 'number', value: 1, label: '新的优先级', width: 64 });
  const bulk = (change, text) => E.toast(text, { undo: patchAccounts(ch.id, ids, change) });
  return h('div.ch-bulk', { role: 'toolbar', 'aria-label': '批量操作账号' }, h('b', '已选 ' + ids.length),
    h('span.row.ch-bulk-level', h('span', '优先级'), level, E.button({ text: '设置', size: 'sm', onclick: () => { const priority = Math.min(99, Math.max(1, Math.round(level.val) || 1)); bulk({ priority }, ids.length + ' 个改到优先级 ' + priority); } })),
    E.button({ text: '启用', icon: 'power', size: 'sm', onclick: () => bulk({ on: true }, '已启用 ' + ids.length + ' 个') }),
    E.button({ text: '停用', icon: 'pause', size: 'sm', onclick: () => bulk({ on: false }, '已停用 ' + ids.length + ' 个') }),
    E.button({ text: '测试', icon: 'test', size: 'sm', onclick: async () => { await wait(1000); const list = channel(ch.id).accounts.filter(one => ids.includes(one.id)); const ok = list.filter(one => one.state === 'ok').length; E.toast('测完 ' + list.length + ' 个：正常 ' + ok + '，失败 ' + (list.length - ok)); } }),
    E.button({ text: '删除', icon: 'trash', size: 'sm', kind: 'danger', onclick: () => dropAccounts(ch, ids) }),
    h('span.grow'), E.iconButton({ icon: 'close', label: '取消选择', kind: 'ghost', size: 'sm', onclick: () => { chosen.clear(); repaint(); } }));
}
function mark(ch, key) {
  if (!overridden(ch, key)) return E.pill({ text: '全局', tip: '沿用设置页里的全局值' });
  return h('span.ch-mark', E.pill({ text: '已覆盖', tone: 'blue' }), E.iconButton({ icon: 'undo', label: '恢复成全局值', kind: 'ghost', size: 'sm', onclick: () => save(path(ch.id), { [key]: key === 'proxy' ? '' : null }, '已恢复成全局值') }));
}
function scheduleCard(ch) {
  const preview = plan(ch);
  const sticky = !!effective(ch, 'sticky');
  return h('section.card.ch-card',
    h('div.hd', icon('rotation'), h('b', '调度策略')),
    h('div.ch-schedule', rotationPicker(ch),
      h('div.ch-label', icon('session'), '粘性会话', mark(ch, 'sticky'), h('span.grow'), keyed(E.switch({ on: sticky, label: '粘性会话', onchange: on => save(path(ch.id), { sticky: on }, '粘性会话已' + (on ? '打开' : '关闭')) }), 'sticky')),
      h('div.ch-set', h('span.ch-set-name', '空闲多久放开', mark(ch, 'stickyMin')), h('span.ch-set-control', keyed(E.input({ type: 'number', value: effective(ch, 'stickyMin'), unit: '分钟', label: '粘性会话空闲多久放开', onchange: value => save(path(ch.id), { stickyMin: Math.max(1, Math.round(value) || 1) }, '粘性会话时间已改') }), 'stickyMin')))),
    h('p.ch-preview', { class: preview.bad ? 'ch-bad' : '', 'aria-live': 'polite' }, icon(preview.bad ? 'warn' : 'info'), h('span', preview.text)));
}
// 客户端接口 → 上游接口。convert 里没有的就是自动：原生支持的原样过，其余转成最合适的一个。
const PREFER = { chat: ['responses', 'messages', 'gemini'], responses: ['chat', 'messages', 'gemini'], messages: ['chat', 'responses', 'gemini'], gemini: ['chat', 'messages', 'responses'] };
const PNAME = { chat: 'Chat Completions', responses: 'Responses', messages: 'Messages', gemini: 'Gemini' };
function interfaceCard(ch) {
  const convert = ch.convert || {};
  const edit = E.button({ text: '上游支持', icon: 'edit', kind: 'ghost', size: 'sm', onclick: () => editProtocols(edit, ch.id) });
  edit.dataset.key = 'edit-protocols';
  return h('section.card.ch-card', { 'data-ch': 'api' },
    h('div.hd', icon('login'), h('b', '接口'), h('span.grow'), edit),
    PROTOCOLS.map(one => {
      const native = ch.protocols.includes(one);
      const auto = native ? 'native' : PREFER[one].find(item => ch.protocols.includes(item));
      const show = value => value === 'native' ? '原样' : value === 'off' || !value ? '不接' : '→ ' + PNAME[value];
      const manual = convert[one] !== undefined && (convert[one] === 'off' || (convert[one] === 'native' ? native : ch.protocols.includes(convert[one])));
      const set = value => { const next = { ...convert }; value === 'auto' ? delete next[one] : next[one] = value; save(path(ch.id), { convert: next }, PNAME[one] + '：' + (value === 'auto' ? '改回自动' : show(value))); };
      return h('div.ch-face', E.protocol(one), h('span.ch-face-tag', manual && E.pill({ text: '手动', tone: 'yel' })),
        keyed(E.select({ value: manual ? convert[one] : 'auto', label: PNAME[one] + ' 怎么处理', width: 190, onchange: set, options: [{ value: 'auto', text: '自动 ' + show(auto) }, ...(native ? [{ value: 'native', text: '原样' }] : []), ...ch.protocols.filter(item => item !== one).map(item => ({ value: item, text: show(item) })), { value: 'off', text: '不接' }] }), 'face-' + one),
        one === 'responses' && ch.kind === 'codex-oauth' && h('div.ch-face-ws', icon('ws'), h('span', 'WebSocket'), h('span.dim', '连不上退回 HTTP'), h('span.grow'), keyed(E.switch({ on: !!ch.ws, label: 'WebSocket', onchange: on => save(path(ch.id), { ws: on }, 'WebSocket 已' + (on ? '打开' : '关闭')) }), 'set-ws')));
    }));
}
function accountsCard(ch) {
  const stats = byId(today(), 'account');
  const chosen = picksOf(ch.id);
  const shown = ch.accounts;
  const levels = [...new Set(shown.map(one => one.priority || 1))].sort((a, b) => a - b);
  const items = [];
  levels.forEach((level, index) => { items.push({ id: 'level-' + level, level, index }); items.push(...shown.filter(one => (one.priority || 1) === level)); });
  const last = levels.length ? levels[levels.length - 1] : 0;
  if (shown.length > 1) items.push({ id: 'level-new', level: last + 1, fresh: true });
  const key = ch.accounts.some(one => one.auth === 'apikey') || !/oauth/.test(ch.kind);
  return h('section.card.ch-card', { 'data-ch': 'accounts' },
    h('div.hd', icon('account'), h('b', '账号与密钥'), h('span.dim.num', String(ch.accounts.length)), h('span.grow'),
      ch.accounts.some(one => one.quota) && E.button({ text: '刷新额度', icon: 'refresh', size: 'sm', kind: 'ghost', onclick: async () => { await wait(800); E.toast('额度已更新'); } }),
      /oauth/.test(ch.kind) && E.button({ text: '登录账号', icon: 'login', size: 'sm', onclick: () => E.go('add', ch.kind === 'claude-oauth' ? 'claude' : 'codex', 'to', ch.id) }),
      key && E.button({ text: '添加 API Key', key: 'add-key', icon: 'plus', size: 'sm', onclick: () => E.go('add', ch.kind === 'claude-key' ? 'claude' : 'custom', 'to', ch.id) })),
    accountBulk(ch, shown),
    shown.length ? h('div.ch-accounts',
      h('div.ch-account.ch-account-head', E.checkbox({ on: shown.every(one => chosen.has(one.id)), some: shown.some(one => chosen.has(one.id)) && !shown.every(one => chosen.has(one.id)), label: '全选账号', onchange: on => { shown.forEach(one => on ? chosen.add(one.id) : chosen.delete(one.id)); repaint(); } }), h('span'), E.tip(h('span', '优先级'), '数字小的先用；数字相同按调度策略挑；整组不可用才用下一组'), h('span', '名称'), h('span', '状态'), h('span', '额度已用'), h('span.right', '今天'), h('span.right', '缓存率'), h('span')),
      E.sortable({
        label: '账号优先级', items, key: one => one.id,
        render: (one, { handle }) => one.fresh ? h('div.ch-level.ch-level-new', icon('plus'), '拖到这里，新建优先级 ' + one.level)
          : one.level ? h('div.ch-level', h('b', '优先级 ' + one.level), h('span.dim', one.index ? '上一组都不可用时才用' : '先用')) : accountRow(ch, one, handle, stats),
        onsort: next => {
          let level = levels[0];
          const moved = [];
          for (const one of next) one.level ? level = one.level : moved.push(one.priority === level ? one : { ...one, priority: level });
          const names = moved.filter(one => shown.find(old => old.id === one.id).priority !== one.priority);
          const undo = store.update(path(ch.id), now => { const rest = [...moved]; const ids = new Set(moved.map(one => one.id)); return { ...now, accounts: now.accounts.map(one => ids.has(one.id) ? rest.shift() : one) }; });
          E.toast(names.length ? names[0].name + ' 改到优先级 ' + names[0].priority : '已改顺序', { undo });
        },
      })) : E.empty({ icon: 'key', title: '还没有账号', text: '加一个才能用这个渠道。', action: E.button({ text: '添加 API Key', key: 'add-key', icon: 'plus', kind: 'primary', onclick: () => addKeys(ch) }) }));
}

/* ---------- 账号编辑器 ---------- */
const tail = () => Array.from({ length: 24 }, () => 'abcdefghijkmnpqrstuvwxyz23456789'[Math.floor(Math.random() * 32)]).join('');
const exported = one => ({ name: one.name, enabled: one.on, priority: one.priority || 1, concurrency: one.limit || 0, rpm: one.rpm || 0, proxy: one.proxy || '', type: one.auth, email: one.email || '', plan: one.plan || '', expires_at: one.expiresAt ? new Date(one.expiresAt).toISOString() : null, ...one.secret });
function parse(text, one) {
  let data;
  try { data = JSON.parse(text); } catch (error) {
    const message = String(error.message);
    const line = /line (\d+) column (\d+)/.exec(message);
    const at = /position (\d+)/.exec(message);
    const before = text.slice(0, at ? Number(at[1]) : text.length).split('\n');
    return { line: line ? Number(line[1]) : before.length, error: '第 ' + (line ? line[1] : before.length) + ' 行第 ' + (line ? line[2] : before[before.length - 1].length + 1) + ' 列写错了，看看是不是少了逗号、引号或括号。' };
  }
  const where = key => Math.max(1, text.split('\n').findIndex(row => row.includes('"' + key + '"')) + 1);
  const bad = (key, error) => ({ line: where(key), error: '第 ' + where(key) + ' 行：' + error });
  if (!data || typeof data !== 'object' || Array.isArray(data)) return { line: 1, error: '第 1 行：最外层要是一个对象 { }。' };
  if (typeof data.name !== 'string' || !data.name.trim()) return bad('name', 'name 不能为空。');
  if (!Number.isInteger(data.priority) || data.priority < 1) return bad('priority', 'priority 要是 1 以上的整数。');
  for (const key of ['concurrency', 'rpm']) if (!Number.isInteger(data[key]) || data[key] < 0) return bad(key, key + ' 要是 0 以上的整数。');
  if (typeof data.enabled !== 'boolean') return bad('enabled', 'enabled 要是 true 或 false。');
  const secret = {};
  for (const key of Object.keys(one.secret || {})) { if (typeof data[key] !== 'string') return bad(key, key + ' 要是一段文字。'); secret[key] = data[key].trim(); }
  const main = one.auth === 'oauth' ? 'access_token' : Object.keys(secret)[0];
  if (main && !secret[main]) return bad(main, main + ' 不能为空。');
  const expires = data.expires_at ? Date.parse(data.expires_at) : null;
  if (Number.isNaN(expires)) return bad('expires_at', '时间写错了，例如 2026-12-28T13:00:00Z。');
  return { value: { name: data.name.trim(), on: data.enabled, priority: data.priority, limit: data.concurrency, rpm: data.rpm, proxy: data.proxy || '', email: data.email || '', plan: data.plan || null, expiresAt: expires, secret } };
}
function relogin(cid, aid) {
  const claude = /claude/.test(channel(cid).kind);
  const link = claude ? 'https://claude.ai/oauth/authorize?code=true&client_id=…' : 'https://auth.openai.com/oauth/authorize?client_id=…';
  const status = h('div.row.dim', '还没打开登录页');
  const input = E.input({ label: '回调网址', rows: 2, mono: true, placeholder: claude ? '粘贴授权码' : 'http://localhost:1455/auth/callback?code=…' });
  const field = E.field({ label: claude ? '授权码' : '回调网址', help: '登录后没有自动返回，就把浏览器最后的网址粘到这里。', control: input });
  let open = true;
  const finish = () => {
    if (!open) return;
    open = false;
    const now = channel(cid).accounts.find(one => one.id === aid);
    const undo = store.update(accountPath(cid, aid), { state: 'ok', until: null, expiresAt: Date.now() + 8 * 36e5, secret: { ...now.secret, access_token: 'eyJhbGciOi.' + tail(), refresh_token: 'rt_' + tail() } });
    box.close();
    E.toast(now.name + ' 登录好了', { undo });
  };
  const box = E.dialog({ title: '重新登录', width: 460, onclose: () => { open = false; }, body: h('div.col.ch-form', h('div.row', E.button({ text: '打开登录页', icon: 'external', kind: 'primary', onclick: () => { status.replaceChildren(E.spinner(), '等待登录完成（原型里 2 秒后自动成功）'); setTimeout(finish, 2000); } }), E.copy(link, '复制登录链接'), status), field), foot: [E.button({ text: '取消', onclick: () => box.close() }), E.button({ text: '完成', onclick: () => String(input.val || '').trim() ? finish() : field.error('先粘贴内容') })] });
}
function editAccount(cid, aid) {
  const at = accountPath(cid, aid);
  const find = () => { const ch = channel(cid); return ch && ch.accounts.find(one => one.id === aid); };
  if (!find()) return;
  let mode = 'form';
  const set = (change, text) => save(at, change, text || '已保存');
  const secretField = (one, key, label, rows, help) => E.field({ label, help, control: E.secret({ value: (one.secret || {})[key] || '', label, rows, onchange: value => set({ secret: { ...find().secret, [key]: String(value).trim() }, ...(key !== 'id_token' && find().state !== 'ok' && find().state !== 'cooling' ? { state: 'ok' } : {}) }, label + ' 已保存') }) });
  const text = (one, key, label, extra = {}, help) => E.field({ label, help, control: keyed(E.input({ value: one[key] || '', label, ...extra, onchange: value => set({ [key]: String(value).trim() || null }, label + '已保存') }), 'account-' + key) });
  const number = (one, key, label, unit, least, help) => E.field({ label, help, row: true, control: keyed(E.input({ type: 'number', value: one[key] || least, unit, label, width: 130, onchange: value => set({ [key]: Math.max(least, Math.round(value) || least) }, label + '已保存') }), 'account-' + key) });
  const credential = one => {
    const secret = one.secret || {};
    if (one.auth === 'none') return h('p.ch-help', '这个渠道不需要密钥。');
    if (one.auth === 'apikey') return h('div.col.ch-form', secretField(one, 'key', 'API Key'), E.field({ label: '请求头', help: '官方密钥用 x-api-key，企业网关多半用 Bearer。', row: true, control: E.segmented({ value: one.header || (/claude/.test(channel(cid).kind) ? 'x-api-key' : 'bearer'), label: '请求头', options: [{ value: 'bearer', text: 'Bearer' }, { value: 'x-api-key', text: 'x-api-key' }], onchange: header => set({ header }, '请求头已改') }) }));
    if (one.auth === 'setup-token') return h('div.col.ch-form', secretField(one, 'token' in secret ? 'token' : Object.keys(secret)[0] || 'token', 'Setup Token', 2, '即 CLAUDE_CODE_OAUTH_TOKEN，长期有效，不能刷新。'));
    return h('div.col.ch-form',
      h('div.ch-expiry', icon('time'), h('span', one.expiresAt ? (one.expiresAt > Date.now() ? 'access_token ' + fmt.until(one.expiresAt) + '到期' : 'access_token 已到期') : '到期时间未知'), h('span.grow'),
        E.button({ text: '立即刷新', icon: 'refresh', size: 'sm', onclick: async () => {
          await wait(900);
          const now = find();
          if (!now) return;
          if (now.state === 'expired' || !(now.secret || {}).refresh_token) return E.toast('refresh_token 已失效，要重新登录', { tone: 'red', action: { text: '重新登录', onclick: () => relogin(cid, aid) } });
          set({ expiresAt: Date.now() + 8 * 36e5, secret: { ...now.secret, access_token: 'eyJhbGciOi.' + tail() } }, '令牌已刷新');
        } }), E.button({ text: '重新登录', key: 'relogin', icon: 'login', size: 'sm', onclick: () => relogin(cid, aid) })),
      secretField(one, 'access_token', 'access_token', 3), secretField(one, 'refresh_token', 'refresh_token', 2, '只能用一次，刷新后会自动换成新的。'),
      !/claude/.test(channel(cid).kind) && secretField(one, 'id_token', 'id_token', 3),
      h('div.ch-pair', text({ email: one.email || (one.name.includes('@') ? one.name : '') }, 'email', '邮箱'), E.field({ label: '账号 ID', control: keyed(E.input({ value: secret.account_id || '', label: '账号 ID', mono: true, onchange: value => set({ secret: { ...find().secret, account_id: String(value).trim() } }, '账号 ID 已保存') }), 'account-id') })), text(one, 'plan', '套餐', {}, '登录或刷新时自动更新。'));
  };
  const form = one => h('div',
    h('section.ch-part', h('div.ch-form.col', text(one, 'name', '名称'), E.field({ label: '启用', row: true, control: keyed(E.switch({ on: one.on, label: '启用', onchange: on => set({ on }, on ? '已启用' : '已停用') }), 'account-on') }), number(one, 'priority', '优先级', '', 1, '数字小的先用；相同的按调度策略挑。'))),
    h('section.ch-part', h('h3', icon('key'), '凭据', E.auth(one.auth)), credential(one)),
    one.quota && h('section.ch-part', h('h3', icon('quota'), '额度', h('span.grow'), E.button({ text: '刷新', icon: 'refresh', size: 'sm', kind: 'ghost', onclick: async () => { await wait(700); E.toast('额度已更新'); } })),
      [['5 小时', one.quota.h5, one.quota.h5At], ['7 天', one.quota.d7, one.quota.d7At]].map(([label, used, time]) => h('div.ch-limit', h('span', label), E.bar(used, used >= 95 ? 'red' : used >= 80 ? 'yel' : ''), h('b.num', E.amount('percent', used)), h('span.dim', time ? fmt.until(time) + '重置' : '')))
      , /codex/.test(channel(cid).kind) && h('div.row.ch-reset', h('span', '重置券 ' + (one.resets ?? 2) + ' 张'), h('span.grow'), E.button({ text: '用一张', icon: 'retry', size: 'sm', disabled: (one.resets ?? 2) < 1, tip: '马上把 5 小时额度清零', onclick: () => set({ resets: (one.resets ?? 2) - 1, state: one.state === 'cooling' ? 'ok' : one.state, quota: { ...one.quota, h5: 0, h5At: Date.now() + 5 * 36e5 } }, '5 小时额度已重置') }))),
    h('section.ch-part', h('h3', icon('speed'), '限制和网络'), h('div.col.ch-form', number(one, 'limit', '并发上限', '个', 0, '同时处理的请求数，0 = 不限。'), number(one, 'rpm', 'RPM 上限', '次/分', 0, '每分钟的请求数，0 = 不限。'), text(one, 'proxy', '代理', { mono: true, placeholder: '沿用渠道' }, '只给这个账号用，direct = 直连。'))));
  const json = one => {
    const input = E.input({ value: JSON.stringify(exported(one), null, 2), rows: 20, mono: true, label: '账号 JSON' });
    const field = E.field({ label: '账号 JSON', help: '包含完整令牌，别发给别人。', control: input });
    return h('div.col.ch-form.ch-json', field, h('div.row', E.button({ text: '保存 JSON', kind: 'primary', onclick: () => {
      const result = parse(String(input.val), find());
      if (!result.error) { field.error(''); return set(result.value, '已保存'); }
      field.error(result.error);
      const rows = String(input.val).split('\n');
      const from = rows.slice(0, result.line - 1).join('\n').length + (result.line > 1 ? 1 : 0);
      input.input.focus();
      input.input.setSelectionRange(from, from + (rows[result.line - 1] || '').length);
    } }), E.button({ text: '还原', icon: 'undo', onclick: () => { input.set(JSON.stringify(exported(find()), null, 2)); field.error(''); } }), E.copy(JSON.stringify(exported(one), null, 2), '复制 JSON')));
  };
  const slot = h('div');
  const draw = () => slot.replaceChildren(E.view(at, () => { const one = find(); return !one ? E.empty({ icon: 'account', title: '这个账号已经删除' }) : mode === 'form' ? form(one) : json(one); }));
  draw();
  const box = E.drawer({ title: find().name, width: 520, body: h('div', h('div.ch-mode', E.segmented({ value: mode, label: '编辑方式', options: [{ value: 'form', text: '表单' }, { value: 'json', text: 'JSON' }], onchange: value => { mode = value; draw(); } }), h('span.ch-help', '改完马上保存。')), slot), foot: [
    E.button({ text: '测试', icon: 'test', onclick: () => testAccount(cid, aid) }),
    E.button({ text: '导出', icon: 'export', tip: '下载这个账号的 JSON', onclick: () => {
      const one = find();
      if (!one) return;
      const link = h('a', { href: URL.createObjectURL(new Blob([JSON.stringify(exported(one), null, 2)], { type: 'application/json' })), download: one.name.replace(/[\\/:*?"<>|]/g, '-') + '.json' });
      link.click();
      setTimeout(() => URL.revokeObjectURL(link.href), 1000);
      E.toast('已导出 ' + link.download);
    } }), h('span.grow'),
    E.button({ text: '删除', icon: 'trash', kind: 'danger', onclick: () => { box.close(); if (find()) dropAccounts(channel(cid), [aid]); } })] });
}

/* ---------- 详情：检测、模型、设置 ---------- */
function testCard(id) {
  const body = h('div');
  const head = h('div.hd');
  const running = test => {
    const step = (index, name, text, value) => h('div.ch-step', test.step > index ? h('span.ch-done', icon('check')) : test.step === index ? E.spinner() : h('span.ch-wait'), icon(name), h('b', text), h('span.grow'), test.step > index && value);
    const ch = channel(id);
    return h('div.ch-steps', step(0, 'login', '接口', protocolPills(ch)), step(1, 'firstToken', '首字', h('b.num', { class: E.level.firstToken(test.plan.firstMs) }, fmt.ms(test.plan.firstMs))), step(2, 'hidden', '隐藏提示词', h('span.num', '+' + fmt.num(ch.hidden || 0) + ' token')),
      h('div.ch-step', test.step === 3 ? E.spinner() : h('span.ch-wait'), icon('fingerprint'), h('b', '模型指纹'), h('span.grow'), h('span.num', test.numbers.length + ' / 约 ' + TOTAL + ' 个数')),
      E.bar(test.numbers.length / TOTAL * 100, 'accent'), h('p.mono.ch-numbers', test.numbers.slice(-36).join(' ') || '让模型随机报约 300 个数，和参考库比对。'));
  };
  const done = (ch, result) => {
    const good = result.verdict === 'match';
    const bad = result.verdict === 'mismatch';
    const rank = (index, [model, value]) => h('div.ch-rank', h('span.dim.num', String(index)), h('span.cut', { title: model }, model), model === result.claimed ? E.pill({ text: '声称' }) : h('span'), E.bar(value, index === 1 ? (good ? 'grn' : bad ? 'red' : '') : ''), h('b.num', value + '%'));
    return h('div.ch-result',
      h('div.ch-finger', h('div.ch-verdict', { class: good ? 'grn' : bad ? 'red' : 'dim' }, icon(good ? 'ok' : bad ? 'bad' : 'info'), h('div', h('b', good ? '匹配' : bad ? '不匹配' : '不在库'), h('span.dim', bad ? '声称是 ' + result.claimed + '，更像 ' + result.top[0][0] : good ? '模型指纹，最像的 3 个' : '参考库里没有 ' + result.claimed + '，只能看最像谁'))),
        result.top.map((one, index) => rank(index + 1, one)), result.claimedAt && h('div.ch-far', rank(result.claimedAt[0], [result.claimed, result.claimedAt[1]]))),
      h('div.ch-facts', h('div', icon('hidden'), h('span', '隐藏提示词'), h('span.grow'), h('b.num', { class: ch.hidden ? 'yel' : 'grn' }, '+' + fmt.num(ch.hidden || 0)), h('span.dim', 'token')), h('div', icon('firstToken'), h('span', '首字'), h('span.grow'), h('b.num', { class: E.level.firstToken(result.firstMs) }, fmt.ms(result.firstMs))), h('div', icon('login'), h('span', '接口'), h('span.grow'), protocolPills(ch))));
  };
  const node = h('section.card.ch-card', head, body);
  return watch(node, () => {
    const ch = channel(id);
    if (!ch) return;
    const test = tests.get(id);
    if (!test || !head.dataset.running) {
      head.dataset.running = test ? '1' : '';
      head.replaceChildren(icon('fingerprint'), h('b', '检测'), h('span.dim', test ? '' : ch.testedAt ? fmt.ago(ch.testedAt) : ''), h('span.grow'),
        test ? E.button({ text: '停止', icon: 'cancel', size: 'sm', onclick: () => stopTest(id) }) : E.button({ text: '测试', icon: 'test', size: 'sm', kind: 'primary', tip: '约 $0.02，测指纹、隐藏提示词、首字和接口', onclick: () => { startTest(id); } }));
    }
    const result = resultOf(ch);
    body.replaceChildren(test ? running(test) : ch.testError ? E.empty({ icon: 'warn', title: '没测成', text: ch.testError }) : result ? done(ch, result) : E.empty({ icon: 'fingerprint', title: '还没测过', text: '测一次就知道是不是它声称的模型，约 $0.02。' }));
  });
}
function modelsCard(id) {
  let q = '';
  let all = false;
  const chips = h('div.ch-chips');
  const count = h('span.dim.num');
  const draw = () => {
    const ch = channel(id);
    if (!ch) return;
    const groups = new Map();
    for (const one of ch.models) { const split = E.splitEffort(one); const key = split ? split.base : one; if (!groups.has(key)) groups.set(key, []); groups.get(key).push(one); }
    const found = [...groups.keys()].filter(one => groups.get(one).join(' ').toLowerCase().includes(q.toLowerCase()));
    const shown = all ? found : found.slice(0, 40);
    count.textContent = String(groups.size);
    chips.replaceChildren(...shown.map(model => h('span.ch-chip', model === (ch.testModel || ch.models[0]) && E.tip(icon('fingerprint', '测试模型'), '测试时用这个模型'), h('span.cut', { title: model }, model), E.effortPills(groups.get(model).filter(one => E.splitEffort(one))), E.iconButton({ icon: 'close', label: '去掉 ' + model, kind: 'ghost', size: 'sm', onclick: () => { save(path(id), now => ({ ...now, models: now.models.filter(one => !groups.get(model).includes(one)), testModel: now.testModel === model ? null : now.testModel }), '已去掉 ' + model); } }))),
      ...(found.length > shown.length ? [E.button({ text: '还有 ' + (found.length - shown.length) + ' 个', icon: 'down', size: 'sm', kind: 'ghost', onclick: () => { all = true; draw(); } })] : []), ...(found.length ? [] : [h('span.dim', q ? '没有找到' : '还没有模型，点“刷新”从上游读取。')]));
  };
  const add = E.input({ label: '添加模型', placeholder: '添加模型，回车确认', icon: 'plus', width: 210 });
  add.input.addEventListener('keydown', event => {
    if (event.key !== 'Enter' || event.isComposing) return;
    const model = add.input.value.trim();
    if (!model) return;
    if (channel(id).models.includes(model)) return E.toast('已经有 ' + model);
    add.set('');
    save(path(id), now => ({ ...now, models: [model, ...now.models], testModel: now.testModel || now.models[0] || null }), '已添加 ' + model);
  });
  const extra = h('div.ch-model-set');
  const drawExtra = () => {
    const ch = channel(id);
    if (!ch) return;
    extra.replaceChildren(h('div.ch-set', h('span.ch-set-name', icon('fingerprint'), '测试模型'), h('span.ch-set-control', E.select({ value: ch.testModel || '', label: '测试模型', search: ch.models.length > 8, width: 200, options: [{ value: '', text: '自动' }, ...ch.models.map(value => ({ value, text: value }))], onchange: value => save(path(id), { testModel: value || null }, '测试模型已改') }))),
      h('div.ch-set-name', icon('tag'), '模型映射', h('span.ch-help', '请求的 → 上游的')), pairs(ch, 'map', 'from', 'to', ['请求的模型', '上游的模型']));
  };
  const off = E.view([path(id), 'settings'], () => { draw(); drawExtra(); return h('span'); });
  off.hidden = true;
  return h('section.card.ch-card', { 'data-ch': 'models' }, h('div.hd', icon('models'), h('b', '模型'), count, h('span.grow'), E.button({ text: '刷新', icon: 'refresh', size: 'sm', kind: 'ghost', tip: '重新读取上游的模型列表', onclick: () => redetect([id]) })), h('div.ch-models-tools', E.input({ label: '找模型', placeholder: '找模型', icon: 'search', clear: true, width: 200, oninput: value => { q = value; draw(); } }), add), chips, extra, off);
}
function pairs(ch, key, first, second, marks) {
  const list = ch[key] || [];
  const put = (next, text) => save(path(ch.id), { [key]: next }, text);
  return h('div.ch-pairs', list.map((one, index) => h('div.ch-map', [first, second].map((name, side) => [side ? h('span.dim', key === 'map' ? icon('next') : ':') : null, keyed(E.input({ value: one[name] || '', label: marks[side], placeholder: marks[side], mono: true, onchange: value => put(list.map((item, at) => at === index ? { ...item, [name]: String(value).trim() } : item), '已保存') }), key + index + name)]), E.iconButton({ icon: 'close', label: '去掉这一条', kind: 'ghost', size: 'sm', onclick: () => put(list.filter((item, at) => at !== index), '已去掉一条') }))),
    E.button({ text: '加一条', icon: 'plus', size: 'sm', kind: 'ghost', onclick: () => store.update(path(ch.id), { [key]: [...list, { [first]: '', [second]: '' }] }) }));
}
function settingsCard(ch) {
  const at = path(ch.id);
  const row = (label, help, control, tag, wide) => h('div.ch-set', { class: wide ? 'ch-wide' : '' }, h('div', h('div.ch-set-name', label, tag), help && h('div.ch-help', help)), h('div.ch-set-control', control));
  const input = (key, label, extra, text) => keyed(E.input({ value: ch[key] || '', label, ...extra, onchange: value => save(at, { [key]: String(value).trim() }, text || label + '已保存') }), 'set-' + key);
  const seconds = (key, label, help) => row(label, help, keyed(E.input({ type: 'number', value: effective(ch, key) || 0, unit: '秒', label, onchange: value => save(at, { [key]: Math.max(0, Number(value) || 0) }, label + '已改') }), 'set-' + key), mark(ch, key));
  const part = (name, title, ...rows) => h('section.card.ch-part', h('h3', icon(name), title), rows);
  const url = keyed(E.input({ value: ch.url, label: '地址', mono: true, onchange: value => {
    const result = normalize(value);
    if (result.error) return address.error(result.error);
    url.set(result.url);
    if (result.url !== ch.url) save(at, { url: result.url }, result.url === String(value).trim() ? '地址已保存' : '地址已保存，补全成 ' + result.url);
  } }), 'set-url');
  const address = E.field({ label: '地址', help: '带不带 https、/v1 都行。请求发到 ' + endpoint(ch), control: url });
  const params = keyed(E.input({ value: ch.params || '', label: '参数覆盖', rows: 3, mono: true, placeholder: '{ "temperature": 0.2 }', onchange: value => {
    const text = String(value).trim();
    try { if (text) { const data = JSON.parse(text); if (!data || typeof data !== 'object' || Array.isArray(data)) throw new Error(); } } catch { return paramField.error('要是一个 JSON 对象，例如 { "temperature": 0.2 }'); }
    paramField.error('');
    save(at, { params: text }, '参数覆盖已保存');
  } }), 'set-params');
  const paramField = E.field({ label: '参数覆盖', help: '加上或替换请求体里的参数。', control: params });
  return h('div.ch-settings',
    part('settings', '基本', row('名称', '', input('name', '名称')), address, row('标签', '逗号分开，用来筛选', keyed(E.input({ value: (ch.tags || []).join('，'), label: '标签', onchange: value => save(at, { tags: [...new Set(String(value).split(/[,，]/).map(one => one.trim()).filter(Boolean))] }, '标签已保存') }), 'set-tags')), row('备注', '', input('note', '备注'))),
    part('proxy', '网络', row('代理', 'direct = 直连', input('proxy', '代理', { mono: true, placeholder: store.get('settings').proxyOn && store.get('settings').proxy || '沿用全局' }), mark(ch, 'proxy')), seconds('timeoutFirst', '首字超时', '多久没出第一个字就换下一个'), seconds('timeoutIdle', '静默超时', '中途多久没有新内容就断开')),
    part('headers', '请求', h('div.ch-over', h('div.ch-over-side', h('div.ch-set-name', '请求头覆盖'), h('div.ch-help', '加上或替换发给上游的请求头。'), pairs(ch, 'headers', 'name', 'value', ['名称', '值'])), paramField)));
}
function extraCards(ch) {
  const at = path(ch.id);
  const row = (label, help, control) => h('div.ch-set', h('div', h('div.ch-set-name', label), help && h('div.ch-help', help)), h('div.ch-set-control', control));
  const count = (key, label, unit, help) => row(label, help, keyed(E.input({ type: 'number', value: ch[key] || 0, unit, label, onchange: value => save(at, { [key]: Math.max(0, Math.round(value) || 0) }, label + '已改') }), 'set-' + key));
  const flag = (key, label, help, fallback) => row(label, help, keyed(E.switch({ on: ch[key] ?? fallback, label, onchange: on => save(at, { [key]: on }, label + (on ? '已打开' : '已关闭')) }), 'set-' + key));
  const pick = (key, label, help, options) => row(label, help, keyed(E.select({ value: ch[key] || 'client', label, width: 200, options, onchange: value => save(at, { [key]: value }, label + '已改') }), 'set-' + key));
  const title = (name, text) => h('h3', icon(name), text);
  const official = OFFICIAL.test(hostOf(ch.url));
  return h('section.card.ch-part',
    title('account', '每个账号'), count('limit', '并发上限', '个', '0 = 不限'), count('rpm', 'RPM 上限', '次/分', '0 = 不限'), flag('autoOff', '自动停用', '密钥无效或登录过期时', true),
    ch.kind === 'codex-oauth' && [title('settings', 'ChatGPT 专用'),
      pick('tier', '服务档位', 'Fast 更耗额度', [{ value: 'client', text: '跟随客户端' }, { value: 'fast', text: 'Fast' }, { value: 'default', text: '标准' }]),
      pick('image', '图片生成工具', null, [{ value: 'client', text: '跟随客户端' }, { value: 'off', text: '关闭' }])],
    !official && ch.kind !== 'local' && [title('ratio', '上游倍率'),
      row(ch.ratio ? '来源：' + (ch.ratio.source || '站点') : '没有公开倍率', ch.ratio ? fmt.ago(ch.ratio.at) + '读取，只展示' : '花费按官方价', h('span.row', ch.ratio ? E.ratio(ch.ratio) : E.pill({ text: '倍率未知' }), E.iconButton({ icon: 'refresh', label: '重新读取倍率', kind: 'ghost', size: 'sm', onclick: async () => { await wait(800); const now = channel(ch.id); if (now && now.ratio) store.update(at, { ratio: { ...now.ratio, at: Date.now() } }); E.toast(now && now.ratio ? '倍率 ×' + now.ratio.value + '，没有变化' : '上游没有公开倍率'); } }))),
      flag('ratioAuto', '自动读取', '每 30 分钟一次', true)]);
}
function editProtocols(anchor, id) {
  const ch = channel(id);
  E.pop(anchor, h('div.ch-pop', h('b', '支持的接口'), h('div.ch-help', '测试时会自动识别，也可以自己改。'), PROTOCOLS.map(one => {
    const box = E.checkbox({ on: ch.protocols.includes(one), label: { chat: 'Chat Completions', responses: 'Responses', messages: 'Messages', gemini: 'Gemini' }[one], onchange: on => {
      const now = channel(id).protocols;
      if (!on && now.length === 1) { box.set(true); return E.toast('至少留一个接口'); }
      save(path(id), { protocols: PROTOCOLS.filter(item => item === one ? on : now.includes(item)) }, '接口已改');
    } });
    return h('div.row', box, E.protocol(one));
  })), { label: '支持的接口' });
}
function topCard(ch) {
  const stats = byId(today(), 'channel').get(String(ch.id));
  const ok = usable(ch).length;
  const recent = E.data.recent(ch.id, 12);
  const go = (node, tip, run) => {
    node.classList.add('ch-go-stat');
    Object.assign(node, { tabIndex: 0, title: tip, onclick: run, onkeydown: event => { if (event.key === 'Enter') run(event); } });
    node.setAttribute('role', 'button');
    return node;
  };
  const here = (part, event) => reveal(event.currentTarget.closest('.ch-page'), part);
  const list = node => go(node, '看这个渠道的请求', () => seeRequests(ch.id));
  const failed = E.store.get('requests').filter(one => one.channel === ch.id && one.state === 'error').sort((a, b) => a.at - b.at).pop();
  const balance = E.stat({ icon: 'balance', text: '余额', value: balanceText(ch) });
  balance.dataset.ch = 'balance';
  return h('section.card.ch-card',
    h('div.ch-top', E.provider(ch.provider, 'lg'), h('div.ch-main', h('div.ch-title', h('b.ch-name.cut', { title: ch.name }, ch.name), E.verdict(ch.verdict), E.hidden(ch.hidden), E.ratio(ch.ratio), (ch.tags || []).map(text => E.pill({ text, icon: 'tag' }))), h('div.ch-url.row', h('span.cut', { title: ch.url }, ch.url), E.copy(ch.url, '复制地址'))), h('span.ch-top-side', protocolPills(ch)), keyed(E.switch({ on: ch.on, label: '启用 ' + ch.name, onchange: on => toggle(ch, on) }), 'top-on')),
    h('div.stats',
      list(E.stat({ icon: 'requests', text: '今天的请求', value: fmt.num(stats ? stats.count : 0) })),
      list(E.stat({ icon: 'cost', text: '今天的花费', value: fmt.money(stats ? stats.cost : 0), sub: '官方价' })),
      list(E.stat({ icon: 'cache', text: '缓存率', value: cacheText(stats), tone: cacheTone(stats) })),
      go(E.stat({ icon: 'firstToken', text: '平均首字', value: stats && stats.firstMs ? fmt.ms(stats.firstMs) : '—', tone: stats && stats.firstMs ? E.level.firstToken(stats.firstMs) : '' }), '看这个渠道的请求', () => seeRequests(ch.id)),
      go(E.stat({ icon: 'account', text: '可用账号', value: ok + ' / ' + ch.accounts.length, tone: ok ? '' : 'red' }), '看账号', event => here('accounts', event)),
      go(balance, '看各账号余额', event => here('accounts', event)),
      go(E.stat({ icon: 'board', text: '最近结果', value: recent.length ? E.dots(recent) : '—' }), failed ? '看请求，红格打开那条失败' : '看这个渠道的请求', event => seeRecent(ch.id, event))));
}
function renderDetail(root, id, part, marked) {
  const ch = channel(id);
  if (!ch) {
    root.append(E.header({ title: '渠道不存在', back: ['渠道', '#/channels'] }), h('div.page', E.empty({ icon: 'channels', title: '没有这个渠道', text: '可能已经删除了。', action: E.button({ text: '回到渠道列表', onclick: () => E.go('channels') }) })));
    return undefined;
  }
  const slot = h('div');
  const draw = () => slot.replaceChildren(E.view([path(ch.id), 'requests', 'settings'], () => { const now = channel(ch.id); return now && accountsCard(now); }));
  repaint = draw;
  draw();
  root.append(
    E.header({ title: ch.name, back: ['渠道', '#/channels'], actions: [
      E.button({ text: '重新检测', icon: 'refresh', tip: '重新读取接口、模型和倍率', onclick: () => redetect([ch.id]) }),
      E.button({ text: '删除', icon: 'trash', kind: 'danger', onclick: () => { dropChannels([ch.id]); E.go('channels'); } })] }),
    h('div.page.ch-page.col', E.view([path(ch.id), 'requests'], () => { const now = channel(ch.id); return now && topCard(now); }),
      slot,
      h('div.ch-grid',
        E.view([path(ch.id), 'settings'], () => { const now = channel(ch.id); return now && scheduleCard(now); }),
        E.view(path(ch.id), () => { const now = channel(ch.id); return now && interfaceCard(now); }),
        modelsCard(ch.id),
        E.view(path(ch.id) + '.protocols', () => testCard(ch.id)),
        E.view([path(ch.id), 'settings'], () => { const now = channel(ch.id); return now && extraCards(now); }),
        E.view([path(ch.id), 'settings'], () => { const now = channel(ch.id); return now && settingsCard(now); }))));
  // 只在第一次进这个地址时滚动；后退回来保留原来的位置。
  const visit = history.state?.visit;
  if (part && !revealed.has(visit)) { revealed.add(visit); requestAnimationFrame(() => reveal(root, part, marked ? marked.split(',') : [])); }
  return () => { repaint = () => {}; };
}

E.page({ id: 'channels', title: '渠道', icon: 'channels', nav: true, order: 3, render(root, params) {
  if (params && params[0]) return renderDetail(root, ...params);
  return renderList(root);
} });
