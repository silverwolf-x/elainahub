const log = { items: [], filter: {}, turn: 0, busy: false, done: false, error: '', fresh: 0, latest: 0, scroll: 0, shown: 0, box: null };
const PAGE = 100, KEEP = 5000;
const filtered = () => Object.values(log.filter).some(Boolean);
const rowHeight = () => matchMedia('(max-width:640px)').matches ? 58 : 38;

function restart(filter = log.filter) {
  Object.assign(log, { items: [], filter, turn: log.turn + 1, busy: false, done: false, error: '', fresh: 0, scroll: 0 });
  draw();
}

async function older() {
  if (log.busy) return;
  const turn = log.turn;
  log.busy = true;
  log.error = '';
  const last = log.items.at(-1);
  const query = new URLSearchParams({ limit: PAGE, ...(last && { before: last.id }) });
  for (const [name, value] of Object.entries(log.filter)) if (value) query.set(name, value);
  try {
    const { items } = await api('GET', 'requests?' + query);
    if (turn !== log.turn) return;
    const have = new Set(log.items.map(item => item.id));
    log.items.push(...items.filter(item => !have.has(item.id)));
    log.done = items.length < PAGE;
    log.latest ||= Date.now();
  } catch (error) {
    if (turn !== log.turn) return;
    log.error = explain(error);
  }
  log.busy = false;
  draw();
}

function arrived(item) {
  log.latest = Date.now();
  if (filtered()) {
    log.fresh += 1;
    return;
  }
  if (!log.items.length && !log.done) return;
  if (log.items.some(one => one.id === item.id)) return;
  log.items.unshift(item);
  if (log.scroll > 0) log.scroll += rowHeight();
  else if (log.items.length > KEEP) {
    log.items.length = KEEP;
    log.done = false;
  }
}
function missed() {
  log.latest = Date.now();
  if (log.scroll > 0 || filtered()) log.fresh += 1;
  else restart();
}

function outcomeOf(item) {
  // aborted 包括客户端取消和上游中途断开两种。
  if (item.aborted) return ['warn', item.incomplete ? t('中途断开') : t('已取消')];
  if (item.status >= 200 && item.status < 300 && !item.error) return ['good', String(item.status)];
  return ['err', String(item.status || t('失败'))];
}

const ORIGINS = () => [['client', t('客户端请求')], ['probe', t('探测')], ['hidden', t('隐藏提示词检测')], ['test', t('测试')], ['plugin', t('插件')]];
const originOf = item => item.origin || (item.plugin ? 'plugin' : 'client');
const originTag = item => originOf(item) === 'client' ? null : h('span.badge.calm.cut', item.plugin ? pluginName(item.plugin) : new Map(ORIGINS()).get(originOf(item)) || originOf(item));

function costOf(item) {
  if (item.cost_state === 'unpriced') return item.cost_pending ? t('待补算') : t('没有价格');
  if (item.cost_state === 'unknown') return item.error || item.aborted || item.status >= 400 ? '—' : t('没报用量');
  if (typeof item.cost_usd !== 'number') return '—';
  return item.cost_state === 'partial' ? t('至少 {0}', money(item.cost_usd)) : money(item.cost_usd);
}

// 筛选写在地址里，别的页面可以直接链过来：#/requests/?origin=test
const FILTERS = ['upstream', 'outcome', 'origin', 'client', 'model', 'account'];
const queryOf = filter => String(new URLSearchParams(FILTERS.filter(name => filter[name]).map(name => [name, filter[name]])));
const home = () => queryOf(log.filter) ? to('requests', '?' + queryOf(log.filter)) : to('requests');

function syncAddress() {
  const query = queryOf(log.filter);
  log.address = query && '?' + query;
  history.replaceState(null, '', home());
  route.args = query ? [log.address] : [];
}

function setFilter(filter) {
  drafts.get('find')?.delete('log');
  restart(filter);
  syncAddress();
}

