const ICONS = {
  overview: 'M2 13.5h12M4 11V7M8 11V3M12 11V5.5',
  requests: 'M2.5 5h10M10 2.5 12.5 5 10 7.5M13.5 11h-10M6 8.5 3.5 11 6 13.5',
  channels: 'M3 2.5h10v4H3zM3 9.5h10v4H3zM5.5 4.5h.01M5.5 11.5h.01',
  models: 'M8 1.8 13.5 5v6L8 14.2 2.5 11V5zM2.5 5 8 8.2 13.5 5M8 8.2v6',
  plugins: 'M6 2v3M10 2v3M4 5h8v3a4 4 0 0 1-8 0zM8 12v2.5',
  settings: 'M2 4.5h7M12 4.5h2M10.5 3v3M2 11.5h2M7 11.5h7M5.5 10v3',
  close: 'M4 4l8 8M12 4l-8 8', plus: 'M8 3v10M3 8h10', check: 'M3 8.5 6.5 12 13 4.5', back: 'M10 3 5 8l5 5', next: 'M6 3l5 5-5 5',
  more: 'M3.5 8h.01M8 8h.01M12.5 8h.01', edit: 'M3 13l.6-2.8L10.8 3 13 5.2 5.8 12.4z', copy: 'M5.5 5.5h8v8h-8zM10.5 5.5v-3h-8v8h3',
  trash: 'M2.5 4.5h11M6 4.5v-2h4v2M4 4.5l.6 9h6.8l.6-9', undo: 'M5.5 3 2.5 6l3 3M2.5 6H10a3.5 3.5 0 0 1 0 7H7', play: 'M5 3l7.5 5L5 13z', refresh: 'M13 8a5 5 0 1 1-1.5-3.5M13 2.5v3h-3', search: 'M7 2.5a4.5 4.5 0 1 1 0 9 4.5 4.5 0 0 1 0-9M10.5 10.5l3 3',
};
const icon = name => h('svg.icon', { viewBox: '0 0 16 16', 'aria-hidden': 'true' }, h('path', { d: ICONS[name] }));
const iconButton = (name, label, onclick, props = {}) => h('button.icon-only.quiet', { type: 'button', 'aria-label': label, title: label, onclick, ...props }, icon(name));

// options 是 [[值, 文字]]。左右键也能换。
function segmented(label, options, value, change) {
  const step = event => {
    const move = { ArrowLeft: -1, ArrowRight: 1 }[event.key];
    const next = move && event.currentTarget.children[options.findIndex(([one]) => one === value) + move];
    if (!next) return;
    event.preventDefault();
    next.focus();
    next.click();
  };
  return h('div.segmented', { role: 'radiogroup', 'aria-label': label, onkeydown: step }, options.map(([one, text]) =>
    h('button', { type: 'button', role: 'radio', 'aria-checked': String(one === value), onclick: () => change(one) }, text)));
}
// items 是 [{label, icon, danger, disabled, onclick}]，空的会跳过。id 在页面里不能重复。
const menu = (id, label, items) => [
  iconButton('more', label, undefined, { popovertarget: id, 'aria-haspopup': 'true' }),
  h('div.menu', { id, popover: 'auto' }, items.filter(Boolean).map(one => h('button', { type: 'button', class: one.danger && 'danger', disabled: one.disabled, popovertarget: id, popovertargetaction: 'hide', onclick: one.onclick }, one.icon && icon(one.icon), one.label))),
];
// items 是 [[名字, 文字, 链接]]。
const tabs = (label, items, current) => h('nav.tabs', { 'aria-label': label }, items.map(([name, text, href]) => h('a', { href, 'aria-current': name === current && 'page' }, text)));
const skeleton = (rows = 3) => h('div.skeleton', { role: 'status' }, h('span.sr', t('正在读取…')), Array.from({ length: rows }, () => h('i')));

