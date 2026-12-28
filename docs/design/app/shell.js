// 原型的外壳：建元素、图标、路由、数据、控件、固定标记。用法见 CONTRACT.md。
const E = window.E = (() => {
const E = {};

// ---- 建元素 ----
const SVG = new Set('svg path g rect line circle ellipse polyline polygon text tspan defs linearGradient stop clipPath title'.split(' '));
const DIRECT = new Set(['value', 'checked', 'disabled', 'indeterminate', 'selected', 'open', 'htmlFor']);
const plain = one => one !== null && typeof one === 'object' && Object.getPrototypeOf(one) === Object.prototype;
function put(node, children) {
  for (const child of children.flat(Infinity)) if (child !== null && child !== undefined && child !== false && child !== true) node.append(child);
}
function h(spec, ...rest) {
  const [tag, ...classes] = spec.split('.');
  const svg = SVG.has(tag);
  const node = svg ? document.createElementNS('http://www.w3.org/2000/svg', tag) : document.createElement(tag || 'div');
  const props = plain(rest[0]) ? rest.shift() : {};
  classes.push(...[props.class].flat().filter(Boolean).flatMap(one => String(one).split(' ').filter(Boolean)));
  if (classes.length) node.setAttribute('class', classes.join(' '));
  if (tag === 'button' && !props.type) node.type = 'button';
  put(node, rest);
  for (const [name, value] of Object.entries(props)) {
    if (name === 'class' || value === undefined || value === null) continue;
    if (name.startsWith('on')) {
      if (value) node.addEventListener(name.slice(2).toLowerCase(), value);
    } else if (name === 'style' && plain(value)) for (const [key, one] of Object.entries(value)) node.style.setProperty(key.replace(/[A-Z]/g, c => '-' + c.toLowerCase()), one);
    else if (name === 'dataset') Object.assign(node.dataset, value);
    else if (!svg && DIRECT.has(name)) node[name] = value;
    else if (value === false && !name.startsWith('aria-')) continue;
    else node.setAttribute(name, value === true && !name.startsWith('aria-') ? '' : value);
  }
  return node;
}
E.h = h;

// ---- 图标：一个意思一个 ----
const O = 'M8 2a6 6 0 1 0 0 12A6 6 0 0 0 8 2';
const ICONS = {
  sessions: 'M2.5 3h11v8H7l-3 2.5V11H2.5zM5 5.8h6M5 8.2h4',
  board: 'M2 13.5h12M4 11V7M8 11V3M12 11V5.5', requests: 'M2.5 5h10M10 2.5 12.5 5 10 7.5M13.5 11h-10M6 8.5 3.5 11 6 13.5', channels: 'M3 2.5h10v4H3zM3 9.5h10v4H3zM5.5 4.5h.01M5.5 11.5h.01',
  models: 'M8 1.8 13.5 5v6L8 14.2 2.5 11V5zM2.5 5 8 8.2 13.5 5M8 8.2v6', plugins: 'M6 2v3M10 2v3M4 5h8v3a4 4 0 0 1-8 0zM8 12v2.5', tray: 'M2 3h12v10H2zM2 10h12M10.5 11.5h1', settings: 'M2 4.5h7M12 4.5h2M10.5 3v3M2 11.5h2M7 11.5h7M5.5 10v3',
  plus: 'M8 3v10M3 8h10', close: 'M4 4l8 8M12 4l-8 8', check: 'M3 8.5 6.5 12 13 4.5', edit: 'M3 13l.6-2.8L10.8 3 13 5.2 5.8 12.4z', copy: 'M5.5 5.5h8v8h-8zM10.5 5.5v-3h-8v8h3', trash: 'M2.5 4.5h11M6 4.5v-2h4v2M4 4.5l.6 9h6.8l.6-9',
  undo: 'M5.5 3 2.5 6l3 3M2.5 6H10a3.5 3.5 0 0 1 0 7H7', play: 'M5 3l7.5 5L5 13z', pause: 'M5.5 3.5v9M10.5 3.5v9', refresh: 'M13 8a5 5 0 1 1-1.5-3.5M13 2.5v3h-3', search: 'M7 2.5a4.5 4.5 0 1 1 0 9 4.5 4.5 0 0 1 0-9M10.5 10.5l3 3',
  more: 'M3.5 8h.01M8 8h.01M12.5 8h.01', grip: 'M6 3.5h.01M10 3.5h.01M6 8h.01M10 8h.01M6 12.5h.01M10 12.5h.01', eye: 'M1.5 8S4 3.5 8 3.5 14.5 8 14.5 8 12 12.5 8 12.5 1.5 8 1.5 8M8 6a2 2 0 1 1 0 4 2 2 0 0 1 0-4', eyeoff: 'M1.5 8S4 3.5 8 3.5 14.5 8 14.5 8 12 12.5 8 12.5 1.5 8 1.5 8M3 13 13 3',
  external: 'M9 2.5h4.5V7M13.5 2.5 7.5 8.5M11.5 9v4.5h-9v-9H7', import: 'M8 2v8M4.8 7 8 10.2 11.2 7M2.5 11v2.5h11V11', export: 'M8 10.5v-8M4.8 5.5 8 2.3l3.2 3.2M2.5 11v2.5h11V11',
  up: 'M3 10l5-5 5 5', down: 'M3 6l5 5 5-5', next: 'M6 3l5 5-5 5', back: 'M10 3 5 8l5 5',
  input: 'M8 13V3M4 7l4-4 4 4', output: 'M8 3v10M4 9l4 4 4-4', cache: 'M2.5 3h11v3h-11zM3.5 6v7h9V6M6.5 8.7h3', cacheWrite: 'M7 3.5H3v9.5h9.5V9M11.6 2.4l2 2L8.6 9.4l-2.6.6.6-2.6z', reasoning: 'M6 13.8h4M8 2a4.3 4.3 0 0 0-2.5 7.8v1.7h5V9.8A4.3 4.3 0 0 0 8 2',
  cost: O + 'M9.8 6c-.3-.7-1-1-1.8-1-1 0-1.8.5-1.8 1.4 0 2 3.7 1.1 3.7 3.1 0 .9-.8 1.5-1.9 1.5-.9 0-1.6-.4-1.9-1.1M8 4v8', balance: 'M2.5 4.5h11v8h-11zM2.5 7h11M10.5 10h.5', ratio: 'M4 4l8 8M12 4l-8 8M2 14h12', quota: O + 'M8 2v6l4.2 4.2', speed: 'M2.9 12.2a6 6 0 1 1 10.2 0M8 9.8l2.7-3.4', firstToken: 'M9 1.8 3.5 9H8l-1 5.2L12.5 7H8z', duration: 'M8 4a5 5 0 1 0 0 10A5 5 0 0 0 8 4M6.5 1.8h3M8 6.5V9',
  account: 'M8 2.5a2.7 2.7 0 1 1 0 5.4 2.7 2.7 0 0 1 0-5.4M3 13.5c.3-2.6 2.2-4 5-4s4.700 1.400 5 4', key: 'M5.500 7a3.200 3.200 0 1 0 0 6.400 3.200 3.200 0 0 0 0-6.400M8 8l5.500-5.500M11.500 4.500l2 2', login: 'M9 2.500h4.500v11H9M2.500 8H10M7 5l3 3-3 3', address: O + 'M2 8h12M8 2c3 3.500 3 8.500 0 12M8 2c-3 3.500-3 8.500 0 12', proxy: 'M8 2.500v3M3.500 13v-3h9v3M8 5.500V10M6.300 2.500h3.400M2.300 13h2.400M11.300 13h2.400',
  session: 'M5.500 2.500h5M6.500 2.500v4L4.500 9h7l-2-2.500v-4M8 9v5', priority: 'M7 4h6.500M7 8h5M7 12h3.500M3.500 3v10M1.800 11.200l1.700 1.800 1.700-1.800', rotation: 'M3 7a5 5 0 0 1 8.500-2.500L13 6M13 2.500V6H9.500M13 9a5 5 0 0 1-8.500 2.500L3 10M3 13.500V10h3.500', tag: 'M2.500 2.500h5.200l6 6-5.200 5.200-6-6zM5.300 5.300h.01', headers: 'M6 2.500c-2 0-1.500 2-1.500 3S4 8 2.500 8C4 8 4.500 9.500 4.500 10.500s-.5 3 1.500 3M10 2.500c2 0 1.500 2 1.500 3S12 8 13.500 8c-1.500 0-2 1.500-2 2.500s.5 3-1.500 3', client: 'M2.500 3h11v8h-11zM6 13.500h4', site: 'M2.500 7.500 8 2.800l5.500 4.700M4 6.500v7h8v-7M6.800 13.500V10h2.400v3.500', time: O + 'M8 4.800V8l2.200 1.500',
  stream: 'M1.500 6c1.600-2 2.700-2 4.300 0s2.700 2 4.300 0 2.700-2 4.400 0M1.500 10.500c1.600-2 2.700-2 4.300 0s2.700 2 4.300 0 2.700-2 4.400 0', sync: 'M4 2h5.500L12 4.500V14H4zM6 7.500h4M6 10.200h4', ws: 'M4.500 5.500 2 8l2.500 2.500M11.500 5.500 14 8l-2.500 2.500M2.500 8h11',
  fingerprint: 'M4 12c1-2 .7-3.500.8-4.500a3.200 3.200 0 0 1 6.400 0c0 2 0 4-.8 6M8 7.500c0 2.500-.3 4.500-1.500 6.300M2.700 9.500C2.800 5 4 2.300 8 2.300S13.300 5 13.300 8.500c0 1.300 0 2.300-.3 3.500', hidden: 'M4 2h8v3M12 8v1M12 12v2H4v-2M4 9V8M4 5V2M6.500 8h3', test: 'M6 2h4M6.800 2v4L3.400 12.400c-.4.8 0 1.600.9 1.600h7.400c.9 0 1.300-.8.9-1.600L9.200 6V2',
  ok: O + 'M5.400 8.200l1.800 1.800 3.400-3.700', bad: O + 'M6 6l4 4M10 6l-4 4', cancel: O + 'M3.800 3.800l8.400 8.400', spin: 'M8 2a6 6 0 1 1-6 6', warn: 'M8 2.500 14 13H2zM8 6.500v3M8 11.300h.01', info: O + 'M8 7.300v3.500M8 5h.01', retry: 'M3 3.500v5h9.500M9.500 5.500l3 3-3 3',
  disk: 'M2.5 9.5 4.5 3h7l2 6.5M2.5 9.5h11V13h-11zM10.5 11.3h.01', folder: 'M2 4h4.2l1.5 1.8H14V13H2z', link: 'M6.5 9.5l3-3M7.5 4.5l1.3-1.3a2.8 2.8 0 0 1 4 4l-1.3 1.3M8.5 11.500l-1.300 1.300a2.800 2.800 0 0 1-4-4l1.300-1.300', phone: 'M4.500 1.800h7v12.400h-7zM7 12h2', file: 'M4 2h5.500L12 4.500V14H4zM9.500 2v2.500H12', log: 'M3 3.500h10M3 6.500h7M3 9.500h10M3 12.500h6',
  power: 'M8 2v6M4.500 4.500a5 5 0 1 0 7 0', sun: 'M8 5.200a2.800 2.800 0 1 1 0 5.600 2.800 2.800 0 0 1 0-5.600M8 1.500v1M8 13.500v1M1.500 8h1M13.500 8h1M3.400 3.400l.7.7M11.900 11.900l.7.7M3.400 12.600l.7-.7M11.900 4.100l.7-.7', moon: 'M13.200 9.600A5.600 5.600 0 1 1 6.400 2.800a4.500 4.500 0 0 0 6.800 6.800z', star: 'M8 2l1.800 3.900 4.200.5-3.100 2.900.8 4.200L8 11.400l-3.700 2.100.8-4.200L2 6.400l4.200-.5z', update: 'M8 11V2.500M4.500 6 8 2.500 11.500 6M3 13.500h10', autostart: 'M2.500 3h11v8h-11zM7 5l2.500 2L7 9zM5.500 13.500h5',
};
ICONS.ratio = 'M4.200 6l3.600 4M7.800 6l-3.600 4M10.500 5.500 12 4.500v7M2 2h12M2 14h12';
function icon(name, label) {
  if (!Object.hasOwn(ICONS, name)) console.error('没有这个图标：' + name);
  return h('svg.icon', { viewBox: '0 0 16 16', class: name === 'spin' && 'spin', ...(label ? { role: 'img', 'aria-label': label } : { 'aria-hidden': 'true' }) }, h('path', { d: ICONS[name] || ICONS.info }));
}
E.icon = icon;
E.icons = Object.keys(ICONS);

// ---- 数字 ----
const none = value => value === null || value === undefined || Number.isNaN(value);
const pad = value => String(value).padStart(2, '0');
const span = ms => {
  const s = Math.max(0, Math.round(ms / 1000));
  return s < 60 ? s + ' 秒' : s < 3600 ? Math.floor(s / 60) + ' 分钟' : s < 86400 ? Math.floor(s / 3600) + ' 小时' : Math.floor(s / 86400) + ' 天';
};
const fmt = E.fmt = {
  num: v => none(v) ? '—' : Math.round(v).toLocaleString('en-US'),
  money: v => none(v) ? '—' : v === 0 ? '$0' : v < 0.0001 ? '<$0.0001' : '$' + (v >= 1000 ? v.toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 }) : v >= 1 ? v.toFixed(2) : v >= 0.1 ? v.toFixed(3) : v.toFixed(4)),
  tokens(v) {
    if (none(v)) return '—';
    for (const [size, unit] of [[1e9, 'B'], [1e6, 'M'], [1e3, 'K']]) if (v >= size * 0.9995) {
      const n = v / size;
      return (n >= 100 ? n.toFixed(0) : n >= 10 ? n.toFixed(1) : n.toFixed(2)) + unit;
    }
    return String(Math.round(v));
  },
  price: v => none(v) ? '—' : '$' + (v !== 0 && v < 0.1 ? String(+v.toFixed(4)) : v.toFixed(2)) + '/M',
  ms: v => none(v) ? '—' : v < 1000 ? Math.round(v) + ' ms' : v < 60000 ? (v / 1000).toFixed(1) + ' s' : Math.floor(v / 60000) + 'm' + pad(Math.floor(v % 60000 / 1000)) + 's',
  percent: v => none(v) ? '—' : (v === 0 || v === 100 ? v : v.toFixed(1)) + '%',
  speed: v => none(v) ? '—' : Math.round(v) + ' t/s',
  ago: at => none(at) ? '—' : Date.now() - at < 5000 ? '刚刚' : span(Date.now() - at) + '前',
  until: at => none(at) ? '—' : at <= Date.now() ? '已到' : span(at - Date.now()) + '后',
  time: at => { const d = new Date(at); return [d.getHours(), d.getMinutes(), d.getSeconds()].map(pad).join(':'); },
  date: at => { const d = new Date(at); return pad(d.getMonth() + 1) + '-' + pad(d.getDate()); },
  mask: text => !text ? '—' : text.length < 9 ? '••••' : (/^[a-z]+[-_]/i.exec(text)?.[0].slice(0, 8) || '') + '••••' + text.slice(-4),
};
// 竖排数字用：符号 | 整数（右对齐）| 小数（左对齐，位数固定）| 单位（定宽）。时间 O(1)。
// kind: money price tokens count time percent change ratio；opts: digits、int（整数槽字符数，0 = 不占位）、unit、points。
// 传 col（列名）时整数槽按这一列见过的最宽值定宽：宽度是根元素上的变量，变宽时整列一起动，换页才清空。
const slots = new Map();
const CH = { ',': .42, '<': 1.3, ' ': .5 };
const BLANK = String.fromCharCode(8203);
E.slot = (col, text) => {
  const need = [...text].reduce((sum, one) => sum + (CH[one] ?? 1), 0), name = '--w-' + col;
  if (need > (slots.get(name) || 0)) { slots.set(name, need); document.documentElement.style.setProperty(name, need + 'ch'); }
  return 'width:var(' + name + ')';
};
E.slot.reset = () => { for (const name of slots.keys()) document.documentElement.style.removeProperty(name); slots.clear(); };
const WIDE = { money: 6, price: 3, tokens: 3, count: 6, time: 3, percent: 3, change: 3, ratio: 2, until: 2 };
E.amount = (kind, value, opts = {}) => {
  const money = kind === 'money' || kind === 'price';
  if (kind === 'until') {
    const s = none(value) ? 0 : Math.max(0, Math.round((value - Date.now()) / 1000));
    const [n, name] = s < 60 ? [s, '秒'] : s < 3600 ? [Math.floor(s / 60), '分钟'] : s < 86400 ? [Math.floor(s / 3600), '小时'] : [Math.floor(s / 86400), '天'];
    return h('span.amt', { role: 'img', 'aria-label': none(value) ? '—' : fmt.until(value) },
      h('i.a-i', { style: 'width:' + (opts.int ?? WIDE.until) + 'ch', 'aria-hidden': 'true' }, none(value) ? '—' : String(n)),
      h('i.a-u', { style: 'width:4.6em', 'aria-hidden': 'true' }, none(value) ? '' : ' ' + name + '后'));
  }
  const digits = opts.digits ?? { money: 2, price: 4, tokens: 1, count: 0, time: 2, percent: 1, change: 1, ratio: 2 }[kind];
  let sign = opts.sign ?? (money ? '$' : kind === 'ratio' ? '×' : ''), unit = opts.unit ?? (kind === 'time' ? 's' : kind === 'percent' ? '%' : kind === 'change' ? (opts.points ? 'pt' : '%') : '');
  let int = '', frac = '', said = '—';
  const signW = money || kind === 'ratio' ? 1.1 : kind === 'change' ? 1.9 : 0;
  const unitW = opts.unit !== undefined ? (opts.unit ? opts.unit.length + .8 : 0) : { tokens: 1.9, time: 1.7, percent: 1.7, change: opts.points ? 2.2 : 1.7 }[kind] || 0;
  if (!none(value)) {
    let n = kind === 'time' ? value / 1000 : kind === 'change' ? Math.abs(value) : value, less = '';
    if (kind === 'tokens') {
      unit = '';
      for (const [size, name] of [[1e9, 'B'], [1e6, 'M'], [1e3, 'K']]) if (value >= size * 0.99995) { n = value / size; unit = name; break; }
    }
    if (kind === 'change') sign = value >= 0 ? '▲' : '▼';
    const least = 10 ** -digits;
    if (money && n > 0 && n < least) { n = least; less = '<'; }
    const text = n.toLocaleString('en-US', kind === 'tokens' && !unit ? { maximumFractionDigits: 0 } : { minimumFractionDigits: digits, maximumFractionDigits: digits });
    const dot = text.indexOf('.');
    int = less + (dot < 0 ? text : text.slice(0, dot));
    frac = dot < 0 ? '' : text.slice(dot);
    if (opts.trim) while (frac.length > 3 && frac.endsWith('0')) frac = frac.slice(0, -1);
    said = (kind === 'change' ? (value >= 0 ? '涨 ' : '跌 ') : less + sign) + text + unit;
  } else { sign = ''; unit = ''; }
  // 空槽也放一个零宽字符，否则没有基线，整个数会飘高。没有值时画一条短线，在数字的中线上。
  const part = (name, text, width) => h('i.' + name, { style: !width ? null : typeof width === 'string' ? width : 'width:' + width + 'ch', 'aria-hidden': 'true' }, text || BLANK);
  const wide = opts.col ? E.slot(opts.col, int || '0') : opts.int ?? WIDE[kind];
  const gap = none(value) ? '.a-n' : '';
  return h('span.amt', { role: 'img', 'aria-label': said },
    signW ? part('a-s', sign, signW) : null, part('a-i' + (digits ? '' : gap), int, wide),
    digits ? part('a-f' + gap, frac, digits + .45) : null, unitW ? part('a-u' + (kind === 'time' || opts.unit ? '.a-g' : ''), unit, unitW) : null);
};
// 分档照 AxonHub 默认值：缓存率 50/80/90/95，首字 3/5/10/20 秒，速度 10/20/60/100。
const TIERS = ['red', 'yel', '', 'blue', 'grn'];
const tier = (v, cuts) => none(v) ? '' : TIERS[cuts.filter(cut => v >= cut).length];
E.level = {
  cache: v => tier(v, [50, 80, 90, 95]),
  speed: v => tier(v, [10, 20, 60, 100]),
  firstToken: ms => none(ms) ? '' : ms <= 3000 ? 'grn' : ms <= 5000 ? 'blue' : ms <= 10000 ? '' : ms <= 20000 ? 'yel' : 'red',
};

