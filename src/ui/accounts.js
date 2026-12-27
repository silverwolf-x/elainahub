const RISK = () => t('把订阅账号放进网关可能违反服务商条款，账号可能被封。');
const KINDS = { api_key: () => t('密钥'), codex: () => 'Codex', claude: () => 'Claude', client_login: () => t('客户端登录') };
const kindOf = account => KINDS[account.kind]();
const subscription = account => account.kind === 'codex' || account.kind === 'claude';

function accountsTab(channel) {
  const needle = (typed('find', channel.id) || '').toLowerCase();
  const list = channel.accounts.filter(account => !needle || [account.label, account.email, account.key_tail].some(text => (text || '').toLowerCase().includes(needle)));
  const tools = h('div.row',
    h('button', { onclick: () => keysDialog(channel) }, t('添加密钥')),
    h('button', { onclick: () => importDialog(channel) }, t('导入登录')),
    h('button', { onclick: () => loginDialog(channel.id) }, t('登录')),
    action(t('用客户端自己的登录'), 'client' + channel.id, async () => {
      await api('POST', 'upstreams/' + channel.id + '/accounts', { kind: 'client_login', label: t('客户端登录') });
      await refresh();
    }, { ok: t('已添加'), title: t('Claude Code 或 Codex 保持官方登录，经网关走。网关不保存登录。'), disabled: channel.accounts.some(account => account.kind === 'client_login') }));
  if (!channel.accounts.length) return h('div.stack', trouble('client' + channel.id), nothing(t('这个渠道没有账号'), t('添加一把密钥，或登录一个订阅账号。'), tools));
  return h('div.stack',
    h('p.dim', strategies().find(([id]) => id === channel.strategy)?.[1], ' · ', channel.sticky ? t('同一会话用同一个账号。') : t('每个请求都重新选。'), ' ', h('a', { href: to('channels', channel.id, 'settings') }, t('修改'))),
    channel.accounts.length > 12 && h('input', { type: 'search', placeholder: t('找账号'), 'aria-label': t('找账号'), value: typed('find', channel.id) || '', oninput: event => type('find', channel.id, event.target.value) }),
    channel.accounts.map(account => trouble('account' + account.id)),
    h('div.box.scroll', h('table.accounts', h('thead', h('tr', [t('账号'), t('额度'), t('并发'), t('今天'), t('开关'), ''].map(label => h('th', { scope: 'col' }, label)))),
      h('tbody', head('accounts' + channel.id, list).map(account => accountRow(channel, account))))),
    more('accounts' + channel.id, list),
    tools, trouble('client' + channel.id));
}

function expiry(account) {
  if (!subscription(account) || !account.token_expires_at_ms) return null;
  return account.token_expires_at_ms > Date.now() ? t('令牌{0}到期', until(account.token_expires_at_ms)) : t('令牌已到期，下次请求时刷新');
}

function accountRow(channel, account) {
  const [dot, text, why] = condition(account);
  const key = 'account' + account.id;
  return h('tr', { key: account.id },
    h('td', h('div.tight',
      h('div.row', h('span.dot', { class: dot }), h('button.plain.wrap', { onclick: () => accountDialog(channel.id, account.id) }, account.label), h('span.badge.calm', kindOf(account)), account.plan && h('span.badge.calm', account.plan)),
      health(account.recent),
      h('span.sub.wrap', { title: why }, [text, account.email !== account.label && account.email, account.key_tail && '…' + account.key_tail, expiry(account)].filter(Boolean).join(' · ')),
      (account.limited || []).map(limit => h('span.sub.wrap', { key: limit.what }, t('{0} 暂时不用，{1}恢复', limit.what, until(limit.until_ms)))),
      account.notice && h('span.err.sub.wrap', account.notice),
      dot === 'bad' && why && h('span.sub.wrap', why),
      dot !== 'bad' && account.last_error && h('span.sub.wrap', t('最近的错误：{0}', account.last_error)),
      account.status.state === 'needs_login' && subscription(account) && h('div', h('button', { onclick: () => loginDialog(channel.id, account.kind) }, t('重新登录'))))),
    h('td.q', quota(account.windows) || h('span.dim', '—')),
    h('td.num', { 'data-label': t('并发') }, account.inflight + ' / ' + (account.concurrency || '∞')),
    h('td.num', { 'data-label': t('今天') }, num(account.requests), account.errors > 0 && h('span.err', ' ' + t('失败 {0}', num(account.errors)))),
    h('td', setter(account.enabled, t('启用 {0}', account.label), at('upstream', channel.id, 'account', account.id, 'enabled'))),
    h('td', account.kind !== 'client_login' && tester(account, key)));
}
const tester = (account, key) => action(t('测试'), key, async () => {
  const { message } = await api('POST', 'accounts/' + account.id + '/test');
  await refresh();
  toast(account.label + t('：') + message);
}, { title: account.kind === 'api_key' ? t('先取模型列表。看不出结果时会发一个很小的请求，会计费。') : t('查一次用量，不耗额度。') });

