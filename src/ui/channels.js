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

function channelsPage([id]) {
  const empty = !state.channels.length;
  const adding = empty || id === 'new';
  if (empty) return h('div.stack', h('div.bar', h('h1', t('渠道'))), addBox());
  const channel = channelOf(id) || state.channels[0];
  const grip = arranger(moveChannel);
  const needle = (typed('find', 'channels') || '').toLowerCase();
  const list = ordered().map((one, i, all) => ({ ...one, i, under: Boolean(all[i + 1]?.tied) })).filter(({ channel: one }) => !needle || (one.name + ' ' + one.base_url).toLowerCase().includes(needle));
  return h('div.split', { class: id ? 'open' : '' },
    h('section.side', { key: 'list', 'aria-label': t('渠道') },
      h('div.bar', h('h1', t('渠道')), h('a.button', { href: to('channels', 'new'), id: 'add' }, t('添加渠道'))),
      trouble('order'),
      state.channels.length > 12 && h('input', { type: 'search', placeholder: t('找渠道'), 'aria-label': t('找渠道'), value: typed('find', 'channels') || '', oninput: event => type('find', 'channels', event.target.value) }),
      h('div.side', paged('channels', list, ({ channel: one, tied, under, i }) => channelItem(one, tied, under, !adding && one === channel, grip(i))))),
    adding ? h('section.stack', { key: 'add' }, h('div.bar', h('a.button.back', { href: to('channels') }, t('返回')), h('h2', t('添加渠道'))), addBox())
      : h('section.stack', { key: 'detail-' + channel.id }, guarded('channel', () => channelDetail(channel))));
}

function channelItem(channel, tied, under, chosen, grip) {
  // 红色的状态之外，经常失败和余额用完也要在列表里写出来。
  const waiting = channel.accounts.map(condition).filter(([dot, text]) => dot === 'bad' || text === t('经常失败') || text === t('余额用完'));
  const windows = channel.accounts.length === 1 && channel.accounts[0].enabled ? channel.accounts[0].windows : [];
  return h('div.item', { key: channel.id, 'data-drag': 'true', class: [chosen && 'on', !channel.enabled && 'off'].filter(Boolean).join(' ') },
    grip,
    h('a.name.cut', { href: to('channels', channel.id), 'aria-current': chosen && 'true', title: channel.name }, channel.name),
    setter(channel.enabled, t('启用 {0}', channel.name), at('upstream', channel.id, 'enabled')),
    h('div.under', (tied || under) && h('span.sub', t('并列')), vendor(channel), channel.accounts.length === 1 && health(channel.accounts[0].recent),
      waiting.length > 0 && badge(waiting.length === channel.accounts.length ? waiting[0][1] : t('{0} 个账号有问题', waiting.length), waiting.some(([dot]) => dot === 'bad') ? 'bad' : ''),
      !channel.accounts.length && badge(t('没有账号')),
      channel.accounts.length > 0 && channel.accounts.every(account => !account.enabled) && [badge(t('账号都停用了')),
        h('button', { disabled: busy('enable' + channel.id), onclick: () => run('enable' + channel.id, () => configure(Object.fromEntries(channel.accounts.map(account => [at('upstream', channel.id, 'account', account.id, 'enabled'), true])))) }, t('启用账号'))],
      trouble('enable' + channel.id),
      // 只有一个账号时总是写余额；多个账号只写不够用和查不到的。
      // 同一个查不到的原因，一个渠道只写一次。
      [...new Map(channel.accounts.filter(account => account.balance && (channel.accounts.length === 1 || balanceClass(account.balance)))
        .map(account => [account.balance.error || account.id, account])).values()]
        .map(account => h('span.sub.wrap', { key: 'balance' + account.id, class: balanceClass(account.balance) }, t('余额：{0}', balanceText(account.balance)))),
      windows.length > 0 && h('div.grow', quota(windows))));
}

// 刚检测完的：在按钮旁边写结果。离开页面就清掉，过 10 秒也不再写，由页面的定时重画收走。
const detected = new Map();
addEventListener('hashchange', () => detected.clear());
const doneNote = key => Date.now() - detected.get(key) < 10000 && !busy(key) && !ops.get(key)?.error && h('span.sub', { role: 'status' }, t('检测完了'));
async function rediscover(channel) {
  const key = 'rediscover' + channel.id;
  detected.delete(key);
  await api('POST', 'upstreams/' + channel.id + '/rediscover');
  await refresh();
  detected.set(key, Date.now());
}