function requestsPage(args) {
  const asked = args[0]?.startsWith('?') ? args[0] : '';
  if (asked && asked !== log.address) {
    log.address = asked;
    restart(Object.fromEntries(new URLSearchParams(asked)));
  } else if (!args.length && queryOf(log.filter)) syncAddress();
  const set = name => event => setFilter({ ...log.filter, [name]: event.target.value });
  const pick = (name, label, options) => h('select', { 'aria-label': label, value: log.filter[name] || '', onchange: set(name) }, h('option', { value: '' }, label), options.map(([value, text]) => h('option', { value }, text)));
  const named = log.filter.account && accountOf(Number(log.filter.account));
  if (!log.items.length && !log.done && !log.error) older();
  const height = rowHeight();
  const first = Math.max(0, Math.floor(log.scroll / height) - 8);
  const last = Math.min(log.items.length, first + Math.ceil((log.box?.clientHeight || 900) / height) + 16);
  if (last > log.items.length - 20 && !log.done && !log.busy && !log.error && log.items.length) older();
  return [
    h('div.bar', { key: 'bar' }, h('h1', t('请求')),
      pick('upstream', t('所有渠道'), state.channels.map(channel => [channel.id, channel.name])),
      h('input', { type: 'search', placeholder: t('模型名，按回车'), 'aria-label': t('按模型找'), value: typed('find', 'log') ?? log.filter.model ?? '', style: 'width:180px', oninput: event => type('find', 'log', event.target.value), onchange: set('model') }),
      pick('outcome', t('所有结果'), [['ok', t('成功')], ['error', t('失败')], ['empty', t('空回复')], ['canceled', t('已取消')], ['incomplete', t('中途断开')]]),
      pick('origin', t('所有来源'), ORIGINS()),
      pick('client', t('所有客户端'), state.clients.map(client => [client.id, client.id])),
      log.filter.account && badge(t('账号：{0}', labelOf(named?.label) || log.filter.account), 'calm'),
      filtered() && h('button', { onclick: () => setFilter({}) }, t('清掉筛选'))),
    log.fresh > 0 && h('div', { key: 'fresh' }, h('button', { onclick: () => restart() }, t('有新的请求，点这里看'))),
    log.error && h('div.note.error', { key: 'error', role: 'alert' }, h('div', t('读取失败：{0}', log.error)), h('button', { onclick: older }, t('重试'))),
    log.items.length || log.busy || log.error ? h('div.box.vlist.reqs', { key: 'list', id: 'log', role: 'list', 'aria-label': t('请求'), onscroll: event => {
      const moved = event.target.scrollTop - log.shown;
      if (!moved) return;
      log.shown += moved;
      log.scroll += moved;
      draw();
    } },
    h('div.vhead', { key: 'head', 'aria-hidden': 'true' }, h('span', t('时间')), h('span', t('客户端 → 渠道')), h('span', t('模型')), h('span.r', t('输入 / 输出')), h('span.r', t('花费')), h('span.r', t('用时')), h('span.r', t('结果'))),
    h('div', { key: 'top', style: 'height:' + first * height + 'px' }),
    log.items.slice(first, last).map(requestRow),
    h('div', { key: 'bottom', style: 'height:' + (log.items.length - last) * height + 'px' }),
    log.busy && h('p.dim.pad', { key: 'busy', role: 'status' }, t('正在读取…')))
      : h('div', { key: 'none' }, filtered() ? nothing(t('没有符合的请求'), t('换个条件试试。')) : nothing(t('还没有请求'), t('把客户端接到网关，发一句话，这里就会出现。'))),
  ];
}
// 滚动事件晚到。新请求可能已经又挪了 log.scroll，所以事件里只加上和 log.shown 的差。
function placeLog() {
  log.box = document.getElementById('log');
  if (!log.box) return;
  if (Math.abs(log.box.scrollTop - log.scroll) > 1) log.box.scrollTop = log.scroll;
  log.scroll = log.shown = log.box.scrollTop;
}