function toggle(on, label, key, change) {
  return h('button.switch', { role: 'switch', 'aria-checked': String(Boolean(on)), 'aria-label': label, title: label, disabled: busy(key), onclick: () => run(key, () => change(!on)) });
}
const setter = (on, label, path) => toggle(on, label, 'set' + path, value => configure({ [path]: value }));

function action(label, key, work, { kind = '', ok, disabled, title } = {}) {
  return h('button', { class: kind, disabled: disabled || busy(key), title, 'aria-busy': busy(key) && 'true', onclick: () => run(key, work, ok) }, busy(key) ? t('{0}…', label) : label);
}
function remover(label, key, question, work, then) {
  return h('button.danger', { disabled: busy(key), onclick: async () => {
    if (await ask({ title: label, text: question, yes: label }) && await run(key, work, t('已删除')) !== undefined) then?.();
  } }, label);
}
const badge = (text, kind = '', title) => h('span.badge', { class: kind, title }, text);
const field = (label, control) => h('label.field', label, control);
const kv = pairs => h('div.kv', pairs.filter(pair => pair && ![undefined, null, false, ''].includes(pair[1])).map(([name, value]) => [h('span', name), h('span.wrap', value)]));
const nothing = (title, text, ...actions) => h('div.box.empty', h('h2', title), h('p', text), h('div.row', actions));

async function copy(text) {
  try {
    await navigator.clipboard.writeText(text);
    return toast(t('已复制'));
  } catch {
    const area = h('textarea', { value: text, style: 'position:fixed;opacity:0' });
    (dialogs.at(-1)?.node || document.body).append(area);
    area.select();
    const done = document.execCommand('copy');
    area.remove();
    toast(done ? t('已复制') : t('这个浏览器不让复制。请手动选中文字。'), done ? 'ok' : 'warn');
  }
}
const copyable = text => h('div.row', h('span.mono.grow', text), h('button', { onclick: () => copy(text) }, t('复制')));

const VENDORS = {
  codex: ['Codex', '⌘'], openai: ['OpenAI', '✿'], deepseek: ['DeepSeek', '◆'], anthropic: ['Anthropic', 'A'], gemini: ['Gemini', '✦'],
  zhipu: ['Zhipu', '智'], ollama: ['Ollama', 'O'], openrouter: ['OpenRouter', '⇄'], kimi: ['Kimi', 'K'], vllm: ['vLLM', 'V'],
};
// 认不出厂商，或名字已经写着厂商，就不画。
function vendor(channel) {
  const known = [channel.preset, channel.discovery?.vendor].find(id => Object.hasOwn(VENDORS, id));
  if (!known) return null;
  const [name, mark] = VENDORS[known];
  if (channel.name === name) return null;
  const color = ['codex', 'openai', 'deepseek', 'anthropic', 'gemini'].includes(known) ? known : 'other';
  return h('span.pill', { class: 'v-' + color }, h('i', { 'aria-hidden': 'true' }, mark), name);
}

const PROTOCOLS = { chat: ['C', 'Chat Completions'], responses: ['R', 'Responses'], messages: ['M', 'Messages'], gemini: ['G', 'Gemini'] };
function endpoints(channel) {
  return h('span.eps', { role: 'list', 'aria-label': t('支持的接口') }, (channel.discovery?.endpoints || []).map(found => {
    const [mark, name] = PROTOCOLS[found.protocol];
    const word = { yes: t('可用'), no: t('不支持') }[found.status] || t('没测出来');
    const text = [name + t('：') + word, found.prefix, found.reason].filter(Boolean).join('\n');
    return h('span.ep', { role: 'listitem', class: found.status + ' ' + found.protocol, title: text, 'aria-label': text }, mark);
  }));
}

const health = recent => (recent?.length > 1 || recent?.[0] === false) && h('span.health', { role: 'img', 'aria-label': t('最近 {0} 次，失败 {1} 次', recent.length, recent.filter(ok => !ok).length), title: t('最近 {0} 次，失败 {1} 次', recent.length, recent.filter(ok => !ok).length) },
  recent.map(ok => h('i', { class: ok ? 'ok' : 'bad' })));