// ---- 数据 ----
E.store = (() => {
  let state = {}, first = {}, changed = new Set(), waiting = false;
  const subs = new Set();
  const step = (node, part) => Array.isArray(node) ? node.find(one => String(one.id) === part) : node?.[part];
  const get = path => !path ? state : String(path).split('.').reduce(step, state);
  const touch = path => {
    changed.add(String(path));
    if (waiting) return;
    waiting = true;
    queueMicrotask(() => {
      const paths = [...changed];
      changed = new Set();
      waiting = false;
      for (const sub of [...subs]) if (sub.paths.some(want => paths.some(path => !path || !want || path === want || path.startsWith(want + '.') || want.startsWith(path + '.')))) sub.work();
    });
  };
  const place = path => { const at = path.lastIndexOf('.'); return [at < 0 ? state : get(path.slice(0, at)), path.slice(at + 1)]; };
  const replace = (path, value) => {
    const [parent, name] = place(path);
    if (parent === undefined) throw new Error('没有这条数据：' + path);
    if (Array.isArray(parent)) parent[parent.findIndex(one => String(one.id) === name)] = value;
    else parent[name] = value;
  };
  function update(path, next) {
    path = String(path);
    const now = get(path);
    if (typeof next === 'function') {
      const before = structuredClone(now);
      const result = next(now);
      if (result !== undefined && result !== now) replace(path, result);
      touch(path);
      return () => { replace(path, before); touch(path); };
    }
    if (plain(next) && plain(now)) {
      const before = Object.fromEntries(Object.keys(next).map(key => [key, structuredClone(now[key])]));
      Object.assign(now, next);
      touch(path);
      return () => { const target = get(path); if (target) { Object.assign(target, before); touch(path); } };
    }
    const before = structuredClone(now);
    replace(path, next);
    touch(path);
    return () => { replace(path, before); touch(path); };
  }
  function insert(path, item, index) {
    const list = get(path);
    list.splice(index ?? list.length, 0, item);
    touch(path);
    return () => { const now = get(path), at = now.indexOf(item); if (at >= 0) { now.splice(at, 1); touch(path); } };
  }
  function remove(path, id) {
    const list = get(path), at = list.findIndex(one => String(one.id) === String(id));
    if (at < 0) return () => {};
    const [item] = list.splice(at, 1);
    touch(path);
    return () => { get(path).splice(at, 0, item); touch(path); };
  }
  return {
    get, update, insert, remove,
    subscribe(paths, work) { const sub = { paths: [paths].flat().map(one => one || ''), work }; subs.add(sub); return () => subs.delete(sub); },
    init(value) { first = structuredClone(value); state = value; touch(''); },
    reset() { state = structuredClone(first); touch(''); },
  };
})();

// 重画时留住焦点、光标和没提交的字。靠 id 或 data-key 认同一个元素。
const nameOf = node => node?.id ? '#' + CSS.escape(node.id) : node?.dataset?.key ? '[data-key="' + CSS.escape(node.dataset.key) + '"]' : '';
function hold(root, work) {
  const now = document.activeElement, name = root.contains(now) ? nameOf(now) : '';
  const typing = name && now.matches('input:not([type=checkbox]),textarea') ? [now.value, now.selectionStart, now.selectionEnd] : null;
  const scrolls = [...root.querySelectorAll('[data-scroll]')].map(node => [node.dataset.scroll, node.scrollTop, node.scrollLeft]);
  work();
  for (const [key, top, left] of scrolls) { const node = root.querySelector('[data-scroll="' + CSS.escape(key) + '"]'); if (node) { node.scrollTop = top; node.scrollLeft = left; } }
  const next = name && root.querySelector(name);
  if (!next || next === document.activeElement) return;
  next.focus({ preventScroll: true });
  if (typing) { next.value = typing[0]; if (typing[1] !== null) next.setSelectionRange(typing[1], typing[2]); }
}
E.view = (paths, render) => {
  const node = h('div.view');
  let seen = false;
  const draw = () => {
    if (node.isConnected) seen = true;
    else if (seen) return off();
    const next = render();
    hold(node, () => { node.replaceChildren(); put(node, [next]); });
  };
  const off = E.store.subscribe(paths, draw);
  draw();
  return node;
};

