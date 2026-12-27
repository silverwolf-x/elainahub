const keys = new Map();
async function keyOf(id) {
  if (!keys.has(id)) keys.set(id, (await api('GET', 'clients/' + encodeURIComponent(id) + '/key')).key);
  return keys.get(id);
}
const shownKeys = new Set();
const chosen = { client: '', model: '' };

function connectPage([tab = 'clients']) {
  const tabs = [['clients', t('客户端'), clientsTab], ['settings', t('设置'), settingsPage], ['data', t('数据和备份'), dataTab]];
  const [current,, body] = tabs.find(([name]) => name === tab) || tabs[0];
  return h('div.stack', h('div.bar', h('h1', t('接入'))),
    h('nav.tabs', { 'aria-label': t('接入') }, tabs.map(([name, label]) => h('a', { href: to('connect', name), 'aria-current': name === current && 'page' }, label))),
    h('div.stack', { key: current }, guarded('connect-' + current, body)));
}

function clientsTab() {
  const client = state.clients.find(one => one.id === chosen.client) || state.clients.find(one => one.role === 'inference') || state.clients[0];
  return [
    h('section.box.pad.tight', h('h2', t('网关地址')), copyable(location.origin), h('p.sub', t('OpenAI 接口要在后面加 /v1。'))),
    h('div.bar', h('h2', t('客户端密钥')), h('button', { id: 'add-client', onclick: () => clientDialog() }, t('新建'))),
    state.clients.length ? h('div.box.scroll', { key: 'clients' }, h('table.accounts', h('thead', h('tr', [t('名称'), t('密钥'), t('能用的模型'), t('今天'), t('开关'), ''].map(label => h('th', label)))),
      h('tbody', state.clients.map(clientRow)))) : nothing(t('没有客户端密钥'), t('新建一把，客户端才能连上网关。')),
    client && snippets(client),
  ];
}

function clientRow(client) {
  const key = 'client-' + client.id;
  const showing = shownKeys.has(client.id) && keys.get(client.id);
  const midnight = Math.ceil((Date.now() - new Date().setHours(0, 0, 0, 0)) / HOUR) || 1;
  const today = get('usage?by=client&hours=' + midnight, 60000).data?.items.find(row => row.key === client.id || row.name === client.id);
  return h('tr', { key: client.id },
    h('td', h('button.plain.wrap', { onclick: () => clientDialog(client) }, client.id), client.role === 'detector' && [' ', badge(t('检测专用'), 'calm')], trouble(key)),
    h('td.q', client.usable ? h('div.row', h('span.mono.grow', showing || '••••' + client.key_tail),
      h('button', { disabled: busy(key), onclick: () => run(key, async () => {
        if (shownKeys.delete(client.id)) return;
        await keyOf(client.id);
        shownKeys.add(client.id);
      }) }, showing ? t('隐藏') : t('显示')),
      h('button', { disabled: busy(key), onclick: () => run(key, async () => copy(await keyOf(client.id))) }, t('复制'))) : h('span.err', t('密钥解不开，请重新生成'))),
    h('td.wrap', { 'data-label': t('能用的模型') }, client.models.includes('*') ? t('全部') : client.models.join(t('、')) || t('没有')),
    h('td.num', { 'data-label': t('今天') }, num(today?.requests || 0)),
    h('td', setter(client.enabled, t('启用 {0}', client.id), at('client', client.id, 'enabled'))),
    h('td', h('button', { onclick: () => clientDialog(client) }, t('编辑'))));
}