// 状态是「可用」时还要看最近的结果（旧的在前）：最后 3 次（至少 2 次）全失败标红，
// 至少 3 次结果且失败占一半及以上标黄。结果更少时不下结论。用的就是网关记的那份，不另存一套。
function recently(recent = []) {
  const last = recent.slice(-3);
  if (last.length > 1 && !last.includes(true)) return ['bad', t('最近都失败')];
  if (recent.length > 2 && recent.filter(ok => !ok).length * 2 >= recent.length) return ['warn', t('经常失败')];
}

function condition(account) {
  const status = account.status || {};
  // 渠道还没测出接口，或检测说这把密钥不对时，密钥账号不能写「可用」。
  const channel = account.kind === 'api_key' && status.state === 'ready' && state.channels.find(channel => channel.accounts.some(one => one.id === account.id));
  if (channel?.check?.cause === 'key' && channel.check.account === account.id) return ['bad', t('密钥无效')];
  // 和托盘面板同一条规则（balance.low）。只提醒，不停用：余额读数可能是旧的。最近都失败更要紧，先说它。
  if (status.state === 'ready' && account.balance?.low && recently(account.recent)?.[0] !== 'bad') return ['warn', account.balance.left <= 0 ? t('余额用完') : t('余额不足')];
  // 和横幅、详情读同一个 check。
  if (channel?.check && !channel.discovery.endpoints.length && !account.recent?.length) {
    const { state: step } = channel.check;
    return step === 'failed' ? ['bad', t('检测没成功')] : ['', step === 'running' ? t('正在检测…') : t('排队等检测…')];
  }
  switch (status.state) {
    case 'ready': return recently(account.recent) || (account.limited?.length ? ['warn', t('部分受限')] : ['ok', t('可用')]);
    case 'disabled': return ['', t('已停用')];
    case 'full': return ['warn', t('并发已满')];
    case 'refreshing': return ['warn', t('正在刷新登录')];
    case 'cooling': return ['bad', t('冷却中，{0}恢复', until(status.until_ms)), said({ zh: status.reason, en: meaning(status.rule) }) || meaning(status.rule)];
    case 'needs_login': return ['bad', t('需要重新登录'), said({ zh: status.reason, en: status.reason_en })];
    case 'restricted': return ['bad', t('受限制'), said({ zh: status.reason, en: status.reason_en })];
    default: return ['', status.state || t('未知')];
  }
}

function quota(windows) {
  if (!windows?.length) return null;
  return h('div.tight', windows.map(win => {
    const used = win.used_permille / 1000;
    return h('div.quota', { key: win.label, title: t('数据时间 {0}', moment(win.seen_at_ms)) }, h('span', win.label), meter(used), h('span.num', percent(used)),
      win.reset_at_ms ? h('span.sub', t('{0}重置', until(win.reset_at_ms))) : null);
  }));
}
const meter = part => h('div.meter', { class: part >= 0.95 ? 'full' : '' }, h('i', { style: 'width:' + Math.round(Math.min(1, Math.max(0, part)) * 100) + '%' }));

// 网关自己起的账号名。用户起的原样显示。
function labelOf(label) {
  const [, id] = /^账号 (\d+)$/.exec(label || '') || [];
  return id ? t('账号 {0}', id) : label === '客户端自带登录' ? t('客户端自带登录') : label;
}