function accountDialog(channelId, id) {
  const key = 'account' + id;
  const dialog = openDialog({
    title: () => channelOf(channelId)?.accounts.find(account => account.id === id)?.label || t('账号'),
    big: true,
    closed: () => drafts.delete('edit' + id),
    body: () => {
      const channel = channelOf(channelId);
      const account = channel?.accounts.find(one => one.id === id);
      if (!account) return h('p.dim', t('这个账号已经删除了。'));
      const path = name => at('upstream', channelId, 'account', id, name);
      const [, text, why] = condition(account);
      const act = (name, label, title) => action(label, key, async () => {
        const { message } = await api('POST', 'accounts/' + id + '/' + name);
        await refresh();
        toast(message);
      }, { title });
      return h('div.stack',
        kv([[t('类型'), kindOf(account)], [t('邮箱'), account.email], [t('套餐'), account.plan], [t('状态'), [text, why].filter(Boolean).join(t('：'))], [t('令牌'), expiry(account)],
          [t('上次使用'), account.last_used_ms > 0 && moment(account.last_used_ms)], [t('最近的错误'), account.last_error], [t('提醒'), account.notice]]),
        quota(account.windows), trouble(key),
        h('div.row', account.kind !== 'client_login' && tester(account, key),
          ['cooling', 'restricted', 'needs_login'].includes(account.status.state) || account.limited?.length ? act('reset', t('清掉冷却'), t('马上再试这个账号')) : null,
          subscription(account) && [act('usage', t('查额度'), t('问官方还剩多少，不耗额度')), act('refresh', t('刷新令牌')), h('button', { onclick: () => loginDialog(channelId, account.kind) }, t('重新登录'))],
          pluginActions('account', { account: id, channel: channelId })),
        form('edit' + id, [
          { path: path('label'), type: 'text', label: t('名称'), value: account.label },
          account.kind === 'api_key' && { path: path('secret'), type: 'secret', label: t('换一把密钥'), placeholder: account.key_tail ? t('现在的以 {0} 结尾', account.key_tail) : '' },
          { path: path('priority'), type: 'int', label: t('优先级'), value: account.priority, min: 0, max: 65535, hint: t('选「用完一个再换」时，小的先用。') },
          { path: path('weight'), type: 'int', label: t('权重'), value: account.weight, min: 0, max: 65535, hint: t('选「轮询」时，大的多用。') },
          { path: path('concurrency'), type: 'int', label: t('同时最多几个请求'), value: account.concurrency, min: 0, hint: t('0 是不限。') },
          { path: path('rpm'), type: 'int', label: t('每分钟最多几个请求'), value: account.rpm, min: 0, hint: t('0 是不限。') },
          { path: path('proxy'), type: 'text', label: t('代理'), value: account.proxy, hint: PROXY_HINT() },
        ].filter(Boolean)),
        h('details', h('summary', t('额外的请求头')), form('headers' + id, [
          { path: path('headers'), type: 'map', label: t('请求头'), value: account.headers, names: [t('名字'), t('值')], hint: t('已有的值只露出末尾。不动它就不会变。') },
        ], { before: set => {
          const hidden = Object.entries(set[path('headers')] || {}).find(([name, value]) => value.startsWith('••••') && account.headers[name] !== value);
          if (hidden) throw new Error(t('{0} 的值要重新填。改了名字或只改几个字，原来的值就对不上了。', hidden[0]));
          return true;
        } })),
        views('account').map(found => pluginView(found, id, 168)),
        h('div.row', remover(t('删除账号'), key, t('删除「{0}」，它的密钥或登录也一起删。', account.label), async () => {
          await api('DELETE', 'accounts/' + id);
          await refresh();
        }, () => closeDialog(dialog))));
    },
  });
}