function clientDialog(client) {
  const key = 'edit-client';
  drafts.delete(key);
  ops.delete(key);
  const roles = () => [['inference', t('正常使用')], ['detector', t('检测专用，只能读事实、写结论')]];
  const dialog = openDialog({
    title: () => client ? client.id : t('新建客户端密钥'),
    closed: () => drafts.delete(key),
    body: () => {
      const now = client && state.clients.find(one => one.id === client.id);
      if (client && !now) return h('p.dim', t('这个客户端已经删除了。'));
      const path = name => at('client', client.id, name);
      if (now) return h('div.stack', form(key, [
        { path: path('models'), type: 'list', label: t('能用的模型'), value: now.models, hint: t('一行一个。* 是全部，gpt-* 是通配。') },
        { path: path('role'), type: 'choice', label: t('用途'), value: now.role, choices: roles() },
      ]), h('div.row', h('button', { disabled: busy(key), onclick: async () => {
        if (!await ask({ title: t('重新生成密钥'), text: t('「{0}」现在的密钥马上失效，已接好的客户端要换成新的。', client.id), yes: t('重新生成') })) return;
        run(key, async () => {
          keys.delete(client.id);
          await api('POST', 'clients/' + encodeURIComponent(client.id) + '/key');
          await refresh();
        }, t('已换新密钥'));
      } }, t('重新生成密钥')), remover(t('删除'), key, t('删除「{0}」，用它的客户端马上连不上。', client.id), async () => {
        await api('DELETE', 'clients/' + encodeURIComponent(client.id));
        await refresh();
      }, () => closeDialog(dialog))));
      return h('form.stack', { onsubmit: event => {
        event.preventDefault();
        run(key, async () => {
          const id = (typed(key, 'id') || '').trim();
          const models = parsed.list(typed(key, 'models') || '*');
          await api('POST', 'clients', { id, models, role: typed(key, 'role') || 'inference' });
          chosen.client = id;
          await refresh();
          closeDialog(dialog);
        }, t('已新建'));
      } }, field(t('名称，比如 laptop'), input(key, 'id', { autofocus: true, required: true, maxlength: 64 })),
      field(t('能用的模型，一行一个。* 是全部'), input(key, 'models', { area: true, placeholder: '*', style: 'min-height:58px' })),
      field(t('用途'), choose(key, 'role', roles(), 'inference')),
      trouble(key), h('div.foot', h('button.primary', { disabled: busy(key) }, t('新建'))));
    },
  });
}

function modelFor(protocol) {
  if (chosen.model) return chosen.model;
  const channel = state.channels.find(one => one.enabled && one.discovery.models.length && one.discovery.endpoints.some(found => found.protocol === protocol && found.status === 'yes'));
  return channel?.discovery.models[0] || state.models[0]?.name || state.channels.find(one => one.discovery.models.length)?.discovery.models[0] || t('模型名');
}

function snippets(client) {
  const base = location.origin;
  const quoted = JSON.stringify;
  const single = text => "'" + text.replaceAll("'", "''") + "'";
  const all = [
    ['Claude Code', t('在 PowerShell 里执行，然后在同一个窗口启动。'), key => ['$env:ANTHROPIC_BASE_URL = ' + single(base), '$env:ANTHROPIC_AUTH_TOKEN = ' + single(key), "$env:CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY = '1'", "$env:CLAUDE_CODE_GATEWAY_HINT_HEADERS = '1'", 'claude --model ' + single(modelFor('messages'))].join('\n')],
    ['Codex', t('写进 %USERPROFILE%\\.codex\\config.toml，前两行放在文件开头。换了 model_provider，旧会话不会出现在列表里。以前写过 model_catalog_json 的话要删掉，它会挡住网关的模型列表。'), key => 'model = ' + quoted(modelFor('responses')) + '\nmodel_provider = "elainahub"\n\n[model_providers.elainahub]\nname = "elainahub"\nbase_url = ' + quoted(base + '/v1') + '\nmodel_catalog_url = ' + quoted(base + '/v1/models') + '\nwire_api = "responses"\nexperimental_bearer_token = ' + quoted(key)],
    ['Cursor', t('在 Settings → Models 里打开 Override OpenAI Base URL。Cursor 从它自己的服务器发请求，连不到你电脑上的 127.0.0.1，要先给网关一个公网地址。'), key => 'OpenAI API Key: ' + key + '\nOverride OpenAI Base URL: ' + base + '/v1'],
    ['OpenCode', t('写进项目里的 opencode.json。'), key => JSON.stringify({ $schema: 'https://opencode.ai/config.json', provider: { elainahub: { npm: '@ai-sdk/openai-compatible', name: 'elainahub', options: { baseURL: base + '/v1', apiKey: key }, models: { [modelFor('chat')]: {} } } } }, null, 2)],
    ['curl', t('在 PowerShell 里试一下通不通。'), key => 'curl.exe ' + base + '/v1/models -H "Authorization: Bearer ' + key + '"'],
    [t('Claude Code，用它自己的登录'), t('渠道里先加「用客户端自己的登录」账号。Claude Code 保持官方登录。'), key => ['$env:ANTHROPIC_BASE_URL = ' + single(base), '$env:ANTHROPIC_CUSTOM_HEADERS = ' + single('x-elaina-key: ' + key), 'claude'].join('\n')],
    [t('Codex，用它自己的登录'), t('渠道里先加「用客户端自己的登录」账号。Codex 保持 ChatGPT 登录。'), key => 'model_provider = "elainahub-login"\n\n[model_providers.elainahub-login]\nname = "elainahub"\nbase_url = ' + quoted(base + '/v1') + '\nwire_api = "responses"\nrequires_openai_auth = true\nhttp_headers = { "x-elaina-key" = ' + quoted(key) + ' }'],
  ];
  const masked = shownKeys.has(client.id) && keys.get(client.id) || t('你的密钥');
  return h('section.stack', { key: 'snippets' },
    h('div.bar', h('h2', t('怎么接')),
      h('select', { 'aria-label': t('客户端'), value: client.id, onchange: event => {
        chosen.client = event.target.value;
        draw();
      } }, state.clients.map(one => h('option', { value: one.id }, one.id))),
      h('input', { 'aria-label': t('模型'), placeholder: t('模型，不填就自动选'), value: chosen.model, spellcheck: 'false', oninput: event => {
        chosen.model = event.target.value.trim();
        draw();
      } })),
    h('p.sub', t('只给你看，不改任何客户端的文件。复制时会带上真的密钥。')),
    trouble('snippet'),
    all.map(([name, how, text], i) => h('details.box.pad', { key: name, open: i === 0 }, h('summary', name), h('div.tight', h('p.sub.wrap', how), h('pre', { tabindex: '0' }, text(masked)),
      h('div', h('button', { disabled: busy('snippet') || !client.usable, onclick: () => run('snippet', async () => copy(text(await keyOf(client.id)))) }, t('复制')))))));
}