function requestRow(item) {
  const [kind, text] = outcomeOf(item);
  const wrong = item.model_mismatch && t('上游回报的模型是 {0}，网关发的不是它', item.reported_model);
  const path = [item.client || item.plugin && pluginName(item.plugin), item.channel].filter(Boolean).join(' → ') || '—';
  const input = taken(item.usage), cached = item.usage.cache_read;
  return h('div.vrow', { key: item.id, role: 'listitem', onclick: () => go('requests', item.id) },
    h('a.at.num', { href: to('requests', item.id), title: moment(item.time_ms) }, moment(item.time_ms)),
    h('span.ch.cut', { title: path }, path),
    h('span.m', h('span.cut', { title: item.model }, item.model || '—'), wrong && h('span.badge', { title: wrong, 'aria-label': wrong }, t('不符')), originTag(item), item.replay_of && badge(t('重放'), 'calm')),
    h('span.tk.r', { title: tokens(item.usage) }, input || item.usage.output ? compact(input) + ' / ' + compact(item.usage.output) : '—', cached > 0 && h('small.dim', ' ' + t('缓存 {0}', percent(cached / input)))),
    h('span.cost.r', costOf(item)),
    h('span.du.r', millis(item.duration_ms)),
    h('span.st.r', { class: kind, title: item.error }, text),
    h('button.quiet.hd', { type: 'button', title: t('请求头和响应头'), onclick: event => {
      event.stopPropagation();
      openHeaders(item.id);
    } }, t('请求头')));
}

let side = null;
function openHeaders(id) {
  if (side) closeDialog(side);
  const view = { seq: null };
  // 上一个请求的搜索词不带过来，不然看起来像没记下请求头。
  drafts.delete('headers');
  const mine = side = openPanel({
    title: () => t('请求头和响应头'),
    body: () => show('requests/' + encodeURIComponent(id) + '/headers', data => headerPanel(data, view)),
    closed: () => {
      if (side === mine) side = null;
    },
  });
}

// 遮盖的写法是网关按中文存的，显示和复制时换成当前语言。
const unmask = value => value.replace(/\[已隐藏，(\d+) 字节\]/g, (_, size) => t('[已隐藏，{0} 字节]', size));

function headerPanel({ attempts, client }, view) {
  const one = attempts.find(found => found.seq === view.seq) || attempts.at(-1);
  const find = (typed('headers', 'find') || '').toLowerCase();
  const groups = [
    ...(one ? [[t('发给上游的'), one.sent], [t('上游回的'), one.received], [t('回复内容里带的'), one.stream]] : []),
    [t('客户端发来的'), client.received], [t('回给客户端的'), client.sent],
  ].filter(([, list]) => list?.length);
  const matched = list => list.filter(header => (header.name + ': ' + unmask(header.value)).toLowerCase().includes(find));
  const whole = groups.map(([label, list]) => ['# ' + label, ...list.map(header => header.name + ': ' + unmask(header.value))].join('\n')).join('\n\n');
  return h('div.stack',
    attempts.length > 1 && h('div.row', attempts.map(found => h(found === one ? 'button.primary' : 'button', { key: found.seq, type: 'button', 'aria-pressed': String(found === one), onclick: () => {
      view.seq = found.seq;
      draw();
    } }, '#' + found.seq + ' ' + (found.status || t('没有回应'))))),
    one && h('p.sub.wrap', one.channel + ' · ' + labelOf(one.account)),
    h('div.row', h('input', { type: 'search', placeholder: t('找一个头'), 'aria-label': t('找一个头'), value: typed('headers', 'find') ?? '', oninput: event => {
      type('headers', 'find', event.target.value);
      draw();
    } }), h('button', { type: 'button', onclick: () => copy(whole) }, t('整份复制'))),
    groups.length > 0 && !groups.some(([, list]) => matched(list).length) && h('p.dim', t('没有匹配')),
    groups.length ? groups.map(([label, list]) => {
      const found = matched(list);
      return found.length > 0 && h('section.tight', { key: label }, h('h2', label), h('div.kv.heads', found.map(header => [h('span.mono', header.name), h('span.mono.wrap', unmask(header.value), header.masked && badge(t('已打码'), 'calm'))])));
    }) : h('p.dim', t('没有记下请求头。')));
}

