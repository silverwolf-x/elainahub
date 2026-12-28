
const { h } = E;
const RANGES = { today: 1, '7': 7, '30': 30, all: 0 };
const METRICS = { cost: ['花费', E.fmt.money, 'money'], count: ['请求', E.fmt.num, 'count'], tokens: ['Token', E.fmt.tokens, 'tokens'] };
const num = (kind, v, opts) => E.amount(kind, v, opts);
const DIMS = [['model', '模型'], ['channel', '渠道'], ['account', '账号'], ['client', '客户端'], ['key', '接入密钥']];
// 色盲安全色
const TONES = ['#0072B2', '#E69F00', '#007a5a', '#CC79A7', '#56B4E9', '#c4c4cc'];
const st = { day: null, range: '30', metric: 'cost', dim: 'model', off: new Set(), q: '', sort: { id: 'cost', desc: true }, all: false, loading: false, failed: false, pulls: 0, order: new Map(), top: new Map(), axis: new Map() };

const sum = (list, get) => list.reduce((a, b) => a + (get(b) || 0), 0);
const rand = n => { const x = Math.sin(n * 91.7) * 43758.5; return x - Math.floor(x); };
// 看板只认一份明细行：卡片、趋势、排行和热力图都从它相加，数字才对得上。
const FIELDS = ['count', 'errors', 'cost', 'input', 'output', 'cacheRead', 'firstSum', 'firstN', 'speedSum', 'speedN'];
const add = (into, row) => { for (const f of FIELDS) into[f] = (into[f] || 0) + row[f]; return into; };
const total = rows => rows.reduce(add, Object.fromEntries(FIELDS.map(f => [f, 0])));
function toRow(r) {
  const speed = E.data.speed(r);
  return { channel: r.channel, account: r.account, key: r.key, client: r.client, model: r.model, protocol: r.protocol, hour: new Date(r.at).getHours(),
    count: 1, errors: r.state === 'error' ? 1 : 0, cost: r.cost?.total || 0, input: E.data.inputTotal(r) || 0, output: r.tokens?.output || 0, cacheRead: r.tokens?.cacheRead || 0,
    firstSum: r.firstMs || 0, firstN: r.firstMs == null ? 0 : 1, speedSum: speed || 0, speedN: speed == null ? 0 : 1 };
}
const day = (at, date, rows) => ({ at, date, rows, ...total(rows) });
// 时间 O(天数 × 组数)，请求没变就用上次的结果。原型只有今天的请求，更早的日子按比例造。
let memo = null;
function history() {
  const days = E.store.get('days') || [], requests = E.store.get('requests') || [];
  if (!days.length) return [];
  if (memo?.days === days && memo.requests === requests) return memo.out;
  const rows = requests.filter(r => r.state !== 'run').map(toRow);
  const sets = new Map();
  for (const r of rows) { const id = [r.channel, r.account, r.key, r.client, r.model, r.protocol].join('|'); if (!sets.has(id)) sets.set(id, { ...r }); else add(sets.get(id), r); }
  const today = days[days.length - 1];
  const scaled = (k, salt) => [...sets.values()].map((g, i) => {
    const f = k * (.4 + rand(salt * 131 + i) * 1.2), count = Math.round(g.count * f), share = count / g.count;
    return { ...g, count, errors: Math.min(count, Math.round(g.errors * f)), cost: g.cost * share, input: Math.round(g.input * share), output: Math.round(g.output * share), cacheRead: Math.round(g.cacheRead * share),
      firstSum: g.firstSum * share, firstN: g.firstN * share, speedSum: g.speedSum * share, speedN: g.speedN * share };
  }).filter(r => r.count);
  const past = days.slice(0, -1).map((d, i) => day(d.at, d.date, scaled(today.count ? d.count / today.count : 0, i + 1)));
  const first = days[0].at, older = [];
  for (let i = 341; i >= 1; i--) { const at = first - i * 864e5; older.push(day(at, E.fmt.date(at), scaled(rand(i) < .12 ? 0 : (1 - i / 420) * (.35 + rand(i + 7)), 500 + i))); }
  const out = [...older, ...past, day(today.at, today.date, rows)];
  memo = { days, requests, out };
  return out;
}
const tokensOf = d => d.input + d.output; // input 已含缓存，和 E.data.stats 一致
const valueOf = (d, metric) => metric === 'cost' ? d.cost : metric === 'count' ? d.count : tokensOf(d);
// 今天按小时分。
const hours = d => Array.from({ length: d.at === (E.store.get('days') || []).at(-1)?.at ? new Date().getHours() + 1 : 24 }, (_, i) => day(d.at, String(i).padStart(2, '0') + ':00', d.rows.filter(r => r.hour === i)));
function period() {
  const all = history();
  const n = RANGES[st.range] || all.length;
  const at = st.day == null ? -1 : all.findIndex(d => d.at === st.day);
  const days = at < 0 ? all.slice(-n) : [all[at]];
  const prev = at >= 0 ? all.slice(Math.max(0, at - 1), at) : st.range === 'all' ? [] : all.slice(-2 * n, -n);
  return { all, days, prev, buckets: (at >= 0 || st.range === 'today') && days.length ? hours(days[0]) : days };
}
const totals = days => {
  const t = total(days.flatMap(d => d.rows));
  t.tokens = t.input + t.output;
  t.cacheRate = t.input ? t.cacheRead / t.input * 100 : null;
  t.okRate = t.count ? (1 - t.errors / t.count) * 100 : null;
  t.firstMs = t.firstN ? t.firstSum / t.firstN : null;
  t.speed = t.speedN ? t.speedSum / t.speedN : null;
  return t;
};
const byModel = rows => rows.reduce((out, r) => { out[r.model] = (out[r.model] || 0) + valueOf(r, st.metric); return out; }, {});
function series(days) {
  const by = byModel(days.flatMap(d => d.rows));
  // 图例的成员和颜色按时间范围定一次，之后数字变化不换位。
  const key = st.range + st.day + st.metric;
  if (!st.top.has(key)) st.top.set(key, Object.keys(by).sort((a, b) => by[b] - by[a]).slice(0, 5));
  const fixed = st.top.get(key), names = [...fixed, ...Object.keys(by).filter(m => !fixed.includes(m))];
  const top = fixed.map((m, i) => ({ id: m, name: m, tone: TONES[i], models: [m] }));
  if (names.length > 5) top.push({ id: '*', name: '其他 ' + (names.length - 5) + ' 个', tone: TONES[5], models: names.slice(5) });
  return top;
}