function phoneSteps({ key, addresses, error }) {
  const port = state.listen.split(':').at(-1);
  const change = method => () => run('phone', async () => {
    cache.get('phone').data = await api(method, 'phone');
  });
  const asked = async (title, text, yes, method, danger = true) => await ask({ title, text, yes, danger }) && change(method)();
  const allowed = address => state.allowed_hosts.includes(address);
  return h('ol.steps',
    h('li', state.listen.startsWith('0.0.0.0') ? [t('监听地址已经放开。'), state.address !== state.listen && t('重启 elainahub 后生效。')] : [t('让局域网能连进来：'), ' ', action(t('改成 0.0.0.0:{0}', port), 'wide', async () => {
      if (await ask({ title: t('让局域网能连进来'), text: t('同一网络里的设备都能连到网关。没有密钥的人用不了，但内容是明文传的，只在信得过的网络里开。'), yes: t('打开'), danger: false })) await configure({ '/server/listen': '0.0.0.0:' + port });
    }), trouble('wide')]),
    h('li', key ? h('div.row', h('span', t('手机口令已经生成，重启后还能用。')),
      h('button', { disabled: busy('phone'), onclick: () => asked(t('换一把'), t('旧的链接马上失效，手机要用新的链接打开。'), t('换一把'), 'POST') }, t('换一把')),
      h('button.danger', { disabled: busy('phone'), onclick: () => asked(t('作废手机口令'), t('手机马上打不开这个页面。'), t('作废'), 'DELETE') }, t('作废')))
      : h('button', { disabled: busy('phone'), onclick: () => asked(t('生成手机口令'), t('拿到链接的人能改所有设置。它一直有效，直到你换一把或作废。'), t('生成'), 'POST', false) }, t('生成手机口令'))),
    h('li', h('div.tight', t('允许这台电脑的地址，再把链接发到手机上打开：'),
      error && h('div.note.error', h('div', error)),
      !error && !addresses.length && h('p.dim', t('没找到局域网地址。先连上网络。')),
      addresses.map(address => h('div.row', { key: address }, h('span.mono', address),
        allowed(address) ? h('button', { disabled: !key, title: key ? '' : t('先生成手机口令'), onclick: () => copy('http://' + address + ':' + port + '/#t=' + key) }, t('复制链接'))
          : h('button', { disabled: busy('phone'), onclick: () => run('phone', () => configure({ '/server/allowed_hosts': [...state.allowed_hosts, address] })) }, t('允许')))))));
}

function settingsPage() {
  return [
    h('section.box.pad.stack', h('h2', t('窗口和网络')), form('server', [
      { path: '/window/close_to_tray', type: 'bool', label: t('关窗口时留在托盘'), value: state.close_to_tray },
      { path: '/server/listen', type: 'text', label: t('监听地址'), value: state.listen, hint: state.address === state.listen ? t('重启后生效。') : t('现在用的是 {0}。', state.address) },
      { path: '/server/proxy', type: 'text', label: t('总代理'), value: state.proxy, placeholder: 'http://127.0.0.1:7890', hint: t('渠道和账号可以单独设。留空是不用代理。') },
      { path: '/server/allowed_hosts', type: 'list', label: t('还可以用哪些地址打开'), value: state.allowed_hosts, hint: t('一行一个，比如 192.168.1.5。不写的话，手机打不开这个页面。') },
    ])),
    h('section.box.pad.tight', { key: 'phone' }, h('h2', t('在手机上看')), trouble('phone'), show('phone', phoneSteps, { every: 30000 })),
    h('section.box.pad.row', h('h2.grow', t('界面语言')), languagePicker()),
    h('p.sub', 'elainahub ' + state.version + ' · SQLite ' + state.sqlite),
  ];
}

