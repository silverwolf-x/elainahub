const formOf = plugin => ({ builtin: t('内置'), dll: t('外部文件'), missing: t('文件不见了') })[plugin.form] || plugin.form;
const pluginOn = plugin => plugin.enabled && !plugin.stopped;

async function switchPlugin(plugin, on) {
  const url = 'plugins/' + encodeURIComponent(plugin.id);
  if (on && plugin.form === 'dll' && !await ask({ title: t('启用外部插件'), text: t('「{0}」是一个原生程序，会以你的权限运行，能读写你的文件。只启用你信得过的。SHA-256：{1}', said(plugin.manifest.name) || plugin.id, plugin.sha256), yes: t('启用'), danger: false })) return;
  const after = await api('POST', url + (on ? '/enable' : '/disable'), on && plugin.sha256 ? { sha256: plugin.sha256 } : {});
  await refresh();
  if (on && after?.stopped) throw new Error(t('没能运行：{0}', after.stopped));
}

function pluginsPage([tab, id, slot, subject]) {
  if (tab === 'p') return pluginDetail(id, slot, subject);
  return h('div.stack', h('div.bar', h('h1', t('插件'))), checkBox(), show('plugins', pluginList, { every: 30000 }));
}

// 检测：选好对象按一个按钮，结果留在原处。
const checked = {};
function checkKinds() {
  const own = state.plugins.filter(one => pluginOn(one) && one.id !== 'codex-guard' && (one.manifest.action || []).some(a => a.id === 'check'))
    .map(one => [one.id, said(one.manifest.name) || one.id]);
  const guard = state.plugins.some(one => one.id === 'codex-guard' && pluginOn(one));
  return [...(guard ? [['codex-guard', t('Codex 降智')]] : []), ['hidden', t('隐藏提示词')], ...own];
}

