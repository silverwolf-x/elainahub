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
  if (item.aborted) return ['warn', t('已取消')];
  if (item.status >= 200 && item.status < 300 && !item.error) return ['good', String(item.status)];
  return ['err', String(item.status || t('失败'))];
}

function requestsPage() {
  const set = name => event => restart({ ...log.filter, [name]: event.target.value });
  const pick = (name, label, options) => h('select', { 'aria-label': label, value: log.filter[name] || '', onchange: set(name) }, h('option', { value: '' }, label), options.map(([value, text]) => h('option', { value }, text)));
  const named = log.filter.account && state.channels.flatMap(channel => channel.accounts).find(account => account.id === Number(log.filter.account));
  if (!log.items.length && !log.done && !log.error) older();
  const height = rowHeight();
  const first = Math.max(0, Math.floor(log.scroll / height) - 8);
  const last = Math.min(log.items.length, first + Math.ceil((log.box?.clientHeight || 900) / height) + 16);
  if (last > log.items.length - 20 && !log.done && !log.busy && !log.error && log.items.length) older();
  return [
    h('div.bar', { key: 'bar' }, h('h1', t('请求')),
      pick('upstream', t('所有渠道'), state.channels.map(channel => [channel.id, channel.name])),
      pick('outcome', t('所有结果'), [['ok', t('成功')], ['error', t('失败')], ['empty', t('空回复')], ['canceled', t('已取消')], ['incomplete', t('没说完')]]),
      pick('client', t('所有客户端'), state.clients.map(client => [client.id, client.id])),
      h('input', { type: 'search', placeholder: t('模型名，按回车'), 'aria-label': t('按模型找'), value: typed('find', 'log') ?? log.filter.model ?? '', style: 'width:190px', oninput: event => type('find', 'log', event.target.value), onchange: set('model') }),
      log.filter.account && badge(t('账号：{0}', labelOf(named?.label) || log.filter.account), 'calm'),
      filtered() && h('button', { onclick: () => {
        drafts.get('find')?.delete('log');
        restart({});
      } }, t('清掉筛选'))),
    log.fresh > 0 && h('div', { key: 'fresh' }, h('button', { onclick: () => restart() }, t('有新的请求，点这里看'))),
    log.error && h('div.note.error', { key: 'error', role: 'alert' }, h('div', t('读取失败：{0}', log.error)), h('button', { onclick: older }, t('重试'))),
    log.items.length || log.busy || log.error ? h('div.box.vlist', { key: 'list', id: 'log', role: 'list', 'aria-label': t('请求'), onscroll: event => {
      const moved = event.target.scrollTop - log.shown;
      if (!moved) return;
      log.shown += moved;
      log.scroll += moved;
      draw();
    } },
    h('div.vhead', { key: 'head', 'aria-hidden': 'true' }, [t('时间'), t('渠道'), t('结果'), t('模型')].map(label => h('span', label)), [t('首字'), t('次数'), t('输入'), t('缓存'), t('输出'), t('总时长'), t('网关'), t('接口')].map(label => h('span.r', label))),
    h('div', { key: 'top', style: 'height:' + first * height + 'px' }),
    log.items.slice(first, last).map(requestRow),
    h('div', { key: 'bottom', style: 'height:' + (log.items.length - last) * height + 'px' }),
    log.busy && h('p.dim.pad', { key: 'busy', role: 'status' }, t('正在读取…')))
      : h('div', { key: 'none' }, filtered() ? nothing(t('没有符合的请求'), t('换个条件试试。')) : nothing(t('还没有请求'), t('把客户端接到网关，发一句话，这里就会出现。'), h('a.button', { href: to('connect') }, t('看怎么接')))),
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
  return h('a.vrow', { key: item.id, href: to('requests', item.id), role: 'listitem' },
    h('span.at.num', { title: moment(item.time_ms) }, moment(item.time_ms)),
    h('span.ch.cut', { title: item.channel }, item.channel || '—'),
    h('span.st', { class: kind, title: item.error }, text),
    h('span.m', h('span.cut', { title: item.model }, item.model || '—'), wrong && h('span.badge', { title: wrong, 'aria-label': wrong }, t('不符')),
      item.plugin && h('span.badge.calm.cut', { title: t('插件「{0}」代发', pluginName(item.plugin)) }, pluginName(item.plugin)), item.replay_of && badge(t('重放'), 'calm', t('重放的是 {0}', item.replay_of))),
    [item.ttft_ms === null ? '—' : millis(item.ttft_ms), num(item.attempts), compact(taken(item.usage)), compact(item.usage.cache_read), compact(item.usage.output), millis(item.duration_ms), micros(item.gw_us), PROTOCOLS[item.protocol]?.[0] || item.protocol]
      .map(value => h('span.r', value)));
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
    guess: t('没有更合适的，先试它'), login: t('用客户端自己的登录'), replay: t('同一个账号再试一次'), strip: t('去掉不兼容的内容后重试'), refresh: t('刷新登录后重试'), tier: t('这一层轮到它'), plugin: t('插件指定的账号'),
  }[why] || why;
}
const accountOf = id => state.channels.flatMap(channel => channel.accounts).find(account => account.id === id);