const reasons = list => list.map(([which, why]) => h('li', which + t('：') + why));
function report(done) {
  const dialog = openDialog({
    title: () => t('导入结果'),
    body: () => h('div.stack',
      kv([[t('新增'), t('{0} 个', done.added.length)], [t('更新'), done.updated.length ? t('{0} 个', done.updated.length) : null], [t('空行'), done.blank || null]]),
      done.rejected.length > 0 && h('div.tight', h('h3', t('没有加进去的，{0} 个', done.rejected.length)), h('ul', reasons(done.rejected.map(([n, why]) => [t('第 {0} 个', n), why])))),
      done.notes.length > 0 && h('div.tight', h('h3', t('说明')), h('ul', reasons(done.notes.map(([id, why]) => [state.channels.flatMap(channel => channel.accounts).find(account => account.id === id)?.label || String(id), why])))),
      h('div.foot', h('button.primary', { autofocus: true, onclick: () => closeDialog(dialog) }, t('知道了')))),
  });
}
async function settle(dialog, done) {
  await refresh();
  closeDialog(dialog);
  if (done.rejected.length || done.notes.length) report(done);
  else toast(t('加了 {0} 个，更新了 {1} 个', done.added.length, done.updated.length));
}

function keysDialog(channel) {
  const key = 'keys' + channel.id;
  const dialog = openDialog({
    title: () => t('给「{0}」添加密钥', channel.name),
    closed: () => {
      drafts.delete(key);
      ops.delete(key);
    },
    body: () => h('form.stack', { onsubmit: event => {
      event.preventDefault();
      run(key, async () => settle(dialog, await api('POST', 'upstreams/' + channel.id + '/accounts', { keys: typed(key, 'keys') || '' })));
    } }, field(t('一行一把，可以一次粘很多'), input(key, 'keys', { area: true, autofocus: true, required: true })), trouble(key),
    h('div.foot', h('button.primary', { disabled: busy(key) }, busy(key) ? t('正在添加…') : t('添加')))),
  });
}

function importDialog(channel) {
  const key = 'import' + channel.id;
  let files = [];
  const send = body => run(key, async () => settle(dialog, await api('POST', 'upstreams/' + channel.id + '/import', body)));
  const local = (kind, name, where) => h('button', { type: 'button', disabled: busy(key), onclick: async () => {
    if (await ask({ title: t('从本机导入 {0}', name), text: t('会读一次 {0}。', where) + ONCE(), yes: t('读取并导入'), danger: false })) send({ local: kind });
  } }, t('从本机导入 {0}', name));
  const dialog = openDialog({
    title: () => t('给「{0}」导入登录', channel.name),
    closed: () => {
      drafts.delete(key);
      ops.delete(key);
    },
    body: () => h('div.stack',
      h('div.note', h('div', RISK())), h('div.note.info', h('div', ONCE())),
      h('form.stack', { onsubmit: event => {
        event.preventDefault();
        const pasted = (typed(key, 'text') || '').trim();
        run(key, async () => {
          const content = [...await Promise.all(files.map(file => file.text())), ...(pasted ? [pasted] : [])];
          if (!content.length) throw new Error(t('先选文件，或把内容粘进来。'));
          await settle(dialog, await api('POST', 'upstreams/' + channel.id + '/import', { content }));
        });
      } },
      field(t('选文件，可以多选。Codex 的 auth.json、Claude Code 的 .credentials.json、CLIProxyAPI 的单账号 JSON'), h('input', { type: 'file', multiple: true, accept: '.json,application/json', onchange: event => {
        files = [...event.target.files];
        draw();
      } })),
      field(t('或者粘贴内容'), input(key, 'text', { area: true })),
      trouble(key),
      h('div.foot', h('button.primary', { disabled: busy(key) }, busy(key) ? t('正在导入…') : t('导入')))),
      h('div.tight', h('h3', t('从本机导入。不点就不读。')), h('div.row', local('codex', 'Codex', '~/.codex/auth.json'), local('claude', 'Claude', '~/.claude/.credentials.json')))),
  });
}
const ONCE = () => t('刷新令牌只能用一次。导入后由网关负责刷新，原来的 Codex 或 Claude Code 可能要重新登录。想两边都用，请选浏览器登录。');