function meaning(rule) {
  return {
    0: t('客户端取消了'), 1: t('网关自己出错'), 2: t('客户端自己的登录被拒，原样返回'), 10: t('连不上'), 11: t('旧连接已断开'), 12: t('等不到第一个字'), 13: t('刚开始回复就断开'),
    14: t('请求转不成这个渠道的接口'), 15: t('回复到一半断开'), 16: t('已经发出，但没有结果'), 20: t('额度窗口用完了'), 21: t('余额不足'), 22: t('被限流（429）'), 23: t('要求付费（402）'), 31: t('密钥无效（401）'),
    32: t('被 Cloudflare 拦截'), 33: t('地区不支持'), 34: t('被拒绝（403）'), 35: t('登录过期，先刷新'), 40: t('模型不存在，或没有权限'), 41: t('加密的推理内容被拒，去掉后重试'), 42: t('请求本身有误'),
    43: t('地址不存在（404），请检查渠道地址'), 44: t('上游要求跳转，请检查渠道地址'), 50: t('上游过载'), 51: t('上游内部错误'), 60: t('上游回了成功，但正文读不懂'), 61: t('空回复，换下一个'), 99: t('不认识的错误'),
  }[rule] || '';
}
function reasonOf(why) {
  return {
    weighted: t('按权重轮到它'), priority: t('按优先级轮到它'), least_used: t('它剩余额度最多'), least_inflight: t('它最空闲'), prefer: t('沿用会话的账号'), avoid: t('别的账号要先避开'),
    guess: t('没有更合适的，先试它'), login: t('用客户端自己的登录'), replay: t('同一个账号再试一次'), strip: t('去掉不兼容的内容后重试'), refresh: t('刷新登录后重试'), tier: t('这一层轮到它'), plugin: t('插件代发'),
    probe: t('添加渠道时的探测'), hidden: t('隐藏提示词检测'), test: t('手动测试'),
  }[why] || why;
}
const accountOf = id => state.channels.flatMap(channel => channel.accounts).find(account => account.id === id);

let detail = null;
function openRequest(id) {
  if (id.startsWith('?')) {
    for (const dialog of [...dialogs]) closeDialog(dialog);
    return;
  }
  if (detail?.id === id) return;
  const before = detail;
  detail = null;
  if (before) closeDialog(before);
  const mine = detail = openDialog({
    id,
    big: true,
    title: () => t('请求详情'),
    body: () => show('requests/' + encodeURIComponent(id), requestDetail),
    closed: () => {
      if (detail !== mine) return;
      detail = null;
      if (route.page === 'requests' && route.args[0] === id) location.hash = home();
    },
  });
}

const tokens = usage => !taken(usage) && !usage.output ? '—' : [t('输入 {0}', num(usage.input)), usage.cache_read && t('缓存读 {0}', num(usage.cache_read)), usage.cache_write && t('缓存写 {0}', num(usage.cache_write)), t('输出 {0}', num(usage.output)), usage.reasoning && t('其中推理 {0}', num(usage.reasoning))].filter(Boolean).join(' · ');

// 后端给的计价说明，补算的带着日期。
function noted(part) {
  const late = /^事后补算（(.+) 的(价表|手写价)）$/.exec(part);
  if (!late) return t(part);
  return late[2] === '价表' ? t('事后补算（{0} 的价表）', late[1]) : t('事后补算（{0} 的手写价）', late[1]);
}

