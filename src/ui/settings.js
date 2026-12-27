const keyOf = async id => (await api('GET', 'clients/' + encodeURIComponent(id) + '/key')).key;
const shownKeys = new Map();
// 密钥换过以后末尾对不上，旧的就不再露出来。
const shownKey = client => shownKeys.get(client.id)?.endsWith(client.key_tail) ? shownKeys.get(client.id) : undefined;
// 「设置」里的五块。[名字, 标题, 画法]。
const SETTINGS = [
  ['network', () => t('网络'), networkSettings], ['keys', () => t('访问密钥'), keySettings], ['data', () => t('数据和备份'), dataSettings],
  ['look', () => t('外观'), lookSettings], ['about', () => t('关于'), aboutSettings],
];
function settingsPage([tab]) {
  const [current,, body] = SETTINGS.find(([name]) => name === tab) || SETTINGS[0];
  return h('div.stack', h('div.bar', h('h1', t('设置'))),
    tabs(t('设置'), SETTINGS.map(([name, label]) => [name, label(), to('settings', name)]), current),
    h('div.stack', { key: current }, guarded('settings-' + current, body)));
}

function keySettings() {
  const key = 'add-client';
  return [
    h('section.box.pad.tight', h('h2', t('网关地址')), copyable(location.origin), h('p.sub', t('OpenAI 接口要在后面加 /v1。'))),
    h('form.row', { key: 'new-client', onsubmit: event => {
      event.preventDefault();
      run(key, async () => {
        await api('POST', 'clients', { id: (typed(key, 'id') || '').trim(), models: ['*'], role: 'inference' });
        drafts.delete(key);
        await refresh();
      }, t('已新建'));
    } }, h('h2.grow', t('访问密钥')), input(key, 'id', { required: true, maxlength: 64, placeholder: t('名称，比如 laptop'), 'aria-label': t('名称') }),
    h('button', { id: key, disabled: busy(key) }, t('新建'))),
    trouble(key),
    state.clients.length ? h('div.box.scroll', { key: 'clients' }, h('table.accounts.settings-keys', h('thead', h('tr', [t('名称'), t('密钥'), t('能用的模型'), t('今天'), t('开关')].map(label => h('th', label)))),
      h('tbody', paged('clients', state.clients, clientRow)))) : nothing(t('没有客户端密钥'), t('新建一把，客户端才能连上网关。')),
  ];
}

function clientRow(client) {
  const key = 'client-' + client.id;
  const showing = shownKey(client);
  const midnight = Math.floor((Date.now() - new Date().setHours(0, 0, 0, 0)) / HOUR);
  const usage = get('usage?by=client&hours=' + midnight, 60000);
  const today = usage.data?.items.find(row => row.key === client.id || row.name === client.id);
  return h('tr', { key: client.id, onclick: event => event.target.closest('button,a,.q') || clientPanel(client) },
    h('td', h('button.plain.wrap', { title: t('修改'), onclick: () => clientPanel(client) }, client.id), client.role === 'detector' && [' ', badge(t('检测专用'), 'calm')], trouble(key)),
    h('td.q', client.usable ? h('div.row', h('span.mono.grow.secret', showing || '••••' + client.key_tail),
      h('button', { disabled: busy(key), onclick: () => run(key, async () => {
        if (showing) shownKeys.delete(client.id);
        else shownKeys.set(client.id, await keyOf(client.id));
      }) }, showing ? t('隐藏') : t('显示')),
      h('button', { disabled: busy(key), onclick: () => run(key, async () => copy(await keyOf(client.id))) }, t('复制'))) : h('span.err', t('密钥解不开，请重新生成'))),
    h('td.wrap', { 'data-label': t('能用的模型') }, client.models.includes('*') ? t('全部') : client.models.join(t('、')) || t('没有')),
    h('td.num', { 'data-label': t('今天'), title: usage.error }, usage.data ? num(today?.requests || 0) : '—'),
    h('td', setter(client.enabled, t('启用 {0}', client.id), at('client', client.id, 'enabled'))));
}

