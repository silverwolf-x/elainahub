const formOf = plugin => ({ builtin: t('内置'), dll: t('外部文件'), missing: t('文件不见了') })[plugin.form] || plugin.form;
const pluginOn = plugin => plugin.enabled && !plugin.stopped;

async function switchPlugin(plugin, on) {
  const url = 'plugins/' + encodeURIComponent(plugin.id);
  if (on && plugin.form === 'dll' && !await ask({ title: t('启用外部插件'), text: t('「{0}」是一个原生程序，会以你的权限运行，能读写你的文件。只启用你信得过的。SHA-256：{1}', said(plugin.manifest.name) || plugin.id, plugin.sha256), yes: t('启用'), danger: false })) return;
  const after = await api('POST', url + (on ? '/enable' : '/disable'), on && plugin.sha256 ? { sha256: plugin.sha256 } : {});
  await refresh();
  if (on && after?.stopped) throw new Error(t('没能运行：{0}', after.stopped));
}

function pluginsPage([tab, id]) {
  const tabs = [[undefined, t('插件')], ['compare', t('对比渠道')], ['events', t('消息')]];
  if (tab === 'p') return pluginDetail(id);
  return h('div.stack',
    h('div.bar', h('h1', t('插件'))),
    h('nav.tabs', { 'aria-label': t('插件') }, tabs.map(([name, label]) => h('a', { href: to('plugins', ...(name ? [name] : [])), 'aria-current': name === tab && 'page' }, label))),
    tab === 'compare' ? comparePage() : tab === 'events' ? eventsPage() : show('plugins', pluginList, { every: 30000 }));
}

function pluginList({ items, paused }) {
  return h('div.stack',
    paused && h('div.note', h('div', paused), h('button', { disabled: busy('resume'), onclick: () => run('resume', async () => {
      await api('POST', 'plugins/resume');
      await refresh();
    }, t('已恢复')) }, t('恢复外部插件'))),
    trouble('resume'),
    h('p.dim.wrap', t('外部插件是一个 DLL，放进 {0}，再回到这一页点启用。', state.data_dir + '\\plugins')),
    items.length ? h('div.box.scroll', h('table.accounts.plugins', h('thead', h('tr', h('th', t('插件')), h('th', t('来源')), h('th.r', t('调用')), h('th.r', t('平均耗时')), h('th.r', t('出错')), h('th', t('开关')))),
      h('tbody', items.map(plugin => h('tr', { key: plugin.id },
        h('td', h('div.tight', h('a.wrap', { href: to('plugins', 'p', plugin.id) }, said(plugin.manifest.name) || plugin.id), h('span.sub.wrap', said(plugin.manifest.about)), plugin.stopped && plugin.enabled && h('span.err.wrap', plugin.stopped), plugin.warning && h('span.sub.wrap', plugin.warning))),
        h('td', formOf(plugin)), h('td.r', { 'data-label': t('调用') }, num(plugin.calls)), h('td.r', { 'data-label': t('平均耗时') }, plugin.calls ? nanos(plugin.mean_ns) : '—'), h('td.r', { class: plugin.errors ? 'err' : '', 'data-label': t('出错') }, num(plugin.errors)),
        h('td', toggle(plugin.enabled, t('启用 {0}', said(plugin.manifest.name) || plugin.id), 'plugin' + plugin.id, on => switchPlugin(plugin, on)))))))) : nothing(t('没有插件'), t('这个版本没有带内置插件。')));
}

