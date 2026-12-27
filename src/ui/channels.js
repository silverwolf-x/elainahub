const channelOf = id => state.channels.find(channel => channel.id === Number(id));

// 数字小的先用，数字相同的并列。只写变了的那几个。
function reorder(order) {
  const set = {};
  let priority = -1;
  for (const { channel, tied } of order) {
    if (!tied || priority < 0) priority += 1;
    if (channel.priority !== priority) set[at('upstream', channel.id, 'priority')] = priority;
  }
  return Object.keys(set).length ? configure(set) : undefined;
}
const ordered = () => state.channels.map((channel, i, all) => ({ channel, tied: i > 0 && all[i - 1].priority === channel.priority }));
function moveChannel(from, into) {
  const order = ordered();
  if (into < 0 || into >= order.length) return;
  if (order[from + 1]) order[from + 1].tied &&= order[from].tied;
  const [moved] = order.splice(from, 1);
  if (order[into]) order[into].tied = false;
  order.splice(into, 0, { ...moved, tied: false });
  run('order', () => reorder(order));
}

function channelsPage([id, tab = 'accounts']) {
  const add = h('button.primary', { id: 'add', onclick: addChannel }, t('添加渠道'));
  if (!state.channels.length) return h('div.stack', h('div.bar', h('h1', t('渠道'))), nothing(t('还没有渠道'), t('渠道就是上游：一个地址加一把密钥，或一个订阅账号。'), add));
  const channel = channelOf(id) || state.channels[0];
  const grip = arranger(moveChannel);
  return h('div.split', { class: id ? 'open' : '' },
    h('section.side', { key: 'list', 'aria-label': t('渠道') },
      h('div.bar', h('h1', t('渠道')), add),
      trouble('order'),
      h('p.sub', t('从上往下用。并列的渠道按权重分。')),
      h('div.side', paged('channels', ordered(), ({ channel: one, tied }, i) => channelItem(one, tied, i, one === channel, grip(i))))),
    h('section.stack', { key: 'detail-' + channel.id }, channelDetail(channel, tab)));
}

function channelItem(channel, tied, index, chosen, grip) {
  const waiting = channel.accounts.filter(account => condition(account)[0] === 'bad');
  const windows = channel.accounts.length === 1 ? channel.accounts[0].windows : [];
  return h('div.item', { key: channel.id, 'data-drag': 'true', class: [chosen && 'on', !channel.enabled && 'off'].filter(Boolean).join(' ') },
    grip,
    h('a.name.cut', { href: to('channels', channel.id), 'aria-current': chosen && 'true', title: channel.name }, channel.name),
    setter(channel.enabled, t('启用 {0}', channel.name), at('upstream', channel.id, 'enabled')),
    h('div.under', vendor(channel), channel.accounts.length === 1 && health(channel.accounts[0].recent),
      tied && h('span.sub', t('并列')),
      waiting.length > 0 && badge(waiting.length === channel.accounts.length ? condition(waiting[0])[1] : t('{0} 个账号有问题', waiting.length), 'bad'),
      !channel.accounts.length && badge(t('没有账号')),
      windows.length > 0 && h('div.grow', quota(windows)),
      index > 0 && h('button.plain.sub', { onclick: () => {
        const order = ordered();
        order[index].tied = !tied;
        run('order', () => reorder(order));
      } }, tied ? t('分开') : t('和上一个并列'))));
}