function clientPanel(client) {
  const key = 'edit-client';
  drafts.delete(key);
  ops.delete(key);
  const panel = openPanel({
    title: () => client.id,
    closed: () => drafts.delete(key),
    body: () => {
      const now = state.clients.find(one => one.id === client.id);
      if (!now) return h('p.dim', t('这个客户端已经删除了。'));
      const path = name => at('client', client.id, name);
      return h('div.stack', form(key, [
        { path: path('models'), type: 'list', label: t('能用的模型'), value: now.models, hint: t('一行一个。* 是全部，gpt-* 是通配。') },
      ]), h('details', h('summary', t('高级')), h('div.row', h('span.grow', t('检测专用，只能读事实、写结论')),
        toggle(now.role === 'detector', t('检测专用'), 'role-' + client.id, on => configure({ [path('role')]: on ? 'detector' : 'inference' })))),
      trouble('role-' + client.id), trouble(key),
      h('div.row', h('button', { disabled: busy(key), onclick: async () => {
        if (!await ask({ title: t('重新生成密钥'), text: t('「{0}」现在的密钥马上失效，已接好的客户端要换成新的。', client.id), yes: t('重新生成') })) return;
        run(key, async () => {
          await api('POST', 'clients/' + encodeURIComponent(client.id) + '/key');
          shownKeys.delete(client.id);
          await refresh();
        }, t('已换新密钥'));
      } }, t('重新生成')), remover(t('删除'), key, t('删除「{0}」，用它的客户端马上连不上。', client.id), async () => {
        await api('DELETE', 'clients/' + encodeURIComponent(client.id));
        shownKeys.delete(client.id);
        await refresh();
      }, () => closeDialog(panel))));
    },
  });
}

// 一步拿到手机链接：没有口令就生成，地址没放行就放行。
function phoneLinks({ key, addresses, error }) {
  const port = state.listen.split(':').at(-1);
  const send = async method => {
    cache.get('phone').data = await api(method, 'phone');
  };
  const link = address => run('phone', async () => {
    if (!key) await send('POST');
    if (!state.allowed_hosts.includes(address)) await configure({ '/server/allowed_hosts': [...state.allowed_hosts, address] });
    await copy('http://' + address + ':' + port + '/#t=' + cache.get('phone').data.key);
  });
  const revoke = async (title, text, yes, method) => await ask({ title, text, yes }) && run('phone', () => send(method));
  return h('div.tight',
    error && h('div.note.error', h('div', error)),
    !error && !addresses.length && h('p.dim', t('没找到局域网地址。先连上网络。')),
    addresses.map(address => h('div.row', { key: address }, h('span.mono.grow', address + ':' + port),
      h('button', { disabled: busy('phone'), onclick: () => link(address) }, t('复制手机链接')))),
    key && h('div.row', h('span.sub.grow', t('拿到链接的人能改所有设置。')),
      h('button.quiet', { disabled: busy('phone'), onclick: () => revoke(t('换一把'), t('旧的链接马上失效，手机要用新的链接打开。'), t('换一把'), 'POST') }, t('换一把')),
      h('button.danger', { disabled: busy('phone'), onclick: () => revoke(t('作废手机口令'), t('手机马上打不开这个页面。'), t('作废'), 'DELETE') }, t('作废'))));
}

function networkSettings() {
  const port = state.listen.split(':').at(-1);
  const wide = state.listen.startsWith('0.0.0.0');
  return [
    h('section.box.pad.stack', h('div.row', h('h2.grow', t('允许局域网和手机访问')), toggle(wide, t('允许局域网和手机访问'), 'wide', async on => {
      const before = state.listen;
      await configure({ '/server/listen': (on ? '0.0.0.0:' : '127.0.0.1:') + port });
      toast(t('已保存'), 'ok', () => run('wide', () => configure({ '/server/listen': before }), t('已撤销')));
    })), trouble('wide'),
    state.address !== state.listen && h('div.note', h('div', t('重启 elainahub 后生效。现在用的是 {0}。', state.address))),
    wide && [h('p.sub', t('内容是明文传的，只在信得过的网络里开。')), trouble('phone'), show('phone', phoneLinks, { every: 30000 })]),
    h('section.box.pad.stack', { key: 'proxy' }, form('proxy', [
      { path: '/server/proxy', type: 'text', label: t('总代理'), value: state.proxy, placeholder: 'http://127.0.0.1:7890', hint: t('渠道和账号可以单独设。留空是不用代理。') },
    ])),
    h('details', { key: 'advanced' }, h('summary', t('高级')), h('section.box.pad.stack', form('server', [
      { path: '/server/listen', type: 'text', label: t('监听地址'), value: state.listen },
      { path: '/server/allowed_hosts', type: 'list', label: t('还可以用哪些地址打开'), value: state.allowed_hosts, hint: t('一行一个，比如 192.168.1.5。') },
    ]))),
  ];
}