function dataTab() {
  const shorter = async set => {
    const cut = [['/storage/detail_days', 'detail_days'], ['/storage/finding_days', 'finding_days'], ['/storage/max_mb', 'max_mb']].some(([path, name]) => path in set && (set[path] ?? 0) < state.storage[name]);
    return !cut || ask({ title: t('会删掉旧数据'), text: t('保留得更少，超出的旧记录会删掉，不能恢复。'), yes: t('保存并删除') });
  };
  return [
    h('section.box.pad.stack', h('h2', t('保留多久')), form('storage', [
      { path: '/storage/detail_days', type: 'int', label: t('请求明细，天'), value: state.storage.detail_days, min: 1, max: 36500, default: 90 },
      { path: '/storage/finding_days', type: 'int', label: t('检测结论，天'), value: state.storage.finding_days, min: 1, max: 36500, default: 365 },
      { path: '/storage/max_mb', type: 'int', label: t('最多占用，MB'), value: state.storage.max_mb, min: 1, max: 1048576, default: 512 },
    ], { before: shorter })),
    h('section.box.pad.stack', { key: 'usage' }, h('div.bar', h('h2', t('现在的占用')), action(t('立即清理'), 'clean', async () => {
      await api('POST', 'storage/clean');
      await load('storage');
    })), trouble('clean'), show('storage', storageBody, { every: 5000 })),
    h('section.box.pad.stack', { key: 'backups' }, h('h2', t('配置备份')), trouble('restore'), show('config/backups', ({ items }) => h('div.stack', paged('backups', items, item => h('div.row', { key: item.n },
      h('span.grow.num', moment(item.n)), h('span.dim', bytes(item.bytes)), h('button', { disabled: busy('restore'), onclick: async () => {
        if (!await ask({ title: t('恢复配置'), text: t('把配置换回 {0} 的样子。现在的会先存一份，可以再换回来。', moment(item.n)), yes: t('恢复') })) return;
        run('restore', async () => {
          await api('POST', 'config/backups/' + item.n + '/restore');
          await refresh();
        }, t('已恢复'));
      } }, t('恢复'))), 10)), { empty: () => h('p.dim', t('还没有备份。改过设置后会自动存。')) })),
  ];
}

function storageBody(data) {
  const lost = [[t('没写进去的记录'), data.write_errors], [t('丢掉的正文'), data.bodies_lost], [t('丢掉的头'), data.headers_lost], [t('丢掉的明细'), data.details_lost], [t('读不懂的回复'), data.parse_errors], [t('插件出错'), data.plugin_errors]].filter(([, count]) => count > 0);
  return h('div.stack',
    data.error && h('div.note.error', h('div', t('记录功能停了：{0}', data.error))),
    data.last_error && h('div.note', h('div', t('最近一次写入出错（{0}）：{1}', moment(data.last_error_ms), data.last_error))),
    data.clean_paused && h('div.note', h('div', said(data.clean_paused === true ? t('系统时间跳得太多，先不清理。') : String(data.clean_paused)))),
    h('div.tight', h('div.row', h('span.grow', t('{0}，上限 {1}', bytes(data.disk_bytes), bytes(data.limit_bytes))), data.cleaning && h('span.dim', { role: 'status' }, t('正在清理…'))), meter(data.disk_bytes / data.limit_bytes)),
    kv([[t('最早的明细'), data.oldest_ms > 0 && moment(data.oldest_ms)], [t('上次清理'), data.last_clean_ms > 0 && moment(data.last_clean_ms)],
      [t('因为超过上限提前删的'), data.trimmed?.some(Boolean) && t('正文 {0}，头 {1}，明细 {2}', ...data.trimmed.map(num))], [t('旧版日志'), data.legacy_bytes > 0 && bytes(data.legacy_bytes)], ...lost.map(([label, count]) => [label, h('span.err', num(count))])]),
    data.tables_error ? h('div.note.error', h('div', data.tables_error)) : h('details', h('summary', t('各部分占多少')), kv(data.tables.map(([name, size]) => [name, bytes(size)]))));
}