// 有的数只看了一部分请求。列里的 rely 指着写比例的那一列，不到一半就标灰。
function doubt(columns, column, row) {
  const share = column.rely && row[columns.findIndex(one => one.key === column.rely)];
  return typeof share === 'number' && share < 0.5 && t('只有 {0} 的请求有依据，这个数说明不了问题', percent(share));
}
function reading(columns, column, row, i) {
  const why = doubt(columns, column, row);
  const shown = cell(column, row[i]);
  return why ? h('span.dim', { title: why }, shown) : shown;
}
function cell(column, value) {
  if (value === null || value === undefined) return column.empty === undefined ? h('span.dim', '—') : said(column.empty);
  if (column.key === 'request' && /^\d+$/.test(value)) return h('a', { href: to('requests', value) }, t('打开'));
  switch (column.kind) {
    case 'number': return typeof value === 'number' ? num(value) : String(value);
    case 'percent': return typeof value === 'number' ? percent(value) : String(value);
    case 'money': return typeof value === 'number' ? money(value) : String(value);
    case 'time': return typeof value === 'number' ? moment(value) : String(value);
    case 'bar': return typeof value === 'number' ? h('div.row', meter(value), percent(value)) : String(value);
    case 'tag': {
      const found = Object.hasOwn(column.values || {}, value) ? column.values[value] : String(value);
      return found.tone ? badge(said(found), { bad: 'bad', calm: 'calm', ok: 'ok' }[found.tone]) : said(found);
    }
    default: return typeof value === 'object' ? JSON.stringify(value) : column.key === 'account' ? labelOf(value) : String(value);
  }
}
const right = column => ['number', 'percent', 'money'].includes(column.kind) && 'r';

function grid(columns, rows, more) {
  if (!rows.length) return h('p.dim', t('还没有数据。'));
  const flip = rows.length <= 3 && columns.length > 5;
  return h('div.tight', h('div.box.scroll', h('table.data', flip
    ? h('tbody', columns.map((column, i) => h('tr', h('th', { scope: 'row' }, said(column.label) || column.key), rows.map(row => h('td', reading(columns, column, row, i))))))
    : [h('thead', h('tr', columns.map(column => h('th', { scope: 'col', class: right(column) }, said(column.label) || column.key)))),
      h('tbody', rows.map(row => h('tr', columns.map((column, i) => h('td', { class: right(column) }, reading(columns, column, row, i))))))])),
  more && h('p.sub', t('只显示前 {0} 行。', rows.length)));
}

const picked = {};
function chart(id, title, points, format) {
  const width = 480, height = 180, left = 4, foot = 4, top = 8;
  const most = Math.max(...points.map(point => point.value || 0), 0);
  const step = (width - left * 2) / points.length;
  const chosen = picked[id];
  const point = points[chosen];
  const y = value => top + (height - top - foot) * (1 - value / (most || 1));
  const pick = index => () => {
    if (picked[id] === index) return;
    picked[id] = index;
    draw();
  };
  const known = points.filter(p => p.value !== null).length;
  return h('div.box.pad.tight', { key: id }, h('div.row', h('h2.grow', title), h('span.num.dim', { 'aria-live': 'polite' }, point ? point.label + '  ' + (point.value === null ? t('没有数据') : format(point.value)) : t('最高 {0}', known ? format(most) : '—'))),
    h('svg.chart', { viewBox: '0 0 ' + width + ' ' + height, role: 'img', tabindex: '0', preserveAspectRatio: 'none', 'aria-label': t('{0}，{1} 到 {2}，最高 {3}。左右键逐个看。', title, points[0].label, points.at(-1).label, known ? format(most) : '—'),
      onpointerleave: pick(undefined),
      onkeydown: event => {
        const move = { ArrowLeft: -1, ArrowRight: 1 }[event.key];
        if (!move) return;
        event.preventDefault();
        pick(Math.min(points.length - 1, Math.max(0, (chosen ?? points.length) + move)))();
      } },
    h('line', { x1: left, x2: width - left, y1: height - foot, y2: height - foot }),
    points.map((p, i) => [
      p.value > 0 && h('rect.bar-v', { x: (left + i * step + 1).toFixed(1), width: (step - 2).toFixed(1), y: y(p.value).toFixed(1), height: (height - foot - y(p.value)).toFixed(1) }),
      h('rect.hit', { class: chosen === i ? 'on' : '', x: (left + i * step).toFixed(1), width: step.toFixed(1), y: 0, height: height - foot, onpointerenter: pick(i), onclick: pick(i) }),
    ])),
    h('div.axis', { 'aria-hidden': 'true', style: 'padding:0 ' + (left / width * 100) + '%;grid-template-columns:repeat(' + points.length + ',minmax(0,1fr))' }, points.map((p, i) => (points.length < 10 || i % 6 === 0) && h('span', { style: 'grid-column:' + (i + 1) }, p.label)).filter(Boolean)));
}