function formula(bill) {
  const kinds = { input: t('输入'), cache_read: t('缓存读'), cache_write: t('缓存写'), cache_write_1h: t('缓存写（1 小时）'), output: t('输出') };
  return h('div.tight', { key: bill.seq },
    h('div.row', h('b', '#' + bill.seq), h('b', costOf({ cost_usd: bill.usd, cost_state: bill.state, cost_pending: bill.pending })), bill.note && bill.note.split('、').map(part => badge(noted(part), 'calm'))),
    bill.lines.map(line => h('div.sub.num.wrap', { key: line.kind }, t('{0}：{1} × {2}/百万 = {3}', kinds[line.kind] || line.kind, num(line.tokens), money(line.per_million), money(line.usd)))));
}

function requestDetail(one) {
  const outcomes = [t('成功'), t('空回复'), t('失败'), t('已取消'), t('中途断开')];
  const views = one.views.filter(view => view.error || view.needs || view.rows.length);
  const actions = pluginActions('request', { request: one.id });
  return h('div.stack',
    kv([[t('结果'), [outcomes[one.outcome], one.status && 'HTTP ' + one.status].filter(Boolean).join(' · ')], [t('花费'), costOf(one)], [t('时间'), moment(one.time_ms)],
      [t('模型'), one.model], [t('上游回报的模型'), one.model_mismatch && t('{0}（和网关发的不同）', one.reported_model)],
      [t('来源'), originTag(one)], [t('客户端'), one.client],
      [t('用时'), [one.ttft_ms !== null && t('首字 {0}', millis(one.ttft_ms)), t('总共 {0}', millis(one.duration_ms))].filter(Boolean).join(' · ')], [t('用量'), tokens(one.usage)]]),
    one.error && h('div.note.error', h('div.wrap', one.error)),
    h('div.row', h('button', { type: 'button', onclick: () => openHeaders(one.id) }, t('请求头和响应头'))),
    one.bill?.length > 0 && h('section.tight', h('h2', t('花费怎么算的')), one.bill.map(formula)),
    h('section.tight', h('h2', t('走过的上游，{0} 次', one.tries.length)), one.tries.length ? one.tries.map(found => attempt(found, one.protocol)) : h('p.dim', t('没有发给任何上游。'))),
    one.skipped.length > 0 && h('section.tight', h('h2', t('跳过的账号')), kv(one.skipped.map(([id, why]) => [labelOf(accountOf(id)?.label) || t('账号 {0}', id), reasonOf(why)]))),
    h('details', h('summary', t('调试')), h('div.stack',
      kv([[t('接口'), [PROTOCOLS[one.protocol]?.[1] || one.protocol, one.stream && t('流式')].filter(Boolean).join(' · ')], [t('网关耗时'), micros(one.gw_us)], [t('请求大小'), bytes(one.body_bytes)], [t('会话'), one.session && h('span.mono', one.session)], [t('重放的请求'), one.replay_of && h('a', { href: to('requests', one.replay_of) }, one.replay_of)]]),
      views.map(view => h('section.tight', { key: view.plugin + view.index }, h('h2', said(view.label) || pluginName(view.plugin)), viewBody(view))),
      actions.length > 0 && h('div.row', actions))));
}

function attempt(one, asked) {
  const good = one.status >= 200 && one.status < 300 && !one.rule;
  return h('div.try', { key: one.seq, class: good ? 'ok' : 'bad' },
    h('div.row', h('b', '#' + one.seq), h('a', { href: to('channels', one.channel_id) }, one.channel), h('span', labelOf(one.account)), h('span', { class: good ? 'good' : 'err' }, one.status || t('没有回应')), one.rule > 0 && badge(meaning(one.rule), 'bad')),
    h('span.sub.wrap', [reasonOf(one.why), one.protocol && one.protocol !== asked && t('转成 {0} 接口', PROTOCOLS[one.protocol]?.[1] || one.protocol), one.model_sent && t('发出的模型 {0}', one.model_sent), one.ttft_ms !== null && t('首字 {0}', millis(one.ttft_ms)), t('用时 {0}', millis(one.duration_ms)), taken(one.usage) || one.usage.output ? tokens(one.usage) : good && t('上游没报用量')].filter(Boolean).join(' · ')));
}
