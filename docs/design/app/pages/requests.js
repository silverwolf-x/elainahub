// 请求页：一行一个请求（WebSocket 是一轮一行）。点表头排序，点行看详情，{} 直接看请求头。
const { h, fmt, data } = E;
// stream 是怎么返回（流式 / 非流式），clientTransport、upTransport 是两端各走什么连接（http / ws）。
const LINK = { http: 'HTTP', ws: 'WebSocket' };
const PAGE = 60;
const RANGES = [['today', '今天', 0], ['week', '7 天', 7 * 864e5], ['month', '30 天', 30 * 864e5]];
const STATES = { run: ['进行中', 'spin'], done: ['成功', 'ok'], error: ['失败', 'bad'], cancel: ['已取消', 'cancel'] };
const PROTOCOLS = ['chat', 'responses', 'messages', 'gemini'];
const list = value => (Array.isArray(value) ? value : []);
const rows = () => list(E.store.get('requests'));
const total = r => (r.state === 'run' ? Date.now() - r.at : r.durMs);
const upOf = r => r.upProtocol || r.protocol;
const converted = r => upOf(r) !== r.protocol;
const PNAME = { chat: 'Chat Completions', responses: 'Responses', messages: 'Messages', gemini: 'Gemini' };
const provider = r => data.model(r.model)?.provider || data.channel(r.channel)?.provider || 'other';
const count = value => (value == null ? '—' : value >= 1e6 ? fmt.tokens(value) : fmt.num(value));
// 表格和抽屉里的数都按固定位数排，最后一位和小数点才能对齐。
const amt = E.amount;
const secs = ms => (ms == null ? '—' : (ms / 1000).toFixed(1) + ' s');
const int = (n, w) => h('span.rq-n' + w, amt('count', n, { int: 0 }));
const sec = ms => h('span.rq-s', amt('time', ms, { digits: 1, int: 0 }));
const usd = v => amt('money', v, { digits: 4, col: 'rq-cost' });
const pct = v => amt('percent', v, { int: 0 });
const EFFORTS = ['minimal', 'low', 'medium', 'high', 'xhigh', 'max'];
const wsTag = r => (r.clientTransport === 'ws' || r.upTransport === 'ws'
  ? E.pill({ text: r.clientTransport === r.upTransport ? 'WS' : r.clientTransport === 'ws' ? 'WS→HTTP' : 'HTTP→WS', tip: '客户端 ' + LINK[r.clientTransport] + '，上游 ' + LINK[r.upTransport] }) : null);

// 筛选。同一项选几个是“或”，不同项之间是“且”。
const DIMS = {
  state: { text: '状态', of: r => r.state, show: v => E.pill({ text: STATES[v]?.[0] || v, icon: STATES[v]?.[1], tone: { run: 'blue', done: 'grn', error: 'red' }[v] || '' }) },
  code: { text: '状态码', of: r => String(r.code ?? ''), show: v => E.status(Number(v)) },
  model: { text: '模型', of: r => r.model, show: v => v },
  channel: { text: '渠道', of: r => String(r.channel), show: v => data.channel(Number(v))?.name || '已删除的渠道' },
  account: { text: '账号', of: r => r.channel + '/' + r.account, show: v => { const [c, a] = v.split('/'); return data.account(Number(c), a)?.name || a; } },
  stream: { text: '返回', of: r => r.stream, show: v => E.stream(v) },
  link: { text: '连接', of: r => r.clientTransport, show: v => LINK[v] },
  effort: { text: '思考', of: r => r.effort || 'none', show: v => (v === 'none' ? '未指定' : E.effort(v)) },
  tier: { text: '档位', of: r => r.tier || 'standard', show: v => (v === 'standard' ? '标准' : E.tier(v)) },
  protocol: { text: '接口', of: r => [r.protocol, converted(r) && 'converted'].filter(Boolean),
    show: v => (v === 'converted' ? E.pill({ text: '已转换', tone: 'accent' }) : E.protocol(v)) },
  client: { text: '客户端', of: r => r.client, show: v => E.client(v) },
  key: { text: '接入密钥', of: r => r.key, show: v => list(E.store.get('keys')).find(k => k.id === v)?.name || v },
  price: { text: '价格', of: r => (r.state !== 'run' && r.tokens && !r.cost ? 'none' : 'has'), show: () => '无价格' },
};
const state = { range: 'today', q: '', filter: {}, sort: { id: 'time', desc: true }, auto: true, limit: PAGE, lit: '', litUntil: 0, hq: '', session: null, full: null, pushed: false };
const active = () => Object.entries(state.filter).flatMap(([dim, values]) => values.map(value => [dim, value]));
const since = () => {
  const [id, , span] = RANGES.find(one => one[0] === state.range);
  return id === 'today' ? new Date().setHours(0, 0, 0, 0) : Date.now() - span;
};
function matches(r) {
  if (state.session ? r.session !== state.session : r.state !== 'run' && r.at < since()) return false; // 看一个会话时，时间不挡它的早先几轮
  for (const dim in state.filter) if (state.filter[dim].length && ![].concat(DIMS[dim].of(r)).some(v => state.filter[dim].includes(v))) return false;
  const q = state.q.trim().toLowerCase();
  if (!q) return true;
  return [r.model, r.upstream, r.client, r.id, r.session, r.error?.title, r.error?.text, data.channel(r.channel)?.name, data.account(r.channel, r.account)?.name]
    .some(text => text && String(text).toLowerCase().includes(q));
}

const SORTS = {
  time: r => r.at, effort: r => (r.effort ? EFFORTS.indexOf(r.effort) : null), channel: r => data.channel(r.channel)?.name, model: r => r.model, protocol: r => PNAME[r.protocol], input: r => (r.tokens ? data.inputTotal(r) : null), output: r => r.tokens?.output, read: r => r.tokens?.cacheRead,
  rate: r => (r.tokens ? data.cacheRate(r) : null),
  first: r => r.firstMs, speed: r => (r.state === 'run' ? null : data.speed(r)), dur: r => total(r), cost: r => r.cost?.total,
};
function sorted(items) {
  const { id, desc } = state.sort, value = SORTS[id];
  return items.map(r => [r, value(r)]).sort((a, b) => {
    if (id !== 'time' && (a[0].state === 'run') !== (b[0].state === 'run')) return a[0].state === 'run' ? -1 : 1;
    if (a[1] == null || b[1] == null) return (a[1] == null) - (b[1] == null) || b[0].at - a[0].at;
    const up = typeof a[1] === 'string' ? a[1].localeCompare(b[1], 'zh') : a[1] - b[1];
    return (desc ? -up : up) || b[0].at - a[0].at;
  }).map(one => one[0]);
}