function checkBox() {
  const kinds = checkKinds();
  const now = (name, options) => options.some(([value]) => value === typed('check', name)) ? typed('check', name) : options[0]?.[0] ?? '';
  const pick = (name, label, options) => field(label, h('select', { id: 'check' + name, value: now(name, options), onchange: event => {
    type('check', name, event.target.value);
    draw();
  } }, options.map(([value, text]) => h('option', { value }, text))));
  const kind = now('kind', kinds);
  const codex = kind === 'codex-guard';
  const guard = codex ? get('guard', 30000) : null;
  const usable = codex ? new Set((guard.data?.items || []).filter(one => state.channels.some(c => c.accounts.some(a => a.id === one.account_id && a.kind === 'codex'))).map(one => String(one.account_id))) : null;
  const channels = state.channels.filter(one => !codex || one.accounts.some(a => usable.has(String(a.id))));
  const channelOptions = channels.map(one => [String(one.id), one.name]);
  const channel = channelOf(now('channel', channelOptions));
  const accounts = (channel?.accounts || []).filter(a => !codex || usable.has(String(a.id))).map(a => [String(a.id), labelOf(a.label) || String(a.id)]);
  const account = now('account', accounts);
  const models = (channel?.discovery?.models || []).map(one => [one, one]);
  const model = now('model', models);
  const methods = [['audio', t('音频')], ['top_p', 'top_p'], ['both', t('两种都测')]];
  const method = now('method', methods);
  const chosen = codex ? guard.data?.items.find(one => String(one.account_id) === account) : null;
  const sends = codex ? (method === 'both' ? 2 : 1) : kind === 'ft-anchor' ? 40 : 1;
  const blocked = chosen?.blocked;
  const full = overLimit(chosen, sends);
  const key = 'check-' + kind;
  const start = () => run(key, async () => {
    const began = Date.now();
    const target = { upstream: channel.id, account: Number(account), ...(!codex && model && { model }) };
    let answer;
    if (codex) {
      const sent = await api('POST', 'guard/' + account + '/check', { methods: method === 'both' ? ['audio', 'top_p'] : [method] });
      if (sent?.['没有发出请求']) throw new Error(sent['没有发出请求']);
    }
    else if (kind === 'hidden') await api('POST', 'upstreams/' + channel.id + '/rediscover', { hidden_only: true, account: Number(account), model: model || undefined });
    else answer = await api('POST', 'plugins/' + encodeURIComponent(kind) + '/action/check', { account: Number(account), channel: channel.id, model: model || undefined });
    let text, failed, requests;
    if (codex) {
      const read = async () => (await api('GET', 'guard')).items.find(one => String(one.account_id) === account);
      const say = one => one ? [guardState(one.state), one.still_used ? t('没有别的账号，仍在用') : one.avoided && t('已先用别的账号'), one.checking && t('还在测')].filter(Boolean).join(' · ') : t('没有读到结果');
      let found = await read();
      // 还在测就两秒读一次，测完或离开这一页就停。
      while (found?.checking && route.page === 'plugins' && route.args[0] !== 'p') {
        checked[kind] = { text: say(found), target, at: began };
        draw();
        await new Promise(resolve => setTimeout(resolve, 2000));
        found = await read();
      }
      text = say(found);
      failed = found?.last?.error;
      requests = found?.last?.requests;
      reload('guard');
    } else if (kind === 'hidden') {
      const found = (await api('GET', 'upstreams/' + channel.id + '/hidden')).items.find(one => String(one.account) === account && (!model || one.model === model));
      text = !found ? t('没有读到结果') : found.error ? t('上次没测成：{0}', found.error) : said({ zh: found.message_zh, en: found.message_en });
      await refresh();
    }
    // 一次检测可能发好几个请求，花费和耗时要全部加起来。客户端自己的请求不算。
    const query = new URLSearchParams({ upstream: target.upstream, account: target.account, limit: 100 });
    const read = async () => (await api('GET', 'requests?' + query)).items.filter(one => one.time_ms >= began - 2000 && originOf(one) !== 'client');
    let mine = await read();
    // 记录落盘最多晚 1 秒。
    if (mine.length < requests) {
      await new Promise(resolve => setTimeout(resolve, 1200));
      mine = await read();
    }
    const sum = name => mine.every(one => typeof one[name] === 'number') ? mine.reduce((total, one) => total + one[name], 0) : null;
    checked[kind] = { text, failed, answer, target, at: began, spent: mine.length ? { cost: sum('cost_usd'), ms: sum('duration_ms') } : null };
  });
  const done = checked[kind];
  const spent = done?.spent;
  return h('section.box.pad.stack',
    h('h2', t('检测')),
    h('div.row', pick('kind', t('查什么'), kinds), channelOptions.length > 0 && [pick('channel', t('渠道'), channelOptions), pick('account', t('账号'), accounts), codex ? pick('method', t('方法'), methods) : pick('model', t('模型'), models)]),
    codex && guard.error && h('p.err.wrap', t('读取失败：{0}', guard.error)),
    !channelOptions.length && !(codex && !guard.data) && h('p.dim', codex ? t('没有可以检测的 Codex 账号') : t('还没有渠道')),
    h('div.row', h('button.primary', { disabled: !account || !!blocked || !!full || busy(key), onclick: start }, busy(key) ? t('正在测…') : t('开始检测')), h('span.sub', t('会发 {0} 个请求', sends))),
    blocked && h('p.dim.wrap', t(blocked)),
    full && h('p.dim.wrap', full),
    trouble(key),
    done && h('div.tight',
      done.text && h('span.wrap', done.text),
      done.failed && h('span.err.wrap', t('没测成：{0}', t(done.failed))),
      done.answer !== undefined && result(done.answer),
      h('span.sub.wrap', [moment(done.at), spent && (spent.cost === null ? t('花费未知') : money(spent.cost)), spent && spent.ms !== null && millis(spent.ms)].filter(Boolean).join(' · ')),
      h('div', h('button', { onclick: () => {
        restart({ upstream: done.target.upstream, account: done.target.account });
        go('requests');
      } }, t('看请求记录')))));
}
const guardState = value => ({ clear: t('没有降智'), suspect: t('可疑'), degraded: t('降智了') })[value] || t('还没测');

const GROUPS = () => [['detect', t('检测类')], ['route', t('选路')], ['convert', t('转换')], ['cost', t('计费')], ['record', t('记录')], ['notify', t('通知')], ['client', t('客户端')], [undefined, t('其他')]];
// 网关正常运转要靠它们，平时不用管，收在最后一行里。
const PLUMBING = ['agent-claude-code', 'agent-codex', 'ft-turnstate', 'ft-facts', 'ft-loss-report', 'sample'];

// 停用的原因里已经带着最后一次的错。
const lastError = plugin => pluginOn(plugin) && plugin.last_error && t('最近一次出错（{0}）：{1}', moment(plugin.last_error_ms), plugin.last_error);

function pluginRow(plugin) {
  const name = said(plugin.manifest.name) || plugin.id;
  return h('div.row.hit', { key: plugin.id },
    h('div.grow.tight.plug', h('a.plain.wrap', { href: to('plugins', 'p', plugin.id) }, name), h('span.sub.wrap', said(plugin.manifest.about)),
      plugin.stopped && plugin.enabled && h('span.err.wrap', plugin.stopped), lastError(plugin) && h('span.sub.wrap', lastError(plugin)), plugin.warning && h('span.sub.wrap', plugin.warning)),
    toggle(plugin.enabled, t('启用 {0}', name), 'plugin' + plugin.id, on => switchPlugin(plugin, on)),
    trouble('plugin' + plugin.id));
}