// ---- 路由 ----
const pages = new Map();
const main = h('main#main'.replace('#main', ''), { id: 'main', tabindex: '-1' });
const nav = h('nav.side', { 'aria-label': '主导航' });
let here = { id: '', params: [] }, clean = null, started = false, visit = 0;
const places = new Map();
E.page = page => {
  const old = pages.get(page.id);
  pages.set(page.id, { nav: true, ...old, blank: false, ...page });
  if (started) { drawNav(); if (here.id === page.id) E.refresh(); }
};
E.link = (...parts) => '#/' + parts.map(encodeURIComponent).join('/');
E.go = (...parts) => { location.hash = E.link(...parts); };
E.route = () => ({ id: here.id, params: [...here.params] });
function drawNav() {
  const list = [...pages.values()].filter(page => page.nav).sort((a, b) => a.order - b.order);
  hold(nav, () => nav.replaceChildren(
    h('a.logo', { href: '#/board', 'aria-label': 'elainahub 首页' }, h('i', 'e'), h('span', 'elainahub')),
    ...list.map(page => h('a.link', { href: E.link(page.id), 'data-key': 'nav-' + page.id, 'aria-current': here.id === page.id ? 'page' : null }, icon(page.icon), h('span.long', page.title), h('span.short', page.short || page.title))),
    h('div.foot', h('span.dim', 'v' + (E.store.get('settings.version') || '0.1.1')), E.iconButton({ icon: dark() ? 'sun' : 'moon', label: dark() ? '换成浅色' : '换成深色', size: 'sm', key: 'theme', onclick: () => E.theme(dark() ? 'light' : 'dark') }))));
}
function draw() {
  const page = pages.get(here.id);
  try { clean?.(); } catch (error) { console.error(error); }
  clean = null;
  main.replaceChildren();
  document.title = page.title + ' · elainahub';
  try {
    if (E.slot.page !== page.id) { E.slot.page = page.id; E.slot.reset(); }
    const result = page.render(main, [...here.params]);
    if (typeof result === 'function') clean = result;
    else if (result instanceof Node && !result.isConnected) main.append(result);
  } catch (error) {
    console.error(error);
    main.replaceChildren(E.header({ title: page.title }), E.empty({ icon: 'warn', title: '这一页出错了', text: error.message }));
  }
}
E.refresh = () => { const top = main.scrollTop; hold(main, draw); main.scrollTop = top; };
function follow() {
  const parts = location.hash.replace(/^#\/?/, '').split('/').filter(Boolean).map(part => { try { return decodeURIComponent(part); } catch { return part; } });
  if (!pages.has(parts[0])) { location.replace(E.link('board')); return; }
  if (here.id === parts[0] && pages.get(here.id).follow?.(parts.slice(1))) { here.params = parts.slice(1); return; } // 页面自己换内容，不整页重画
  for (const one of [...overlays].reverse()) one.close();
  const mine = history.state?.visit || ++visit + '-' + Date.now();
  if (!history.state?.visit) history.replaceState({ visit: mine }, '');
  const back = places.get(mine);
  here = { id: parts[0], params: parts.slice(1), visit: mine };
  drawNav();
  hold(main, draw);
  main.scrollTop = back || 0;
  if (document.activeElement === document.body) main.focus({ preventScroll: true });
}
main.addEventListener('scroll', () => places.set(here.visit, main.scrollTop), { passive: true });
const night = matchMedia('(prefers-color-scheme: dark)');
let theme = 'auto';
const dark = () => theme === 'auto' ? night.matches : theme === 'dark';
E.theme = next => {
  if (!next) return theme;
  theme = next;
  if (next === 'auto') delete document.documentElement.dataset.theme;
  else document.documentElement.dataset.theme = next;
  if (E.store.get('settings')) E.store.update('settings', { theme: next });
  drawNav();
};
night.addEventListener('change', () => started && drawNav());

// ---- 浮层 ----
const overlays = [];
const uid = (n => prefix => prefix + '-' + ++n)(0);
const hostOf = node => node?.closest('[popover],dialog') || document.body;
const FOCUS = 'button:not([disabled]),a[href],input:not([disabled]),textarea:not([disabled]),[tabindex="0"]';
function position(node, anchor, wide) {
  const a = anchor.getBoundingClientRect(), gap = 5, edge = 8;
  if (wide) node.style.minWidth = a.width + 'px';
  const w = node.offsetWidth, below = innerHeight - a.bottom - gap - edge, above = a.top - gap - edge;
  const need = node.scrollHeight + 2, up = need > below && above > below;
  node.style.maxHeight = Math.max(120, up ? above : below) + 'px';
  const tall = node.offsetHeight;
  node.style.top = Math.max(edge, up ? a.top - gap - tall : a.bottom + gap) + 'px';
  node.style.left = Math.max(edge, Math.min(a.right - w > edge && a.left + w > innerWidth - edge ? a.right - w : a.left, innerWidth - w - edge)) + 'px';
}
// 点锚点时浮层会先被浏览器关掉，再收到 click。记下来，免得又打开。
const closedBy = new WeakMap();
function popup(anchor, node, { wide, focus, onclose } = {}) {
  if (performance.now() - (closedBy.get(anchor) ?? -1e9) < 250) { closedBy.delete(anchor); return null; }
  node.popover = 'auto';
  node.classList.add('popup');
  hostOf(anchor).append(node);
  node.showPopover();
  position(node, anchor, wide);
  anchor.setAttribute('aria-expanded', 'true');
  let pointer = false;
  const down = event => { pointer = anchor.contains(event.target); };
  const away = event => { if (!node.contains(event.target)) close(); };
  addEventListener('pointerdown', down, true);
  addEventListener('scroll', away, true);
  addEventListener('resize', close);
  const one = { close };
  overlays.push(one);
  let live = true;
  function close() { if (live && node.matches(':popover-open')) node.hidePopover(); else end(); }
  function end() {
    if (!live) return;
    live = false;
    removeEventListener('pointerdown', down, true);
    removeEventListener('scroll', away, true);
    removeEventListener('resize', close);
    overlays.splice(overlays.indexOf(one), 1);
    if (pointer) closedBy.set(anchor, performance.now());
    anchor.setAttribute('aria-expanded', 'false');
    const inside = node.contains(document.activeElement) || document.activeElement === document.body;
    node.remove();
    if (inside && anchor.isConnected) anchor.focus({ preventScroll: true });
    onclose?.();
  }
  node.addEventListener('beforetoggle', event => { if (event.newState === 'closed') end(); });
  (focus ? focus() : node.querySelector(FOCUS))?.focus({ preventScroll: true });
  return one;
}
E.pop = (anchor, content, { label = '' } = {}) => popup(anchor, h('div.pop', { role: 'dialog', 'aria-label': label, tabindex: '-1' }, content), {});

const tipBox = h('div.tip', { role: 'tooltip', popover: 'manual' });
let tipFor = null, tipTimer = 0;
function hideTip() {
  clearTimeout(tipTimer);
  tipFor = null;
  if (tipBox.isConnected && tipBox.matches(':popover-open')) tipBox.hidePopover();
}
function showTip(node, wait) {
  if (node === tipFor) return;
  hideTip();
  if (!node) return;
  tipFor = node;
  tipTimer = setTimeout(() => {
    if (!node.isConnected) return;
    tipBox.textContent = node.dataset.tip;
    hostOf(node).append(tipBox);
    tipBox.showPopover();
    const a = node.getBoundingClientRect(), b = tipBox.getBoundingClientRect();
    tipBox.style.left = Math.max(6, Math.min(a.left + a.width / 2 - b.width / 2, innerWidth - b.width - 6)) + 'px';
    tipBox.style.top = (a.top - b.height - 6 < 6 ? a.bottom + 6 : a.top - b.height - 6) + 'px';
  }, wait);
}
addEventListener('pointerover', event => event.pointerType !== 'touch' && showTip(event.target.closest?.('[data-tip]'), 250));
addEventListener('focusin', event => { const node = event.target.closest?.('[data-tip]'); if (node?.matches(':focus-visible')) showTip(node, 0); else hideTip(); });
addEventListener('pointerdown', hideTip, true);
addEventListener('keydown', event => event.key === 'Escape' && hideTip(), true);
addEventListener('scroll', hideTip, true);
E.tip = (node, text) => {
  if (text) { node.dataset.tip = text; if (node.getAttribute('aria-label') !== text) node.setAttribute('aria-description', text); }
  return node;
};

function modal(kind, { title, body, foot, width, modeless, onclose }) {
  const id = uid('title'), from = document.activeElement, fromName = nameOf(from);
  const bodyNode = h('div.body', { 'data-scroll': id }), footNode = h('div.foot');
  put(bodyNode, [body]);
  put(footNode, [foot]);
  const node = h('dialog.' + kind, { 'aria-labelledby': id, style: width ? { '--w': width + 'px' } : null },
    h('div.head', h('h2', { id }, title), E.iconButton({ icon: 'close', label: '关闭', kind: 'ghost', onclick: () => close() })), bodyNode, foot && footNode);
  const one = { node, body: bodyNode, foot: footNode, close };
  function close() { node.close(); }
  node.addEventListener('close', () => {
    overlays.splice(overlays.indexOf(one), 1);
    moveToasts(node);
    node.remove();
    const back = from?.isConnected ? from : fromName ? document.querySelector(fromName) : null;
    back?.focus({ preventScroll: true });
    onclose?.();
  });
  let press = false;
  node.addEventListener('pointerdown', event => { press = event.target === node; });
  node.addEventListener('click', event => { if (press && event.target === node) close(); });
  document.body.append(node);
  overlays.push(one);
  if (modeless) node.show(); else node.showModal(); // modeless：不挡住后面的页面，Esc 由调用者管
  moveToasts();
  (node.querySelector('[autofocus]') || bodyNode.querySelector('input:not([type=checkbox]),textarea') || bodyNode.querySelector(FOCUS) || footNode.querySelector(FOCUS))?.focus();
  return one;
}
E.dialog = options => modal('dialog', options);
E.drawer = options => modal('drawer', options);

const toasts = h('div.toasts', { popover: 'manual', role: 'status', 'aria-live': 'polite' });
function moveToasts(leaving) {
  if (!toasts.childElementCount) return;
  const host = [...document.querySelectorAll('dialog[open]')].filter(node => node !== leaving).at(-1) || document.body;
  if (toasts.isConnected && toasts.matches(':popover-open')) toasts.hidePopover();
  host.append(toasts);
  toasts.showPopover();
}
E.toast = (text, { undo, tone = '', action } = {}) => {
  let timer;
  const drop = () => { clearTimeout(timer); node.remove(); if (!toasts.childElementCount && toasts.isConnected) { if (toasts.matches(':popover-open')) toasts.hidePopover(); toasts.remove(); } };
  const wait = () => { clearTimeout(timer); timer = setTimeout(drop, undo || action ? 7000 : 3000); };
  const node = h('div.toast', { class: tone, onpointerenter: () => clearTimeout(timer), onpointerleave: wait, onfocusin: () => clearTimeout(timer), onfocusout: wait },
    icon(tone === 'red' ? 'bad' : tone === 'yel' ? 'warn' : 'ok'), h('span', text),
    undo && h('button', { onclick: () => { undo(); drop(); E.say('已撤销'); } }, icon('undo'), '撤销'),
    action && h('button', { onclick: () => { drop(); action.onclick(); } }, action.text));
  while (toasts.childElementCount > 2) toasts.firstChild.remove();
  toasts.append(node);
  moveToasts();
  wait();
  return { close: drop };
};
const voice = h('div.sr', { role: 'status', 'aria-live': 'assertive' });
E.say = text => { voice.textContent = ''; requestAnimationFrame(() => { voice.textContent = text; }); };

// ---- 控件 ----
const withValue = (node, get, set) => { Object.defineProperty(node, 'val', { get, configurable: true }); node.set = set; return node; };
E.spinner = () => icon('spin', '正在进行');
E.button = ({ text, icon: name, kind = '', size = '', disabled = false, busy = false, tip, key, label, onclick, ...props } = {}) => {
  const node = h('button.btn', { class: [kind, size, !text && 'only'], disabled: disabled || busy, 'data-key': key, 'aria-label': label, 'aria-busy': busy ? 'true' : null, ...props, onclick: async event => {
    const result = onclick?.(event);
    if (!(result instanceof Promise)) return;
    const old = node.querySelector('.icon'), wheel = icon('spin');
    node.disabled = true;
    node.setAttribute('aria-busy', 'true');
    if (old) old.replaceWith(wheel); else node.prepend(wheel);
    try { await result; } finally { if (old) wheel.replaceWith(old); else wheel.remove(); node.disabled = disabled; node.removeAttribute('aria-busy'); }
  } }, name && icon(busy ? 'spin' : name), text && h('span', text));
  return tip ? E.tip(node, tip) : node;
};
E.iconButton = ({ label, icon: name, ...rest }) => E.tip(E.button({ kind: 'ghost', ...rest, icon: name, label }), label);
const toggler = (role, look) => ({ on = false, some = false, label, text, disabled, key, onchange } = {}) => {
  const node = h('button.' + look, { role, disabled, 'data-key': key, 'aria-label': text ? null : label, onclick: event => { event.stopPropagation(); some = false; set(!on); onchange?.(on); } }, h('i', look === 'checkbox' && icon('check')), text && h('span', text));
  const set = next => { on = Boolean(next); node.setAttribute('aria-checked', some ? 'mixed' : String(on)); };
  set(on);
  return withValue(node, () => on, set);
};
E.switch = toggler('switch', 'switch');
E.checkbox = toggler('checkbox', 'checkbox');
function choices(look, role, itemRole, mark) {
  return ({ value, options, label, size, key, onchange }) => {
    const node = h('div.' + look, { role, 'aria-label': label, class: size });
    const set = next => { value = next; const known = options.some(one => one.value === value); [...node.children].forEach((child, i) => { const on = options[i].value === value; child.setAttribute(mark, String(on)); child.tabIndex = on || (!known && i === 0) ? 0 : -1; }); };
    const pick = next => { if (next === value) return; set(next); onchange?.(next); };
    put(node, options.map(one => h('button', { role: itemRole, disabled: one.disabled, 'data-key': key && key + '-' + one.value, 'data-tip': one.tip, 'aria-label': one.text ? null : one.label, onclick: () => pick(one.value) }, one.icon && icon(one.icon), one.node, one.text && h('span', one.text), !none(one.count) && h('span.count', one.count))));
    node.addEventListener('keydown', event => {
      const move = { ArrowLeft: -1, ArrowUp: -1, ArrowRight: 1, ArrowDown: 1 }[event.key];
      const list = [...node.children].filter(child => !child.disabled), at = list.indexOf(event.target);
      const next = move ? list[(at + move + list.length) % list.length] : event.key === 'Home' ? list[0] : event.key === 'End' ? list.at(-1) : null;
      if (!next || at < 0) return;
      event.preventDefault();
      next.focus();
      next.click();
    });
    set(value);
    return withValue(node, () => value, set);
  };
}
E.segmented = choices('segmented', 'radiogroup', 'radio', 'aria-checked');
const tablist = choices('tabs', 'tablist', 'tab', 'aria-selected');
E.tabs = ({ value, tabs, label, key, onchange }) => {
  const panel = h('div.panel', { role: 'tabpanel', id: uid('panel') });
  const show = id => { panel.replaceChildren(); put(panel, [tabs.find(one => one.value === id)?.render?.()]); };
  const list = tablist({ value, options: tabs, label, key, onchange: id => { show(id); onchange?.(id); } });
  if (!tabs.some(one => one.render)) return list;
  show(value);
  return withValue(h('div.tabbed', list, panel), () => list.val, id => { list.set(id); show(id); });
};

E.select = ({ value, options, label, placeholder = '请选择', search, multi, width, disabled, key, onchange }) => {
  value = multi ? [...(value || [])] : value;
  const shown = h('span.cut'), id = uid('list');
  const node = h('button.select', { disabled, 'data-key': key, role: 'combobox', 'aria-haspopup': 'listbox', 'aria-expanded': 'false', 'aria-label': label, style: width ? { width: width + 'px' } : null, onclick: () => open(), onkeydown: event => { if (['ArrowDown', 'ArrowUp'].includes(event.key)) { event.preventDefault(); open(); } } }, shown, icon('down'));
  const has = one => multi ? value.includes(one.value) : value === one.value;
  const face = one => [one.icon && icon(one.icon), one.node?.cloneNode(true), one.text && h('span.cut', one.text)];
  const set = next => {
    value = multi ? [...(next || [])] : next;
    const picked = options.filter(has);
    shown.replaceChildren();
    put(shown, picked.length ? [face(picked[0]), picked.length > 1 && h('span.count', '+' + (picked.length - 1))] : [h('span.dim', placeholder)]);
    node.classList.toggle('set', Boolean(multi && picked.length)); // force 传 undefined 会变成来回切换
  };
  function open() {
    let at = Math.max(0, options.findIndex(has)), list = options, typed = '', typedAt = 0;
    const items = h('div.options', { role: 'listbox', id, 'aria-label': label, 'aria-multiselectable': multi ? 'true' : null, tabindex: '-1' });
    const find = (search ?? options.length > 9) && h('input', { type: 'text', placeholder: '搜索', 'aria-label': '搜索' + (label || ''), 'aria-controls': id, oninput: () => { list = options.filter(one => ((one.text || '') + ' ' + (one.hint || '') + ' ' + one.value).toLowerCase().includes(find.value.trim().toLowerCase())); at = 0; fill(); } });
    const focusOn = find || items;
    const aim = next => {
      at = next;
      [...items.querySelectorAll('[role=option]')].forEach((child, i) => { child.classList.toggle('at', i === at); if (i === at) { focusOn.setAttribute('aria-activedescendant', child.id); child.scrollIntoView({ block: 'nearest' }); } });
    };
    const pick = one => {
      if (!one || one.disabled) return;
      if (multi) { set(has(one) ? value.filter(v => v !== one.value) : [...value, one.value]); fill(); onchange?.([...value]); return; }
      const same = has(one);
      set(one.value);
      menu.close();
      if (!same) onchange?.(one.value);
    };
    const fill = () => {
      let group;
      items.replaceChildren();
      put(items, list.length ? list.map((one, i) => [one.group && one.group !== group && h('div.group', group = one.group), h('div.option', { role: 'option', id: id + '-' + i, 'aria-selected': String(has(one)), 'aria-disabled': one.disabled ? 'true' : null, onpointermove: () => at !== i && aim(i), onclick: () => pick(one) }, face(one), one.hint && h('span.hint', one.hint), h('span.mark', has(one) && icon('check')))]) : h('div.group', '没有找到'));
      if (list.length) aim(Math.min(at, list.length - 1));
    };
    const box = h('div.menu', { onkeydown: event => {
      const move = { ArrowDown: at + 1, ArrowUp: at - 1, ...(find ? {} : { Home: 0, End: list.length - 1 }) }[event.key];
      if (move !== undefined && list.length) { event.preventDefault(); aim((move + list.length) % list.length); }
      else if (event.key === 'Enter' || (event.key === ' ' && !find)) { event.preventDefault(); pick(list[at]); }
      else if (event.key === 'Tab') menu.close();
      else if (!find && event.key.length === 1) {
        typed = performance.now() - typedAt < 700 ? typed + event.key : event.key;
        typedAt = performance.now();
        const next = list.findIndex(one => (one.text || String(one.value)).toLowerCase().startsWith(typed.toLowerCase()));
        if (next >= 0) aim(next);
      }
    } }, find && h('div.find', icon('search'), find), items, multi && h('button.clear', { onclick: () => { set([]); fill(); onchange?.([]); } }, '清空'));
    fill();
    const menu = popup(node, box, { wide: true, focus: () => focusOn });
    if (menu) aim(at);
  }
  set(value);
  return withValue(node, () => multi ? [...value] : value, set);
};

E.menu = ({ label, text, icon: name = text ? 'down' : 'more', kind = 'ghost', size, key, items }) => {
  const make = text ? E.button : E.iconButton;
  const node = make({ label, text, icon: name, kind, size, key, 'aria-haspopup': 'menu', 'aria-expanded': 'false', onclick: event => {
    event.stopPropagation();
    const list = (typeof items === 'function' ? items() : items).filter(Boolean);
    const box = h('div.menu', { role: 'menu', 'aria-label': label || text, onkeydown: move => {
      const all = [...box.querySelectorAll('button:not([disabled])')], at = all.indexOf(document.activeElement);
      const next = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: all.length - 1 }[move.key];
      if (move.key === 'Tab') menu.close();
      if (next === undefined) return;
      move.preventDefault();
      all.at(next % all.length)?.focus();
    } }, list.map(one => one === '-' ? h('hr') : h('button.option', { role: 'menuitem', disabled: one.disabled, class: one.danger && 'danger', onclick: () => { menu.close(); one.onclick?.(); } }, one.icon && icon(one.icon), h('span', one.text), one.hint && h('span.hint', one.hint))));
    const menu = popup(node, box, {});
  } });
  return node;
};