const tried = new Map();
// 测一次：结果留在原处。订阅账号走账号测试接口，其余发一次真实的小请求。
async function tryModel(key, channel, model, account) {
  await run(key, async () => {
    tried.delete(key);
    if (account && account.kind !== 'api_key') tried.set(key, { note: (await api('POST', 'accounts/' + account.id + '/test')).message });
    else tried.set(key, await api('POST', 'try', { channel_id: channel.id, ...(account && { account_id: account.id }), model }));
    await refresh();
  });
}
function triedLine(key) {
  const done = tried.get(key);
  if (!done) return trouble(key);
  if (done.note) return h('div.try.ok', h('span.wrap', done.note));
  const failed = done.error || done.status >= 400 || !done.status;
  const facts = [done.model_reported, done.ttft_ms != null && t('首字 {0}', millis(done.ttft_ms)), done.cost_usd != null && money(done.cost_usd)].filter(Boolean).join(' · ');
  return [trouble(key), h('div.try', { class: failed ? 'bad' : 'ok', role: 'status' },
    h('span.wrap', failed ? done.error || t('上游返回 {0}', done.status) : done.text || t('通了')),
    h('span.sub.wrap', facts,
      done.request_id != null && [facts && ' · ', h('a', { href: to('requests', done.request_id) }, t('看这次请求'))]))];
}

// 检测到哪一步了，没成功就写原因。测完了什么都不写。
function checkLine({ check }) {
  if (!check) return null;
  if (check.state === 'failed') return h('p.err.wrap', { role: 'status' }, t('检测没成功：{0}', check.reason), check.retry_ms > 0 && [' ', t('{0} 自动再试', moment(check.retry_ms).slice(-8))]);
  return h('p.sub', { role: 'status' }, check.state === 'running' ? t('正在检测…') : t('排队等检测…'));
}

function modelsSection(channel) {
  const all = channel.discovery.models;
  const needle = (typed('find', 'm' + channel.id) || '').toLowerCase();
  const list = needle ? all.filter(model => model.toLowerCase().includes(needle)) : all;
  const only = channel.accounts.length > 0 && channel.accounts.every(account => account.kind !== 'api_key');
  const key = model => 'try' + channel.id + '/' + model;
  return h('section.tight',
    h('div.row', h('h3.grow', t('模型 {0}', all.length)), doneNote('rediscover' + channel.id), action(t('重新检测'), 'rediscover' + channel.id, () => rediscover(channel))),
    trouble('rediscover' + channel.id), checkLine(channel),
    all.length > 12 && h('input', { type: 'search', placeholder: t('找模型'), 'aria-label': t('找模型'), value: typed('find', 'm' + channel.id) || '', oninput: event => type('find', 'm' + channel.id, event.target.value) }),
    all.length ? h('div.chips', paged('models' + channel.id, list, model => h('button.chip', { key: model, disabled: only || busy(key(model)), title: only ? t('订阅账号请在账号上点测试') : t('测试 {0}', model), onclick: () => tryModel(key(model), channel, model) }, busy(key(model)) ? t('{0}…', model) : model)))
      : !channel.accounts.length ? h('p.dim', t('这个渠道还没有密钥或账号。'))
      : !channel.check && h('p.dim', t('没有读到模型列表。可以在「高级」里手写。')),
    head('models' + channel.id, list).filter(model => tried.has(key(model)) || ops.get(key(model))?.error).map(model => h('div.tight', { key: model }, h('b.wrap', model), triedLine(key(model)))));
}

// 并列、分开放在详情标题的 ⋯ 里，并列的每一个都能分开。分开的那个排到这一组后面。
function tieMenu(channel) {
  const index = state.channels.indexOf(channel);
  const order = ordered();
  const { tied } = order[index];
  const grouped = tied || Boolean(order[index + 1]?.tied);
  if (index < 1 && !grouped) return null;
  return menu('channel-menu', t('更多'), [{ label: grouped ? t('分开') : t('和上一个并列'), onclick: () => {
    if (!grouped) order[index].tied = true;
    else if (!tied) order[index + 1].tied = false;
    else {
      let end = index;
      while (order[end + 1]?.tied) end += 1;
      const [own] = order.splice(index, 1);
      order.splice(end, 0, { ...own, tied: false });
    }
    run('order', () => reorder(order));
  } }]);
}