function lookSettings() {
  return h('section.box.pad.fields',
  h('span.label', t('界面语言')), h('div', languagePicker()),
  h('span.label', t('深浅色')), h('div', segmented(t('深浅色'), [['', t('跟随系统')], ['light', t('浅色')], ['dark', t('深色')]], localStorage.getItem('theme') || '', theme => {
    localStorage.setItem('theme', theme);
    setTheme();
    draw();
  })));
}

// 发布说明只认标题、列表、粗体、代码和链接，一律建节点，不用 innerHTML。
function inlineMarks(text) {
  return text.split(/(\*\*[^*]+\*\*|`[^`]+`|\[[^\]]+\]\(https?:\/\/[^\s)]+\))/).map(part => {
    if (/^\*\*.+\*\*$/.test(part)) return h('b', part.slice(2, -2));
    if (/^`.+`$/.test(part)) return h('code', part.slice(1, -1));
    const link = /^\[([^\]]+)\]\((https?:[^)]+)\)$/.exec(part);
    return link ? h('a', { href: link[2], target: '_blank', rel: 'noreferrer' }, link[1]) : part;
  });
}
function releaseNotes(text) {
  const blocks = [];
  let list;
  for (const line of (text || '').split(/\r?\n/)) {
    const item = /^\s*(?:[-*+]|\d+\.)\s+(.*)/.exec(line);
    if (item) {
      if (!list) blocks.push(list = []);
      list.push(item[1]);
      continue;
    }
    list = undefined;
    if (line.trim()) blocks.push(line);
  }
  return h('div.tight.wrap', blocks.map(block => Array.isArray(block) ? h('ul', block.map(one => h('li', inlineMarks(one))))
    : /^#+\s/.test(block) ? h('h3', inlineMarks(block.replace(/^#+\s+/, ''))) : h('p', inlineMarks(block))));
}

const REPO = 'https://github.com/silverwolf-x/elainahub';
const outside = (href, text) => h('a', { href, target: '_blank', rel: 'noreferrer' }, text);

function updateBody(data) {
  const again = async () => {
    await api('POST', 'update/check');
    await load('update');
  };
  return h('div.stack',
    h('div.row', h('span.grow', data.newer ? t('有新版本 {0}', data.latest) : data.checked_ms && !data.error ? t('已是最新') : ''),
      action(t('检查更新'), 'update-check', again)),
    trouble('update-check'),
    data.error && h('div.note.error', { role: 'alert' }, h('div', data.error)),
    data.newer && h('section.box.pad.stack', h('h3', data.latest, data.prerelease && [' ', badge(t('预发布'), 'calm')]),
      releaseNotes(data.notes),
      h('div.row', data.installed && data.asset ? action(t('安装 {0} 并关闭网关', data.latest), 'update-install', () => api('POST', 'update/install'), { kind: 'primary', ok: t('安装程序已启动，网关会自动关闭。') })
        : data.asset?.url ? outside(data.asset.url, t('下载便携版')) : null,
      data.url && outside(data.url, t('发布页'))),
      data.installed && data.asset && h('p.sub', t('安装时网关会关闭，正在进行的请求会中断。')),
      trouble('update-install')),
    h('div.row', h('span.grow', t('更新通道')), segmented(t('更新通道'), [['release', t('正式版')], ['prerelease', t('预发布')]], data.channel, channel => run('update-channel', async () => {
      await configure({ '/update/channel': channel });
      await again();
    }))),
    trouble('update-channel'),
    h('div.row', h('span.grow', t('自动检查更新')), toggle(data.auto, t('自动检查更新'), 'update-auto', async on => {
      await configure({ '/update/auto': on });
      await load('update');
    })),
    trouble('update-auto'));
}

function aboutSettings() {
  return [
    h('section.box.pad.stack', h('h2', 'elainahub'), kv([[t('版本'), state.version], [t('数据目录'), h('span.mono', state.data_dir)]]),
      h('div.row', outside(REPO, t('项目主页')), outside(REPO + '/blob/main/LICENSE', t('许可证')))),
    h('section.box.pad.stack', { key: 'update' }, show('update', updateBody, { every: 60000 })),
  ];
}

function dataSettings() {
  const shorter = async set => {
    const cut = [['/storage/detail_days', 'detail_days'], ['/storage/finding_days', 'finding_days'], ['/storage/max_mb', 'max_mb']].some(([path, name]) => path in set && (set[path] ?? 0) < state.storage[name]);
    return !cut || ask({ title: t('会删掉旧数据'), text: t('保留得更少，超出的旧记录会删掉，不能恢复。'), yes: t('保存并删除') });
  };
  const days = (name, label, fallback) => ({ path: '/storage/' + name, type: 'int', label, value: state.storage[name], min: 1, max: name === 'max_mb' ? 1048576 : 36500, default: fallback });
  return [
    h('section.box.pad.stack', { key: 'usage' }, show('storage', storageBody, { every: 5000 }), form('storage', [
      days('detail_days', t('请求明细，天'), 90), days('max_mb', t('最多占用，MB'), 512),
    ], { before: shorter })),
    h('details', { key: 'advanced' }, h('summary', t('高级')), h('section.box.pad.stack', form('findings', [days('finding_days', t('检测结论，天'), 365)], { before: shorter }))),
    h('section.box.pad.stack', { key: 'backups' }, h('h2', t('配置备份')), trouble('restore'), show('config/backups', ({ items }) => h('div.stack', paged('backups', items, item => h('div.row', { key: item.n },
      h('span.grow.num', moment(item.n)), h('span.dim', bytes(item.bytes)), h('button', { disabled: busy('restore'), onclick: () => undoable('restore', t('已恢复'), () => restore(item.n), restore) }, t('恢复'))), 10)), { empty: () => h('p.dim', t('还没有备份。改过设置后会自动存。')) })),
  ];
}

// 换回一份备份。网关会先把现在的配置存成最新的一份，它的编号就是返回值。
async function restore(n) {
  await api('POST', 'config/backups/' + n + '/restore');
  await refresh();
  const { items } = await api('GET', 'config/backups');
  reload('config/backups');
  return items[0].n;
}

function storageBody(data) {
  const lost = [[t('没写进去的记录'), data.write_errors], [t('丢掉的正文'), data.bodies_lost], [t('丢掉的头'), data.headers_lost], [t('丢掉的明细'), data.details_lost], [t('读不懂的回复'), data.parse_errors], [t('插件出错'), data.plugin_errors]].filter(([, count]) => count > 0);
  return h('div.stack',
    data.error && h('div.note.error', h('div', t('记录功能停了：{0}', data.error))),
    data.last_error && h('div.note', h('div', t('最近一次写入出错（{0}）：{1}', moment(data.last_error_ms), data.last_error))),
    data.clean_paused && h('div.note', h('div', said(data.clean_paused === true ? t('系统时间跳得太多，先不清理。') : String(data.clean_paused)))),
    data.disk_bytes === undefined ? h('p.dim', t('读不到占用情况。')) : h('div.tight', h('div.row', h('span.grow', t('{0}，上限 {1}', bytes(data.disk_bytes), bytes(data.limit_bytes))), data.cleaning && h('span.dim', { role: 'status' }, t('正在清理…'))), meter(data.disk_bytes / data.limit_bytes)),
    kv([[t('最早的明细'), data.oldest_ms > 0 && moment(data.oldest_ms)],
      [t('因为超过上限提前删的'), data.trimmed?.some(Boolean) && t('正文 {0}，头 {1}，明细 {2}', ...data.trimmed.map(num))], [t('旧版日志'), data.legacy_bytes > 0 && bytes(data.legacy_bytes)], ...lost.map(([label, count]) => [label, h('span.err', num(count))])]),
    data.tables_error && h('div.note.error', h('div', data.tables_error)));
}