E.input = ({ value = '', type = 'text', label, placeholder, icon: name, unit, mono, rows, width, clear, disabled, key, min, max, step, oninput, onchange, ...props } = {}) => {
  const read = () => type === 'number' ? (input.value === '' ? null : Number(input.value)) : input.value;
  const input = h(rows ? 'textarea' : 'input', { type: rows ? null : type, rows, 'aria-label': label, placeholder, disabled, min, max, step, 'data-key': key, spellcheck: 'false', autocomplete: 'off', value: value ?? '', ...props,
    oninput: () => { mark(); oninput?.(read()); }, onchange: () => onchange?.(read()) });
  const wipe = clear && E.iconButton({ icon: 'close', label: '清空', size: 'sm', onclick: () => { input.value = ''; mark(); input.focus(); oninput?.(read()); onchange?.(read()); } });
  const mark = () => { if (wipe) wipe.hidden = !input.value; };
  mark();
  const node = h('div.input', { class: [mono && 'mono', rows && 'tall', disabled && 'off'], style: width ? { width: width + 'px' } : null, onpointerdown: event => { if (event.target !== input && !event.target.closest('button')) { event.preventDefault(); input.focus(); } } }, name && icon(name), input, wipe, unit && h('span.unit', unit));
  node.input = input;
  return withValue(node, read, next => { input.value = next ?? ''; mark(); });
};
E.field = ({ label, help, error, tag, icon: name, control, row }) => {
  const id = uid('field'), wrong = h('div.wrong', { id: id + '-e', role: 'alert' });
  const node = h('div.field', { class: row && 'row2' }, h('div.about', h('div.label', { id }, name && icon(name), label, tag), help && h('div.help', { id: id + '-h' }, help)), h('div.control', control, wrong));
  const target = control?.matches?.('input,textarea,button,[role=radiogroup]') ? control : control?.querySelector?.('input,textarea,button,[role=radiogroup]');
  target?.setAttribute('aria-labelledby', id);
  target?.removeAttribute('aria-label');
  if (help) target?.setAttribute('aria-describedby', id + '-h');
  node.error = text => {
    wrong.replaceChildren(); if (text) wrong.append(icon('warn'), text);
    wrong.hidden = !text;
    node.classList.toggle('bad', Boolean(text));
    if (text) target?.setAttribute('aria-invalid', 'true'); else target?.removeAttribute('aria-invalid');
  };
  node.error(error || '');
  return node;
};
E.copyText = async text => {
  try { await navigator.clipboard.writeText(text); } catch {
    const area = h('textarea.sr', { value: text }), from = document.activeElement;
    hostOf(from).append(area);
    area.select();
    const done = document.execCommand('copy');
    area.remove();
    from?.focus();
    if (!done) { E.toast('浏览器不让复制，请手动选中', { tone: 'yel' }); return false; }
  }
  E.say('已复制');
  return true;
};
E.copy = (text, label = '复制') => {
  let timer;
  const node = E.iconButton({ icon: 'copy', label, size: 'sm', onclick: event => { event.stopPropagation(); E.copyText(typeof text === 'function' ? text() : text).then(done => {
    if (!done) return;
    clearTimeout(timer);
    node.replaceChildren(icon('check'));
    node.classList.add('grn');
    timer = setTimeout(() => { node.replaceChildren(icon('copy')); node.classList.remove('grn'); }, 1400);
  }); } });
  return node;
};
E.secret = ({ value = '', label, onchange, rows, key }) => {
  let open = false;
  const box = E.input({ value: '', label, mono: true, rows, key, readonly: true, onchange: next => { if (!open) return; value = next; onchange?.(next); } });
  const eye = E.iconButton({ icon: 'eye', label: '显示', size: 'sm', onclick: () => { open = !open; show(); } });
  const fill = box.set;
  const show = () => {
    fill(open ? value : value ? fmt.mask(value) : '');
    box.input.readOnly = !(open && onchange);
    box.input.placeholder = value ? '' : '没有';
    eye.replaceChildren(icon(open ? 'eyeoff' : 'eye'));
    eye.dataset.tip = open ? '遮住' : onchange ? '显示并编辑' : '显示';
    eye.setAttribute('aria-label', eye.dataset.tip);
  };
  box.classList.add('secret');
  box.append(eye, E.copy(() => value, '复制'));
  show();
  return withValue(box, () => value, next => { value = next ?? ''; show(); });
};

E.header = ({ title, back, sub, left, actions = [] }) => h('header.top', back && h('a.crumb', { href: back[1], 'data-key': 'crumb' }, back[0]), back && icon('next'), h('h1.cut', title), !none(sub) && h('span.dim', sub), left, h('span.grow'), actions);
E.stat = ({ icon: name, text, value, tone, sub, tip }) => E.tip(h('div.stat', h('div.k', name && icon(name), text), h('div.v', { class: tone }, value), sub && h('div.u', sub)), tip);
E.empty = ({ icon: name = 'info', title, text, action }) => h('div.empty', h('span.mark', icon(name)), h('h2', title), text && h('p', text), action);
E.skeleton = (rows = 3) => h('div.skeleton', { role: 'status' }, h('span.sr', '正在读取'), Array.from({ length: rows }, () => h('i')));
E.bar = (percent, tone = '') => h('span.bar', { class: tone, 'aria-hidden': 'true' }, h('i', { style: { width: Math.max(0, Math.min(100, percent || 0)) + '%' } }));
E.dots = (list, size = 0) => h('span.dots', { role: 'img', 'aria-label': '最近 ' + list.length + ' 次，失败 ' + list.filter(one => !one).length + ' 次' }, Array.from({ length: Math.max(0, size - list.length) }, () => h('i.n')), list.map(one => h('i', { class: !one && 'x' })));