let detail = null;
function openRequest(id) {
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
      if (route.page === 'requests' && route.args[0]) go('requests');
    },
  });
}

const headers = (label, list) => list?.length > 0 && h('details', { key: label }, h('summary', t('{0}，{1} 个头', label, list.length)), kv(list.map(([name, value]) => [name, h('span.mono', value)])));
const tokens = usage => [t('输入 {0}', num(usage.input)), usage.cache_read && t('缓存读 {0}', num(usage.cache_read)), usage.cache_write && t('缓存写 {0}', num(usage.cache_write)), t('输出 {0}', num(usage.output)), usage.reasoning && t('其中推理 {0}', num(usage.reasoning))].filter(Boolean).join(' · ');

function requestDetail(one) {
  const agents = [t('其他客户端'), 'Claude Code', 'Codex'];
  const classes = [null, t('主对话'), t('子代理'), t('工作流'), t('压缩对话'), t('起标题之类的小请求')];
  const operations = [t('生成'), t('数 token'), t('压缩'), t('列模型')];
  const outcomes = [t('成功'), t('空回复'), t('失败'), t('已取消'), t('没说完')];
  return h('div.stack',
    kv([[t('时间'), moment(one.time_ms)], [t('结果'), [outcomes[one.outcome], one.status && 'HTTP ' + one.status].filter(Boolean).join(' · ')], [t('模型'), one.model], [t('上游回报的模型'), one.model_mismatch ? t('{0}（和网关发的不同）', one.reported_model) : one.reported_model],
      one.plugin && [t('代发的插件'), badge(pluginName(one.plugin), 'calm')], one.replay_of && [t('重放的请求'), h('a', { href: to('requests', one.replay_of) }, one.replay_of)],
      !one.plugin && [t('客户端'), [one.client, agents[one.agent], classes[one.class]].filter(Boolean).join(' · ')], [t('接口'), [PROTOCOLS[one.protocol]?.[1] || one.protocol, operations[one.operation], one.stream && t('流式')].filter(Boolean).join(' · ')],
      [t('用时'), [one.ttft_ms !== null && t('首字 {0}', millis(one.ttft_ms)), t('总共 {0}', millis(one.duration_ms)), t('网关 {0}', micros(one.gw_us))].filter(Boolean).join(' · ')], [t('用量'), tokens(one.usage)], [t('请求大小'), bytes(one.body_bytes)], [t('会话'), one.session && h('span.mono', one.session)]]),
    one.error && h('div.note.error', h('div.wrap', one.error)),
    h('section.tight', h('h2', t('走过的上游，{0} 次', one.tries.length)), one.tries.length ? one.tries.map(found => attempt(found, one.protocol)) : h('p.dim', t('没有发给任何上游。'))),
    one.skipped.length > 0 && h('section.tight', h('h2', t('跳过的账号')), kv(one.skipped.map(([id, why]) => [labelOf(accountOf(id)?.label) || t('账号 {0}', id), why]))),
    one.views.filter(view => view.error || view.needs || view.rows.length).map(view => h('section.tight', { key: view.plugin + view.index }, h('h2', said(view.label) || pluginName(view.plugin)), viewBody(view))),
    h('div.row', pluginActions('request', { request: one.id })),
    h('section.tight', h('h2', t('请求头和响应头')), h('p.sub', t('密钥一类的值只留长度或短指纹。')), headers(t('客户端 → 网关'), one.req_headers), headers(t('网关 → 客户端'), one.sent_headers), h('p.sub', t('发给上游的和上游发回的，在上面每一次里。'))));
}

function attempt(one, asked) {
  const good = one.status >= 200 && one.status < 300 && !one.rule;
  return h('div.try', { key: one.seq, class: good ? 'ok' : 'bad' },
    h('div.row', h('b', '#' + one.seq), h('a', { href: to('channels', one.channel_id) }, one.channel), h('span', labelOf(one.account)), h('span', { class: good ? 'good' : 'err' }, one.status || t('没有回应')), one.rule > 0 && badge('R' + one.rule + ' ' + meaning(one.rule), 'bad')),
    h('span.sub.wrap', [reasonOf(one.why), one.protocol && one.protocol !== asked && t('转成 {0} 接口', PROTOCOLS[one.protocol]?.[1] || one.protocol), one.model_sent && t('发出的模型 {0}', one.model_sent), one.ttft_ms !== null && t('首字 {0}', millis(one.ttft_ms)), t('用时 {0}', millis(one.duration_ms)), one.usage_state === 'missing' ? t('上游没报用量') : tokens(one.usage)].filter(Boolean).join(' · ')),
    headers(t('网关 → 上游'), one.req_headers), headers(t('上游 → 网关'), one.res_headers), headers(t('回复内容里带的'), one.stream_headers));
}
