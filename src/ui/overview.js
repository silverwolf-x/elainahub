const HOUR = 3600000;
const sum = (rows, pick) => rows.reduce((all, row) => all + (pick(row) || 0), 0);
const taken = usage => usage.input + usage.cache_read + usage.cache_write;

function overviewPage() {
  return h('div.stack',
    h('div.bar', h('h1', t('概览'))),
    state.channels.length ? null : guide(),
    attention(),
    show('usage?by=hour&hours=24', overview, { every: log.latest > (cache.get('usage?by=hour&hours=24')?.at || 0) ? 5000 : 60000 }),
    views('overview').map(found => pluginView(found, undefined, 24)));
}

function guide() {
  return h('section.box.pad.stack', h('h2', t('三步开始')), h('ol.steps',
    h('li', t('添加一个渠道：填上游的地址和密钥，或登录订阅账号。'), ' ', h('a', { href: to('channels') }, t('去添加'))),
    h('li', t('把客户端接到网关：复制一段设置就行。'), ' ', h('a', { href: to('connect') }, t('看怎么接'))),
    h('li', t('发一句话，然后在「请求」里看它走了哪里。'))));
}

function attention() {
  const found = state.channels.filter(channel => channel.enabled).flatMap(channel => channel.accounts.map(account => ({ channel, account, now: condition(account) }))).filter(({ now }) => now[0] === 'bad');
  if (!found.length) return null;
  return h('section.box.pad.tight', h('h2', t('需要处理的账号')), paged('attention', found, ({ channel, account, now }) => h('div.row', { key: account.id }, h('span.dot.bad'),
    h('a', { href: to('channels', channel.id) }, channel.name + ' / ' + labelOf(account.label)), h('span', now[1]), now[2] && h('span.sub.wrap', now[2])), 20));
}

function overview({ items }) {
  const now = Math.floor(Date.now() / HOUR) * HOUR;
  const byHour = new Map(items.map(row => [Number(row.key), row]));
  const hours = Array.from({ length: 24 }, (_, i) => now - (23 - i) * HOUR).map(key => ({ label: hourOf(key), row: byHour.get(key) }));
  const midnight = new Date().setHours(0, 0, 0, 0);
  const today = items.filter(row => Number(row.key) >= midnight);
  const requests = sum(today, row => row.requests);
  const errors = sum(today, row => row.errors);
  const input = sum(today, row => taken(row.usage));
  const card = (label, value, more) => h('div.card', h('span.dim', label), h('b', value), more && h('span.sub', more));
  const points = pick => hours.map(({ label, row }) => ({ label, value: row ? pick(row) ?? null : null }));
  return h('div.stack',
    h('div.cards',
      card(t('今天的请求'), num(requests), t('最近 24 小时 {0}', num(sum(items, row => row.requests)))),
      card(t('失败'), num(errors), requests ? percent(errors / requests) : ''),
      card(t('输入 token'), compact(input), input ? t('缓存命中 {0}', percent(sum(today, row => row.usage.cache_read) / input)) : ''),
      card(t('输出 token'), compact(sum(today, row => row.usage.output))),
      card(t('网关耗时'), micros(state.stats.gw_p50_us), t('最慢 1% 超过 {0}', micros(state.stats.gw_p99_us)))),
    h('div.charts',
      chart('requests', t('请求数'), hours.map(({ label, row }) => ({ label, value: row?.requests || 0 })), num),
      chart('ttft', t('首字时间'), points(row => row.ttft_ms), millis),
      chart('gateway', t('网关耗时'), points(row => row.gw_us), micros),
      chart('cache', t('缓存命中率'), points(row => taken(row.usage) ? row.usage.cache_read / taken(row.usage) : null), percent)),
    h('p.sub', t('已运行 {0}。数据占用 {1}。', span(Date.now() - state.started_ms), bytes(state.disk_bytes))));
}