// 悬停提示：图和热力图共用。
function floating(host) {
  const tip = h('div.bd-tip', { role: 'status', hidden: true });
  host.append(tip);
  return {
    show(target, nodes) {
      tip.replaceChildren(...nodes);
      tip.hidden = false;
      const a = target.getBoundingClientRect(), b = host.getBoundingClientRect();
      let x = a.right - b.left + 8;
      if (x + tip.offsetWidth > b.width) x = a.left - b.left - tip.offsetWidth - 8;
      tip.style.left = Math.max(0, Math.min(x, b.width - tip.offsetWidth)) + 'px';
      tip.style.top = Math.max(0, a.top - b.top) + 'px';
    },
    hide() { tip.hidden = true; },
  };
}
function arrows(event, list, i, step = 1) {
  const move = { ArrowLeft: -step, ArrowRight: step, ArrowUp: step > 1 ? -1 : 0, ArrowDown: step > 1 ? 1 : 0 }[event.key];
  if (event.key === 'Escape') return event.target.blur();
  if (!move) return;
  event.preventDefault();
  const next = list[i + move];
  if (next) { event.target.setAttribute('tabindex', '-1'); next.setAttribute('tabindex', '0'); next.focus(); }
}

function spark(values) {
  const max = Math.max(...values, 1e-9), min = Math.min(...values, max);
  const list = values.length > 1 ? values : [values[0] || 0, values[0] || 0];
  const pts = list.map((v, i) => (i / (list.length - 1) * 100).toFixed(1) + ',' + (22 - (max > min ? (v - min) / (max - min) : .5) * 18).toFixed(1)).join(' ');
  return h('svg.bd-spark', { viewBox: '0 0 100 24', preserveAspectRatio: 'none', 'aria-hidden': 'true' }, h('polyline', { points: pts }));
}
function delta(now, before, points) {
  if (now == null || !before) return null;
  const v = points ? now - before : (now - before) / before * 100;
  return h('span.bd-delta', { title: '和上一个同样长的时段比' }, num('change', v, { points, int: 0 }));
}
// 今天（或今天里的某个小时）进请求页；更早的某一天就在看板里只看那天。
function openDay(at, redraw) {
  const today = (E.store.get('days') || []).at(-1)?.at;
  if (at === today) return E.go('requests');
  st.day = at;
  redraw();
  document.getElementById('main').scrollTop = 0;
}
const jump = (text, tip, ...to) => h('button.bd-go', { type: 'button', title: tip, onclick: () => E.go('requests', ...to) }, text);
function cards(p) {
  const t = totals(p.days), b = p.prev.length ? totals(p.prev) : {};
  const s = E.data.stats(E.store.get('requests') || []);
  const card = (icon, name, value, change, sub, values) => h('div.bd-card', h('div.bd-cardtop', E.icon(icon), h('span.grow', name), change), h('b', value), spark(values), h('div.sub.cut', sub));
  return h('div.bd-cards',
    card('cost', '花费', num('money', t.cost, { int: 0 }), delta(t.cost, b.cost), s.unpriced ? jump([E.icon('warn'), ' ' + s.unpriced + ' 个请求无价格'], '看无价格的请求', 'price', 'none') : '官方价', p.buckets.map(d => d.cost)),
    card('requests', '请求', num('count', t.count, { int: 0 }), delta(t.count, b.count), jump('失败 ' + E.fmt.num(t.errors), '看失败的请求', 'state', 'error'), p.buckets.map(d => d.count)),
    card('output', 'Token', num('tokens', t.tokens, { int: 0 }), delta(t.tokens, b.tokens), '↑ ' + E.fmt.tokens(t.input) + '  ↓ ' + E.fmt.tokens(t.output), p.buckets.map(tokensOf)),
    card('cache', '缓存率', num('percent', t.cacheRate, { int: 0 }), delta(t.cacheRate, b.cacheRate, true), E.fmt.tokens(t.cacheRead) + ' 命中', p.buckets.map(d => d.cacheRead / (d.input || 1))),
    card('ok', '成功率', num('percent', t.okRate, { int: 0 }), delta(t.okRate, b.okRate, true), jump(E.fmt.num(t.errors) + ' 失败', '看失败的请求', 'state', 'error'), p.buckets.map(d => d.count ? 1 - d.errors / d.count : 1)),
    card('firstToken', '首字', num('time', t.firstMs, { int: 0 }), null, E.fmt.speed(t.speed) || '—', p.buckets.map(d => d.firstN ? d.firstSum / d.firstN : 0)));
}