// 旧「观测」页的对比：这个渠道里每个账号和模型最近 7 天的表现。
function comparison(channel) {
  return h('section.box.pad.tight', h('h2', t('账号和模型对比')), show('compare?window=168', ({ items }) => {
    const rows = items.filter(row => row.channel_id === channel.id);
    return rows.length ? h('div.scroll', compareTable(rows)) : h('p.dim', t('这 7 天没有请求。'));
  }, { every: 60000 }));
}

function channelDetail(channel) {
  return [
    h('div.bar', h('a.button.back', { href: to('channels') }, t('返回')), h('h2.wrap.grow', channel.name), tieMenu(channel)),
    accountsSection(channel),
    modelsSection(channel),
    h('details', { key: 'advanced' }, h('summary', t('高级')), advanced(channel)),
  ];
}

const spanOf = {};

function hiddenPrompt(channel) {
  const key = 'hidden' + channel.id;
  const measure = check => async () => {
    detected.delete(key);
    await run(key, async () => {
      await api('POST', 'upstreams/' + channel.id + '/rediscover', { hidden_only: true, ...(check && { account: check.account, model: check.model || undefined }) });
      reload('upstreams/' + channel.id + '/hidden');
      await refresh();
      detected.set(key, Date.now());
    });
  };
  const range = ([low, high]) => money(low) === money(high) ? money(high) : t('{0} 到 {1}', money(low), money(high));
  const spent = check => {
    if (check.verdict !== 'signal') return null;
    if (!check.extra_usd_per_request) return h('span.sub', t('这个模型还没有单价，折算不了钱。启用花费插件、用过它一次以后就有。'));
    return h('span', t('每次约多花 {0}，今天约 {1}。', range(check.extra_usd_per_request), range(check.extra_usd_today)));
  };
  const history = check => check.past.length > 1 && h('details', h('summary', t('以前测的，{0} 次', check.past.length)), kv([...check.past].reverse().map(([at, tokens]) => [moment(at), tokens === null ? t('上游没报用量') : t('{0} 个输入 token', num(tokens))])));
  const known = channel.hidden.length > 0 && show('upstreams/' + channel.id + '/hidden', ({ items }) => items.map(check => h('div.row', { key: check.account + '/' + check.model },
    h('div.grow.tight', check.cost_usd != null && h('span.sub', t('这次检测花了 {0}', money(check.cost_usd))),
      h('span.wrap', check.tokens === null ? said({ zh: check.message_zh, en: check.message_en }) : t('发送 hi，上游计了 {0} 个输入 token。{1}', num(check.tokens), said({ zh: check.message_zh, en: check.message_en }))),
      check.extra_tokens_today > 0 && h('span', t('今天因此多计约 {0} token。', num(check.extra_tokens_today))),
      spent(check),
      h('span.sub.wrap', [labelOf(accountOf(check.account)?.label), check.model, check.checked_at_ms > 0 && t('{0}测的', moment(check.checked_at_ms))].filter(Boolean).join(' · ')),
      check.error && h('span.err.wrap', t('上次没测成：{0}', check.error)),
      history(check)),
    h('button', { disabled: busy(key), onclick: measure(check) }, busy(key) ? t('正在测…') : t('重测')))), { every: 60000 });
  return h('section.box.pad.tight', h('div.row', h('h2.grow', t('隐藏提示词')), doneNote(key), !channel.hidden.length && h('button', { disabled: busy(key), onclick: measure() }, busy(key) ? t('正在测…') : t('测一次'))),
    trouble(key), h('p.sub', t('会向上游发一句 hi，看它计了多少输入 token。这一次会计费。')),
    known || h('p.dim', t('还没有测过。有的上游会偷偷塞一段提示词，让你多付输入 token。')));
}