// 降智检测记下的状态变化用的是内部名字，这里换成话。
function eventText(text) {
  const found = /^账号 (\d+)：(手动放回，)?(unknown|clear|suspect|degraded) → (unknown|clear|suspect|degraded)$/.exec(text || '');
  if (!found) return text;
  const said = t('账号 {0}：{1} → {2}', found[1], guardState(found[3]), guardState(found[4]));
  return found[2] ? t('{0}（手动放回）', said) : said;
}

const eventLines = (key, events) => paged(key, [...events].sort((a, b) => b.time_ms - a.time_ms), event => h('p.wrap', { class: event.kind === 'error' ? 'err' : '' },
  h('span.sub', moment(event.time_ms), ' ', pluginName(event.plugin), ' '), [event.title, event.text].map(eventText).filter(Boolean).join(t('：'))), 20);

function pluginList({ items, paused, events = [] }) {
  const main = items.filter(one => !PLUMBING.includes(one.id));
  const inner = items.filter(one => PLUMBING.includes(one.id));
  const known = GROUPS().map(([group]) => group);
  return h('div.stack',
    paused && h('div.note', h('div', paused), h('button', { disabled: busy('resume'), onclick: () => run('resume', async () => {
      await api('POST', 'plugins/resume');
      await refresh();
    }, t('已恢复')) }, t('恢复外部插件'))),
    trouble('resume'),
    !items.length && nothing(t('没有插件'), t('这个版本没有带内置插件。')),
    GROUPS().map(([group, label]) => {
      const mine = main.filter(one => (known.includes(one.manifest.group) ? one.manifest.group : undefined) === group);
      return mine.length > 0 && h('section.box.pad.stack', { key: label }, h('h2', label), mine.map(pluginRow));
    }),
    inner.length > 0 && h('details.box.pad', h('summary', t('内部')), h('div.stack', inner.map(pluginRow))),
    events.length > 0 && h('details.box.pad', h('summary', t('最近的消息')), eventLines('events', events)));
}

// 插件页上的表看多长时间。
const spans = (key, hours) => segmented(t('时间范围'), [[24, t('24 小时')], [168, t('7 天')], [720, t('30 天')]], hours, value => {
  spanOf[key] = value;
  draw();
});

function pluginDetail(id, slot, subject) {
  const data = cache.get('plugins')?.data;
  const plugin = (data?.items || state.plugins).find(one => one.id === id);
  const back = h('a.button', { href: to('plugins') }, t('返回'));
  get('plugins', 30000);
  if (!plugin) return h('div.stack', h('div.bar', back), nothing(t('没有这个插件'), t('它可能已经卸载了。')));
  const { manifest } = plugin;
  const name = said(manifest.name) || plugin.id;
  const key = 'plugin' + plugin.id;
  const hours = spanOf[key] || 168;
  const pages = (manifest.view || []).map((view, index) => ({ plugin, view, index })).filter(({ view }) => view.slot === 'page' || view.slot === 'compare');
  const actions = (manifest.action || []).filter(one => !one.slot || one.slot === 'page' || one.slot === 'compare');
  const { settings } = state.plugins.find(one => one.id === id) || plugin;
  const specs = (manifest.setting || []).map(one => ({
    path: at('feature', plugin.id, one.key), type: one.type, label: said(one.label) || one.key, value: settings?.[one.key], default: one.default, min: one.min, max: one.max, choices: (one.choices || []).map(choice => [choice, { audio: t('音频'), both: t('两种都测'), drop: t('去掉后继续'), refuse: t('换一个渠道'), value: t('存原值'), length: t('只存长度'), auto: t('自动') }[choice] || choice]),
  }));
  const plain = specs.filter(one => one.type !== 'int' && one.type !== 'num');
  const limits = specs.filter(one => one.type === 'int' || one.type === 'num');
  const events = (data?.events || []).filter(one => one.plugin === id);
  const scoped = subject ? views(slot).filter(one => one.plugin.id === id) : [];
  const of = slot === 'channel' ? channelOf(subject)?.name
    : labelOf(state.channels.flatMap(channel => channel.accounts).find(account => account.id === Number(subject))?.label);
  return h('div.stack', { key: 'plugin-' + id },
    h('div.bar', back, h('h1.wrap', name), toggle(plugin.enabled, t('启用 {0}', name), key, on => switchPlugin(plugin, on))),
    trouble(key),
    plugin.enabled && plugin.stopped && h('div.note.error', h('div', t('已停用：{0}', plugin.stopped), ' ', t('关掉再打开会重新运行。'))),
    lastError(plugin) && h('div.note', h('div', lastError(plugin))),
    plugin.warning && h('div.note', h('div', plugin.warning)),
    h('p.wrap', said(manifest.about)),
    scoped.length > 0 && h('section.box.pad.stack', h('h2', of || subject), scoped.map(found => pluginView(found, subject, slot === 'channel' ? 24 : 168))),
    specs.length > 0 && h('section.box.pad.stack', h('h2', t('设置')), plain.length > 0 && form('settings-' + plugin.id, plain),
      limits.length > 0 && h('details', h('summary', t('高级')), form('limits-' + plugin.id, limits))),
    pages.length > 0 && pluginOn(plugin) && [h('div.row', spans(key, hours)), pages.map(found => pluginView(found, undefined, hours))],
    events.length > 0 && h('section.box.pad.tight', h('h2', t('消息')), h('p.sub', t('消息只留在内存里，重启后清空。')), eventLines('events-' + id, events)),
    actions.length > 0 && h('div.row', actions.map(one => pluginAction(plugin, one))),
    plugin.form !== 'builtin' && h('div', remover(t('卸载'), key, t('卸载「{0}」：删掉它的文件和设置。它记下的数据会留着。', name), async () => {
      await api('DELETE', 'plugins/' + encodeURIComponent(plugin.id));
      await refresh();
    }, () => go('plugins'))),
    h('p.sub.wrap', [plugin.id, plugin.version, formOf(plugin), plugin.sha256 && 'SHA-256 ' + plugin.sha256].filter(Boolean).join(' · ')));
}