function chart(p, redraw) {
  const list = series(p.days);
  const [, , kind] = METRICS[st.metric];
  const fmt = METRICS[st.metric][1];
  const rows = p.buckets.map(d => {
    const by = byModel(d.rows);
    const parts = list.map(s => ({ s, v: st.off.has(s.id) ? 0 : sum(s.models, m => by[m]) }));
    return { d, parts, total: sum(parts, x => x.v) };
  });
  // 纵轴取整数刻度。
  const peak = Math.max(...rows.map(r => r.total), 1e-9), unit = 10 ** Math.floor(Math.log10(peak / 4));
  let step = [1, 1.25, 1.5, 2, 2.5, 3, 4, 5, 6, 7.5, 8, 10].map(k => k * unit).find(k => (st.metric === 'cost' || Number.isInteger(k)) && k * 4 >= peak * 1.03) ?? 10 * unit;
  // 纵轴只在装不下、或峰值掉到一半以下时才换。
  const axisKey = st.range + st.day + st.metric, held = st.axis.get(axisKey);
  if (held && held * 4 >= peak && peak > held * 2) step = held; else st.axis.set(axisKey, step);
  const max = step * 4;
  const tick = v => num(kind, v, { col: 'bd-axis-' + st.metric });
  const box = h('div.bd-chart');
  const tip = floating(box);
  const bars = rows.map((r, i) => {
    const show = () => tip.show(bars[i], [h('div.bd-tiprow', h('b.grow', r.d.date), h('b', num(kind, r.total))),
      ...r.parts.filter(x => x.v > 0).map(x => h('div.bd-tiprow', h('i', { style: 'background:' + x.s.tone }), h('span.grow.cut', x.s.name), h('span', num(kind, x.v))))]);
    return h('button.bd-bar', { type: 'button', tabindex: i === rows.length - 1 ? '0' : '-1', 'data-key': 'bar' + i, 'aria-label': r.d.date + ' ' + METRICS[st.metric][0] + ' ' + (fmt(r.total) || '0') + '，点开看这一天',
      onmouseenter: show, onfocus: show, onmouseleave: tip.hide, onblur: tip.hide, onkeydown: e => arrows(e, bars, i), onclick: () => openDay(r.d.at, redraw) },
      h('span.bd-stack', { style: 'height:' + (r.total / max * 100) + '%' }, r.parts.map(x => x.v > 0 && h('i', { title: '隐藏 ' + x.s.name, style: 'flex:' + x.v / r.total + ';background:' + x.s.tone, onclick: e => { e.stopPropagation(); st.off.add(x.s.id); redraw(); } }))));
  });
  const every = Math.max(1, Math.ceil(rows.length / 7));
  box.append(
    h('div.bd-plot', h('div.bd-axis', [4, 3, 2, 1, 0].map(k => h('span', tick(peak > 1e-8 ? step * k : 0)))), h('div.bd-bars', { role: 'group', 'aria-label': '趋势图，左右键移动' }, bars)),
    h('div.bd-x', rows.map((r, i) => h('span', (rows.length - 1 - i) % every === 0 && r.d.date))),
    h('div.bd-legend', list.map(s => h('button.bd-leg', { type: 'button', 'data-key': 'leg' + s.id, 'aria-pressed': String(!st.off.has(s.id)), title: '显示或隐藏', onclick: () => { st.off.has(s.id) ? st.off.delete(s.id) : st.off.add(s.id); redraw(); } },
      h('i', { style: 'background:' + s.tone }), h('span.cut', s.name)))),
    ...(list.every(s => st.off.has(s.id)) ? [h('div.sub', '全部隐藏了，点图例显示。')] : []));
  return box;
}