async function rediscover(channel) {
  await api('POST', 'upstreams/' + channel.id + '/rediscover');
  await refresh();
}
function channelDetail(channel, tab) {
  const tabs = [['accounts', t('账号'), accountsTab], ['models', t('模型'), modelsTab], ['watch', t('观测'), watchTab], ['settings', t('设置'), settingsTab]];
  const [current,, body] = tabs.find(([name]) => name === tab) || tabs[0];
  const checking = 'rediscover' + channel.id;
  return [
    h('div.bar', h('a.button.back', { href: to('channels') }, t('返回')), h('h2.wrap', channel.name), vendor(channel), endpoints(channel),
      action(t('重新检测'), checking, () => rediscover(channel), { ok: t('检测完了'), title: t('重新看地址支持哪些接口和模型') })),
    trouble(checking),
    h('nav.tabs', { 'aria-label': channel.name }, tabs.map(([name, label]) => h('a', { href: to('channels', channel.id, name), 'aria-current': name === current && 'page' }, label))),
    guarded('channel-' + current, () => body(channel)),
  ];
}
function modelsTab(channel) {
  const models = channel.discovery.models;
  const aliases = Object.entries(channel.aliases);
  return h('div.stack',
    h('div.tight', h('h3', t('上游有的模型，{0} 个', models.length)), models.length ? h('div.chips', paged('models' + channel.id, models, model => h('button.chip', { key: model, title: t('点击复制 {0}', model), onclick: () => copy(model) }, model)))
      : h('p.dim', t('没有读到模型列表。可以在「设置」里手写。'))),
    aliases.length > 0 && h('div.tight', h('h3', t('别名')), h('div.chips', aliases.map(([from, into]) => h('span.chip', { key: from }, from + ' → ' + into)))),
    h('p.sub', t('这些模型可以直接用。想让一个名字先走这家、再走那家，到「模型」页建。')),
    form('aliases' + channel.id, [{ path: at('upstream', channel.id, 'aliases'), type: 'map', value: channel.aliases, label: t('别名'), names: [t('客户端写的名字'), t('上游的模型')] }]));
}

const spanOf = {};
function watchTab(channel) {
  const hours = spanOf.watch || 24;
  const found = views('channel');
  return h('div.stack', hiddenPrompt(channel), spans('watch', hours),
    show('compare?window=' + hours, ({ items }) => {
      const mine = items.filter(row => row.channel_id === channel.id);
      return h('section.tight', h('h3', t('按账号和模型')), mine.length ? h('div.box.scroll', compareTable(mine)) : h('p.dim', t('这段时间没有请求。')));
    }, { every: 60000 }),
    found.map(one => pluginView(one, channel.id, hours)),
    h('div.row', pluginActions('channel', { channel: channel.id })));
}
const spans = (key, now) => h('div.row', { role: 'group', 'aria-label': t('时间范围') }, [[24, t('24 小时')], [168, t('7 天')]].map(([hours, label]) => h('button', { 'aria-pressed': String(now === hours), class: now === hours ? 'primary' : '', onclick: () => {
  spanOf[key] = hours;
  draw();
} }, label)));

function hiddenPrompt(channel) {
  const key = 'hidden' + channel.id;
  const measure = check => async () => {
    if (!await ask({ title: t('重测隐藏提示词'), text: t('会向上游发一句 hi，看它计了多少输入 token。这一次会计费。'), yes: t('重测'), danger: false })) return;
    await run(key, async () => {
      await api('POST', 'upstreams/' + channel.id + '/rediscover', { hidden_only: true, ...(check && { account: check.account, model: check.model || undefined }) });
      reload('upstreams/' + channel.id + '/hidden');
      await refresh();
    }, t('检测完了'));
  };
  const range = ([low, high]) => money(low) === money(high) ? money(high) : t('{0} 到 {1}', money(low), money(high));
  const spent = check => {
    if (check.verdict !== 'signal') return null;
    if (!check.extra_usd_per_request) return h('span.sub', t('这个模型还没有单价，折算不了钱。启用花费插件、用过它一次以后就有。'));
    return h('span', t('每次约多花 {0}，今天约 {1}。', range(check.extra_usd_per_request), range(check.extra_usd_today)));
  };
  const history = check => check.past.length > 1 && h('details', h('summary', t('以前测的，{0} 次', check.past.length)), kv([...check.past].reverse().map(([at, tokens]) => [moment(at), tokens === null ? t('上游没报用量') : t('{0} 个输入 token', num(tokens))])));
  const known = channel.hidden.length > 0 && show('upstreams/' + channel.id + '/hidden', ({ items }) => items.map(check => h('div.row', { key: check.account + '/' + check.model },
    h('div.grow.tight', h('span.wrap', check.tokens === null ? said({ zh: check.message_zh, en: check.message_en }) : t('发送 hi，上游计了 {0} 个输入 token。{1}', num(check.tokens), said({ zh: check.message_zh, en: check.message_en }))),
      check.extra_tokens_today > 0 && h('span', t('今天因此多计约 {0} token。', num(check.extra_tokens_today))),
      spent(check),
      h('span.sub.wrap', [labelOf(accountOf(check.account)?.label), check.model, check.checked_at_ms > 0 && t('{0}测的', moment(check.checked_at_ms))].filter(Boolean).join(' · ')),
      check.error && h('span.err.wrap', t('上次没测成：{0}', check.error)),
      history(check)),
    h('button', { disabled: busy(key), onclick: measure(check) }, busy(key) ? t('正在测…') : t('重测')))), { every: 60000 });
  return h('section.box.pad.tight', h('div.row', h('h2.grow', t('隐藏提示词')), !channel.hidden.length && h('button', { disabled: busy(key), onclick: measure() }, busy(key) ? t('正在测…') : t('测一次'))),
    trouble(key),
    known || h('p.dim', t('还没有测过。有的上游会偷偷塞一段提示词，让你多付输入 token。')));
}