const strategies = () => [['weighted', t('轮询，按权重分')], ['priority', t('用完一个再换')], ['least_used', t('剩余额度多的先用')], ['least_inflight', t('最空闲的先用')]];
const PROXY_HINT = () => t('留空用上一级的代理。写 direct 是不走代理。代理坏了会报错，不会偷偷直连。');
function advanced(channel) {
  const path = name => at('upstream', channel.id, name);
  const key = 'channel' + channel.id;
  const found = protocol => channel.discovery.endpoints.find(one => one.protocol === protocol);
  const manual = protocol => Boolean(found(protocol)?.manual);
  // 换了地址以后，还指着别处的手写接口要写明。
  const origin = url => url.split('/').slice(0, 3).join('/').toLowerCase();
  const elsewhere = channel.base_url ? channel.discovery.endpoints.filter(one => one.manual && origin(one.prefix) !== origin(channel.base_url)) : [];
  // 同一主机上只换路径，手写接口留在自己的路径上，也写明。
  const rest = url => url.slice(origin(url).length).replace(/\/+$/, '') + '/';
  const kept = channel.base_url ? channel.discovery.endpoints.filter(one => one.manual && origin(one.prefix) === origin(channel.base_url) && !rest(one.prefix).startsWith(rest(channel.base_url))) : [];
  const listed = all => all.map(one => PROTOCOLS[one.protocol][1] + ' ' + one.prefix).join(' · ');
  return h('div.stack',
    endpoints(channel),
    kept.length > 0 && h('p.sub.wrap', { role: 'status' }, t('这些手写接口不跟着地址里的路径走，仍发到：{0}', listed(kept))),
    elsewhere.length > 0 && h('p.sub.wrap', { role: 'status' }, t('这些手写接口不在渠道地址上，请求和密钥仍发到那里：{0}', listed(elsewhere))),
    form(key, [
      { path: path('name'), type: 'text', label: t('名称'), value: channel.name },
      { path: path('strategy'), type: 'choice', label: t('账号怎么用'), value: channel.strategy, choices: strategies() },
      { path: path('sticky'), type: 'bool', label: t('同一会话用同一个账号'), value: channel.sticky, hint: t('提示词缓存不浪费。账号出问题时才换。') },
      { path: path('weight'), type: 'int', label: t('权重'), value: channel.weight, min: 0, max: 65535, hint: t('和并列的渠道分流时用。') },
      { path: path('proxy'), type: 'text', label: t('代理'), value: channel.proxy, placeholder: 'http://127.0.0.1:7890', hint: PROXY_HINT() },
      { path: path('base_url'), type: 'text', label: t('地址'), value: channel.base_url, hint: t('改了会重新检测。') },
      { path: path('allow_private'), type: 'bool', label: t('允许内网地址'), value: channel.allow_private, hint: t('地址在本机或局域网时打开。') },
    ], { save: async (set, revision) => {
      await configure(set, revision);
      if (path('base_url') in set && !await run('rediscover' + channel.id, () => rediscover(channel))) toast(t('地址存好了，但检测没成功。请点上面的「重新检测」。'), 'warn');
    } }),
    h('details', h('summary', t('手写接口和模型')), form('manual' + channel.id, [
      ...Object.entries(PROTOCOLS).map(([protocol, [, name]]) => ({ path: at('upstream', channel.id, 'endpoints', protocol), type: 'text', label: t('{0} 的地址', name), value: manual(protocol) ? found(protocol).prefix : null, placeholder: found(protocol)?.prefix || 'https://…', hint: manual(protocol) ? t('手写的。清空就改回自动检测的。') : undefined })),
      { path: path('models'), type: 'list', label: t('模型列表'), value: channel.discovery.models, hint: t('一行一个。全部删掉就改回自动检测的。') },
    ], { save: (set, revision) => configure(Object.fromEntries(Object.entries(set).map(([name, value]) => [name, Array.isArray(value) && !value.length ? null : value])), revision) })),
    hiddenPrompt(channel),
    comparison(channel),
    pluginLinks('channel', channel.id),
    h('div.row', pluginActions('channel', { channel: channel.id })),
    trouble('delete' + channel.id),
    h('div.row', remover(t('删除渠道'), 'delete' + channel.id, t('删除「{0}」和它的 {1} 个账号，密钥也一起删。以前的请求记录会留着。', channel.name, channel.accounts.length), async () => {
      await api('DELETE', 'upstreams/' + channel.id);
      await refresh();
    }, () => go('channels'))));
}