const QROW = 68, QROWS = 5; // 和 board.css 的 .bd-acc / .bd-qlist 高度一致
function quota() {
  const see = (c, a) => E.go('channels', c.id, 'accounts', a.id);
  const rows = [];
  for (const c of E.store.get('channels') || []) for (const a of c.accounts || []) if (a.auth !== 'apikey' && a.auth !== 'none') rows.push({ c, a });
  const line = (name, pct, at) => h('div.bd-q', h('span.sub', name), E.bar(pct, pct >= 100 ? 'red' : pct >= 80 ? 'yel' : ''), h('span', num('percent', pct, { col: 'bd-quota' })), h('span.sub', { title: '重置时间' }, num('until', at || null)));
  const more = h('div.bd-qmore.sub');
  const count = top => { const left = rows.length - QROWS - Math.round(top / QROW); more.textContent = left > 0 ? '向下滚动，还有 ' + left + ' 个' : '共 ' + rows.length + ' 个，已到底'; };
  count(0);
  return h('div.card.bd-quota', h('div.hd', h('b.grow', '额度'), E.tip(h('span.sub', { tabindex: '0', 'aria-label': '说明' }, E.icon('info')), '上游报的已用额度')),
    h('div.bd-qlist', { onscroll: e => count(e.target.scrollTop) }, rows.length ? rows.map(({ c, a }) => h('button.bd-acc', { type: 'button', title: '看这个账号', onclick: () => see(c, a) },
      h('div.bd-accname', E.provider(c.provider), h('span.cut', a.name)),
      a.quota ? [line('5h', a.quota.h5, a.quota.h5At), line('7d', a.quota.d7, a.quota.d7At)] : h('div.sub', '上游不提供额度'))) : E.empty({ icon: 'account', title: '还没有订阅账号', action: E.button({ text: '去添加', onclick: () => E.go('add') }) })), rows.length > QROWS && more);
}
// 排行：和卡片用同一批行。名次和花费的环比都和上一个同样长的时段比。
function rankRows(p) {
  const group = days => {
    const sets = new Map();
    for (const d of days) for (const r of d.rows) {
      const id = String(st.dim === 'account' ? r.channel + '/' + r.account : r[st.dim]);
      if (!sets.has(id)) sets.set(id, { id, first: r, protocols: new Set(), sum: {} });
      const g = sets.get(id); g.protocols.add(r.protocol); add(g.sum, r);
    }
    return [...sets.values()].sort((a, b) => b.sum.cost - a.sum.cost || b.sum.count - a.sum.count);
  };
  const before = new Map(group(p.prev).map((g, i) => [g.id, { rank: i + 1, cost: g.sum.cost }]));
  const colors = new Map(series(p.days).filter(s => s.id !== '*').map(s => [s.id, s.tone]));
  // 名次定下后不随实时数字换行，切换范围、维度或点刷新才重排。
  const key = st.range + st.day + st.dim, now = group(p.days);
  const seen = st.order.get(key) || new Map();
  st.order.set(key, seen);
  for (const g of now) if (!seen.has(g.id)) seen.set(g.id, { at: seen.size, sum: g.sum });
  now.sort((a, b) => seen.get(a.id).at - seen.get(b.id).at);
  return now.map(({ id, first, protocols, sum: s }, i) => {
    const frozen = seen.get(id).sum;
    let name = id, provider = null;
    const go = () => E.go('requests', st.dim, id);
    const bad = (E.store.get('requests') || []).filter(r => r.state === 'error' && String(st.dim === 'account' ? r.channel + '/' + r.account : r[st.dim]) === id).sort((a, b) => a.at - b.at).pop();
    const channel = st.dim === 'channel' || st.dim === 'account' ? E.data.channel(first.channel) : null;
    if (st.dim === 'model') provider = E.data.model(id)?.provider;
    if (channel) { provider = channel.provider; name = st.dim === 'channel' ? channel.name : E.data.account(first.channel, first.account)?.name || id; }
    if (st.dim === 'key') name = E.store.get('keys.' + id)?.name || '已删除密钥';
    const old = before.get(id), tokens = s.input + s.output;
    return { id, name, provider, go, bad, rank: i + 1, fixed: { cost: frozen.cost, count: frozen.count, tokens: frozen.input + frozen.output, cacheRate: frozen.input ? frozen.cacheRead / frozen.input : 0, okRate: frozen.count ? 1 - frozen.errors / frozen.count : 0, firstMs: frozen.firstN ? frozen.firstSum / frozen.firstN : 0, speed: frozen.speedN ? frozen.speedSum / frozen.speedN : 0 }, move: old ? old.rank - i - 1 : null, delta: old?.cost ? (s.cost - old.cost) / old.cost * 100 : null, color: st.dim === 'model' ? colors.get(id) || '#c4c4cc' : null,
      cost: st.dim === 'model' && !E.data.model(id)?.price ? null : s.cost, count: s.count, tokens, cacheRate: s.input ? s.cacheRead / s.input * 100 : null,
      okRate: s.count ? (1 - s.errors / s.count) * 100 : null, firstMs: s.firstN ? s.firstSum / s.firstN : null, speed: s.speedN ? s.speedSum / s.speedN : null, protocols: [...protocols] };
  });
}
// 接口的四个固定位置，点哪个就按哪个接口筛。
function faces(list) {
  const node = E.protocols(list, true);
  const all = ['chat', 'responses', 'messages', 'gemini'];
  [...node.children].forEach((slot, i) => {
    if (!list.includes(all[i])) return;
    const run = e => { e.stopPropagation(); e.preventDefault(); E.go('requests', 'protocol', all[i]); };
    slot.classList.add('bd-go');
    Object.assign(slot, { tabIndex: 0, title: '只看这个接口的请求', onclick: run, onkeydown: e => { if (e.key === 'Enter') run(e); } });
    slot.setAttribute('role', 'button');
  });
  return node;
}
function ranking(p) {
  const host = h('div.bd-rankbody');
  const draw = () => {
    const rows = rankRows(p);
    const total = totals(p.days).cost || 1;
    const found = rows.filter(r => r.name.toLowerCase().includes(st.q.trim().toLowerCase()));
    const col = (id, text, render, width, narrow) => ({ id, text, align: 'right', width, narrow, value: r => r.fixed[id] ?? r[id] ?? -Infinity, render });
    host.replaceChildren(E.table({
      label: '排行', rows: found, key: r => r.id, onrow: r => r.go(), sort: st.sort,
      empty: st.q ? '没有名字含“' + st.q + '”的项' : '这段时间没有请求',
      columns: [
        { id: 'rank', text: '#', width: 66, value: r => -r.rank, render: r => h('span.bd-rank', h('b', r.rank), h('span.sub', { title: '名次变化' }, num('change', r.move || null, { digits: 0, unit: '', col: 'bd-move' }))) },
        { id: 'name', text: DIMS.find(d => d[0] === st.dim)[1], value: r => r.name, render: r => h('span.bd-name', { title: r.name }, st.dim === 'client' ? E.client(r.name) : [r.color && h('i.bd-dot', { style: 'background:' + r.color }), r.provider && E.provider(r.provider), h('span.cut', r.name)]) },
        { id: 'protocols', text: '接口', narrow: false, render: r => faces(r.protocols) },
        col('cost', '花费', r => r.cost == null ? E.pill({ text: '无价格', tone: 'yel' }) : h('div.bd-cost', h('div.row', h('span.sub.grow', num('percent', r.cost / total * 100, { col: 'bd-share' })), h('span.num', num('money', r.cost, { col: 'bd-cost' }))), E.bar(r.cost / total * 100, 'blue')), 170),
        col('delta', '环比', r => h('span.sub', { title: '花费和上一个同样长的时段比' }, num('change', r.delta, { col: 'bd-delta' })), 84, false),
        col('count', '请求', r => num('count', r.count)),
        col('tokens', 'Token', r => num('tokens', r.tokens), null, false),
        col('cacheRate', '缓存率', r => h('span', { class: E.level.cache(r.cacheRate) }, num('percent', r.cacheRate)), null, false),
        col('okRate', '成功率', r => h('button.bd-go.bd-fill', { type: 'button', title: r.bad ? '打开最近一次失败' : '看这些请求', onclick: e => { e.stopPropagation(); r.bad ? E.go('requests', r.bad.id) : r.go(); } }, num('percent', r.okRate)), null, false),
        col('firstMs', '首字', r => h('span', { class: E.level.firstToken(r.firstMs) }, num('time', r.firstMs)), null, false),
        col('speed', 'tok/s', r => h('span', { class: E.level.speed(r.speed) }, num('count', r.speed, { int: 3 })), null, false),
      ],
    }));
  };
  draw();
  return h('div.card', h('div.hd.bd-rankhd', h('b', '排行'),
    E.segmented({ value: st.dim, label: '排行维度', options: DIMS.map(([value, text]) => ({ value, text })), onchange: v => { st.dim = v; draw(); } }),
    h('span.grow'),
    E.input({ value: st.q, icon: 'search', label: '按名称筛选', placeholder: '名称', clear: true, width: 180, oninput: v => { st.q = String(v ?? ''); draw(); }, onchange: v => { st.q = String(v ?? ''); draw(); } })), host);
}