E.table = ({ columns, rows, key = row => row.id, onrow, sort, empty = '没有内容', label, selected, onselect }) => {
  const body = h('tbody'), cache = new Map(), picked = new Set(selected || []);
  const heads = columns.map(one => h('th', { scope: 'col', class: [one.align, one.narrow === false && 'wide'], 'data-tip': one.tip }, one.value ? h('button.sort', { 'data-key': 'sort-' + one.id, onclick: () => { sort = { id: one.id, desc: sort?.id === one.id ? !sort.desc : true }; draw(); } }, one.text) : one.text));
  const all = onselect && E.checkbox({ label: '全选', onchange: on => { for (const row of rows) on ? picked.add(key(row)) : picked.delete(key(row)); cache.clear(); draw(); onselect([...picked]); } });
  const line = row => {
    const id = key(row);
    const node = h('tr', { tabindex: onrow ? '0' : null, 'data-key': 'row-' + id, class: [onrow && 'go', picked.has(id) && 'picked'],
      onclick: event => { if (onrow && !event.target.closest('button,a,input,textarea,[popover]') && !String(getSelection())) onrow(row, node); },
      onkeydown: event => { if (event.target !== node || !onrow) return; if (event.key === 'Enter') onrow(row, node); else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') { event.preventDefault(); (event.key === 'ArrowDown' ? node.nextElementSibling : node.previousElementSibling)?.focus(); } } },
      onselect && h('td.pick', E.checkbox({ on: picked.has(id), label: '选中', key: 'pick-' + id, onchange: on => { on ? picked.add(id) : picked.delete(id); node.classList.toggle('picked', on); mark(); onselect([...picked]); } })),
      columns.map(one => h('td', { class: [one.align, one.class, one.narrow === false && 'wide'] }, one.render ? one.render(row) : row[one.id])));
    return node;
  };
  const mark = () => { if (!all) return; const n = rows.filter(row => picked.has(key(row))).length; all.set(n > 0 && n === rows.length); if (n && n < rows.length) all.setAttribute('aria-checked', 'mixed'); };
  function draw() {
    const by = sort && columns.find(one => one.id === sort.id)?.value;
    const list = by ? [...rows].sort((a, b) => { const x = by(a), y = by(b); return none(x) || none(y) ? none(x) - none(y) : (typeof x === 'string' ? x.localeCompare(y, 'zh') : x - y) * (sort.desc ? -1 : 1); }) : rows;
    heads.forEach((head, i) => { if (columns[i].value) head.setAttribute('aria-sort', sort?.id === columns[i].id ? sort.desc ? 'descending' : 'ascending' : 'none'); });
    const keep = new Set();
    const nodes = list.map(row => {
      const id = key(row), sign = JSON.stringify(row), old = cache.get(id);
      keep.add(id);
      if (old?.sign === sign) return old.node;
      const node = line(row);
      cache.set(id, { sign, node });
      return node;
    });
    for (const id of cache.keys()) if (!keep.has(id)) cache.delete(id);
    hold(body, () => {
      if (!nodes.length) { body.replaceChildren(h('tr.none', h('td', { colspan: columns.length + (onselect ? 1 : 0) }, empty))); return; }
      nodes.forEach((node, i) => { if (body.children[i] !== node) body.insertBefore(node, body.children[i] || null); });
      while (body.children.length > nodes.length) body.lastChild.remove();
    });
    mark();
  }
  const node = h('div.table', { 'data-scroll': label || 'table' }, h('table', { 'aria-label': label }, h('colgroup', onselect && h('col', { style: 'width:40px' }), columns.map(one => h('col', { class: one.narrow === false && 'wide', style: one.width ? 'width:' + one.width + 'px' : null }))), h('thead', h('tr', onselect && h('th.pick', all), heads)), body));
  draw();
  return withValue(node, () => [...picked], next => { rows = next; draw(); });
};

E.sortable = ({ items, key = item => item.id, render, onsort, label, disabled }) => {
  const root = h('div.sortable', { role: 'list', 'aria-label': label });
  let order = [...items];
  const nodes = new Map();
  const place = () => order.forEach((item, i) => { const node = nodes.get(key(item)); if (root.children[i] !== node) root.insertBefore(node, root.children[i] || null); });
  const commit = (item, from) => { const to = order.indexOf(item); if (from === to) return; E.say('移到第 ' + (to + 1) + ' 位，共 ' + order.length + ' 位'); onsort?.([...order], { from, to, item }); };
  const move = (item, to) => { order = order.filter(one => one !== item); order.splice(to, 0, item); place(); };
  for (const [index, item] of items.entries()) {
    const id = key(item);
    const handle = E.iconButton({ icon: 'grip', label: '拖动，或按上下键', size: 'sm', key: 'grip-' + id, disabled, onkeydown: event => {
      const from = order.indexOf(item), to = { ArrowUp: from - 1, ArrowDown: from + 1, Home: 0, End: order.length - 1 }[event.key];
      if (to === undefined) return;
      event.preventDefault();
      if (to < 0 || to >= order.length || to === from) return;
      move(item, to);
      handle.focus();
      commit(item, from);
    }, onpointerdown: event => {
      if (event.button) return;
      event.preventDefault();
      handle.focus({ preventScroll: true });
      handle.setPointerCapture(event.pointerId);
      const node = nodes.get(id), before = [...order], from = order.indexOf(item);
      node.classList.add('dragging');
      const drag = one => {
        const now = order.indexOf(item);
        let to = 0;
        for (const other of order) if (other !== item) { const box = nodes.get(key(other)).getBoundingClientRect(); if (one.clientY > box.top + box.height / 2) to++; }
        if (to !== now) { move(item, to); if (!handle.hasPointerCapture(one.pointerId)) handle.setPointerCapture(one.pointerId); }
      };
      const stop = undo => { node.classList.remove('dragging'); handle.removeEventListener('pointermove', drag); handle.removeEventListener('pointerup', up); handle.removeEventListener('pointercancel', cancel); removeEventListener('keydown', esc, true); if (undo) { order = before; place(); } else commit(item, from); };
      const up = () => stop(false), cancel = () => stop(true);
      const esc = one => { if (one.key === 'Escape') { one.preventDefault(); one.stopPropagation(); stop(true); } };
      handle.addEventListener('pointermove', drag);
      handle.addEventListener('pointerup', up);
      handle.addEventListener('pointercancel', cancel);
      addEventListener('keydown', esc, true);
    } });
    handle.classList.add('handle');
    const node = render(item, { handle, index });
    if (!node.hasAttribute('role')) node.setAttribute('role', 'listitem');
    nodes.set(id, node);
    root.append(node);
  }
  return withValue(root, () => [...order], next => { order = next; place(); });
};

// ---- 固定标记 ----
ICONS.hidden = ICONS.eyeoff;
E.pill = ({ text, tone = '', icon: name, tip }) => E.tip(h('span.pill', { class: tone }, name && icon(name), text), tip);
const fixed = map => value => {
  if (none(value) || value === '') return null;
  const one = map[value];
  if (!one) { console.error('没有这个标记：' + value); return E.pill({ text: String(value) }); }
  return E.pill(one);
};
E.protocol = fixed({ chat: { text: 'Chat Completions', tone: 'p-chat' }, responses: { text: 'Responses', tone: 'p-responses' }, messages: { text: 'Messages', tone: 'p-messages' }, gemini: { text: 'Gemini', tone: 'p-gemini' } });
// 四种接口各占一个固定位置，没有的空着。compact 用更短的字，给窄列用。
const FACES = [['chat', 'Chat', 'Chat', 'Chat Completions'], ['responses', 'Responses', 'Resp', 'Responses'], ['messages', 'Messages', 'Msg', 'Messages'], ['gemini', 'Gemini', 'Gem', 'Gemini']];
E.protocols = (list, compact) => h('span.faces', { class: compact && 'compact', role: 'group', 'aria-label': '接口' },
  FACES.map(([id, text, short, full]) => list.includes(id) ? E.pill({ text: compact ? short : text, tone: 'p-' + id, tip: full }) : h('i.no')));
E.stream = fixed({ stream: { text: '流式', tone: 's-stream', icon: 'stream' }, sync: { text: '非流式', tone: '', icon: 'sync' }, ws: { text: 'WebSocket', tone: 'purple', icon: 'ws' } });
E.effort = fixed(Object.fromEntries(['none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'].map(one => [one, { text: one, tone: 'effort e-' + one, tip: '推理强度' }])));
E.tier = value => value === 'standard' ? null : fixed({ fast: { text: 'fast', tone: 'blue', tip: '快速档，价格更高' }, flex: { text: 'flex', tone: '', tip: '慢速档，价格更低' } })(value);
E.auth = fixed({ oauth: { text: 'OAuth', icon: 'login' }, 'setup-token': { text: 'Setup Token', icon: 'login' }, apikey: { text: 'API Key', icon: 'key' } });
E.plan = text => text ? E.pill({ text, tone: /pro|max/i.test(text) ? 'purple' : /team|business|enterprise|企业/i.test(text) ? 'blue' : '' }) : null;
E.verdict = fixed({ match: { text: '匹配', tone: 'grn', icon: 'fingerprint', tip: '模型指纹和声称的一致' }, mismatch: { text: '不匹配', tone: 'red', icon: 'fingerprint', tip: '模型指纹和声称的不一致' }, unknown: { text: '不在库', icon: 'fingerprint', tip: '指纹库里没有这个模型' }, untested: { text: '未测', icon: 'fingerprint', tip: '还没测过指纹' } });
E.hidden = count => count ? E.pill({ text: '+' + fmt.num(count), tone: 'yel', icon: 'hidden', tip: '上游多塞了约 ' + fmt.num(count) + ' token 的隐藏提示词' }) : null;
E.ratio = ratio => ratio ? E.pill({ text: '×' + Number(ratio.value).toFixed(2), tone: ratio.value > 1 ? 'yel' : '', tip: '上游倍率，读自 ' + ratio.source + '，' + fmt.ago(ratio.at) + '。只展示，花费按官方价算' }) : null;
const mark = (tone, name, text, tip) => E.tip(h('span.state', { class: tone }, icon(name), text), tip);
E.status = value => {
  const r = typeof value === 'number' ? { code: value } : value;
  if (!r) return null;
  if (r.state === 'run') return mark('blue', 'spin', '进行中');
  if (r.state === 'cancel') return mark('yel', 'cancel', '取消', '客户端断开');
  return r.code < 400 ? mark('grn', 'ok', String(r.code), '成功') : mark('red', 'bad', String(r.code), r.error?.text || '失败');
};
E.state = account => !account ? null : !account.on ? mark('dim', 'cancel', '已停用') : { ok: () => mark('grn', 'ok', '可用'), cooling: () => mark('yel', 'time', '冷却中', fmt.until(account.until) + '恢复'), expired: () => mark('red', 'warn', '登录过期'), invalid: () => mark('red', 'warn', '密钥无效') }[account.state]?.();
// 品牌图标：@lobehub/icons-static-svg（MIT），sub2api 用它自己的 logo。由 docs/design/gen/logos.js 生成。
const LOGOS = {"openai":["OpenAI","0 0 24 24",[["path",{"d":"M9.205 8.658v-2.26c0-.19.072-.333.238-.428l4.543-2.616c.619-.357 1.356-.523 2.117-.523 2.854 0 4.662 2.212 4.662 4.566 0 .167 0 .357-.024.547l-4.71-2.759a.797.797 0 00-.856 0l-5.97 3.473zm10.609 8.8V12.06c0-.333-.143-.57-.429-.737l-5.97-3.473 1.95-1.118a.433.433 0 01.476 0l4.543 2.617c1.309.76 2.189 2.378 2.189 3.948 0 1.808-1.07 3.473-2.76 4.163zM7.802 12.703l-1.95-1.142c-.167-.095-.239-.238-.239-.428V5.899c0-2.545 1.95-4.472 4.591-4.472 1 0 1.927.333 2.712.928L8.23 5.067c-.285.166-.428.404-.428.737v6.898zM12 15.128l-2.795-1.57v-3.33L12 8.658l2.795 1.57v3.33L12 15.128zm1.796 7.23c-1 0-1.927-.332-2.712-.927l4.686-2.712c.285-.166.428-.404.428-.737v-6.898l1.974 1.142c.167.095.238.238.238.428v5.233c0 2.545-1.974 4.472-4.614 4.472zm-5.637-5.303l-4.544-2.617c-1.308-.761-2.188-2.378-2.188-3.948A4.482 4.482 0 014.21 6.327v5.423c0 .333.143.571.428.738l5.947 3.449-1.95 1.118a.432.432 0 01-.476 0zm-.262 3.9c-2.688 0-4.662-2.021-4.662-4.519 0-.19.024-.38.047-.57l4.686 2.71c.286.167.571.167.856 0l5.97-3.448v2.26c0 .19-.07.333-.237.428l-4.543 2.616c-.619.357-1.356.523-2.117.523zm5.899 2.83a5.947 5.947 0 005.827-4.756C22.287 18.339 24 15.84 24 13.296c0-1.665-.713-3.282-1.998-4.448.119-.5.19-.999.19-1.498 0-3.401-2.759-5.947-5.946-5.947-.642 0-1.26.095-1.88.31A5.962 5.962 0 0010.205 0a5.947 5.947 0 00-5.827 4.757C1.713 5.447 0 7.945 0 10.49c0 1.666.713 3.283 1.998 4.448-.119.5-.19 1-.19 1.499 0 3.401 2.759 5.946 5.946 5.946.642 0 1.26-.095 1.88-.309a5.96 5.96 0 004.162 1.713z"},[]]],"evenodd"],"codex":["Codex","0 0 24 24",[["path",{"d":"M19.503 0H4.496A4.496 4.496 0 000 4.496v15.007A4.496 4.496 0 004.496 24h15.007A4.496 4.496 0 0024 19.503V4.496A4.496 4.496 0 0019.503 0z","fill":"#fff"},[]],["path",{"d":"M9.064 3.344a4.578 4.578 0 012.285-.312c1 .115 1.891.54 2.673 1.275.01.01.024.017.037.021a.09.09 0 00.043 0 4.55 4.55 0 013.046.275l.047.022.116.057a4.581 4.581 0 012.188 2.399c.209.51.313 1.041.315 1.595a4.24 4.24 0 01-.134 1.223.123.123 0 00.03.115c.594.607.988 1.33 1.183 2.17.289 1.425-.007 2.71-.887 3.854l-.136.166a4.548 4.548 0 01-2.201 1.388.123.123 0 00-.081.076c-.191.551-.383 1.023-.74 1.494-.9 1.187-2.222 1.846-3.711 1.838-1.187-.006-2.239-.44-3.157-1.302a.107.107 0 00-.105-.024c-.388.125-.78.143-1.204.138a4.441 4.441 0 01-1.945-.466 4.544 4.544 0 01-1.61-1.335c-.152-.202-.303-.392-.414-.617a5.81 5.81 0 01-.37-.961 4.582 4.582 0 01-.014-2.298.124.124 0 00.006-.056.085.085 0 00-.027-.048 4.467 4.467 0 01-1.034-1.651 3.896 3.896 0 01-.251-1.192 5.189 5.189 0 01.141-1.6c.337-1.112.982-1.985 1.933-2.618.212-.141.413-.251.601-.33.215-.089.43-.164.646-.227a.098.098 0 00.065-.066 4.51 4.51 0 01.829-1.615 4.535 4.535 0 011.837-1.388zm3.482 10.565a.637.637 0 000 1.272h3.636a.637.637 0 100-1.272h-3.636zM8.462 9.23a.637.637 0 00-1.106.631l1.272 2.224-1.266 2.136a.636.636 0 101.095.649l1.454-2.455a.636.636 0 00.005-.64L8.462 9.23z","fill":"url(#lobe-icons-codex-_R_0_)"},[]],["defs",{},[["linearGradient",{"gradientUnits":"userSpaceOnUse","id":"lobe-icons-codex-_R_0_","x1":"12","x2":"12","y1":"3","y2":"21"},[["stop",{"stop-color":"#B1A7FF"},[]],["stop",{"offset":".5","stop-color":"#7A9DFF"},[]],["stop",{"offset":"1","stop-color":"#3941FF"},[]]]]]]],"nonzero"],"anthropic":["Claude","0 0 24 24",[["path",{"d":"M4.709 15.955l4.72-2.647.08-.23-.08-.128H9.2l-.79-.048-2.698-.073-2.339-.097-2.266-.122-.571-.121L0 11.784l.055-.352.48-.321.686.06 1.52.103 2.278.158 1.652.097 2.449.255h.389l.055-.157-.134-.098-.103-.097-2.358-1.596-2.552-1.688-1.336-.972-.724-.491-.364-.462-.158-1.008.656-.722.881.06.225.061.893.686 1.908 1.476 2.491 1.833.365.304.145-.103.019-.073-.164-.274-1.355-2.446-1.446-2.49-.644-1.032-.17-.619a2.97 2.97 0 01-.104-.729L6.283.134 6.696 0l.996.134.42.364.62 1.414 1.002 2.229 1.555 3.03.456.898.243.832.091.255h.158V9.01l.128-1.706.237-2.095.23-2.695.08-.76.376-.91.747-.492.584.28.48.685-.067.444-.286 1.851-.559 2.903-.364 1.942h.212l.243-.242.985-1.306 1.652-2.064.73-.82.85-.904.547-.431h1.033l.76 1.129-.34 1.166-1.064 1.347-.881 1.142-1.264 1.7-.79 1.36.073.11.188-.02 2.856-.606 1.543-.28 1.841-.315.833.388.091.395-.328.807-1.969.486-2.309.462-3.439.813-.042.03.049.061 1.549.146.662.036h1.622l3.02.225.79.522.474.638-.079.485-1.215.62-1.64-.389-3.829-.91-1.312-.329h-.182v.11l1.093 1.068 2.006 1.81 2.509 2.33.127.578-.322.455-.34-.049-2.205-1.657-.851-.747-1.926-1.62h-.128v.17l.444.649 2.345 3.521.122 1.08-.17.353-.608.213-.668-.122-1.374-1.925-1.415-2.167-1.143-1.943-.14.08-.674 7.254-.316.37-.729.28-.607-.461-.322-.747.322-1.476.389-1.924.315-1.53.286-1.9.17-.632-.012-.042-.14.018-1.434 1.967-2.18 2.945-1.726 1.845-.414.164-.717-.37.067-.662.401-.589 2.388-3.036 1.44-1.882.93-1.086-.006-.158h-.055L4.132 18.56l-1.13.146-.487-.456.061-.746.231-.243 1.908-1.312-.006.006z","fill":"#D97757","fill-rule":"nonzero"},[]]],"nonzero"],"anthropicco":["Anthropic","0 0 24 24",[["path",{"d":"M13.827 3.52h3.603L24 20h-3.603l-6.57-16.48zm-7.258 0h3.767L16.906 20h-3.674l-1.343-3.461H5.017l-1.344 3.46H0L6.57 3.522zm4.132 9.959L8.453 7.687 6.205 13.48H10.7z"},[]]],"evenodd"],"claudecode":["Claude Code","0 0 24 24",[["path",{"clip-rule":"evenodd","d":"M20.998 10.949H24v3.102h-3v3.028h-1.487V20H18v-2.921h-1.487V20H15v-2.921H9V20H7.488v-2.921H6V20H4.487v-2.921H3V14.05H0V10.95h3V5h17.998v5.949zM6 10.949h1.488V8.102H6v2.847zm10.51 0H18V8.102h-1.49v2.847z","fill":"#D97757","fill-rule":"evenodd"},[]]],"nonzero"],"gemini":["Gemini","0 0 24 24",[["path",{"d":"M20.616 10.835a14.147 14.147 0 01-4.45-3.001 14.111 14.111 0 01-3.678-6.452.503.503 0 00-.975 0 14.134 14.134 0 01-3.679 6.452 14.155 14.155 0 01-4.45 3.001c-.65.28-1.318.505-2.002.678a.502.502 0 000 .975c.684.172 1.35.397 2.002.677a14.147 14.147 0 014.45 3.001 14.112 14.112 0 013.679 6.453.502.502 0 00.975 0c.172-.685.397-1.351.677-2.003a14.145 14.145 0 013.001-4.45 14.113 14.113 0 016.453-3.678.503.503 0 000-.975 13.245 13.245 0 01-2.003-.678z","fill":"#3186FF"},[]],["path",{"d":"M20.616 10.835a14.147 14.147 0 01-4.45-3.001 14.111 14.111 0 01-3.678-6.452.503.503 0 00-.975 0 14.134 14.134 0 01-3.679 6.452 14.155 14.155 0 01-4.45 3.001c-.65.28-1.318.505-2.002.678a.502.502 0 000 .975c.684.172 1.35.397 2.002.677a14.147 14.147 0 014.45 3.001 14.112 14.112 0 013.679 6.453.502.502 0 00.975 0c.172-.685.397-1.351.677-2.003a14.145 14.145 0 013.001-4.45 14.113 14.113 0 016.453-3.678.503.503 0 000-.975 13.245 13.245 0 01-2.003-.678z","fill":"url(#lobe-icons-gemini-0-_R_0_)"},[]],["path",{"d":"M20.616 10.835a14.147 14.147 0 01-4.45-3.001 14.111 14.111 0 01-3.678-6.452.503.503 0 00-.975 0 14.134 14.134 0 01-3.679 6.452 14.155 14.155 0 01-4.45 3.001c-.65.28-1.318.505-2.002.678a.502.502 0 000 .975c.684.172 1.35.397 2.002.677a14.147 14.147 0 014.45 3.001 14.112 14.112 0 013.679 6.453.502.502 0 00.975 0c.172-.685.397-1.351.677-2.003a14.145 14.145 0 013.001-4.45 14.113 14.113 0 016.453-3.678.503.503 0 000-.975 13.245 13.245 0 01-2.003-.678z","fill":"url(#lobe-icons-gemini-1-_R_0_)"},[]],["path",{"d":"M20.616 10.835a14.147 14.147 0 01-4.45-3.001 14.111 14.111 0 01-3.678-6.452.503.503 0 00-.975 0 14.134 14.134 0 01-3.679 6.452 14.155 14.155 0 01-4.45 3.001c-.65.28-1.318.505-2.002.678a.502.502 0 000 .975c.684.172 1.35.397 2.002.677a14.147 14.147 0 014.45 3.001 14.112 14.112 0 013.679 6.453.502.502 0 00.975 0c.172-.685.397-1.351.677-2.003a14.145 14.145 0 013.001-4.45 14.113 14.113 0 016.453-3.678.503.503 0 000-.975 13.245 13.245 0 01-2.003-.678z","fill":"url(#lobe-icons-gemini-2-_R_0_)"},[]],["defs",{},[["linearGradient",{"gradientUnits":"userSpaceOnUse","id":"lobe-icons-gemini-0-_R_0_","x1":"7","x2":"11","y1":"15.5","y2":"12"},[["stop",{"stop-color":"#08B962"},[]],["stop",{"offset":"1","stop-color":"#08B962","stop-opacity":"0"},[]]]],["linearGradient",{"gradientUnits":"userSpaceOnUse","id":"lobe-icons-gemini-1-_R_0_","x1":"8","x2":"11.5","y1":"5.5","y2":"11"},[["stop",{"stop-color":"#F94543"},[]],["stop",{"offset":"1","stop-color":"#F94543","stop-opacity":"0"},[]]]],["linearGradient",{"gradientUnits":"userSpaceOnUse","id":"lobe-icons-gemini-2-_R_0_","x1":"3.5","x2":"17.5","y1":"13.5","y2":"12"},[["stop",{"stop-color":"#FABC12"},[]],["stop",{"offset":".46","stop-color":"#FABC12","stop-opacity":"0"},[]]]]]]],"nonzero"],"deepseek":["DeepSeek","0 0 24 24",[["path",{"d":"M23.748 4.482c-.254-.124-.364.113-.512.234-.051.039-.094.09-.137.136-.372.397-.806.657-1.373.626-.829-.046-1.537.214-2.163.848-.133-.782-.575-1.248-1.247-1.548-.352-.156-.708-.311-.955-.65-.172-.241-.219-.51-.305-.774-.055-.16-.11-.323-.293-.35-.2-.031-.278.136-.356.276-.313.572-.434 1.202-.422 1.84.027 1.436.633 2.58 1.838 3.393.137.093.172.187.129.323-.082.28-.18.552-.266.833-.055.179-.137.217-.329.14a5.526 5.526 0 01-1.736-1.18c-.857-.828-1.631-1.742-2.597-2.458a11.365 11.365 0 00-.689-.471c-.985-.957.13-1.743.388-1.836.27-.098.093-.432-.779-.428-.872.004-1.67.295-2.687.684a3.055 3.055 0 01-.465.137 9.597 9.597 0 00-2.883-.102c-1.885.21-3.39 1.102-4.497 2.623C.082 8.606-.231 10.684.152 12.85c.403 2.284 1.569 4.175 3.36 5.653 1.858 1.533 3.997 2.284 6.438 2.14 1.482-.085 3.133-.284 4.994-1.86.47.234.962.327 1.78.397.63.059 1.236-.03 1.705-.128.735-.156.684-.837.419-.961-2.155-1.004-1.682-.595-2.113-.926 1.096-1.296 2.746-2.642 3.392-7.003.05-.347.007-.565 0-.845-.004-.17.035-.237.23-.256a4.173 4.173 0 001.545-.475c1.396-.763 1.96-2.015 2.093-3.517.02-.23-.004-.467-.247-.588zM11.581 18c-2.089-1.642-3.102-2.183-3.52-2.16-.392.024-.321.471-.235.763.09.288.207.486.371.739.114.167.192.416-.113.603-.673.416-1.842-.14-1.897-.167-1.361-.802-2.5-1.86-3.301-3.307-.774-1.393-1.224-2.887-1.298-4.482-.02-.386.093-.522.477-.592a4.696 4.696 0 011.529-.039c2.132.312 3.946 1.265 5.468 2.774.868.86 1.525 1.887 2.202 2.891.72 1.066 1.494 2.082 2.48 2.914.348.292.625.514.891.677-.802.09-2.14.11-3.054-.614zm1-6.44a.306.306 0 01.415-.287.302.302 0 01.2.288.306.306 0 01-.31.307.303.303 0 01-.304-.308zm3.11 1.596c-.2.081-.399.151-.59.16a1.245 1.245 0 01-.798-.254c-.274-.23-.47-.358-.552-.758a1.73 1.73 0 01.016-.588c.07-.327-.008-.537-.239-.727-.187-.156-.426-.199-.688-.199a.559.559 0 01-.254-.078c-.11-.054-.2-.19-.114-.358.028-.054.16-.186.192-.21.356-.202.767-.136 1.146.016.352.144.618.408 1.001.782.391.451.462.576.685.914.176.265.336.537.445.848.067.195-.019.354-.25.452z","fill":"#4D6BFE"},[]]],"nonzero"],"kimi":["Kimi","0 0 24 24",[["path",{"d":"M21.846 0a1.923 1.923 0 110 3.846H20.15a.226.226 0 01-.227-.226V1.923C19.923.861 20.784 0 21.846 0z","fill":"#1783FF"},[]],["path",{"d":"M11.065 11.199l7.257-7.2c.137-.136.06-.41-.116-.41H14.3a.164.164 0 00-.117.051l-7.82 7.756c-.122.12-.302.013-.302-.179V3.82c0-.127-.083-.23-.185-.23H3.186c-.103 0-.186.103-.186.23V19.77c0 .128.083.23.186.23h2.69c.103 0 .186-.102.186-.23v-3.25c0-.069.025-.135.069-.178l2.424-2.406a.158.158 0 01.205-.023l6.484 4.772a7.677 7.677 0 003.453 1.283c.108.012.2-.095.2-.23v-3.06c0-.117-.07-.212-.164-.227a5.028 5.028 0 01-2.027-.807l-5.613-4.064c-.117-.078-.132-.279-.028-.381z","fill":"currentColor"},[]]],"nonzero"],"moonshot":["Moonshot","0 0 24 24",[["path",{"d":"M1.052 16.916l9.539 2.552a21.007 21.007 0 00.06 2.033l5.956 1.593a11.997 11.997 0 01-5.586.865l-.18-.016-.044-.004-.084-.009-.094-.01a11.605 11.605 0 01-.157-.02l-.107-.014-.11-.016a11.962 11.962 0 01-.32-.051l-.042-.008-.075-.013-.107-.02-.07-.015-.093-.019-.075-.016-.095-.02-.097-.023-.094-.022-.068-.017-.088-.022-.09-.024-.095-.025-.082-.023-.109-.03-.062-.02-.084-.025-.093-.028-.105-.034-.058-.019-.08-.026-.09-.031-.066-.024a6.293 6.293 0 01-.044-.015l-.068-.025-.101-.037-.057-.022-.08-.03-.087-.035-.088-.035-.079-.032-.095-.04-.063-.028-.063-.027a5.655 5.655 0 01-.041-.018l-.066-.03-.103-.047-.052-.024-.096-.046-.062-.03-.084-.04-.086-.044-.093-.047-.052-.027-.103-.055-.057-.03-.058-.032a6.49 6.49 0 01-.046-.026l-.094-.053-.06-.034-.051-.03-.072-.041-.082-.05-.093-.056-.052-.032-.084-.053-.061-.039-.079-.05-.07-.047-.053-.035a7.785 7.785 0 01-.054-.036l-.044-.03-.044-.03a6.066 6.066 0 01-.04-.028l-.057-.04-.076-.054-.069-.05-.074-.054-.056-.042-.076-.057-.076-.059-.086-.067-.045-.035-.064-.052-.074-.06-.089-.073-.046-.039-.046-.039a7.516 7.516 0 01-.043-.037l-.045-.04-.061-.053-.07-.062-.068-.06-.062-.058-.067-.062-.053-.05-.088-.084a13.28 13.28 0 01-.099-.097l-.029-.028-.041-.042-.069-.07-.05-.051-.05-.053a6.457 6.457 0 01-.168-.179l-.08-.088-.062-.07-.071-.08-.042-.049-.053-.062-.058-.068-.046-.056a7.175 7.175 0 01-.027-.033l-.045-.055-.066-.082-.041-.052-.05-.064-.02-.025a11.99 11.99 0 01-1.44-2.402zm-1.02-5.794l11.353 3.037a20.468 20.468 0 00-.469 2.011l10.817 2.894a12.076 12.076 0 01-1.845 2.005L.657 15.923l-.016-.046-.035-.104a11.965 11.965 0 01-.05-.153l-.007-.023a11.896 11.896 0 01-.207-.741l-.03-.126-.018-.08-.021-.097-.018-.081-.018-.09-.017-.084-.018-.094c-.026-.141-.05-.283-.071-.426l-.017-.118-.011-.083-.013-.102a12.01 12.01 0 01-.019-.161l-.005-.047a12.12 12.12 0 01-.034-2.145zm1.593-5.15l11.948 3.196c-.368.605-.705 1.231-1.01 1.875l11.295 3.022c-.142.82-.368 1.612-.668 2.365l-11.55-3.09L.124 10.26l.015-.1.008-.049.01-.067.015-.087.018-.098c.026-.148.056-.295.088-.442l.028-.124.02-.085.024-.097c.022-.09.045-.18.07-.268l.028-.102.023-.083.03-.1.025-.082.03-.096.026-.082.031-.095a11.896 11.896 0 011.01-2.232zm4.442-4.4L17.352 4.59a20.77 20.77 0 00-1.688 1.721l7.823 2.093c.267.852.442 1.744.513 2.665L2.106 5.213l.045-.065.027-.04.04-.055.046-.065.055-.076.054-.072.064-.086.05-.065.057-.073.055-.07.06-.074.055-.069.065-.077.054-.066.066-.077.053-.06.072-.082.053-.06.067-.074.054-.058.073-.078.058-.06.063-.067.168-.17.1-.098.059-.056.076-.071a12.084 12.084 0 012.272-1.677zM12.017 0h.097l.082.001.069.001.054.002.068.002.046.001.076.003.047.002.06.003.054.002.087.005.105.007.144.011.088.007.044.004.077.008.082.008.047.005.102.012.05.006.108.014.081.01.042.006.065.01.207.032.07.012.065.011.14.026.092.018.11.022.046.01.075.016.041.01L14.7.3l.042.01.065.015.049.012.071.017.096.024.112.03.113.03.113.032.05.015.07.02.078.024.073.023.05.016.05.016.076.025.099.033.102.036.048.017.064.023.093.034.11.041.116.045.1.04.047.02.06.024.041.018.063.026.04.018.057.025.11.048.1.046.074.035.075.036.06.028.092.046.091.045.102.052.053.028.049.026.046.024.06.033.041.022.052.029.088.05.106.06.087.051.057.034.053.032.096.059.088.055.098.062.036.024.064.041.084.056.04.027.062.042.062.043.023.017c.054.037.108.075.161.114l.083.06.065.048.056.043.086.065.082.064.04.03.05.041.086.069.079.065.085.071c.712.6 1.353 1.283 1.909 2.031L7.222.994l.062-.027.065-.028.081-.034.086-.035c.113-.045.227-.09.341-.131l.096-.035.093-.033.084-.03.096-.031c.087-.03.176-.058.264-.085l.091-.027.086-.025.102-.03.085-.023.1-.026L9.04.37l.09-.023.091-.022.095-.022.09-.02.098-.021.091-.02.095-.018.092-.018.1-.018.091-.016.098-.017.092-.014.097-.015.092-.013.102-.013.091-.012.105-.012.09-.01.105-.01c.093-.01.186-.018.28-.024l.106-.008.09-.005.11-.006.093-.004.1-.004.097-.002.099-.002.197-.002z"},[]]],"evenodd"],"zhipu":["智谱","0 0 24 24",[["path",{"d":"M11.991 23.503a.24.24 0 00-.244.248.24.24 0 00.244.249.24.24 0 00.245-.249.24.24 0 00-.22-.247l-.025-.001zM9.671 5.365a1.697 1.697 0 011.099 2.132l-.071.172-.016.04-.018.054c-.07.16-.104.32-.104.498-.035.71.47 1.279 1.186 1.314h.366c1.309.053 2.338 1.173 2.286 2.523-.052 1.332-1.152 2.38-2.478 2.327h-.174c-.715.018-1.274.64-1.239 1.368 0 .124.018.23.053.337.209.373.54.658.96.8.75.23 1.517-.125 1.9-.782l.018-.035c.402-.64 1.17-.96 1.92-.711.854.284 1.378 1.226 1.099 2.167a1.661 1.661 0 01-2.077 1.102 1.711 1.711 0 01-.907-.711l-.017-.035c-.2-.323-.463-.58-.851-.711l-.056-.018a1.646 1.646 0 00-1.954.746 1.66 1.66 0 01-1.065.764 1.677 1.677 0 01-1.989-1.279c-.209-.906.332-1.83 1.257-2.043a1.51 1.51 0 01.296-.035h.018c.68-.071 1.151-.622 1.116-1.333a1.307 1.307 0 00-.227-.693 2.515 2.515 0 01-.366-1.403 2.39 2.39 0 01.366-1.208c.14-.195.21-.444.227-.693.018-.71-.506-1.261-1.186-1.332l-.07-.018a1.43 1.43 0 01-.299-.07l-.05-.019a1.7 1.7 0 01-1.047-2.114 1.68 1.68 0 012.094-1.101zm-5.575 10.11c.26-.264.639-.367.994-.27.355.096.633.379.728.74.095.362-.007.748-.267 1.013-.402.41-1.053.41-1.455 0a1.062 1.062 0 010-1.482zm14.845-.294c.359-.09.738.024.992.297.254.274.344.665.237 1.025-.107.36-.396.634-.756.718-.551.128-1.1-.22-1.23-.781a1.05 1.05 0 01.757-1.26zm-.064-4.39c.314.32.49.753.49 1.206 0 .452-.176.886-.49 1.206-.315.32-.74.5-1.185.5-.444 0-.87-.18-1.184-.5a1.727 1.727 0 010-2.412 1.654 1.654 0 012.369 0zm-11.243.163c.364.484.447 1.128.218 1.691a1.665 1.665 0 01-2.188.923c-.855-.36-1.26-1.358-.907-2.228a1.68 1.68 0 011.33-1.038c.593-.08 1.183.169 1.547.652zm11.545-4.221c.368 0 .708.2.892.524.184.324.184.724 0 1.048a1.026 1.026 0 01-.892.524c-.568 0-1.03-.47-1.03-1.048 0-.579.462-1.048 1.03-1.048zm-14.358 0c.368 0 .707.2.891.524.184.324.184.724 0 1.048a1.026 1.026 0 01-.891.524c-.569 0-1.03-.47-1.03-1.048 0-.579.461-1.048 1.03-1.048zm10.031-1.475c.925 0 1.675.764 1.675 1.706s-.75 1.705-1.675 1.705-1.674-.763-1.674-1.705c0-.942.75-1.706 1.674-1.706zm-2.626-.684c.362-.082.653-.356.761-.718a1.062 1.062 0 00-.238-1.028 1.017 1.017 0 00-.996-.294c-.547.14-.881.7-.752 1.257.13.558.675.907 1.225.783zm0 16.876c.359-.087.644-.36.75-.72a1.062 1.062 0 00-.237-1.019 1.018 1.018 0 00-.985-.301 1.037 1.037 0 00-.762.717c-.108.361-.017.754.239 1.028.245.263.606.377.953.305l.043-.01zM17.19 3.5a.631.631 0 00.628-.64c0-.355-.279-.64-.628-.64a.631.631 0 00-.628.64c0 .355.28.64.628.64zm-10.38 0a.631.631 0 00.628-.64c0-.355-.28-.64-.628-.64a.631.631 0 00-.628.64c0 .355.279.64.628.64zm-5.182 7.852a.631.631 0 00-.628.64c0 .354.28.639.628.639a.63.63 0 00.627-.606l.001-.034a.62.62 0 00-.628-.64zm5.182 9.13a.631.631 0 00-.628.64c0 .355.279.64.628.64a.631.631 0 00.628-.64c0-.355-.28-.64-.628-.64zm10.38.018a.631.631 0 00-.628.64c0 .355.28.64.628.64a.631.631 0 00.628-.64c0-.355-.279-.64-.628-.64zm5.182-9.148a.631.631 0 00-.628.64c0 .354.279.639.628.639a.631.631 0 00.628-.64c0-.355-.28-.64-.628-.64zm-.384-4.992a.24.24 0 00.244-.249.24.24 0 00-.244-.249.24.24 0 00-.244.249c0 .142.122.249.244.249zM11.991.497a.24.24 0 00.245-.248A.24.24 0 0011.99 0a.24.24 0 00-.244.249c0 .133.108.236.223.247l.021.001zM2.011 6.36a.24.24 0 00.245-.249.24.24 0 00-.244-.249.24.24 0 00-.244.249.24.24 0 00.244.249zm0 11.263a.24.24 0 00-.243.248.24.24 0 00.244.249.24.24 0 00.244-.249.252.252 0 00-.244-.248zm19.995-.018a.24.24 0 00-.245.248.24.24 0 00.245.25.24.24 0 00.244-.25.252.252 0 00-.244-.248z","fill":"#3859FF","fill-rule":"nonzero"},[]]],"nonzero"],"qwen":["Qwen","0 0 24 24",[["path",{"d":"M19.713 2.825h-5.907c0-.251-.066-.503-.196-.728L12.819.728A1.46 1.46 0 0 0 11.559 0h-1.58c-.52 0-1 .275-1.26.728l-2.42 4.19a1.45 1.45 0 0 0 0 1.453l.791 1.37c.26.448.74.727 1.26.727h11.36c.52 0 1-.275 1.26-.728l.79-1.37a1.45 1.45 0 0 0 0-1.451l-.79-1.37a1.46 1.46 0 0 0-1.26-.728zM.195 9.905l2.951 5.115a1.46 1.46 0 0 0-.531.531l-.791 1.37a1.45 1.45 0 0 0 0 1.452l.79 1.37c.26.448.74.727 1.26.727h4.84c.52 0 1-.275 1.26-.728l.79-1.37a1.45 1.45 0 0 0 0-1.451L5.086 7.083a1.46 1.46 0 0 0-1.26-.728h-1.58c-.52 0-1 .276-1.26.728l-.79 1.37a1.45 1.45 0 0 0 0 1.452m15.888 13.367 2.951-5.115c.217.125.469.196.728.196h1.582c.52 0 1-.275 1.26-.728l.79-1.37a1.45 1.45 0 0 0 0-1.451l-2.42-4.191a1.46 1.46 0 0 0-1.259-.728h-1.582c-.52 0-1 .276-1.259.728l-5.678 9.838a1.45 1.45 0 0 0 0 1.452l.79 1.37c.26.448.74.727 1.26.727h1.582c.52 0 1-.275 1.26-.728z","fill":"#082dff"},[]]],"nonzero"],"openrouter":["OpenRouter","0 0 24 24",[["path",{"d":"M18.654 3.87a5.087 5.087 0 110 10.174L23.7 19.09c.64.641.187 1.737-.72 1.737H8.48a8.479 8.479 0 010-16.958h10.175zM8.479 7.26a5.087 5.087 0 100 10.176 5.087 5.087 0 000-10.175z"},[]]],"evenodd"],"ollama":["Ollama","0 0 24 24",[["path",{"d":"M7.905 1.09c.216.085.411.225.588.41.295.306.544.744.734 1.263.191.522.315 1.1.362 1.68a5.054 5.054 0 012.049-.636l.051-.004c.87-.07 1.73.087 2.48.474.101.053.2.11.297.17.05-.569.172-1.134.36-1.644.19-.52.439-.957.733-1.264a1.67 1.67 0 01.589-.41c.257-.1.53-.118.796-.042.401.114.745.368 1.016.737.248.337.434.769.561 1.287.23.934.27 2.163.115 3.645l.053.04.026.019c.757.576 1.284 1.397 1.563 2.35.435 1.487.216 3.155-.534 4.088l-.018.021.002.003c.417.762.67 1.567.724 2.4l.002.03c.064 1.065-.2 2.137-.814 3.19l-.007.01.01.024c.472 1.157.62 2.322.438 3.486l-.006.039a.651.651 0 01-.747.536.648.648 0 01-.54-.742c.167-1.033.01-2.069-.48-3.123a.643.643 0 01.04-.617l.004-.006c.604-.924.854-1.83.8-2.72-.046-.779-.325-1.544-.8-2.273a.644.644 0 01.18-.886l.009-.006c.243-.159.467-.565.58-1.12a4.229 4.229 0 00-.095-1.974c-.205-.7-.58-1.284-1.105-1.683-.595-.454-1.383-.673-2.38-.61a.653.653 0 01-.632-.371c-.314-.665-.772-1.141-1.343-1.436a3.288 3.288 0 00-1.772-.332c-1.245.099-2.343.801-2.67 1.686a.652.652 0 01-.61.425c-1.067.002-1.893.252-2.497.703-.522.39-.878.935-1.066 1.588a4.07 4.07 0 00-.068 1.886c.112.558.331 1.02.582 1.269l.008.007c.212.207.257.53.109.785-.36.622-.629 1.549-.673 2.44-.05 1.018.186 1.902.719 2.536l.016.019a.643.643 0 01.095.69c-.576 1.236-.753 2.252-.562 3.052a.652.652 0 01-1.269.298c-.243-1.018-.078-2.184.473-3.498l.014-.035-.008-.012a4.339 4.339 0 01-.598-1.309l-.005-.019a5.764 5.764 0 01-.177-1.785c.044-.91.278-1.842.622-2.59l.012-.026-.002-.002c-.293-.418-.51-.953-.63-1.545l-.005-.024a5.352 5.352 0 01.093-2.49c.262-.915.777-1.701 1.536-2.269.06-.045.123-.09.186-.132-.159-1.493-.119-2.73.112-3.67.127-.518.314-.95.562-1.287.27-.368.614-.622 1.015-.737.266-.076.54-.059.797.042zm4.116 9.09c.936 0 1.8.313 2.446.855.63.527 1.005 1.235 1.005 1.94 0 .888-.406 1.58-1.133 2.022-.62.375-1.451.557-2.403.557-1.009 0-1.871-.259-2.493-.734-.617-.47-.963-1.13-.963-1.845 0-.707.398-1.417 1.056-1.946.668-.537 1.55-.849 2.485-.849zm0 .896a3.07 3.07 0 00-1.916.65c-.461.37-.722.835-.722 1.25 0 .428.21.829.61 1.134.455.347 1.124.548 1.943.548.799 0 1.473-.147 1.932-.426.463-.28.7-.686.7-1.257 0-.423-.246-.89-.683-1.256-.484-.405-1.14-.643-1.864-.643zm.662 1.21l.004.004c.12.151.095.37-.056.49l-.292.23v.446a.375.375 0 01-.376.373.375.375 0 01-.376-.373v-.46l-.271-.218a.347.347 0 01-.052-.49.353.353 0 01.494-.051l.215.172.22-.174a.353.353 0 01.49.051zm-5.04-1.919c.478 0 .867.39.867.871a.87.87 0 01-.868.871.87.87 0 01-.867-.87.87.87 0 01.867-.872zm8.706 0c.48 0 .868.39.868.871a.87.87 0 01-.868.871.87.87 0 01-.867-.87.87.87 0 01.867-.872zM7.44 2.3l-.003.002a.659.659 0 00-.285.238l-.005.006c-.138.189-.258.467-.348.832-.17.692-.216 1.631-.124 2.782.43-.128.899-.208 1.404-.237l.01-.001.019-.034c.046-.082.095-.161.148-.239.123-.771.022-1.692-.253-2.444-.134-.364-.297-.65-.453-.813a.628.628 0 00-.107-.09L7.44 2.3zm9.174.04l-.002.001a.628.628 0 00-.107.09c-.156.163-.32.45-.453.814-.29.794-.387 1.776-.23 2.572l.058.097.008.014h.03a5.184 5.184 0 011.466.212c.086-1.124.038-2.043-.128-2.722-.09-.365-.21-.643-.349-.832l-.004-.006a.659.659 0 00-.285-.239h-.004z"},[]]],"evenodd"],"vllm":["vLLM","0 0 24 24",[["path",{"d":"M0 4.973h9.324V23L0 4.973z","fill":"#FDB515"},[]],["path",{"d":"M13.986 4.351L22.378 0l-6.216 23H9.324l4.662-18.649z","fill":"#30A2FF"},[]]],"nonzero"],"siliconflow":["硅基流动","0 0 24 24",[["path",{"clip-rule":"evenodd","d":"M22.956 6.521H12.522c-.577 0-1.044.468-1.044 1.044v3.13c0 .577-.466 1.044-1.043 1.044H1.044c-.577 0-1.044.467-1.044 1.044v4.174C0 17.533.467 18 1.044 18h10.434c.577 0 1.044-.467 1.044-1.043v-3.13c0-.578.466-1.044 1.043-1.044h9.391c.577 0 1.044-.467 1.044-1.044V7.565c0-.576-.467-1.044-1.044-1.044z","fill":"#6E29F6","fill-rule":"evenodd"},[]]],"nonzero"],"antigravity":["Antigravity","0 0 24 24",[["mask",{"height":"23","id":"lobe-icons-antigravity-0-_R_0_","maskUnits":"userSpaceOnUse","width":"24","x":"0","y":"1"},[["path",{"d":"M21.751 22.607c1.34 1.005 3.35.335 1.508-1.508C17.73 15.74 18.904 1 12.037 1 5.17 1 6.342 15.74.815 21.1c-2.01 2.009.167 2.511 1.507 1.506 5.192-3.517 4.857-9.714 9.715-9.714 4.857 0 4.522 6.197 9.714 9.715z","fill":"#fff"},[]]]],["g",{"mask":"url(#lobe-icons-antigravity-0-_R_0_)"},[["g",{"filter":"url(#lobe-icons-antigravity-1-_R_0_)"},[["path",{"d":"M-1.018-3.992c-.408 3.591 2.686 6.89 6.91 7.37 4.225.48 7.98-2.043 8.387-5.633.408-3.59-2.686-6.89-6.91-7.37-4.225-.479-7.98 2.043-8.387 5.633z","fill":"#FFE432"},[]]]],["g",{"filter":"url(#lobe-icons-antigravity-2-_R_0_)"},[["path",{"d":"M15.269 7.747c1.058 4.557 5.691 7.374 10.348 6.293 4.657-1.082 7.575-5.653 6.516-10.21-1.058-4.556-5.691-7.374-10.348-6.292-4.657 1.082-7.575 5.653-6.516 10.21z","fill":"#FC413D"},[]]]],["g",{"filter":"url(#lobe-icons-antigravity-3-_R_0_)"},[["path",{"d":"M-12.443 10.804c1.338 4.703 7.36 7.11 13.453 5.378 6.092-1.733 9.947-6.95 8.61-11.652C8.282-.173 2.26-2.58-3.833-.848-9.925.884-13.78 6.1-12.443 10.804z","fill":"#00B95C"},[]]]],["g",{"filter":"url(#lobe-icons-antigravity-4-_R_0_)"},[["path",{"d":"M-12.443 10.804c1.338 4.703 7.36 7.11 13.453 5.378 6.092-1.733 9.947-6.95 8.61-11.652C8.282-.173 2.26-2.58-3.833-.848-9.925.884-13.78 6.1-12.443 10.804z","fill":"#00B95C"},[]]]],["g",{"filter":"url(#lobe-icons-antigravity-5-_R_0_)"},[["path",{"d":"M-7.608 14.703c3.352 3.424 9.126 3.208 12.896-.483 3.77-3.69 4.108-9.459.756-12.883C2.69-2.087-3.083-1.871-6.853 1.82c-3.77 3.69-4.108 9.458-.755 12.883z","fill":"#00B95C"},[]]]],["g",{"filter":"url(#lobe-icons-antigravity-6-_R_0_)"},[["path",{"d":"M9.932 27.617c1.04 4.482 5.384 7.303 9.7 6.3 4.316-1.002 6.971-5.448 5.93-9.93-1.04-4.483-5.384-7.304-9.7-6.301-4.316 1.002-6.971 5.448-5.93 9.93z","fill":"#3186FF"},[]]]],["g",{"filter":"url(#lobe-icons-antigravity-7-_R_0_)"},[["path",{"d":"M2.572-8.185C.392-3.329 2.778 2.472 7.9 4.771c5.122 2.3 11.042.227 13.222-4.63 2.18-4.855-.205-10.656-5.327-12.955-5.122-2.3-11.042-.227-13.222 4.63z","fill":"#FBBC04"},[]]]],["g",{"filter":"url(#lobe-icons-antigravity-8-_R_0_)"},[["path",{"d":"M-3.267 38.686c-5.277-2.072 3.742-19.117 5.984-24.83 2.243-5.712 8.34-8.664 13.616-6.592 5.278 2.071 11.533 13.482 9.29 19.195-2.242 5.713-23.613 14.298-28.89 12.227z","fill":"#3186FF"},[]]]],["g",{"filter":"url(#lobe-icons-antigravity-9-_R_0_)"},[["path",{"d":"M28.71 17.471c-1.413 1.649-5.1.808-8.236-1.878-3.135-2.687-4.531-6.201-3.118-7.85 1.412-1.649 5.1-.808 8.235 1.878s4.532 6.2 3.119 7.85z","fill":"#749BFF"},[]]]],["g",{"filter":"url(#lobe-icons-antigravity-10-_R_0_)"},[["path",{"d":"M18.163 9.077c5.81 3.93 12.502 4.19 14.946.577 2.443-3.612-.287-9.727-6.098-13.658-5.81-3.931-12.502-4.19-14.946-.577-2.443 3.612.287 9.727 6.098 13.658z","fill":"#FC413D"},[]]]],["g",{"filter":"url(#lobe-icons-antigravity-11-_R_0_)"},[["path",{"d":"M-.915 2.684c-1.44 3.473-.97 6.967 1.05 7.804 2.02.837 4.824-1.3 6.264-4.772 1.44-3.473.97-6.967-1.05-7.804-2.02-.837-4.824 1.3-6.264 4.772z","fill":"#FFEE48"},[]]]]]],["defs",{},[["filter",{"color-interpolation-filters":"sRGB","filterUnits":"userSpaceOnUse","height":"17.587","id":"lobe-icons-antigravity-1-_R_0_","width":"19.838","x":"-3.288","y":"-11.917"},[["feFlood",{"flood-opacity":"0","result":"BackgroundImageFix"},[]],["feBlend",{"in":"SourceGraphic","in2":"BackgroundImageFix","result":"shape"},[]],["feGaussianBlur",{"result":"effect1_foregroundBlur_977_115","stdDeviation":"1.117"},[]]]],["filter",{"color-interpolation-filters":"sRGB","filterUnits":"userSpaceOnUse","height":"38.565","id":"lobe-icons-antigravity-2-_R_0_","width":"38.9","x":"4.251","y":"-13.493"},[["feFlood",{"flood-opacity":"0","result":"BackgroundImageFix"},[]],["feBlend",{"in":"SourceGraphic","in2":"BackgroundImageFix","result":"shape"},[]],["feGaussianBlur",{"result":"effect1_foregroundBlur_977_115","stdDeviation":"5.4"},[]]]],["filter",{"color-interpolation-filters":"sRGB","filterUnits":"userSpaceOnUse","height":"36.517","id":"lobe-icons-antigravity-3-_R_0_","width":"40.955","x":"-21.889","y":"-10.592"},[["feFlood",{"flood-opacity":"0","result":"BackgroundImageFix"},[]],["feBlend",{"in":"SourceGraphic","in2":"BackgroundImageFix","result":"shape"},[]],["feGaussianBlur",{"result":"effect1_foregroundBlur_977_115","stdDeviation":"4.591"},[]]]],["filter",{"color-interpolation-filters":"sRGB","filterUnits":"userSpaceOnUse","height":"36.517","id":"lobe-icons-antigravity-4-_R_0_","width":"40.955","x":"-21.889","y":"-10.592"},[["feFlood",{"flood-opacity":"0","result":"BackgroundImageFix"},[]],["feBlend",{"in":"SourceGraphic","in2":"BackgroundImageFix","result":"shape"},[]],["feGaussianBlur",{"result":"effect1_foregroundBlur_977_115","stdDeviation":"4.591"},[]]]],["filter",{"color-interpolation-filters":"sRGB","filterUnits":"userSpaceOnUse","height":"36.595","id":"lobe-icons-antigravity-5-_R_0_","width":"36.632","x":"-19.099","y":"-10.278"},[["feFlood",{"flood-opacity":"0","result":"BackgroundImageFix"},[]],["feBlend",{"in":"SourceGraphic","in2":"BackgroundImageFix","result":"shape"},[]],["feGaussianBlur",{"result":"effect1_foregroundBlur_977_115","stdDeviation":"4.591"},[]]]],["filter",{"color-interpolation-filters":"sRGB","filterUnits":"userSpaceOnUse","height":"34.087","id":"lobe-icons-antigravity-6-_R_0_","width":"33.533","x":".981","y":"8.758"},[["feFlood",{"flood-opacity":"0","result":"BackgroundImageFix"},[]],["feBlend",{"in":"SourceGraphic","in2":"BackgroundImageFix","result":"shape"},[]],["feGaussianBlur",{"result":"effect1_foregroundBlur_977_115","stdDeviation":"4.363"},[]]]],["filter",{"color-interpolation-filters":"sRGB","filterUnits":"userSpaceOnUse","height":"35.276","id":"lobe-icons-antigravity-7-_R_0_","width":"35.978","x":"-6.143","y":"-21.659"},[["feFlood",{"flood-opacity":"0","result":"BackgroundImageFix"},[]],["feBlend",{"in":"SourceGraphic","in2":"BackgroundImageFix","result":"shape"},[]],["feGaussianBlur",{"result":"effect1_foregroundBlur_977_115","stdDeviation":"3.954"},[]]]],["filter",{"color-interpolation-filters":"sRGB","filterUnits":"userSpaceOnUse","height":"46.523","id":"lobe-icons-antigravity-8-_R_0_","width":"45.114","x":"-11.96","y":"-.46"},[["feFlood",{"flood-opacity":"0","result":"BackgroundImageFix"},[]],["feBlend",{"in":"SourceGraphic","in2":"BackgroundImageFix","result":"shape"},[]],["feGaussianBlur",{"result":"effect1_foregroundBlur_977_115","stdDeviation":"3.531"},[]]]],["filter",{"color-interpolation-filters":"sRGB","filterUnits":"userSpaceOnUse","height":"24.054","id":"lobe-icons-antigravity-9-_R_0_","width":"25.094","x":"10.485","y":".58"},[["feFlood",{"flood-opacity":"0","result":"BackgroundImageFix"},[]],["feBlend",{"in":"SourceGraphic","in2":"BackgroundImageFix","result":"shape"},[]],["feGaussianBlur",{"result":"effect1_foregroundBlur_977_115","stdDeviation":"3.159"},[]]]],["filter",{"color-interpolation-filters":"sRGB","filterUnits":"userSpaceOnUse","height":"30.007","id":"lobe-icons-antigravity-10-_R_0_","width":"33.508","x":"5.833","y":"-12.467"},[["feFlood",{"flood-opacity":"0","result":"BackgroundImageFix"},[]],["feBlend",{"in":"SourceGraphic","in2":"BackgroundImageFix","result":"shape"},[]],["feGaussianBlur",{"result":"effect1_foregroundBlur_977_115","stdDeviation":"2.669"},[]]]],["filter",{"color-interpolation-filters":"sRGB","filterUnits":"userSpaceOnUse","height":"26.151","id":"lobe-icons-antigravity-11-_R_0_","width":"22.194","x":"-8.355","y":"-8.876"},[["feFlood",{"flood-opacity":"0","result":"BackgroundImageFix"},[]],["feBlend",{"in":"SourceGraphic","in2":"BackgroundImageFix","result":"shape"},[]],["feGaussianBlur",{"result":"effect1_foregroundBlur_977_115","stdDeviation":"3.303"},[]]]]]]],"nonzero"],"newapi":["New API","0 0 24 24",[["path",{"d":"M23.078 16.34c-.506 1.323-1.198 2.519-2.117 3.562-2.378 2.696-5.374 4.057-8.971 4.098a.037.037 0 01-.024-.01.041.041 0 01-.013-.023.041.041 0 01.003-.025.037.037 0 01.019-.019c1.886-.779 3.454-1.973 4.625-3.639a10.148 10.148 0 001.626-3.677c.217-.98.33-1.955.282-2.942-.048-1.018-.152-1.601-.484-2.565-.386-1.12-.915-2.16-1.627-3.089-.883-1.154-1.876-1.87-2.9-2.779-.995-.88-2.19-2.623-1.059-3.754.384-.384.997-.59 1.838-.621 2.478-.09 5.011 1.636 6.597 3.453.75.86 1.38 1.798 1.865 2.837.486 1.041.814 2.122.978 3.246.133.915.117 1.441.092 2.365a10.82 10.82 0 01-.73 3.582z","fill":"url(#lobe-icons-new-api-0-_R_0_)"},[]],["path",{"d":"M11.86.01a.041.041 0 01.009.049.038.038 0 01-.018.018C9.964.856 8.396 2.05 7.225 3.716a10.148 10.148 0 00-1.626 3.678c-.217.979-.33 1.955-.283 2.941.049 1.018.154 1.601.486 2.565.385 1.12.914 2.16 1.626 3.088.883 1.154 1.876 1.872 2.9 2.78.995.88 2.19 2.622 1.059 3.753-.385.385-.997.591-1.838.622-2.478.089-5.011-1.636-6.597-3.454-.75-.86-1.38-1.797-1.865-2.837a11.591 11.591 0 01-.978-3.246c-.133-.914-.117-1.44-.091-2.364.034-1.225.284-2.416.73-3.582.504-1.323 1.197-2.52 2.116-3.562C5.241 1.402 8.238.04 11.835 0c.009 0 .018.004.024.01z","fill":"url(#lobe-icons-new-api-1-_R_0_)"},[]],["path",{"d":"M8.721 11.903l2.455-.708.72-2.48a.066.066 0 01.127.002l.58 2.26c.776.437 1.65.755 2.622.956a.05.05 0 01.028.075.05.05 0 01-.024.019l-2.382.709a.163.163 0 00-.109.108l-.72 2.444a.034.034 0 01-.031.027.034.034 0 01-.034-.024l-.713-2.395a.183.183 0 00-.128-.128l-2.39-.705a.084.084 0 01-.044-.13.084.084 0 01.043-.03z","fill":"url(#lobe-icons-new-api-2-_R_0_)"},[]],["defs",{},[["linearGradient",{"gradientUnits":"userSpaceOnUse","id":"lobe-icons-new-api-0-_R_0_","x1":"17.889","x2":"17.889","y1":".854","y2":"24"},[["stop",{"stop-color":"#F85EAD"},[]],["stop",{"offset":"1","stop-color":"#FD75FD"},[]]]],["linearGradient",{"gradientUnits":"userSpaceOnUse","id":"lobe-icons-new-api-1-_R_0_","x1":"5.936","x2":"5.936","y1":"0","y2":"23.146"},[["stop",{"offset":".332","stop-color":"#11F5EF"},[]],["stop",{"offset":"1","stop-color":"#C738FB"},[]]]],["linearGradient",{"gradientUnits":"userSpaceOnUse","id":"lobe-icons-new-api-2-_R_0_","x1":"11.961","x2":"11.961","y1":"8.666","y2":"15.315"},[["stop",{"offset":".332","stop-color":"#11F5EF"},[]],["stop",{"offset":"1","stop-color":"#C738FB"},[]]]]]]],"nonzero"],"xai":["Grok","0 0 24 24",[["path",{"d":"M9.27 15.29l7.978-5.897c.391-.29.95-.177 1.137.272.98 2.369.542 5.215-1.41 7.169-1.951 1.954-4.667 2.382-7.149 1.406l-2.711 1.257c3.889 2.661 8.611 2.003 11.562-.953 2.341-2.344 3.066-5.539 2.388-8.42l.006.007c-.983-4.232.242-5.924 2.75-9.383.06-.082.12-.164.179-.248l-3.301 3.305v-.01L9.267 15.292M7.623 16.723c-2.792-2.67-2.31-6.801.071-9.184 1.761-1.763 4.647-2.483 7.166-1.425l2.705-1.25a7.808 7.808 0 00-1.829-1A8.975 8.975 0 005.984 5.83c-2.533 2.536-3.33 6.436-1.962 9.764 1.022 2.487-.653 4.246-2.34 6.022-.599.63-1.199 1.259-1.682 1.925l7.62-6.815"},[]]],"evenodd"],"minimax":["MiniMax","0 0 24 24",[["defs",{},[["linearGradient",{"id":"lobe-icons-minimax-_R_0_","x1":"0%","x2":"100.182%","y1":"50.057%","y2":"50.057%"},[["stop",{"offset":"0%","stop-color":"#E2167E"},[]],["stop",{"offset":"100%","stop-color":"#FE603C"},[]]]]]],["path",{"d":"M16.278 2c1.156 0 2.093.927 2.093 2.07v12.501a.74.74 0 00.744.709.74.74 0 00.743-.709V9.099a2.06 2.06 0 012.071-2.049A2.06 2.06 0 0124 9.1v6.561a.649.649 0 01-.652.645.649.649 0 01-.653-.645V9.1a.762.762 0 00-.766-.758.762.762 0 00-.766.758v7.472a2.037 2.037 0 01-2.048 2.026 2.037 2.037 0 01-2.048-2.026v-12.5a.785.785 0 00-.788-.753.785.785 0 00-.789.752l-.001 15.904A2.037 2.037 0 0113.441 22a2.037 2.037 0 01-2.048-2.026V18.04c0-.356.292-.645.652-.645.36 0 .652.289.652.645v1.934c0 .263.142.506.372.638.23.131.514.131.744 0a.734.734 0 00.372-.638V4.07c0-1.143.937-2.07 2.093-2.07zm-5.674 0c1.156 0 2.093.927 2.093 2.07v11.523a.648.648 0 01-.652.645.648.648 0 01-.652-.645V4.07a.785.785 0 00-.789-.78.785.785 0 00-.789.78v14.013a2.06 2.06 0 01-2.07 2.048 2.06 2.06 0 01-2.071-2.048V9.1a.762.762 0 00-.766-.758.762.762 0 00-.766.758v3.8a2.06 2.06 0 01-2.071 2.049A2.06 2.06 0 010 12.9v-1.378c0-.357.292-.646.652-.646.36 0 .653.29.653.646V12.9c0 .418.343.757.766.757s.766-.339.766-.757V9.099a2.06 2.06 0 012.07-2.048 2.06 2.06 0 012.071 2.048v8.984c0 .419.343.758.767.758.423 0 .766-.339.766-.758V4.07c0-1.143.937-2.07 2.093-2.07z","fill":"url(#lobe-icons-minimax-_R_0_)","fill-rule":"nonzero"},[]]],"nonzero"],"doubao":["豆包","0 0 24 24",[["path",{"d":"M5.31 15.756c.172-3.75 1.883-5.999 2.549-6.739-3.26 2.058-5.425 5.658-6.358 8.308v1.12C1.501 21.513 4.226 24 7.59 24a6.59 6.59 0 002.2-.375c.353-.12.7-.248 1.039-.378.913-.899 1.65-1.91 2.243-2.992-4.877 2.431-7.974.072-7.763-4.5l.002.001z","fill":"#1E37FC"},[]],["path",{"d":"M22.57 10.283c-1.212-.901-4.109-2.404-7.397-2.8.295 3.792.093 8.766-2.1 12.773a12.782 12.782 0 01-2.244 2.992c3.764-1.448 6.746-3.457 8.596-5.219 2.82-2.683 3.353-5.178 3.361-6.66a2.737 2.737 0 00-.216-1.084v-.002z","fill":"#37E1BE"},[]],["path",{"d":"M14.303 1.867C12.955.7 11.248 0 9.39 0 7.532 0 5.883.677 4.545 1.807 2.791 3.29 1.627 5.557 1.5 8.125v9.201c.932-2.65 3.097-6.25 6.357-8.307.5-.318 1.025-.595 1.569-.829 1.883-.801 3.878-.932 5.746-.706-.222-2.83-.718-5.002-.87-5.617h.001z","fill":"#A569FF"},[]],["path",{"d":"M17.305 4.961a199.47 199.47 0 01-1.08-1.094c-.202-.213-.398-.419-.586-.622l-1.333-1.378c.151.615.648 2.786.869 5.617 3.288.395 6.185 1.898 7.396 2.8-1.306-1.275-3.475-3.487-5.266-5.323z","fill":"#1E37FC"},[]]],"nonzero"],"cherrystudio":["Cherry Studio","0 0 24 24",[["path",{"d":"M6.513 18.419c-1.6 0-3.107-.64-4.247-1.802A6.146 6.146 0 01.5 12.287c0-1.63.626-3.168 1.766-4.33 1.14-1.162 2.647-1.802 4.247-1.802s3.132.655 4.25 1.795c.835.849.835 2.23 0 3.078a2.11 2.11 0 01-3.02 0 1.737 1.737 0 00-1.234-.521c-.945 0-1.744.813-1.744 1.776 0 .964.799 1.777 1.744 1.777.46 0 .907-.19 1.234-.522a2.11 2.11 0 013.02 0c.835.85.835 2.23 0 3.079a5.997 5.997 0 01-4.25 1.794v.008z","fill":"#EA5E5D"},[]],["path",{"d":"M12.026 24c-1.6 0-3.107-.64-4.247-1.802a6.146 6.146 0 01-1.766-4.33c0-1.63.644-3.193 1.762-4.337a2.11 2.11 0 013.021 0c.834.849.834 2.23 0 3.078-.324.331-.51.788-.51 1.255 0 .964.798 1.777 1.744 1.777.945 0 1.744-.813 1.744-1.777 0-.341-.083-.83-.475-1.233a6.255 6.255 0 01-1.77-4.348c0-1.615.627-3.168 1.767-4.33s2.646-1.802 4.247-1.802c1.6 0 3.107.64 4.247 1.802a6.146 6.146 0 011.766 4.33c0 1.63-.644 3.194-1.762 4.337a2.11 2.11 0 01-3.021 0 2.206 2.206 0 010-3.078c.323-.331.51-.788.51-1.255 0-.964-.798-1.777-1.744-1.777s-1.744.813-1.744 1.777c0 .47.19.935.521 1.27 1.115 1.136 1.727 2.667 1.727 4.311a6.122 6.122 0 01-1.766 4.33C15.137 23.36 13.63 24 12.03 24h-.004z","fill":"#EA5E5D"},[]],["path",{"d":"M12.026 6.867L8.53 3.587a1.336 1.336 0 111.827-1.949l1.4 1.313L13.744.495a1.336 1.336 0 012.075 1.68l-3.798 4.692h.004z","fill":"#23AF69"},[]]],"nonzero"],"openwebui":["Open WebUI","0 0 24 24",[["path",{"clip-rule":"evenodd","d":"M17.697 12c0 4.97-3.962 9-8.849 9C3.962 21 0 16.97 0 12s3.962-9 8.848-9c4.887 0 8.849 4.03 8.849 9zm-3.636 0c0 2.928-2.334 5.301-5.213 5.301-2.878 0-5.212-2.373-5.212-5.301S5.97 6.699 8.848 6.699c2.88 0 5.213 2.373 5.213 5.301z"},[]],["path",{"d":"M24 3h-3.394v18H24V3z"},[]]],"evenodd"],"sub2api":["sub2api","0 0 512 512",[["defs",{},[["linearGradient",{"id":"s2a-bg","x1":"72","y1":"44","x2":"442","y2":"478","gradientUnits":"userSpaceOnUse"},[["stop",{"stop-color":"#142B56"},[]],["stop",{"offset":".52","stop-color":"#0A1A39"},[]],["stop",{"offset":"1","stop-color":"#061127"},[]]]],["radialGradient",{"id":"s2a-ambient","cx":"0","cy":"0","r":"1","gradientUnits":"userSpaceOnUse","gradientTransform":"translate(168 92) rotate(51) scale(342 382)"},[["stop",{"stop-color":"#3E68B0","stop-opacity":".28"},[]],["stop",{"offset":"1","stop-color":"#3E68B0","stop-opacity":"0"},[]]]],["linearGradient",{"id":"s2a-brand","x1":"4","y1":"4","x2":"20","y2":"20","gradientUnits":"userSpaceOnUse"},[["stop",{"stop-color":"#79F4BD"},[]],["stop",{"offset":".48","stop-color":"#39D9E7"},[]],["stop",{"offset":"1","stop-color":"#3875F6"},[]]]],["filter",{"id":"s2a-shadow","x":"-25%","y":"-25%","width":"150%","height":"165%","color-interpolation-filters":"sRGB"},[["feDropShadow",{"dx":"0","dy":".55","stdDeviation":".65","flood-color":"#020817","flood-opacity":".34"},[]]]]]],["rect",{"x":"16","y":"16","width":"480","height":"480","rx":"120","fill":"url(#s2a-bg)"},[]],["rect",{"x":"16","y":"16","width":"480","height":"480","rx":"120","fill":"url(#s2a-ambient)"},[]],["rect",{"x":"16.75","y":"16.75","width":"478.5","height":"478.5","rx":"119.25","fill":"none","stroke":"#A5BFFF","stroke-opacity":".16","stroke-width":"1.5"},[]],["g",{"transform":"translate(52 52) scale(17)","fill":"none","stroke":"url(#s2a-brand)","stroke-linecap":"round","stroke-linejoin":"round","stroke-width":"2.7","filter":"url(#s2a-shadow)"},[["path",{"d":"m19.25 7.65-2.55-3.2a1.33 1.33 0 0 0-1.03-.5H8.58c-.34 0-.67.13-.91.37L4.15 7.65c-.93.88-.6 1.52.65 2.3l9.55 5.97"},[]],["path",{"d":"m4.75 16.35 2.55 3.2c.25.31.63.5 1.03.5h7.09c.34 0 .67-.13.91-.37l3.52-3.33c.93-.88.6-1.52-.65-2.3L9.65 8.08"},[]]]]],"nonzero"]};
let logoSeq = 0;
// 渐变按 id 引用，同一页出现多次时每份用自己的 id。
const logoSvg = key => { const [, box, nodes, rule] = LOGOS[key], n = '-' + ++logoSeq;
  const draw = ([tag, attrs, kids]) => { const a = {}; for (const [k, v] of Object.entries(attrs)) a[k] = k === 'id' ? v + n : v.replace(/url\(#([^)]+)\)/, 'url(#$1' + n + ')'); return h(tag === 'svg' ? 'g' : tag, a, kids.map(draw)); };
  return h('svg.mark', { viewBox: box, fill: 'currentColor', 'fill-rule': rule, 'aria-hidden': 'true' }, nodes.map(draw)); };
// 认不出的中转站用名字首字：provider 写成 'other:名字'。
const logoTile = (key, title, size, a11y) => h('span.logo2', { class: size, title, ...a11y }, LOGOS[key] ? logoSvg(key) : key === 'site' ? icon('site') : h('b', (title || '?').slice(0, 1)));
E.provider = (name, size = '') => { const [key, own] = String(name || 'other').split(':'); const title = LOGOS[key]?.[0] || own || (key === 'site' ? '站点' : '自定义'); return logoTile(key, title, size, { role: 'img', 'aria-label': title }); };
const CLIENTS = { 'codex-tui': 'codex', codex_exec: 'codex', 'claude-cli': 'claudecode', 'codex-cli': 'codex', 'claude-code': 'claudecode', 'cherry-studio': 'cherrystudio', 'open-webui': 'openwebui' };
E.client = (name, only) => {
  if (!name) return null;
  return h('span.client', { title: '客户端：' + name }, logoTile(CLIENTS[name] || 'other', name, 'xs', only ? { role: 'img', 'aria-label': name } : { 'aria-hidden': 'true' }), !only && h('span.cut', name));
};

// ---- 开始 ----
for (const [order, id, title, short] of [[1, 'board', '看板'], [2, 'requests', '请求'], [3, 'channels', '渠道'], [4, 'models', '模型'], [5, 'plugins', '插件'], [6, 'tray', '任务栏面板', '任务栏'], [7, 'settings', '设置']])
  pages.set(id, { id, title, short, icon: id, nav: true, order, blank: true, render: root => root.append(E.header({ title }), h('div.page', E.empty({ icon: id, title: '这一页还没做', text: '正在补上' }))) });
E.start = () => {
  started = true;
  document.body.append(h('a.skip', { href: '#main', onclick: event => { event.preventDefault(); main.focus(); } }, '跳到内容'), h('div.app', nav, main), voice);
  addEventListener('hashchange', follow);
  E.store.subscribe('settings.version', drawNav);
  follow();
};
return E;
})();