const strategies = () => [['weighted', t('轮询，按权重分')], ['priority', t('用完一个再换')], ['least_used', t('剩余额度多的先用')], ['least_inflight', t('最空闲的先用')]];
const PROXY_HINT = () => t('留空用上一级的代理。写 direct 是不走代理。代理坏了会报错，不会偷偷直连。');
function settingsTab(channel) {
  const path = name => at('upstream', channel.id, name);
  const key = 'channel' + channel.id;
  const found = protocol => channel.discovery.endpoints.find(one => one.protocol === protocol);
  const manual = protocol => Boolean(found(protocol)?.manual);
  return h('div.stack',
    form(key, [
      { path: path('name'), type: 'text', label: t('名称'), value: channel.name },
      { path: path('strategy'), type: 'choice', label: t('账号怎么用'), value: channel.strategy, choices: strategies() },
      { path: path('sticky'), type: 'bool', label: t('同一会话用同一个账号'), value: channel.sticky, hint: t('提示词缓存不浪费。账号出问题时才换。') },
      { path: path('weight'), type: 'int', label: t('权重'), value: channel.weight, min: 0, max: 65535, hint: t('和并列的渠道分流时用。') },
      { path: path('proxy'), type: 'text', label: t('代理'), value: channel.proxy, placeholder: 'http://127.0.0.1:7890', hint: PROXY_HINT() },
      { path: path('price_permille'), type: 'num', scale: 1000, label: t('价格倍率'), value: channel.price_permille, min: 0, max: 4000000, hint: t('中转站按几倍收费就填几。只影响花费估算。') },
      { path: path('base_url'), type: 'text', label: t('地址'), value: channel.base_url, hint: t('改了会重新检测。') },
      { path: path('allow_private'), type: 'bool', label: t('允许内网地址'), value: channel.allow_private, hint: t('地址在本机或局域网时打开。') },
    ], { save: async (set, revision) => {
      await configure(set, revision);
      if (path('base_url') in set && !await run('rediscover' + channel.id, () => rediscover(channel))) toast(t('地址存好了，但没检测成。请点上面的「重新检测」。'), 'warn');
    } }),
    h('details', h('summary', t('手写接口和模型')), form('manual' + channel.id, [
      ...Object.entries(PROTOCOLS).map(([protocol, [, name]]) => ({ path: at('upstream', channel.id, 'endpoints', protocol), type: 'text', label: t('{0} 的地址', name), value: manual(protocol) ? found(protocol).prefix : null, placeholder: found(protocol)?.prefix || 'https://…', hint: manual(protocol) ? t('手写的。清空就改回自动检测的。') : undefined })),
      { path: path('models'), type: 'list', label: t('模型列表'), value: channel.discovery.models, hint: t('一行一个。全部删掉就改回自动检测的。') },
    ], { save: (set, revision) => configure(Object.fromEntries(Object.entries(set).map(([name, value]) => [name, Array.isArray(value) && !value.length ? null : value])), revision) })),
    trouble('delete' + channel.id),
    h('div.row', remover(t('删除渠道'), 'delete' + channel.id, t('删除「{0}」和它的 {1} 个账号，密钥也一起删。以前的请求记录会留着。', channel.name, channel.accounts.length), async () => {
      await api('DELETE', 'upstreams/' + channel.id);
      await refresh();
    }, () => go('channels'))));
}