// 表格里的小部件
let page = null; // 当前打开的页面，见 render
const toggle = (dim, value) => {
  const now = state.filter[dim] || [];
  state.filter[dim] = now.includes(value) ? now.filter(one => one !== value) : [...now, value];
  if (!state.filter[dim].length) delete state.filter[dim];
  page?.filtered();
};
// 每个会话里的第几轮，以及这一轮有没有换账号、缓存率有没有猛掉。整张表画之前算一次。
let rounds = new Map();
function countRounds(all) {
  const by = new Map();
  rounds = new Map();
  for (const r of [...all].sort((a, b) => a.at - b.at)) {
    if (!r.session) continue;
    const s = by.get(r.session) || { n: 0, last: null, rate: null }, rate = r.tokens ? data.cacheRate(r) : null, notes = [];
    if (s.last && s.last.channel !== r.channel) notes.push('换了渠道'); else if (s.last && s.last.account !== r.account) notes.push('换了账号');
    if (rate != null && s.rate != null && s.rate - rate >= 30) notes.push('缓存率 ' + fmt.percent(s.rate) + ' → ' + fmt.percent(rate));
    rounds.set(r.id, { n: ++s.n, moved: Boolean(s.last) && (s.last.channel !== r.channel || s.last.account !== r.account), note: notes.join('，') });
    by.set(r.session, { n: s.n, last: r, rate: rate ?? s.rate });
  }
}
const short = id => String(id).slice(-4);
const lasting = ms => (ms < 6e4 ? Math.round(ms / 1000) + ' 秒' : ms < 36e5 ? Math.round(ms / 6e4) + ' 分钟' : (ms / 36e5).toFixed(1) + ' 小时');
// 点类别就筛选，再点一次取消；点数字就看明细：[抽屉里的哪一段, 标亮哪一行, 悬停提示]。格子里没有数时，去看为什么没有。
const only = (dim, value, name) => { const on = state.filter[dim]?.includes(String(value)); return ['filter', dim + ':' + value, (on ? '取消只看 ' : '只看 ') + name]; };
const why = r => ['tries', r.error ? 'error' : 'bar', r.error ? '看失败原因' : '看经过'];
const spent = mark => r => (r.tokens ? ['cost', mark, '看花费'] : why(r));
const GO = {
  time: r => (r.state === 'done' ? ['top', 'time', '看概要'] : why(r)), retry: () => ['tries', 'route', '看每次尝试'], error: why,
  session: r => (r.session ? ['session', '', state.session ? '回到全部请求' : '只看这个会话'] : ['top', 'time', '看概要']),
  channel: r => only('channel', r.channel, data.channel(r.channel)?.name || '已删除的渠道'), account: r => only('account', r.channel + '/' + r.account, data.account(r.channel, r.account)?.name || r.account), client: r => only('client', r.client, r.client),
  model: r => only('model', r.model, r.model), effort: r => only('effort', r.effort || 'none', r.effort || '未指定思考'), status: r => (r.state === 'error' && r.code ? only('code', r.code, String(r.code)) : only('state', r.state, STATES[r.state][0])),
  protocol: r => only('protocol', r.protocol, PNAME[r.protocol]), converted: () => only('protocol', 'converted', '转换过接口的'), link: () => only('link', 'ws', 'WebSocket'), stream: r => only('stream', r.stream, r.stream === 'sync' ? '非流式' : '流式'), head: () => ['head', 'head', '看请求头'],
  tokens: spent('tokens'), rate: spent('rate'), cost: spent('cost'), dur: () => ['tries', 'bar', '看经过'],
};
const goes = (id, r, node, full) => { const [go, lit, tip] = GO[id](r); Object.assign(node.dataset, { go, lit, at: id }); if (!PEEK[id]?.(r)) node.dataset.tip = full ? full + ' · ' + tip : tip; return node; };
// 每一格都是上下两行：主数在第一行，次要的在第二行。没有第二行也留着位置。
const two = (a, b) => [h('div.rq-1', a), h('div.rq-2', b)];
const retry = r => (r.tries?.length > 1 ? goes('retry', r, h('span.rq-in', E.pill({ text: '×' + r.tries.length, tone: 'yel' })), '试了 ' + r.tries.length + ' 次') : null);
const tags = r => [
  E.tier(r.tier),
  data.long(r) ? E.pill({ text: '272K', tone: 'purple', tip: '输入超过 272K，按长上下文价计' }) : null,
  r.tokens?.cacheWrite1h > 0 ? E.pill({ text: '1h', tip: '缓存写入保留 1 小时' }) : null,
  r.offPeak ? E.pill({ text: '低谷', tone: 'grn', tip: '在低谷时段，按低谷价计' }) : null,
];
const clock = r => h('span', r.state === 'run' ? { class: 'rq-live', dataset: { tick: r.at } } : {}, sec(r.state === 'run' ? total(r) : r.durMs));
const money = r => (r.tokens && !r.cost && r.state !== 'run' ? E.pill({ text: '无价格', tone: 'yel' }) : h('span.rq-money', usd(r.state === 'run' ? null : r.cost?.total)));
const dash = () => h('span.rq-dash', { role: 'img', 'aria-label': '—' });
const plain = (node, tip) => { if (node) { delete node.dataset.tip; node.removeAttribute('aria-description'); if (tip) E.tip(node, tip); } return node; };
const effort = r => (r.effort ? plain(E.effort(r.effort)) : null);
const vendor = r => E.provider(provider(r)).getAttribute('aria-label');
const realName = r => (r.upstream && r.upstream !== r.model ? '↳ ' + r.upstream : null);
const failed = r => r.error && (r.error.title || r.error.text);