function heatmap(p, redraw) {
  const fmt = METRICS[st.metric][1];
  const days = p.all.slice(-371);
  const max = Math.max(...days.map(d => valueOf(d, st.metric)), 1e-9);
  const lead = days.length ? (new Date(days[0].at).getDay() + 6) % 7 : 0;
  const box = h('div.bd-heatbox');
  const tip = floating(box);
  const cells = days.map((d, i) => {
    const v = valueOf(d, st.metric);
    const show = () => tip.show(cells[i], [h('b', d.date), ...[['花费', 'money', d.cost], ['请求', 'count', d.count], ['Token', 'tokens', tokensOf(d)]].map(([name, k, value]) => h('div.bd-tiprow', h('span.grow', name), num(k, value)))]);
    return h('button.bd-cell.l' + (v ? Math.ceil(v / max * 4) : 0), { type: 'button', tabindex: i === days.length - 1 ? '0' : '-1', 'data-key': 'cell' + i, 'aria-label': d.date + ' ' + (fmt(v) || '0'),
      onmouseenter: show, onfocus: show, onmouseleave: tip.hide, onblur: tip.hide, onkeydown: e => arrows(e, cells, i, 7), onclick: () => openDay(d.at, redraw) });
  });
  const scroll = h('div.bd-scroll', h('div.bd-heat', { role: 'group', 'aria-label': '每日' + METRICS[st.metric][0] + '，方向键移动' }, Array.from({ length: lead }, () => h('span')), cells));
  box.append(scroll);
  requestAnimationFrame(() => { scroll.scrollLeft = scroll.scrollWidth; });
  return h('div.card', h('div.hd', h('b.grow', '每日' + METRICS[st.metric][0]), h('span.bd-scale', '少', [0, 1, 2, 3, 4].map(n => h('i.bd-cell.l' + n)), '多')), box);
}