function compareTable(rows, extra = []) {
  const groups = extra.map(({ view, entry }) => {
    const keys = ['channel_id', 'account_id', 'model'].map(key => entry.data.columns.findIndex(column => column.key === key));
    const all = entry.data.columns.map((column, i) => ({ column, i })).filter(({ i }) => !keys.includes(i));
    const columns = all.filter(({ i }) => entry.data.rows.some(row => ![null, undefined, ''].includes(row[i])));
    return { label: said(view.label), all: entry.data.columns, columns, hidden: all.length - columns.length, rows: new Map(entry.data.rows.map(row => [keys.map(i => row[i] || '').join('/'), row])) };
  });
  const extraOf = row => channelOf(row.channel_id)?.hidden.find(one => one.account === row.account_id && one.model === row.model)?.tokens ?? null;
  const tested = rows.some(row => extraOf(row) !== null);
  const hidden = sum(groups, group => group.hidden);
  const full = groups.filter(group => group.columns.length);
  const open = row => () => {
    restart({ upstream: row.channel_id, account: row.account_id, model: row.model });
    go('requests');
  };
  return h('table.data.compare',
    hidden > 0 && h('caption.sub', t('有 {0} 列还没有数据，没有显示。', hidden)),
    h('thead',
      full.length > 0 && h('tr.group', h('th.pin'), h('th', { colspan: tested ? 7 : 6 }), full.map(group => h('th', { colspan: group.columns.length }, group.label))),
      h('tr', h('th.pin', t('渠道、账号和模型')), [t('次数'), t('失败率'), t('首字'), t('输入'), t('缓存命中'), t('没报用量'), tested && t('一句 hi 的 token')].filter(Boolean).map(label => h('th.r', label)),
        full.map(group => group.columns.map(({ column }) => h('th', { class: right(column) }, said(column.label) || column.key))))),
    h('tbody', paged('compare', rows, row => h('tr', { key: [row.channel_id, row.account_id, row.model].join('/') },
      h('th.pin', { scope: 'row' }, h('span', row.model), h('span.sub', [row.channel || row.channel_id, labelOf(row.account) || row.account_id].join(' / ')), !channelOf(row.channel_id) && badge(t('已删除'), 'calm')),
      h('td.r', h('button.plain', { onclick: open(row), title: t('看这些请求') }, num(row.tries))), h('td.r', percent(row.errors / row.tries)), h('td.r', row.ttft_ms === null ? '—' : millis(row.ttft_ms)),
      h('td.r', compact(taken(row.usage))), h('td.r', taken(row.usage) ? percent(row.usage.cache_read / taken(row.usage)) : '—'), h('td.r', num(row.usage_missing)), tested && h('td.r', num(extraOf(row) ?? '—')),
      full.map(group => {
        // 有的结论是给整个渠道的，没有账号。
        const found = group.rows.get([row.channel_id, row.account_id, row.model].join('/')) || group.rows.get([row.channel_id, '', row.model].join('/'));
        return group.columns.map(({ column, i }) => h('td', { class: right(column) }, found ? reading(group.all, column, found, i) : h('span.dim', '—')));
      })))));
}