function loginDialog(channelId, only) {
  const key = 'login' + channelId;
  let now = null;
  let open = true;
  const start = kind => run(key, async () => {
    now = await api('POST', 'upstreams/' + channelId + '/login', { kind });
    watch(now.ticket);
  });
  const watch = async ticket => {
    while (open && now?.ticket === ticket && now.state === 'waiting') {
      await rest(1500);
      if (!open || now?.ticket !== ticket) return;
      try {
        now = { ...now, ...await api('GET', 'login/' + encodeURIComponent(ticket)) };
        ops.delete('login-progress');
      } catch (error) {
        ops.set('login-progress', { error: t('查不到登录进度：{0}', explain(error)) });
        if (error.status === 404) now = null;
      }
      draw();
    }
    if (now?.state === 'done') {
      await refresh();
      toast(t('登录好了'));
      closeDialog(dialog);
    }
  };
  const buttons = () => [['codex', 'Codex'], ['claude', 'Claude']].filter(([kind]) => !only || kind === only)
    .map(([kind, name]) => h('button.primary', { disabled: busy(key), onclick: () => start(kind) }, busy(key) ? t('正在准备…') : t('登录 {0}', name)));
  const dialog = openDialog({
    title: () => t('登录订阅账号'),
    closed: () => {
      open = false;
      drafts.delete(key);
      ops.delete(key);
      if (now?.state === 'waiting') run('cancel-login', () => api('DELETE', 'login/' + encodeURIComponent(now.ticket)));
    },
    body: () => h('div.stack', h('div.note', h('div', RISK())), trouble(key), trouble('login-progress'),
      now?.state === 'failed' && h('div.note.error', { role: 'alert' }, h('div', t('没有登录成：{0}', now.reason))),
      now?.state === 'waiting' ? h('div.stack',
        h('p', t('在浏览器里打开这个链接，登录后会自动回到这里。{0}前有效。', moment(now.expires_at_ms))),
        h('div.row', h('a.button', { href: now.url, target: '_blank', rel: 'noreferrer' }, t('打开浏览器')), h('button', { onclick: () => copy(now.url) }, t('复制链接'))),
        now.note && h('p.sub.wrap', said(now.note)),
        now.listening === false && h('div.note', h('div', t('本机的回调端口被占用，登录后不会自动回来。请把浏览器最后停住的网址粘到下面。'))),
        h('form.tight', { onsubmit: event => {
          event.preventDefault();
          run(key, async () => {
            now = { ...now, ...await api('POST', 'login/' + encodeURIComponent(now.ticket) + '/callback', { url: typed(key, 'url') || '' }) };
          });
        } }, field(t('没有自动回来？把跳转后的网址粘到这里'), input(key, 'url', { required: true })), h('div.foot', h('button', { disabled: busy(key) }, t('提交网址')))),
        h('p.dim', { role: 'status' }, t('正在等你登录…')))
        : h('div.row', buttons())),
  });
  if (only) start(only);
}