function pluginDetail(id) {
  const plugin = (cache.get('plugins')?.data?.items || state.plugins).find(one => one.id === id);
  const back = h('a.button', { href: to('plugins') }, t('返回'));
  get('plugins', 30000);
  if (!plugin) return h('div.stack', h('div.bar', back), nothing(t('没有这个插件'), t('它可能已经卸载了。')));
  const { manifest } = plugin;
  const name = said(manifest.name) || plugin.id;
  const key = 'plugin' + plugin.id;
  const hours = spanOf[key] || 168;
  const pages = (manifest.view || []).map((view, index) => ({ plugin, view, index })).filter(({ view }) => view.slot === 'page');
  const actions = (manifest.action || []).filter(one => !one.slot || one.slot === 'page');
  const { settings } = state.plugins.find(one => one.id === id) || plugin;
  const specs = (manifest.setting || []).map(one => ({
    path: at('feature', plugin.id, one.key), type: one.type, label: said(one.label) || one.key, value: settings?.[one.key], default: one.default, min: one.min, max: one.max, choices: (one.choices || []).map(choice => [choice, choice]),
  }));
  return h('div.stack', { key: 'plugin-' + id },
    h('div.bar', back, h('h1.wrap', name), toggle(plugin.enabled, t('启用 {0}', name), key, on => switchPlugin(plugin, on))),
    trouble(key),
    plugin.enabled && plugin.stopped && h('div.note.error', h('div', t('已停用：{0}', plugin.stopped))),
    plugin.warning && h('div.note', h('div', plugin.warning)),
    h('p.wrap', said(manifest.about)),
    specs.length > 0 && h('section.box.pad.stack', h('h2', t('设置')), form('settings-' + plugin.id, specs)),
    actions.length > 0 && h('div.row', actions.map(one => pluginAction(plugin, one))),
    pages.length > 0 && pluginOn(plugin) && [spans(key, hours), pages.map(found => pluginView(found, undefined, hours))],
    h('section.box.pad.stack', h('h2', t('关于')), kv([
      [t('编号'), plugin.id], [t('版本'), plugin.version], [t('来源'), formOf(plugin)], ['SHA-256', plugin.sha256 && h('span.mono', plugin.sha256)], [t('依赖'), (manifest.needs || []).map(pluginName).join(t('、'))],
      [t('调用'), num(plugin.calls)], [t('平均耗时'), plugin.calls ? nanos(plugin.mean_ns) : null], [t('出错'), num(plugin.errors)], [t('被拒绝的操作'), plugin.ignored ? num(plugin.ignored) : null], [t('最近的错误'), plugin.last_error]]),
    (manifest.source || []).length > 0 && h('details', h('summary', t('参考了哪些项目')), h('ul', manifest.source.map(source => h('li.wrap', h('a', { href: source.repo, target: '_blank', rel: 'noreferrer' }, source.repo), ' ', [source.path, source.license, said(source.how)].filter(Boolean).join(' · '))))),
    plugin.form !== 'builtin' && h('div', remover(t('卸载'), key, t('卸载「{0}」：删掉它的文件和设置。它记下的数据会留着。', name), async () => {
      await api('DELETE', 'plugins/' + encodeURIComponent(plugin.id));
      await refresh();
    }, () => go('plugins')))));
}

function eventsPage() {
  return show('plugins', ({ events }) => events.length ? h('div.box.scroll', h('table.data', h('thead', h('tr', h('th', t('时间')), h('th', t('插件')), h('th', t('内容')))),
    h('tbody', paged('events', [...events].sort((a, b) => b.time_ms - a.time_ms), event => h('tr', h('td.num', moment(event.time_ms)), h('td', pluginName(event.plugin)), h('td.wrap', { class: event.kind === 'error' ? 'err' : '' }, [event.title, event.text].filter(Boolean).join(t('：')))))))) : nothing(t('没有消息'), t('插件有话要说时，会写在这里。')), { every: 30000 });
}

function comparePage() {
  const hours = spanOf.compare || 24;
  const extra = views('compare').map(found => ({ ...found, entry: get('plugins/' + encodeURIComponent(found.plugin.id) + '/view/' + found.index + '?hours=' + hours, 60000) }));
  return h('div.stack', spans('compare', hours),
    h('p.dim', t('各渠道处理的请求不同，差异不等于优劣。')),
    h('div.row', pluginActions('compare', {})),
    state.dropped > 0 && h('p.dim', t('有 {0} 条明细没来得及写，这里没有算它们。', num(state.dropped))),
    extra.filter(({ entry }) => entry.error).map(({ plugin, entry }) => h('div.note.error', { key: plugin.id }, h('div', t('{0} 的数据读取失败：{1}', pluginName(plugin.id), entry.error)))),
    show('compare?window=' + hours, ({ items }) => items.length ? h('div.box.scroll', compareTable(items, extra.filter(({ entry }) => entry.data?.rows))) : nothing(t('这段时间没有请求'), t('换个时间范围，或先用一会儿。')), { every: 60000 }));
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