const views = slot => state.plugins.filter(plugin => plugin.enabled && !plugin.stopped)
  .flatMap(plugin => (plugin.manifest.view || []).map((view, index) => ({ plugin, view, index })).filter(({ view }) => view.slot === slot));

function pluginView({ plugin, view, index }, subject, hours) {
  const query = new URLSearchParams({ ...(subject && { subject }), ...(hours && { hours }) });
  const path = 'plugins/' + encodeURIComponent(plugin.id) + '/view/' + index + '?' + query;
  return h('section.tight', { key: plugin.id + index }, h('h3', said(view.label) || said(plugin.manifest.name) || plugin.id), show(path, viewBody, { every: 60000 }));
}
const viewBody = data => data.error ? h('div.note.error', h('div', data.error.message_zh ? said({ zh: data.error.message_zh, en: data.error.message_en }) : String(data.error)))
  : data.needs ? h('p.dim', t('要先启用插件：{0}', data.needs.map(pluginName).join(t('、'))))
    : grid(...liveRows(data), data.more);
// 带 account_id 列的插件表不列已经删掉的账号。同时带 channel_id 的（对比视图放在插件页上）
// 把两个编号写成名字，不然同一渠道同一模型的两行分不开；只带 account_id 的这一列不画。
function liveRows({ columns, rows }) {
  const at = columns.findIndex(column => column.key === 'account_id');
  if (at < 0) return [columns, rows];
  const channel = columns.findIndex(column => column.key === 'channel_id');
  if (channel >= 0) {
    return [columns.map((column, i) => i === at || i === channel ? { ...column, kind: 'text' } : column),
      rows.filter(row => accountOf(row[at])).map(row => row.map((value, i) => i === channel ? channelOf(value)?.name ?? value
        : i === at ? labelOf(accountOf(value).label) : value))];
  }
  const without = list => list.filter((_, i) => i !== at);
  return [without(columns), rows.filter(row => accountOf(row[at])).map(without)];
}
// 渠道和账号的插件表放在插件自己的页面上，这里只留一行链接。
function pluginLinks(slot, subject, leave) {
  const plugins = [...new Set(views(slot).map(one => one.plugin))];
  return plugins.length > 0 && h('p.sub.wrap', t('插件数据：'), plugins.map(plugin => [h('a', { href: to('plugins', 'p', plugin.id, slot, subject), onclick: leave }, said(plugin.manifest.name) || plugin.id), ' ']));
}
const pluginName = id => said(state.plugins.find(plugin => plugin.id === id)?.manifest.name) || id;

const limits = {};
// 长列表先画一段，点按钮再画下一段。
const head = (key, list, size = 100) => list.slice(0, limits[key] || size);
function more(key, list, size = 100) {
  const count = limits[key] || size;
  return list.length > count && h('button', { key: 'more-' + key, onclick: () => {
    limits[key] = count + size;
    draw();
  } }, t('再显示 {0} 个，共 {1} 个', Math.min(size, list.length - count), list.length));
}
const paged = (key, list, render, size) => [head(key, list, size).map(render), more(key, list, size)];

function result(value) {
  if (Array.isArray(value)) {
    if (!value.length) return h('p.dim', t('还没有数据。'));
    if (value.every(row => row && typeof row === 'object' && !Array.isArray(row) && !Object.values(row).some(part => String(part).length > 200))) {
      const names = [...new Set(value.flatMap(Object.keys))];
      return grid(names.map(key => ({ key })), value.map(row => names.map(name => row[name])));
    }
    return h('div.stack', value.map(result));
  }
  if (value && typeof value === 'object') return h('div.kv', Object.entries(value).map(([name, part]) => [h('span', name), result(part)]));
  const text = value === null ? '—' : String(value);
  return text.length > 200 || text.includes('\n') ? h('pre', { tabindex: '0' }, text) : h('span.wrap', text);
}