function timeCell(r) {
  return two(h('span.num', fmt.time(r.at)), [goes('status', r, h('span.rq-in', plain(E.status(r)))), retry(r)]);
}
function sessionCell(r) {
  if (!r.session) return two(dash(), null);
  const one = rounds.get(r.id);
  return two([h('span.mono.rq-sid', short(r.session)), one?.note ? E.tip(h('span.rq-jump', { role: 'img', 'aria-label': one.note }, E.icon('warn')), one.note) : null], h('span', '第 ' + (one?.n || 1) + ' 轮'));
}
function channelCell(r) {
  const c = data.channel(r.channel), a = data.account(r.channel, r.account);
  return two(h('span.cut', c?.name || '已删除的渠道'), [goes('client', r, h('span.rq-client', plain(E.client(r.client, true))), '来自 ' + r.client), a ? goes('account', r, h('span.cut.rq-in', a.name), a.name) : null]);
}
function modelCell(r) {
  return h('div.rq-model', E.provider(provider(r)), two(h('span.rq-name.cut', r.model),
    [failed(r) ? goes('error', r, h('span.rq-err.rq-in.cut', failed(r)), r.error.text) : h('span.cut', realName(r)?.replace(/^↳ .*\//, '↳ ') || vendor(r)), h('span.rq-tags', tags(r))]));
}
function effortCell(r) {
  const n = r.tokens?.reasoning;
  return two(effort(r) || dash(), n ? [E.icon('reasoning', '思考的 Tokens'), h('span.num', fmt.num(n))] : null);
}
function ifaceCell(r) {
  const ws = wsTag(r);
  return two([E.protocol(r.protocol), ws ? goes('link', r, ws, ws.dataset.tip) : null], converted(r) ? goes('converted', r, h('span.rq-conv', '→', E.protocol(upOf(r))), '上游用 ' + PNAME[upOf(r)]) : null);
}
// 两小列：↑ 输入（下面缓存读），↓ 输出（下面缓存写）。
const part = (icon, label, value, width, tone = '') => [h('span.rq-i' + tone + (value == null ? '.rq-void' : ''), E.icon(icon, label)), value == null ? h('span.rq-n' + width) : int(value, width)];
function tokenCell(r) {
  const t = r.tokens, live = !t && r.state === 'run' && r.liveOut, write = t ? t.cacheWrite + (t.cacheWrite1h || 0) : 0;
  if (!t && !live) return two(dash(), null);
  return two([part('input', '输入', t ? data.inputTotal(r) : null, 7), h('span.rq-tok2', { class: live ? 'rq-est' : '' }, part('output', live ? '输出，按收到的内容估的' : '输出', t ? t.output : Math.round(live), 6))],
    [part('cache', '缓存读', t?.cacheRead || null, 7, '.sky'), h('span.rq-tok2', part('cacheWrite', '缓存写', write || null, 6, '.amb'))]);
}
function rateCell(r) {
  const rate = r.tokens ? data.cacheRate(r) : null, tone = rate == null ? '' : E.level.cache(rate);
  return two(rate == null ? dash() : h('span.rq-rate', { class: tone }, pct(rate)), null);
}
const rapid = speed => h('span.rq-s', amt('count', speed, { int: 0, unit: 't/s' }));
function durCell(r) {
  const speed = r.state === 'run' ? null : data.speed(r);
  const one = (icon, label, value, tone) => h('span.rq-t', { class: value ? tone : 'rq-void' }, E.icon(icon, label), value || sec(null));
  return two([one('duration', '总用时', clock(r), ''), one('firstToken', '首字', r.firstMs == null ? null : sec(r.firstMs), E.level.firstToken(r.firstMs))],
    [one('speed', '速度', speed == null ? null : rapid(speed), speed == null ? '' : E.level.speed(speed)), h('span.rq-flow', goes('stream', r, plain(E.stream(r.stream))))]);
}
// w 是最小宽度（含左右各 8 的空），grow 是宽屏多出来的地方怎么分。和表里有什么数据无关。
const COLUMNS = [
  { id: 'time', text: '时间', w: 94, grow: 0, sort: 'time', cell: timeCell },
  { id: 'session', text: '会话', w: 64, grow: 0, cell: sessionCell },
  { id: 'channel', text: '渠道', w: 132, grow: 0.4, sort: 'channel', cell: channelCell, full: r => data.channel(r.channel)?.name },
  { id: 'model', text: '模型', w: 176, grow: 0.5, sort: 'model', cell: modelCell, full: r => r.model },
  { id: 'effort', text: '思考', w: 76, grow: 0, sort: 'effort', cell: effortCell },
  { id: 'protocol', text: '接口', w: 150, grow: 0.1, sort: 'protocol', cell: ifaceCell },
  { id: 'tokens', text: 'Tokens', w: 154, grow: 0, menu: [['input', '输入'], ['output', '输出'], ['read', '缓存读']], cell: tokenCell },
  { id: 'rate', text: '缓存率', w: 64, grow: 0, right: true, sort: 'rate', cell: rateCell },
  { id: 'cost', text: '花费', w: 74, grow: 0, right: true, sort: 'cost', tip: '按官方价算的美元', cell: r => two(money(r), null) },
  { id: 'dur', text: '用时', w: 148, grow: 0, menu: [['dur', '总时'], ['first', '首字'], ['speed', '速度']], cell: durCell },
  { id: 'head', text: '', w: 44, grow: 0, cell: () => two(E.icon('headers', '请求头'), null) },
];

// 窄屏一行一张卡，三行，每一块点开的东西和宽屏的格子一样。
function card(r) {
  const c = data.channel(r.channel), t = r.tokens, rate = t ? data.cacheRate(r) : null;
  const at = (id, cls, ...kids) => goes(id, r, h('span.rq-a' + cls, ...kids));
  return h('div.rq-card',
    h('div.rq-1', at('time', '.grow', E.provider(provider(r)), h('b.cut', r.model)), retry(r), at('time', '', plain(E.status(r))), at('cost', '.rq-card-cost', money(r))),
    h('div.rq-2', at('time', '.grow', h('span.num', fmt.time(r.at)), h('span.cut', c?.name || '已删除的渠道')), r.session ? at('session', '.mono', short(r.session)) : null, r.effort ? at('effort', '', effort(r)) : null, at('dur', '.rq-card-dur', E.icon('duration', '总用时'), clock(r))),
    h('div.rq-2', failed(r) ? at('error', '.rq-err.grow', h('span.cut', failed(r))) : at('tokens', '.grow', t ? [E.icon('input', '输入'), fmt.tokens(data.inputTotal(r)), E.icon('output', '输出'), fmt.tokens(t.output)] : dash()),
      rate == null ? null : at('rate', '.' + (E.level.cache(rate) || 'dim'), E.icon('cache', '缓存率'), fmt.percent(rate)), at('protocol', '', E.protocol(r.protocol)), at('head', '', E.icon('headers', '请求头'))));
}

// 花费明细，悬停和抽屉共用。单价从这次的金额倒推，长上下文、低谷价都已算在内。没有价格时只列用量。
function bill(r) {
  const t = r.tokens, c = r.cost, rate = data.cacheRate(r);
  const lines = [['input', '输入', t.input, c?.input], ['cache', '缓存读', t.cacheRead, c?.cacheRead], ['cacheWrite', '缓存写 5m', t.cacheWrite, c?.cacheWrite], ['cacheWrite', '缓存写 1h', t.cacheWrite1h, c?.cacheWrite1h], ['output', '输出', t.output, c?.output]].filter(one => one[2] > 0);
  const row = (mark, icon, text, n, unit, sum) => h('tr', { dataset: { mark } }, h('td', h('span.rq-l', E.icon(icon), text)), h('td.num', n), h('td.num.dim', unit), h('td.num', sum));
  return h('table.rq-bill', h('thead', h('tr', h('th', ''), h('th.num', 'Tokens'), h('th.num', '单价'), h('th.num', '花费'))),
    h('tbody', lines.map(([icon, text, n, sum]) => row('tokens', icon, text, amt('count', n, { int: 0 }), amt('price', c ? (sum / n) * 1e6 : null, { int: 0, unit: '/M' }), usd(sum))),
      t.reasoning ? row('tokens', 'reasoning', '其中思考', amt('count', t.reasoning, { int: 0 }), '', '') : null,
      rate == null ? null : row('rate', 'cache', '缓存率', h('b', { class: E.level.cache(rate) }, fmt.percent(rate)), '', '')),
    h('tfoot', h('tr', { dataset: { mark: 'cost' } }, h('th', '合计'), h('td'), h('td'), h('td.num', c ? usd(c.total) : E.pill({ text: '无价格', tone: 'yel' })))));
}
// 一条时间：等首字、输出，下面写数。悬停和“经过”共用；悬停时多写总用时和速度，抽屉顶上已经有了。
function timebar(r, full) {
  const all = Math.max(1, total(r) || 0), first = r.firstMs == null ? null : Math.min(r.firstMs, all), speed = r.state === 'run' ? null : data.speed(r);
  const parts = r.error ? [['bad', '失败前', all]] : first == null ? [['wait', r.state === 'run' ? '等首字' : '等整段返回', all]] : [['wait', '等首字', first], ['out', '输出', all - first]];
  const live = i => r.state === 'run' && i === parts.length - 1;
  return h('div.rq-tb', { dataset: { mark: 'bar' } }, h('div.rq-tbar', { 'aria-hidden': 'true' }, parts.map(([kind, , ms]) => h('i.' + kind, { style: { flexGrow: ms } }))),
    h('dl', { class: full ? 'full' : '' }, parts.map(([kind, text, ms], i) => h('div', h('dt', h('i.' + kind), text), h('dd', h('span', live(i) ? { class: 'rq-live', dataset: { tick: r.at + (kind === 'out' ? first : 0) } } : {}, sec(ms))))),
      full && parts.length > 1 ? h('div', h('dt', '总用时'), h('dd', clock(r))) : null, full && speed != null ? h('div', h('dt', '速度'), h('dd', { class: E.level.speed(speed) }, rapid(speed))) : null));
}
// 有数才弹小卡片，否则只有一句提示。
const PEEK = { cost: r => r.tokens && bill, tokens: r => r.tokens && bill, dur: r => r.state !== 'run' && (one => timebar(one, true)) };

const HEAD = /authorization|api-key|cookie|account-id|session|token$/i;
const PATH = (p, model) => ({ chat: '/v1/chat/completions', responses: '/v1/responses', messages: '/v1/messages', gemini: '/v1beta/models/' + model + ':streamGenerateContent' }[p]);
function headers(r) {
  const last = r.tries?.at(-1) || r;
  const c = data.channel(last.channel) || {}, a = data.account(last.channel, last.account), up = upOf(r), sent = r.upstream || r.model;
  const secret = a?.secret?.access_token || a?.secret?.key || '', key = list(E.store.get('keys')).find(k => k.id === r.key)?.key || '';
  const ws = r.clientTransport === 'ws', upWs = r.upTransport === 'ws';
  const codex = c.kind === 'codex-oauth', claude = c.kind === 'claude-oauth', xkey = c.kind === 'claude-key', goog = up === 'gemini' && c.provider === 'gemini';
  const session = /^codex/.test(r.client) ? r.session : null;
  const common = on => (on ? [['connection', 'Upgrade'], ['upgrade', 'websocket'], ['sec-websocket-version', '13'], ['openai-beta', 'responses_websockets=2026-02-06']] : [['content-type', 'application/json'], ['accept', r.stream === 'sync' ? 'application/json' : 'text/event-stream']]);
  let host = '';
  try { host = new URL(/^https?:/.test(c.url) ? c.url : 'https://' + c.url).host; } catch { host = c.url || ''; }
  const merged = r.effort && sent.endsWith('-' + r.effort); // 强度写进了上游模型名
  const client = [['模型', r.model], ['思考', r.effort], ['接口', PNAME[r.protocol]], ['路径', PATH(r.protocol, r.model)], [':method', ws ? 'GET' : 'POST'], ['host', '127.0.0.1:' + (E.store.get('settings')?.port ?? '')], ['user-agent', r.client],
    [r.protocol === 'gemini' ? 'x-goog-api-key' : 'authorization', r.protocol === 'gemini' ? key : 'Bearer ' + key], ...common(ws), ['session_id', session], ...(r.protocol === 'messages' ? [['anthropic-version', '2023-06-01']] : [])];
  const upstream = [['模型', sent], ['思考', merged ? null : r.effort], ['接口', PNAME[up]], ['路径', PATH(up, sent)], [':method', upWs ? 'GET' : 'POST'], ['host', host], ['user-agent', r.client],
    ['authorization', xkey || goog || !secret ? null : 'Bearer ' + secret], ['x-api-key', xkey ? secret : null], ['x-goog-api-key', goog ? secret : null], ...common(upWs), ['session_id', codex ? session : null], ['chatgpt-account-id', codex ? a?.secret?.account_id : null], ['anthropic-beta', claude ? 'oauth-2025-04-20' : null], ...(up === 'messages' ? [['anthropic-version', '2023-06-01']] : [])];
  if (r.state === 'run' && r.firstMs == null && !upWs) return [client, upstream, [], []];
  const statusOf = on => [':status', on && r.state !== 'error' ? '101 Switching Protocols' : String(r.code || (r.state === 'run' ? 200 : 499))];
  const typeOf = on => (on ? [['upgrade', 'websocket'], ['connection', 'Upgrade']] : [['content-type', r.stream === 'sync' || r.code >= 400 ? 'application/json' : 'text/event-stream']]);
  const wait = r.code === 429 ? [['retry-after', '38']] : [];
  const from = [['模型', sent], ['接口', PNAME[up]], statusOf(upWs), ...typeOf(upWs), ['x-request-id', 'req_' + r.id + '9c41e07b'], ...wait, ['server', 'cloudflare'], ['cf-ray', '8f2a' + r.id + '-HKG']];
  const back = [['模型', r.model], ['接口', PNAME[r.protocol]], statusOf(ws), ...typeOf(ws), ['x-request-id', 'req_' + r.id + '9c41e07b'], ...wait];
  return [client, upstream, from, back];
}
const veil = (name, value) => { value = String(value); if (!HEAD.test(name)) return value; const [, head, rest] = value.match(/^(Bearer )?(.*)$/s); return (head || '') + (rest ? fmt.mask(rest) : '••••'); };
// 两边合成一份：每个名字只出现一次，改过的排前面，一样的排后面，组内顺序不变。
function diff(before, after) {
  const clean = items => new Map(items.filter(([, value]) => value != null && value !== ''));
  const a = clean(before), b = clean(after);
  const items = [...new Set([...before, ...after].map(([name]) => name))].filter(name => a.has(name) || b.has(name)).map(name => {
    const old = a.get(name), now = b.get(name), type = !a.has(name) ? 'add' : !b.has(name) ? 'del' : String(old) !== String(now) ? 'chg' : 'same';
    return { name, type, old: a.has(name) ? veil(name, old) : '', now: b.has(name) ? veil(name, now) : '' };
  });
  return [...items.filter(one => one.type !== 'same'), ...items.filter(one => one.type === 'same')];
}
const MARK = { chg: ['→', '改'], add: ['+', '加'], del: ['−', '删'], same: ['', ''] };
const asText = one => ({ chg: '~ ' + one.name + ': ' + one.old + ' → ' + one.now, add: '+ ' + one.name + ': ' + one.now, del: '- ' + one.name + ': ' + one.old, same: '  ' + one.name + ': ' + one.now }[one.type]);

// 抽屉：一页到底，没有标签。顶上是概要，往下是经过、花费、请求头。
const section = (id, text, extra, ...body) => h('section.rq-sec', { dataset: { sec: id } }, h('div.rq-sh', { dataset: { mark: id } }, h('h3', text), h('span.grow'), extra), ...body);
function summary(r) {
  const c = data.channel(r.channel), a = data.account(r.channel, r.account), speed = r.state === 'run' ? null : data.speed(r);
  const dot = () => h('span.rq-dot', '·');
  return h('section.rq-sum', { dataset: { sec: 'top' } },
    h('div.rq-top', { dataset: { mark: 'model' } }, E.provider(provider(r), 'lg'), h('b.rq-wrap', r.model), h('span.dim.cut.grow', realName(r)), E.status(r)),
    h('div.rq-q', h('span.rq-q', { dataset: { mark: 'effort' } }, r.effort ? E.effort(r.effort) : h('span.dim', '未指定思考')), tags(r), dot(), E.protocol(r.protocol), converted(r) ? [h('span.rq-conv', '→'), E.protocol(upOf(r))] : null, E.stream(r.stream), wsTag(r)),
    h('div.rq-q.dim', { dataset: { mark: 'time' } }, h('span.num', fmt.date(r.at) + ' ' + fmt.time(r.at)), dot(), h('span.cut', c?.name || '已删除的渠道'), a ? [dot(), h('span.cut', a.name)] : null, dot(), E.client(r.client), r.session ? [dot(), h('button.rq-sess', { type: 'button', onclick: () => { drawer?.close(); if (state.session !== r.session) page?.session(r.session); } }, E.icon('sessions'), '会话 ' + short(r.session) + ' 第 ' + (rounds.get(r.id)?.n || 1) + ' 轮')] : null),
    r.error && h('div.rq-bad', { dataset: { mark: 'error' } }, h('b', E.icon('bad'), r.error.title), h('p', r.error.text)),
    h('div.rq-facts',
      E.stat({ icon: 'duration', text: '总时', value: h('span', r.state === 'run' ? { class: 'rq-live', dataset: { tick: r.at, plain: 1 } } : {}, secs(total(r))) }),
      E.stat({ icon: 'firstToken', text: '首字', value: secs(r.firstMs), tone: r.firstMs == null ? '' : E.level.firstToken(r.firstMs) }),
      E.stat({ icon: 'speed', text: '速度', value: speed == null ? '—' : fmt.speed(speed), tone: speed == null ? '' : E.level.speed(speed) }),
      E.stat({ icon: 'cost', text: '花费', value: r.cost ? fmt.money(r.cost.total) : '—' })));
}
function costPart(r) {
  const none = r.state === 'run' ? '完成后才有' : '上游没有返回用量';
  return section('cost', '花费', r.tokens ? r.cost ? h('span.dim', '官方价') : E.button({ text: '去设价格', size: 'sm', icon: 'models', onclick: () => { drawer?.close(); E.go('models'); } }) : null, r.tokens ? bill(r) : h('div.dim', none));
}
const TURN = { order: '从上往下', round: '轮流', quota: '剩余最多', idle: '最空闲' };
// 第一次为什么选它：同一会话用过就是会话保持，否则是渠道里的轮换方式。
const reason = (r, one) => (data.channel(one.channel)?.sticky && rows().some(o => o.session === r.session && o.at < r.at && o.channel === one.channel && o.account === one.account) ? ['session', '会话保持'] : ['rotation', TURN[data.channel(one.channel)?.rotation] || '轮流']);
function triesPart(r) {
  const tries = r.tries?.length ? r.tries : [{ channel: r.channel, account: r.account, code: r.code, ms: r.durMs, error: r.error?.title }];
  const simple = tries.length === 1 && !r.error, [icon, text] = reason(r, tries[0]);
  return section('tries', '经过', tries.length > 1 ? h('span.dim', '共 ' + tries.length + ' 次') : null,
    simple ? h('div.rq-q', { dataset: { mark: 'route' } }, r.state === 'run' ? '第 1 次，进行中' : r.state === 'cancel' ? '客户端断开' : '一次成功', E.pill({ icon, text, tip: '为什么选这个账号' }))
      : h('ol.rq-tries', tries.map((one, i) => { const last = i === tries.length - 1, live = last && r.state === 'run', bad = one.error || (one.code >= 400 && one.code !== 499), before = tries[i - 1];
        return h('li', { class: bad ? 'bad' : '', dataset: { mark: bad ? 'route error' : 'route' } }, h('span.rq-n', i + 1), h('span.rq-code', plain(live || !one.code || one.code === 499 ? E.status(r) : E.status(one.code))),
          h('span.cut.grow', data.channel(one.channel)?.name || '已删除的渠道', h('span.dim', ' · ' + (data.account(one.channel, one.account)?.name || ''))), bad ? h('span.rq-why', one.error || '上游返回 ' + one.code) : null,
          before ? E.pill({ icon: 'retry', text: before.channel === one.channel ? '换账号' : '换渠道' }) : E.pill({ icon, text }), live ? clock(r) : sec(one.ms)); })),
    r.fallback ? h('div.rq-q.dim', 'WebSocket 改走 HTTP：' + r.fallback) : null, timebar(r));
}
function headPart(r) {
  const [client, upstream, from, back] = headers(r);
  const blocks = [['请求', '客户端 → 上游', diff(client, upstream)], ['返回', '上游 → 客户端', diff(from, back)]];
  const box = h('div.rq-diffs');
  const draw = () => { const q = state.hq.trim().toLowerCase();
    box.replaceChildren(...blocks.map(([title, way, items]) => {
      const shown = items.filter(one => (one.name + ' ' + one.old + ' ' + one.now).toLowerCase().includes(q));
      const tally = ['chg', 'add', 'del'].map(type => [type, items.filter(one => one.type === type).length]).filter(one => one[1]);
      return h('section', h('div.rq-dhead', h('b', title), h('span.dim', way), h('span.grow'), tally.map(([type, n]) => h('span.rq-tally.' + type, n + ' ' + MARK[type][1]))),
        shown.length ? shown.map(one => h('div.rq-d.' + one.type, one.name === '接口' ? { dataset: { mark: 'iface' } } : {}, h('span.rq-mark', { 'aria-label': MARK[one.type][1] || null }, MARK[one.type][0]), h('span.rq-dn.mono', { title: one.name }, one.name),
          h('span.rq-dv.mono', { title: one.type === 'chg' ? one.old + ' → ' + one.now : one.now || one.old },
            one.type === 'chg' ? [h('span.rq-old', one.old), h('span.rq-to', ' → '), h('b.rq-new', one.now)] : one.type === 'del' ? one.old : one.now)))
          : h('p.dim.rq-dempty', items.length ? '没有匹配' : '还没有返回'));
    })); };
  draw();
  return section('head', '请求头', [h('div.rq-hq', E.input({ label: '搜索请求头', placeholder: '搜索', icon: 'search', value: state.hq, clear: true, oninput: value => { state.hq = String(value ?? ''); draw(); } })),
    E.iconButton({ label: '复制，密钥保持遮住', icon: 'copy', onclick: () => { E.copyText(blocks.map(([title, way, items]) => '# ' + title + ' ' + way + '\n' + items.map(asText).join('\n')).join('\n\n')); E.toast('已复制，密钥保持遮住'); } })], box);
}
// 示例：一个已经结束、一个正在进行的 WebSocket 请求，保证一打开就看得到。
let seeded = false;
function seed() {
  const from = rows().find(r => r.session && r.clientTransport === 'ws' && r.upTransport === 'ws' && r.state === 'done' && r.cost) || rows().find(r => r.protocol === 'responses' && r.state === 'done' && r.cost);
  if (!from) return null;
  seeded = true;
  const at = Date.now(), base = { ...structuredClone(from), stream: 'stream', clientTransport: 'ws', upTransport: 'ws', fallback: null, conn: 'c-ws01', error: null, tries: [] }, whole = { state: 'done', code: 200, tokens: base.tokens, cost: base.cost, firstMs: 1300, durMs: 26000, liveOut: 0 };
  E.store.insert('requests', { ...structuredClone(base), id: 'ws1', turn: 1, at: at - 48000, state: 'done', code: 200, firstMs: 1100, durMs: 31400 }, 0);
  E.store.insert('requests', { ...base, id: 'ws2', turn: 2, at: at - 3000, state: 'run', code: null, tokens: null, cost: null, firstMs: null, durMs: null, liveOut: 0 }, 0);
  const timers = [setTimeout(() => E.store.update('requests.ws2', { firstMs: 3900 }), 900)];
  for (let i = 1; i < 40; i++) timers.push(setTimeout(() => E.store.update('requests.ws2', { liveOut: Math.round((whole.tokens.output * i) / 40) }), 900 + i * 540));
  // 提前离开页面就是中断：记成取消，只算已经输出的部分。
  const end = cut => { const now = E.store.get('requests.ws2'); if (now?.state !== 'run') return;
    const next = { ...now, ...whole, firstMs: cut ? now.firstMs : 3900, durMs: Date.now() - at + 3000 };
    if (cut) { const output = now.liveOut || 1; Object.assign(next, { state: 'cancel', code: 499, tokens: { ...whole.tokens, output, reasoning: Math.min(whole.tokens.reasoning, output) } }); next.cost = data.costOf(next); }
    E.store.update('requests.ws2', next); };
  timers.push(setTimeout(() => end(false), 23000));
  return () => { timers.forEach(clearTimeout); end(true); };
}
let drawer = null, shownId = null, redraw = null;
// 从格子点进来时，把抽屉里对应的那一行标亮一会儿。
function light(node) {
  const left = state.litUntil - Date.now();
  if (state.lit && left > 0) for (const one of node.querySelectorAll('[data-mark~="' + state.lit + '"]')) { one.classList.add('rq-lit'); setTimeout(() => one.classList.remove('rq-lit'), left); }
  return node;
}
// 把某一段推到最上面；读当前停在哪一段。
const secs4 = () => [...drawer.body.querySelectorAll('[data-sec]')];
const offset = node => node.getBoundingClientRect().top - drawer.body.getBoundingClientRect().top;
const jump = id => { const node = secs4().find(one => one.dataset.sec === id); if (node) drawer.body.scrollTop += id === 'top' ? -1e6 : offset(node); };
const at = () => secs4().filter(one => offset(one) <= 24).at(-1)?.dataset.sec || 'top';
function open(id, sec = 'top', lit = '') {
  const same = drawer && id === shownId;
  Object.assign(state, { lit, litUntil: Date.now() + 1600 });
  shownId = id;
  if (drawer) { page?.picked(); drawer.body.querySelectorAll('.rq-lit').forEach(one => one.classList.remove('rq-lit')); if (same) light(drawer.body); else redraw(); jump(sec); return; }
  const holder = h('div.rq-drawer', { tabindex: -1, autofocus: '' });
  const show = step => { const ids = page?.ids() || [], next = ids[ids.indexOf(shownId) + step], sec = at(); if (next) { shownId = next; state.lit = ''; redraw(); jump(sec); page?.picked(true); } else E.toast(step > 0 ? '已经是最后一条' : '已经是第一条'); };
  redraw = () => {
    const get = () => E.store.get('requests.' + shownId);
    if (!get()) return holder.replaceChildren(E.empty({ icon: 'requests', title: '找不到这个请求', text: '可能已被清理。' }));
    const live = part => E.view('requests.' + shownId, () => { const r = get(); return r ? light(h('div', part(r))) : null; });
    let phase = ''; // 请求头只在有返回、结束时重画，免得正在搜的时候跳
    const heads = h('div'), headers = () => { const r = get(), next = r && [r.id, r.state, r.firstMs == null].join(); if (r && next !== phase) { phase = next; heads.replaceChildren(light(h('div', headPart(r)))); } return null; };
    holder.replaceChildren(live(summary), live(triesPart), live(costPart), E.view('requests.' + shownId, headers), heads);
  };
  redraw();
  // 宽屏不盖住表格，开着也能接着点别的格子；窄屏占满。
  const wide = !matchMedia('(max-width: 760px)').matches;
  const outside = event => { if (!event.target.closest?.('.rq-table tbody, dialog, [popover]')) drawer?.close(); };
  const escape = event => { if (event.key === 'Escape' && !document.querySelector('[popover="auto"]:popover-open')) drawer?.close(); };
  const mine = E.drawer({ title: '请求详情', width: 640, body: holder, modeless: wide, onclose: () => { removeEventListener('pointerdown', outside, true); removeEventListener('keydown', escape); if (drawer === mine) drawer = null; if (/^#\/requests\/[^/]+$/.test(location.hash)) history.replaceState(null, '', '#/requests'); page?.picked(); page?.focus(shownId); },
    foot: [E.button({ text: '上一条', icon: 'up', onclick: () => show(-1) }), E.button({ text: '下一条', icon: 'down', onclick: () => show(1) }), h('span.grow'),
      E.button({ text: '复制编号', icon: 'copy', onclick: () => { E.copyText(shownId); E.toast('已复制 ' + shownId); } })] });
  drawer = mine;
  mine.node.classList.add('rq-panel');
  if (wide) { mine.node.classList.add('rq-side'); addEventListener('pointerdown', outside, true); addEventListener('keydown', escape); }
  page?.picked();
  holder.focus({ preventScroll: true });
  jump(sec);
}

E.page({
  id: 'requests', title: '请求', icon: 'requests', nav: true, order: 2,
  // 在全部请求和一个会话之间来回时只换内容，正在跑的请求不断。
  follow: params => { if (!page?.follow || (params.length && params[0] !== 'session')) return false; page.follow(); return true; },
  render(root, params) {
    const [dim, value] = params || [];
    const inHash = () => { const [, id] = location.hash.match(/^#\/requests\/session\/(.+)$/) || []; return id ? decodeURIComponent(id) : null; };
    if (state.session !== inHash()) { state.session = inHash(); state.pushed = false; state.full = null; }
    function follow() {
      const id = inHash();
      if (id === state.session) return;
      drawer?.close(); page?.unpeek(0);
      if (id) { state.full = { top: mover().scrollTop, filter: state.filter, known, order, limit: state.limit }; Object.assign(state, { session: id, limit: PAGE, filter: {} }); known = null; selects.forEach(sync => sync()); draw(); mover().scrollTo({ top: 0 }); return; }
      const was = state.full; Object.assign(state, { session: null, pushed: false, full: null, filter: was?.filter || {}, limit: was?.limit || PAGE }); known = was?.known || null; selects.forEach(sync => sync()); draw(); if (was) { order = was.order; draw(); mover().scrollTo({ top: was.top }); }
    }
    const leave = event => { if (event.key === 'Escape' && state.session && !drawer && !document.querySelector('dialog[open],[popover="auto"]:popover-open')) page?.all(); };
    addEventListener('keydown', leave);
    if (dim !== 'session' && DIMS[dim] && value != null) state.filter = { [dim]: [decodeURIComponent(params.slice(1).join('/'))] };
    const narrow = matchMedia('(max-width: 760px)');
    let known = null, snapshot = null, peeking = null, timer = 0, cols = [], now = [], loading = !page?.seen, broken = dim === 'error', focusId = null;
    const nodes = new Map();

    const runs = h('span'), stats = h('div.rq-stats'), body = h('tbody'), head = h('thead'), group = h('colgroup'), more = h('div.rq-more'), blank = h('div'), talk = h('div.rq-talk');
    const table = h('table.rq-table', { 'aria-label': '请求记录' }, group, head, body);
    const fresh = h('button.rq-fresh.off', { type: 'button', onclick: () => { known = null; if (!state.auto) snapshot = structuredClone(rows()); mover().scrollTo({ top: 0 }); draw(); } });
    let hovering = false, order = [];
    const busy = () => hovering || peeking || drawer || mover().scrollTop >= 8;
    const scroll = h('div.rq-scroll', { onpointerenter: event => { hovering = event.pointerType === 'mouse'; }, onpointerleave: () => { hovering = false; } }, table, blank, more);
    const mover = () => (narrow.matches ? root.closest('main') || scroll : scroll); // 窄屏是整页在滚
    const resized = () => E.refresh();
    narrow.addEventListener('change', resized);
    

    const auto = E.switch({ on: state.auto, text: '自动刷新', label: '自动刷新', onchange: on => { state.auto = on; snapshot = on ? null : structuredClone(rows()); known = on ? null : new Set(snapshot.map(r => r.id)); draw(); } });
    if (!state.auto) { snapshot = structuredClone(rows()); known = new Set(snapshot.map(r => r.id)); }
    // 筛选栏
    const uniq = items => [...new Set(items.filter(Boolean))];
    const names = { state: v => STATES[v][0], effort: v => (v === 'none' ? '未指定' : v), tier: v => (v === 'standard' ? '标准' : v),
      protocol: v => (v === 'converted' ? '已转换' : PNAME[v]), stream: v => ({ stream: '流式', sync: '非流式' }[v]), link: v => LINK[v] };
    const opts = (id, values, group) => values.map(v => ({ value: id + ':' + v, text: names[id]?.(v) || v, group }));
    // 一个按钮可以管几类条件：选项值是“类:值”，分节标题就是类名。
    const selects = [];
    const picker = (label, dims, options) => {
      const value = () => dims.flatMap(id => (state.filter[id] || []).map(v => id + ':' + v));
      const node = E.select({ label, placeholder: label, multi: true, search: options.length > 12, value: value(), options, onchange: picked => {
        for (const id of dims) { const mine = picked.filter(v => v.startsWith(id + ':')).map(v => v.slice(id.length + 1)); if (mine.length) state.filter[id] = mine; else delete state.filter[id]; } filtered(); } });
      selects.push(() => node.set(value()));
      return node;
    };
    const all = rows();
    const search = E.input({ label: '搜索请求', placeholder: '搜索', icon: 'search', clear: true, value: state.q, oninput: text => { state.q = String(text ?? ''); known = null; state.limit = PAGE; draw(); } });
    const channels = list(E.store.get('channels'));
    const codes = uniq(all.filter(r => r.state === 'error').map(r => String(r.code || ''))).sort();
    const pickers = h('div.rq-picks',
      picker('所有模型', ['model'], opts('model', uniq(all.map(r => r.model)).sort())),
      picker('所有渠道', ['channel'], channels.map(c => ({ value: 'channel:' + c.id, text: c.name }))),
      picker('所有账号', ['account'], channels.flatMap(c => list(c.accounts).map(a => ({ value: 'account:' + c.id + '/' + a.id, text: a.name, group: c.name })))),
      picker('所有客户端', ['client'], opts('client', uniq(all.map(r => r.client)))),
      picker('所有思考', ['effort'], opts('effort', [...EFFORTS, 'none'])),
      picker('所有接口', ['protocol', 'stream', 'link'], [...opts('protocol', [...PROTOCOLS, 'converted'], '接口'), ...opts('stream', ['stream', 'sync'], '返回'), ...opts('link', ['http', 'ws'], '连接')]),
      picker('所有结果', ['state', 'code', 'price'], [...opts('state', ['run', 'done', 'error', 'cancel'], '结果'), ...opts('code', codes, '错误码'), { value: 'price:none', text: '无价格', group: '价格' }]),
      picker('所有来源', ['key'], list(E.store.get('keys')).map(k => ({ value: 'key:' + k.id, text: k.name }))));
    const toggler = h('button.rq-toggle', { type: 'button', 'aria-expanded': 'false', onclick: () => { const on = pickers.classList.toggle('open'); toggler.setAttribute('aria-expanded', String(on)); } }, E.icon('search'), '筛选');
    function filtered() {
      state.limit = PAGE; known = null;
      selects.forEach(sync => sync());
      mover().scrollTo({ top: 0 }); draw();
    }
    // 条件就显示在上面的筛选框里，不另占一行，表格不动。看一个会话时没有筛选框，放在那一行里。
    const chips = () => active().map(([id, one]) => h('button.rq-chip', { type: 'button', 'aria-label': '去掉筛选 ' + DIMS[id].text, onclick: () => toggle(id, one) }, h('span.dim', DIMS[id].text), h('span.rq-chipv', DIMS[id].show(one)), E.icon('close')));
    const clear = () => { state.filter = {}; state.q = ''; search.set(''); filtered(); };
    const wipe = h('button.rq-clear', { type: 'button', hidden: true, onclick: clear }, '清除');
    function drawStats(items) {
      const s = data.stats(items), whole = !state.session && !active().length && !state.q && { week: 7, month: 30 }[state.range];
      if (whole) { // 前些天只有每天的合计
        const past = list(E.store.get('days')).slice(-whole, -1);
        for (const key of ['count', 'errors', 'cost', 'input', 'output', 'cacheRead']) s[key] = past.reduce((sum, day) => sum + (day[key] || 0), s[key] || 0);
        s.cacheRate = s.input ? (s.cacheRead / s.input) * 100 : null;
      }
      const n = value => (value == null ? '—' : fmt.tokens(value)), go = (id, one, node) => state.session ? node : h('button.rq-f', { type: 'button', onclick: () => { if (!(state.filter[id] || []).includes(one)) toggle(id, one); } }, node);
      const running = state.session ? items.filter(r => r.state === 'run') : [];
      if (running.length) { s.output = (s.output || 0) + running.reduce((sum, r) => sum + Math.round(r.liveOut || 0), 0); s.firstMs ??= running[0].firstMs; }
      const box = h('div.stats',
        E.stat({ icon: 'requests', text: state.session ? '轮数' : '请求', value: fmt.num(s.count + running.length), sub: running.length ? h('span.blue', '正在回复') : s.errors ? go('state', 'error', h('span.red.rq-l', E.icon('bad'), s.errors + ' 失败')) : '没有失败' }),
        E.stat({ icon: 'cost', text: '花费', value: s.cost == null ? '—' : fmt.money(s.cost), sub: s.unpriced ? go('price', 'none', E.pill({ text: s.unpriced + ' 无价格', tone: 'yel' })) : '官方价' }),
        E.stat({ icon: 'input', text: '输入', value: n(s.input), sub: h('span.rq-l', E.icon('cache', '缓存读'), n(s.cacheRead), E.icon('cacheWrite', '缓存写'), n(s.cacheWrite)) }),
        E.stat({ icon: 'output', text: '输出', value: n(s.output), sub: h('span.rq-l', E.icon('reasoning', '推理'), n(s.reasoning)) }),
        E.stat({ icon: 'cache', text: '缓存率', value: s.cacheRate == null ? '—' : fmt.percent(s.cacheRate), tone: s.cacheRate == null ? '' : E.level.cache(s.cacheRate), sub: E.bar(s.cacheRate, E.level.cache(s.cacheRate)) }),
        E.stat({ icon: 'firstToken', text: '首字', value: secs(s.firstMs), tone: s.firstMs == null ? '' : E.level.firstToken(s.firstMs), sub: s.speed == null ? '—' : h('span.rq-l', E.icon('speed', '速度'), fmt.speed(s.speed)) }));
      stats.replaceChildren(box);
    }
    // 看一个会话时，筛选栏那一行换成这个会话的一句话，高度一样，表格不动。
    function drawTalk(all) {
      const on = Boolean(state.session);
      root.querySelector('.rq-page')?.classList.toggle('rq-one', on);
      if (!narrow.matches) range.style.visibility = on ? 'hidden' : '';
      if (!on) return talk.replaceChildren();
      const list = [...all].sort((a, b) => a.at - b.at), first = list[0], last = list.at(-1);
      const back = E.button({ text: '看全部', icon: 'close', size: 'sm', key: 'all', onclick: () => page.all() });
      if (!first) return talk.replaceChildren(h('span', '会话 ' + short(state.session)), h('span.dim', '没有请求'), h('span.grow'), back);
      const names = [...new Set(list.map(r => r.model))], moved = list.filter(r => rounds.get(r.id)?.moved).length, end = Math.max(...list.map(r => r.at + (total(r) || 0)));
      const fact = (label, ...value) => h('span.rq-fact', h('span.dim', label), ...value);
      talk.replaceChildren(h('b.rq-fact', E.icon('sessions'), '会话 ', h('span.mono', short(state.session))), h('span.rq-fact', E.client(last.client)), fact('开始', h('span.num', fmt.time(first.at))), fact('历时', h('span.num.rq-lasted', lasting(end - first.at))),
        h('span.rq-fact', E.provider(provider(last)), h('span.cut', { title: names.join('、') }, last.model + (names.length > 1 ? ' 等 ' + names.length + ' 个' : ''))),
        moved ? h('span.rq-fact.yel', E.icon('warn'), '换过 ' + moved + ' 次账号') : h('span.rq-fact.dim', h('span.cut', data.account(last.channel, last.account)?.name || '')), ...chips(), h('span.grow'), back);
    }
    function drawHead() {
      order = [];
      cols = narrow.matches ? [{ id: 'card', cell: card }] : COLUMNS;
      const wide = narrow.matches ? 0 : cols.reduce((sum, c) => sum + c.w, 0), spare = Math.max(0, (scroll.clientWidth || 0) - wide);
      group.replaceChildren(...cols.map(c => h('col', { style: narrow.matches ? '' : 'width:' + (c.w + Math.floor(spare * c.grow)) + 'px' })));
      table.style.minWidth = narrow.matches ? '' : wide + 'px';
      head.hidden = narrow.matches;
      head.replaceChildren(h('tr', cols.map(c => h('th', { scope: 'col', class: c.right ? 'rq-right' : '', title: c.tip || null, 'aria-sort': (c.menu?.some(one => one[0] === state.sort.id) || c.sort === state.sort.id) ? (state.sort.desc ? 'descending' : 'ascending') : null },
        headCell(c)))));
      nodes.clear(); body.replaceChildren();
    }
    function sortBy(id) {
      state.sort = state.sort.id !== id ? { id, desc: true } : state.sort.desc ? { id, desc: false } : { id: 'time', desc: true };
      drawHead(); draw();
    }
    // 表头一个词：点一下排序；Tokens 和用时能按几样排，点开小菜单。
    function headCell(c) {
      const way = () => E.icon(state.sort.desc ? 'down' : 'up');
      if (c.sort) return h('button.rq-sort', { type: 'button', class: state.sort.id === c.sort ? 'on' : '', 'data-key': 'sort-' + c.id, onclick: () => { sortBy(c.sort); head.querySelector('[data-key="sort-' + c.id + '"]')?.focus(); } }, c.text, state.sort.id === c.sort && c.sort !== 'time' ? way() : null);
      if (!c.menu) return c.text;
      const on = c.menu.find(one => one[0] === state.sort.id);
      return E.menu({ label: '按' + c.text + '排序', key: 'sort-' + c.id, size: 'sm', icon: null, text: [h('span', c.text), on ? [h('small', on[1]), way()] : null],
        items: c.menu.map(([id, text]) => ({ text, hint: state.sort.id === id ? (state.sort.desc ? '从大到小' : '从小到大') : '', onclick: () => sortBy(id) })) });
    }
    function draw() {
      if (loading) { blank.replaceChildren(E.skeleton(10)); return; }
      const source = E.store.get('requests');
      if (broken || !Array.isArray(source)) {
        body.replaceChildren(); nodes.clear(); more.replaceChildren(); stats.replaceChildren(); fresh.classList.add('off');
        blank.replaceChildren(E.empty({ icon: 'warn', title: '读不到请求记录', text: '网关没有回应。', action: E.button({ text: '重试', icon: 'refresh', kind: 'primary', onclick: () => { broken = false; draw(); } }) }));
        return;
      }
      const seen = snapshot || source;
      if (!known) { known = new Set(seen.map(r => r.id)); order = []; }
      countRounds(source);
      const fits = seen.filter(matches);
      let shown = sorted(fits.filter(r => known.has(r.id)));
      // 按别的列排序时也不让行自己挪：已经在表里的保持原来的先后，点表头或放进新请求时才重排。
      if (state.sort.id !== 'time') { const at = new Map(order.map((id, i) => [id, i])); shown = shown.sort((x, y) => (at.get(x.id) ?? 1e9) - (at.get(y.id) ?? 1e9)); }
      order = shown.map(r => r.id);
      const waiting = source.filter(r => !known.has(r.id) && matches(r)).length, running = (state.session ? fits : seen).filter(r => r.state === 'run').length;
      now = shown;
      fresh.classList.toggle('off', !waiting || (state.auto && !busy()));
      fresh.replaceChildren(E.icon('up'), waiting + ' 条新请求');
      runs.replaceChildren(h('button.rq-runs', { type: 'button', class: running ? '' : 'idle', title: state.session ? null : '只看进行中', onclick: () => { if (!state.session) toggle('state', 'run'); } }, running ? E.spinner() : null, running + ' 进行中'));
      drawStats(state.session ? fits : shown); wipe.hidden = !active().length && !state.q; drawTalk(fits);
      const want = shown.slice(0, state.limit), ids = new Set(want.map(r => r.id));
      for (const [id, one] of nodes) if (!ids.has(id)) { one.tr.remove(); nodes.delete(id); }
      let before = body.firstChild;
      const mark = JSON.stringify(state.filter);
      want.forEach(r => {
        let one = nodes.get(r.id);
        const round = rounds.get(r.id), sign = JSON.stringify(r) + mark + state.session + round?.n + round?.note;
        if (!one) { one = { tr: h('tr', { tabindex: -1, 'aria-label': r.model + ' ' + fmt.time(r.at), dataset: { id: r.id } }) }; nodes.set(r.id, one); }
        if (one.sign !== sign) { one.sign = sign; one.tr.classList.toggle('rq-running', r.state === 'run'); one.tr.replaceChildren(...cols.map(c => { const td = h('td', { class: (c.right ? 'rq-right' : '') + ' rq-c-' + c.id }, h('div.rq-cell', c.cell(r))); return GO[c.id] ? goes(c.id, r, td, c.full?.(r)) : td; })); }
        if (one.tr !== before) body.insertBefore(one.tr, before); else before = before.nextSibling;
      });
      const target = nodes.get(focusId)?.tr || body.firstChild;
      for (const { tr } of nodes.values()) tr.tabIndex = tr === target ? 0 : -1;
      blank.replaceChildren(shown.length ? '' : active().length || state.q ? E.empty({ icon: 'search', title: '没有符合条件的请求', text: '换个条件，或把时间放宽。', action: E.button({ text: '清除筛选', onclick: clear }) })
        : E.empty({ icon: 'requests', title: seen.length ? '这段时间没有请求' : '还没有请求', text: '客户端发来的请求会出现在这里。', action: seen.length ? E.button({ text: '看 30 天', onclick: () => { state.range = 'month'; range.set('month'); draw(); } }) : E.button({ text: '去添加渠道', icon: 'plus', onclick: () => E.go('add') }) }));
      more.replaceChildren(shown.length > want.length ? E.button({ text: '再显示 ' + Math.min(PAGE, shown.length - want.length) + ' 条（共 ' + fmt.num(shown.length) + '）', kind: 'ghost', onclick: () => { state.limit += PAGE; draw(); } }) : shown.length ? h('span.dim', state.range === 'week' || state.range === 'month' ? '原型只带最近 ' + shown.length + ' 条' : '共 ' + fmt.num(shown.length) + ' 条') : '');
    }
    // 整格都能点。格子里自己有去处的（×2、错误）优先。
    body.addEventListener('click', event => {
      const tr = event.target.closest('tr'), hit = event.target.closest('[data-go]'); if (!tr) return;
      page?.unpeek(0); focusId = tr.dataset.id;
      if (hit?.dataset.go === 'session') { drawer?.close(); if (state.session) page?.all(); else page?.session(E.store.get('requests.' + tr.dataset.id).session); return; }
      if (hit?.dataset.go === 'filter') { drawer?.close(); const [dim, ...value] = hit.dataset.lit.split(':'); return toggle(dim, value.join(':')); }
      open(tr.dataset.id, hit?.dataset.go, hit?.dataset.lit);
    });
    let over = '';
    body.addEventListener('pointerover', event => {
      const td = event.pointerType === 'mouse' ? event.target.closest('td[data-at]') : null, name = td ? td.parentNode.dataset.id + '/' + td.dataset.at : ''; if (name === over) return;
      over = name; page?.unpeek();
      const r = td && E.store.get('requests.' + td.parentNode.dataset.id), draws = r && !drawer && PEEK[td.dataset.at]?.(r);
      if (draws) page?.peek(td, r, draws);
    });
    body.addEventListener('pointerleave', () => { over = ''; page?.unpeek(); });
    body.addEventListener('keydown', event => {
      const tr = event.target.closest('tr'); if (!tr || event.target !== tr) return;
      const next = { ArrowDown: tr.nextSibling, ArrowUp: tr.previousSibling, Home: body.firstChild, End: body.lastChild }[event.key];
      if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); open(tr.dataset.id, 'top', 'time'); }
      else if (next) { event.preventDefault(); tr.tabIndex = -1; next.tabIndex = 0; focusId = next.dataset.id; next.focus(); }
    });

    const range = E.segmented({ label: '时间范围', value: state.range, options: RANGES.map(([id, text]) => ({ value: id, text })), onchange: id => { state.range = id; state.limit = PAGE; draw(); } });
    page = {
      seen: true, filtered, focus: id => { focusId = id; nodes.get(id)?.tr.focus({ preventScroll: true }); }, ids: () => now.map(r => r.id),
      // 进一个会话、回到全部：同一页里换内容，地址跟着变，浏览器后退也能回来，回来时还停在原处。
      follow,
      session(id) { history.pushState(history.state, '', E.link('requests', 'session', id)); state.pushed = true; follow(); },
      all() { if (state.pushed) history.back(); else { history.replaceState(history.state, '', '#/requests'); follow(); } },
      // 抽屉正开着的那一行在表里也标出来。
      picked(reveal) { for (const [id, { tr }] of nodes) { const on = Boolean(drawer) && id === shownId; tr.classList.toggle('rq-picked', on); if (on && reveal) tr.scrollIntoView({ block: 'nearest' }); } },
      peek(anchor, r, draws) { clearTimeout(timer); timer = setTimeout(() => { peeking?.close();
        const box = h('div.rq-peek', { onmouseenter: () => clearTimeout(timer), onmouseleave: () => page?.unpeek() }, h('div.rq-l', E.provider(provider(r)), h('b.cut.grow', r.model)), draws(r));
        peeking = E.pop(anchor, box, { label: '明细' }); }, 260); },
      unpeek(wait = 160) { clearTimeout(timer); const end = () => { if (!peeking) return; peeking.close(); peeking = null; draw(); }; if (wait) timer = setTimeout(end, wait); else end(); },
    };
    root.append(E.header({ title: '请求', left: runs, actions: [narrow.matches ? null : fresh, narrow.matches ? null : range, auto] }),
      h('div.page.rq-page', narrow.matches ? range : null, stats, h('div.rq-bar', h('div.rq-search', search), narrow.matches ? fresh : null, toggler, pickers, wipe), talk, h('div.card.rq-box', scroll)));
    drawHead(); draw();
    const wait = loading && setTimeout(() => { loading = false; draw(); }, 260);
    let wide = scroll.clientWidth;
    const observer = new ResizeObserver(() => { if (scroll.clientWidth !== wide) { wide = scroll.clientWidth; drawHead(); draw(); } });
    observer.observe(scroll);
    const off = E.store.subscribe('requests', () => { if (!broken) draw(); });
    let beat = 0;
    const tick = setInterval(() => {
      if (state.auto) root.querySelectorAll('.rq-table [data-tick]').forEach(node => { node.replaceChildren(sec(Date.now() - Number(node.dataset.tick))); });
      document.querySelectorAll('.rq-drawer [data-tick]').forEach(node => { const ms = Date.now() - Number(node.dataset.tick); node.replaceChildren(node.dataset.plain ? secs(ms) : sec(ms)); });
      beat++;
      if (state.auto && beat % 20 === 0 && !busy() && rows().some(r => !known?.has(r.id))) { known = null; draw(); } // 新请求每 2 秒放一批
    }, 100);
    const demo = !seeded ? seed() : null;
    E.live.start();
    if (params?.length === 1 && dim !== 'error') open(dim);
    return () => { off(); removeEventListener('keydown', leave); narrow.removeEventListener('change', resized); demo?.(); observer.disconnect(); clearInterval(tick); clearTimeout(wait); clearTimeout(timer); peeking?.close(); E.live.stop(); const old = drawer; drawer = null; old?.close(); page = { seen: true }; };
  },
});
