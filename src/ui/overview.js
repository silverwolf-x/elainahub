const HOUR = 3600000;
// sum 和 taken 别的页面也在用。
const sum = (rows, pick) => rows.reduce((all, row) => all + (pick(row) || 0), 0);
const taken = usage => usage.input + usage.cache_read + usage.cache_write;
const DAYS = { today: 1, week: 7, month: 30 };
const view = { period: 'today', by: 'model' };
// 一个价都没有时回 null：查不到不能显示成 0。
const spent = rows => rows.some(row => typeof row.cost_usd === 'number') ? sum(rows, row => row.cost_usd) : null;
const dollars = value => value === null ? '—' : money(value);
const dayLabel = ms => two(new Date(ms).getMonth() + 1) + '-' + two(new Date(ms).getDate());

// 本地零点往前数几天。用 setDate，夏令时那天也对。
function since(days) {
  const date = new Date();
  date.setHours(0, 0, 0, 0);
  date.setDate(date.getDate() - days + 1);
  return date.getTime();
}

function overviewPage() {
  if (!state.channels.length) return h('div.stack', h('h1', t('概览')), nothing(t('还没有渠道'), t('渠道就是上游：一个地址加一把密钥，或一个订阅账号。'), h('a.button', { href: to('channels') }, t('去添加'))));
  const from = since(DAYS[view.period]);
  return h('div.stack.overview',
    h('div.bar', h('h1', t('概览')), segmented(t('时间范围'), [['today', t('今天')], ['week', t('7 天')], ['month', t('30 天')]], view.period, value => {
      view.period = value;
      draw();
    })),
    attention(),
    usage('hour', from, data => summary(data.items.filter(row => Number(row.key) >= Math.floor(from / HOUR) * HOUR), from)));
}

function usage(by, from, render) {
  const path = 'usage?by=' + by + '&from_ms=' + from;
  return show(path, render, { every: log.latest > (cache.get(path)?.at || 0) ? 5000 : 60000 });
}

function attention() {
  const found = state.channels.filter(channel => channel.enabled).flatMap(channel => channel.accounts.map(account => ({ channel, account, now: condition(account) }))).filter(({ now }) => now[0] === 'bad');
  if (!found.length) return null;
  return h('section.box.pad.tight', h('h2', t('需要处理的账号')), paged('attention', found, ({ channel, account, now }) => h('div.row.hit', { key: account.id }, h('span.dot.bad'),
    h('a.plain.wrap', { href: to('channels', channel.id) }, channel.name + ' / ' + labelOf(account.label)), h('span', now[1]), now[2] && h('span.sub.wrap', t(now[2]))), 3));
}

function summary(rows, from) {
  const requests = sum(rows, row => row.requests);
  const errors = sum(rows, row => row.errors);
  const read = sum(rows, row => row.usage.cache_read);
  const input = sum(rows, row => taken(row.usage));
  const output = sum(rows, row => row.usage.output);
  const unpriced = sum(rows, row => row.unpriced);
  const cost = requests ? spent(rows) : 0;
  const card = (label, value, more) => h('div.card', h('span.dim', label), h('b', value), more && h('span.sub', more));
  if (!requests) return h('div.stack', h('div.cards', card(t('花费'), money(0)), card(t('请求'), '0'), card(t('词元'), '0'), card(t('失败'), '0')), h('p.dim', t('这段时间还没有请求。')));

  const hourly = view.period === 'today';
  const keyOf = hourly ? ms => Math.floor(ms / HOUR) * HOUR : ms => new Date(ms).setHours(0, 0, 0, 0);
  const buckets = new Map();
  for (const at = new Date(from); at.getTime() <= (hourly ? new Date(from).setHours(23, 59, 59, 999) : Date.now()); hourly ? at.setTime(at.getTime() + HOUR) : at.setDate(at.getDate() + 1)) buckets.set(keyOf(at.getTime()), []);
  for (const row of rows) buckets.get(keyOf(Number(row.key)))?.push(row);
  const points = [...buckets].map(([at, found]) => ({ label: hourly ? hourOf(at) : dayLabel(at), value: found.length ? spent(found) : 0 }));

  return h('div.stack',
    h('div.cards',
      card(t('花费'), dollars(cost), cost === null && t('没有花费数据')),
      card(t('请求'), num(requests)),
      card(t('词元'), compact(input + output), input ? t('缓存命中 {0}', percent(read / input)) : ''),
      card(t('失败'), num(errors), errors ? percent(errors / requests) : '')),
    unpriced > 0 && h('p.sub', t('{0} 个请求没有价格，没算进花费。', num(unpriced)), ' ', h('a', { href: to('models') }, t('看模型'))),
    cost !== null && chart('cost-' + view.period, t('花费'), points, money),
    h('section.tight',
      h('div', segmented(t('按什么拆开'), [['model', t('模型')], ['upstream', t('渠道')], ['client', t('客户端')]], view.by, value => {
        view.by = value;
        draw();
      })),
      usage(view.by, from, data => breakdown(data.items))));
}

function breakdown(items) {
  const by = view.by;
  const whole = spent(items);
  const sorted = [...items].sort((a, b) => (b.cost_usd ?? -1) - (a.cost_usd ?? -1) || b.requests - a.requests);
  const narrow = matchMedia('(max-width:640px)').matches;
  const open = filter => event => {
    event.preventDefault();
    restart(filter);
    go('requests');
  };
  const nameOf = row => {
    if (by === 'upstream') {
      // 编号 0：还没选到渠道就被拒了。
      if (String(row.key) === '0') return h('span.dim', t('没选到渠道'));
      const name = row.name || channelOf(row.key)?.name || t('渠道 {0}', row.key);
      return h('a.plain', { href: to('channels', row.key), title: name }, name);
    }
    if (!row.key) return h('span.dim', t('网关自己'));
    return h('a.plain', { href: to('requests'), title: row.key, onclick: open({ [by]: row.key }) }, row.key);
  };
  const columns = [
    [t('花费'), row => dollars(typeof row.cost_usd === 'number' ? row.cost_usd : null)],
    !narrow && [t('请求'), row => num(row.requests)],
    (by === 'upstream' || !narrow) && [t('失败率'), row => row.requests ? percent(row.errors / row.requests) : '—'],
    by === 'upstream' && !narrow && [t('首字时间'), row => typeof row.ttft_ms === 'number' ? millis(row.ttft_ms) : '—'],
  ].filter(Boolean);
  const key = 'overview-' + by;
  return h('div.tight', { key: by },
    h('div.box.scroll', h('table.shares',
      h('thead', h('tr', h('th', { scope: 'col' }, { model: t('模型'), upstream: t('渠道'), client: t('客户端') }[by]), columns.map(([label]) => h('th.r', { scope: 'col' }, label)))),
      h('tbody', head(key, sorted, 10).map(row => h('tr.hit', { key: row.key },
        h('td', h('div.wrap', nameOf(row)), whole > 0 && meter((row.cost_usd || 0) / whole)),
        columns.map(([, value]) => h('td.r', value(row)))))))),
    more(key, sorted, 10));
}