// 选一个渠道，不选就回 undefined。
function pickChannel(title) {
  return new Promise(resolve => {
    let chosen = String(state.channels[0]?.id ?? '');
    let answer;
    const dialog = openDialog({
      title: () => title,
      closed: () => resolve(answer),
      body: () => state.channels.length ? h('form.stack', { onsubmit: event => {
        event.preventDefault();
        answer = Number(chosen);
        closeDialog(dialog);
      } }, field(t('用哪个渠道'), h('select', { autofocus: true, value: chosen, onchange: event => {
        chosen = event.target.value;
        draw();
      } }, state.channels.map(channel => h('option', { value: channel.id }, channel.name)))), h('div.foot', h('button.primary', t('下一步')))) : h('p.dim', t('还没有渠道')),
    });
  });
}

// 插件的按钮。清单写了 slot 的画在对应的地方，并带上当前的请求、账号或渠道；写了 ask 的先问。
function pluginAction(plugin, one, context = {}) {
  const key = 'action-' + plugin.id + '-' + one.id + JSON.stringify(context);
  const label = said(one.label) || one.id;
  return h('button', { key, disabled: busy(key), onclick: async () => {
    const args = { ...context };
    if (one.ask?.includes('channel')) {
      args.channel = await pickChannel(label);
      if (args.channel === undefined) return;
    }
    if (one.confirm && !await ask({ title: label, text: said(one.confirm), yes: label, danger: false })) return;
    const answer = await run(key, () => api('POST', 'plugins/' + encodeURIComponent(plugin.id) + '/action/' + encodeURIComponent(one.id), args));
    if (answer === undefined) return;
    reload('plugins');
    if (answer === true || !Object.keys(answer).length) return toast(t('已完成'));
    const dialog = openDialog({ title: () => label, big: true, body: () => h('div.stack', result(answer), h('div.foot', h('button', { onclick: () => closeDialog(dialog) }, t('关闭')))) });
  } }, busy(key) ? t('{0}…', label) : label);
}
// codex-guard 的账号按钮不在这里画：账号卡片上已经有，只给 Codex 账号，避开时才有「放回」。
const pluginActions = (slot, context) => state.plugins.filter(plugin => plugin.enabled && !plugin.stopped && !(slot === 'account' && plugin.id === 'codex-guard'))
  .flatMap(plugin => (plugin.manifest.action || []).filter(one => one.slot === slot).map(one => pluginAction(plugin, one, context)));

function arranger(move) {
  return index => h('button.grip', {
    'aria-label': t('调整顺序。按上下键移动。'),
    title: t('拖动，或按上下键'),
    onkeydown: event => {
      const step = { ArrowUp: -1, ArrowDown: 1 }[event.key];
      if (!step) return;
      event.preventDefault();
      move(index, index + step);
    },
    onpointerdown: event => {
      const grip = event.currentTarget;
      const item = grip.closest('[data-drag]');
      const list = [...item.parentElement.children].filter(node => node.matches('[data-drag]'));
      const from = list.indexOf(item);
      const tops = list.map(node => node.getBoundingClientRect());
      const start = event.clientY;
      let target = from;
      grip.setPointerCapture(event.pointerId);
      item.classList.add('dragging');
      grip.onpointermove = move => {
        item.style.transform = 'translateY(' + (move.clientY - start) + 'px)';
        target = tops.filter((box, i) => i !== from && move.clientY > box.top + box.height / 2).length;
      };
      grip.onpointerup = grip.onpointercancel = up => {
        grip.onpointermove = grip.onpointerup = grip.onpointercancel = null;
        item.classList.remove('dragging');
        item.style.transform = '';
        if (up.type === 'pointerup' && target !== from) move(from, target);
      };
    },
  }, '⠿');
}