function addChannel() {
  const key = 'new-channel';
  drafts.delete(key);
  ops.delete(key);
  let found = null;
  let foundFor = '';
  const value = name => (typed(key, name) || '').trim();
  const signature = () => [value('url'), value('keys').split('\n')[0].trim(), value('proxy')].join('\n');
  const detect = async () => {
    const [base_url, first, proxy] = signature().split('\n');
    if (!base_url) throw new Error(t('先填地址。'));
    const mine = signature();
    found = await api('POST', 'discover', { base_url, key: first || undefined, proxy });
    foundFor = mine;
    if (!value('name')) type(key, 'name', hostOf(found.base_url || base_url));
  };
  const create = async (body, then = 'accounts') => {
    const made = await api('POST', 'upstreams', body);
    await refresh();
    closeDialog(dialog);
    drafts.delete(key);
    go('channels', made.id, then);
    if (made.accounts?.rejected?.length || made.accounts?.notes?.length) report(made.accounts);
    else toast(t('渠道已添加'));
    return made;
  };
  const save = async () => {
    if (foundFor !== signature()) await detect();
    await create({ name: value('name') || hostOf(value('url')), base_url: found.base_url || value('url'), keys: value('keys'), proxy: value('proxy'), discovery: found });
  };
  const presets = state.presets.filter(preset => preset.base_url && preset.id !== 'codex');
  const dialog = openDialog({
    title: () => t('添加渠道'),
    closed: () => drafts.delete(key),
    body: () => h('div.stack',
      h('form.stack', { onsubmit: event => {
        event.preventDefault();
        run(key, save);
      } },
      presets.length > 0 && field(t('常见厂商'), h('select', { value: typed(key, 'preset') || '', onchange: event => {
        const preset = presets.find(one => one.id === event.target.value);
        type(key, 'preset', event.target.value);
        if (preset) {
          type(key, 'url', preset.base_url);
          type(key, 'name', preset.name);
        }
      } }, h('option', { value: '' }, t('自己填地址')), presets.map(preset => h('option', { value: preset.id }, preset.name)))),
      field(t('地址'), input(key, 'url', { name: 'url', autofocus: true, inputmode: 'url', placeholder: 'https://api.example.com', required: true })),
      field(t('密钥，一行一把'), input(key, 'keys', { area: true, name: 'key', rows: 2, style: 'min-height:58px' })),
      field(t('名称，可以不填'), input(key, 'name', { name: 'name' })),
      h('details', h('summary', t('代理')), field(t('代理地址'), input(key, 'proxy', { placeholder: 'http://127.0.0.1:7890' })), h('p.sub', PROXY_HINT())),
      trouble(key),
      found && foundFor === signature() && discovered(found),
      h('p.sub', t('会访问这个地址，看它支持哪些接口和模型。不会改动对方的任何东西。')),
      h('div.foot',
        ops.get(key)?.error && value('url') && h('button', { type: 'button', onclick: () => run(key, () => create({ name: value('name') || hostOf(value('url')), base_url: value('url'), keys: value('keys'), proxy: value('proxy') })) }, t('不检测，直接添加')),
        h('button', { type: 'button', disabled: busy(key), onclick: () => run(key, detect) }, t('只检测')),
        h('button.primary', { disabled: busy(key) }, busy(key) ? t('正在检测…') : t('添加')))),
      h('div.box.pad.tight', h('h2', t('或者用订阅账号')), h('p.sub', RISK()),
        h('div.row', [['codex', 'Codex', 'codex'], ['claude', 'Claude', 'anthropic']].map(([kind, name, channel]) => h('button', { type: 'button', disabled: busy(key), onclick: async () => {
          const made = await run(key, () => create({ name, channel }));
          if (made) loginDialog(made.id, kind);
        } }, t('登录 {0}', name)))))),
  });
}
function hostOf(url) {
  try {
    return new URL(url).hostname.replace(/^(api|www)\./, '') || url;
  } catch {
    return url;
  }
}
const discovered = found => h('div.box.pad.tight', h('div.row', h('h2.grow', t('检测结果')), endpoints({ discovery: found })),
  kv([[t('地址'), found.base_url], [t('模型'), t('{0} 个', found.models.length)], [t('用时'), found.latency_ms === null ? null : millis(found.latency_ms)], ...found.quota.map(one => [one.label, one.value])]),
  found.models.length > 0 && h('div.chips', found.models.slice(0, 12).map(model => h('span.chip', model)), found.models.length > 12 && h('span.sub', t('还有 {0} 个', found.models.length - 12))));