function problems() {
  const list = [];
  for (const c of E.store.get('channels') || []) for (const a of c.accounts || []) if (a.state === 'invalid' || a.state === 'expired') list.push({ c, a });
  if (!list.length) return h('div.bd-alerts', h('span.sub', E.icon('ok'), ' 没有异常'));
  return h('div.bd-alerts', h('span.red', E.icon('warn', '需要处理的账号')), list.map(({ c, a }) => h('button.bd-alert', { type: 'button', title: '看这个账号', onclick: () => E.go('channels', c.id, 'accounts', a.id) }, E.provider(c.provider), h('span.cut', a.name), E.state(a))));
}

E.page({
  id: 'board', title: '看板', icon: 'board', nav: true, order: 1,
  render(root) {
    const body = h('div.page.bd-page');
    let timer = 0;
    const draw = () => {
      if (!body.isConnected && body.childNodes.length) return;
      if (st.loading) return body.replaceChildren(E.skeleton(8));
      if (st.failed) return body.replaceChildren(E.empty({ icon: 'warn', title: '统计读取失败', text: '网关没有响应', action: E.button({ text: '重试', icon: 'retry', kind: 'primary', onclick: () => { st.failed = false; load(); } }) }));
      const focus = document.activeElement?.dataset?.key;
      const p = period();
      if (!p.days.length) return body.replaceChildren(E.empty({ icon: 'board', title: '还没有请求', action: E.button({ text: '添加渠道', kind: 'primary', onclick: () => E.go('add') }) }));
      body.replaceChildren(...[problems(), cards(p), h('div.bd-mid', h('div.card', h('div.hd', h('b.grow', '趋势'),
        E.segmented({ value: st.metric, label: '趋势指标', options: Object.entries(METRICS).map(([value, m]) => ({ value, text: m[0] })), onchange: v => { st.metric = v; draw(); } })), chart(p, draw)), quota()), ranking(p), heatmap(p, draw)].filter(Boolean));
      if (st.day != null) body.prepend(h('button.bd-alert.bd-day', { type: 'button', title: '回到时间范围', onclick: () => { st.day = null; draw(); } }, '只看 ' + p.days[0].date, E.icon('close')));
      if (focus) body.querySelector('[data-key="' + CSS.escape(focus) + '"]')?.focus({ preventScroll: true });
    };
    const load = () => { st.loading = true; draw(); clearTimeout(timer); timer = setTimeout(() => { st.loading = false; draw(); }, 350); };
    root.append(E.header({ title: '看板', actions: [
      E.segmented({ value: st.range, label: '时间范围', options: [{ value: 'today', text: '今天' }, { value: '7', text: '7 天' }, { value: '30', text: '30 天' }, { value: 'all', text: '全部' }], onchange: v => { st.range = v; st.day = null; draw(); } }),
      E.iconButton({ icon: 'refresh', label: '刷新', onclick: () => { st.order.clear(); st.top.clear(); st.axis.clear(); st.failed = ++st.pulls % 3 === 0; load(); } }),
    ] }), body);
    draw();
    const offs = ['days', 'channels'].map(path => E.store.subscribe(path, () => draw()));
    // 请求数据每秒整体刷新一次。
    let dirty = false;
    offs.push(E.store.subscribe('requests', () => { dirty = true; }));
    const beat = setInterval(() => { if (dirty) { dirty = false; const scroll = body.querySelector('.bd-rankbody .table'), q = body.querySelector('.bd-qlist'), at = [scroll?.scrollTop, q?.scrollTop]; draw(); const s2 = body.querySelector('.bd-rankbody .table'), q2 = body.querySelector('.bd-qlist'); if (s2) s2.scrollTop = at[0]; if (q2) q2.scrollTop = at[1]; } }, 1000);
    return () => { clearTimeout(timer); clearInterval(beat); offs.forEach(off => off()); };
  },
});