function addBox() {
  const key = 'new-channel';
  const pasted = typed(key, 'text') || '';
  const guess = parsePaste(pasted);
  const url = (typed(key, 'url') ?? guess.url).trim();
  const keys = (typed(key, 'keys') ?? guess.keys).trim();
  const chosen = state.presets.find(one => one.id === typed(key, 'preset'));
  const done = () => {
    drafts.delete(key);
    ops.delete(key);
  };
  const finish = async made => {
    await refresh();
    done();
    // 换页会关掉所有弹窗，所以弹窗等换完页再开。
    addEventListener('hashchange', () => {
      if (made.accounts?.rejected?.length || made.accounts?.notes?.length) report(made.accounts);
      if (made.login) loginDialog(made.id, chosen?.id === 'anthropic' ? 'claude' : 'codex', made.login, true);
    }, { once: true });
    go('channels', made.id);
    if (!made.login) toast(t('渠道已添加'));
  };
  const byPreset = login => {
    type(key, 'login', login);
    return run(key, async () => finish(await api('POST', 'upstreams', { preset: chosen.id, login, ...((login === 'api_key' || login === 'setup_token') && { keys }) })));
  };
  // 渠道先建好，检测在网关后台做，模型和余额随后出现；检测失败会出横幅。
  const plain = () => run(key, async () => {
    if (!url) throw new Error(t('没认出地址。把地址和密钥一起粘进来。'));
    await finish(await api('POST', 'upstreams', { name: freeName(hostOf(url)), base_url: url, keys }));
  });
  const typedKey = chosen && chosen.logins?.some(one => one === 'api_key' || one === 'setup_token');
  const names = { oauth: t('账号登录'), api_key: 'API key', setup_token: t('长期令牌'), client: t('用客户端的登录') };
  return h('form.box.pad.stack.addbox', { key: 'addbox', onsubmit: event => {
    event.preventDefault();
    if (!chosen) plain();
    else if (typedKey) byPreset(keys.startsWith('sk-ant-oat') ? 'setup_token' : 'api_key');
  } },
    h('div.chips', state.presets.filter(preset => preset.base_url).map(preset => h('button.chip', { type: 'button', key: preset.id, 'aria-pressed': String(preset === chosen), class: preset === chosen ? 'on' : '', onclick: () => {
      ops.delete(key);
      type(key, 'preset', preset === chosen ? '' : preset.id);
    } }, preset === chosen ? '✓ ' + relayed(preset.name) : preset.name))),
    (!chosen || typedKey) && input(key, 'text', { area: true, rows: 3, autofocus: true, 'aria-label': t('粘贴地址和密钥'), placeholder: chosen ? t('粘贴密钥') : t('粘贴地址和密钥，顺序不限，整段配置也行') }),
    (!chosen && (pasted || url || keys)) && h('div.stack', field(t('地址'), input(key, 'url', { value: url, inputmode: 'url' }))),
    ((!chosen || typedKey) && (pasted || keys)) && field(t('密钥'), input(key, 'keys', { value: keys, type: 'password' })),
    trouble(key),
    chosen ? h('div.row', (chosen.logins || ['api_key']).map(login => h('button', { type: 'button', key: login, class: (keys ? login === 'api_key' : login === 'oauth') ? 'primary' : '', disabled: busy(key), onclick: () => byPreset(login) }, names[login] || login)))
      : h('div.row', h('button.primary', { disabled: busy(key) }, busy(key) ? t('正在添加…') : t('添加'))),
    busy(key) && chosen && h('p.sub', { role: 'status' }, typed(key, 'login') === 'oauth' ? t('正在建渠道，登录窗口马上打开…') : t('正在添加…')),
    chosen?.logins?.includes('oauth') && h('p.sub', RISK()));
}
// 从随手粘的一段里认出地址和密钥：裸文字、环境变量、JSON 都行。时间 O(文字长)。
function parsePaste(text) {
  const url = (/https?:\/\/[^\s"'`,;<>{}]+/.exec(text) || [''])[0];
  const rest_ = text.replace(/https?:\/\/[^\s"'`,;<>{}]+/g, ' ');
  let found = rest_.match(/\bsk-[A-Za-z0-9_\-]{6,}/g);
  if (!found) found = [...rest_.matchAll(/(?:key|token)["']?\s*[:=]\s*["']?([^\s"',;{}]{8,})/gi)].map(match => match[1]);
  if (!found.length) found = rest_.split(/[\s"',;{}=:]+/).filter(word => /^(?=.*\d)[A-Za-z0-9_\-.]{20,}$/.test(word));
  const bare = url || (/\b(?:[a-z0-9-]+\.)+[a-z]{2,}(?::\d+)?(?:\/[^\s"',;]*)?/i.exec(rest_) || [''])[0];
  return { url: url || (bare && !found.includes(bare) ? 'https://' + bare : ''), keys: [...new Set(found)].join('\n') };
}
// 同一个地址的第二个渠道叫“名字 2”，列表和横幅才分得清。
function freeName(name) {
  const taken = new Set(state.channels.map(channel => channel.name));
  let next = name;
  for (let n = 2; taken.has(next); n += 1) next = name + ' ' + n;
  return next;
}
function hostOf(url) {
  try {
    return new URL(url).hostname.replace(/^(api|www)\./, '') || url;
  } catch {
    return url;
  }
}
