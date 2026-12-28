const RISK = () => t('把订阅账号放进网关可能违反服务商条款，账号可能被封。');
const KINDS = { api_key: () => t('密钥'), codex: () => 'Codex', claude: () => 'Claude', client_login: () => t('客户端登录') };
const kindOf = account => KINDS[account.kind]();
const subscription = account => account.kind === 'codex' || account.kind === 'claude';

function accountsSection(channel) {
  const needle = (typed('find', channel.id) || '').toLowerCase();
  const list = channel.accounts.filter(account => !needle || [account.label, labelOf(account.label), account.email, account.key_tail].some(text => (text || '').toLowerCase().includes(needle)));
  const codex = channel.accounts.some(account => account.kind === 'codex');
  // 有账号正在检测时两秒读一次，结果出来就换上。
  const checking = codex && cache.get('guard')?.data?.items.some(one => one.checking);
  const guard = codex ? get('guard', checking ? 2000 : 30000).data?.items || [] : [];
  return h('section.tight',
    h('div.row', h('h3.grow', t('账号 {0}', channel.accounts.length)), h('button', { onclick: () => addAccount(channel) }, t('添加账号'))),
    channel.accounts.length > 12 && h('input', { type: 'search', placeholder: t('找账号'), 'aria-label': t('找账号'), value: typed('find', channel.id) || '', oninput: event => type('find', channel.id, event.target.value) }),
    !channel.accounts.length && h('p.dim', t('这个渠道没有账号')),
    head('accounts' + channel.id, list, 30).map(account => accountRow(channel, account, guard.find(one => one.account_id === account.id))),
    more('accounts' + channel.id, list, 30));
}

function expiry(account) {
  if (!subscription(account) || !account.token_expires_at_ms) return null;
  return account.token_expires_at_ms > Date.now() ? t('令牌 {0}到期', until(account.token_expires_at_ms)) : t('令牌已到期，下次请求时刷新');
}

function balanceText(got) {
  const amount = value => got.currency === 'USD' ? money(value) : num(value) + ' ' + got.currency;
  return !got ? t('还没查') : got.error ? got.error : got.unlimited ? t('不限额') : got.left == null ? t('查不到')
    : got.total != null ? t('剩 {0}，共 {1}', amount(got.left), amount(got.total)) : t('剩 {0}', amount(got.left));
}
const balanceClass = got => got?.error ? 'err' : got?.low ? 'low' : '';

function balanceLine(account) {
  const key = 'balance' + account.id;
  const got = account.balance;
  return [h('div.row', h('span.sub.wrap', { class: balanceClass(got) }, t('余额：{0}', balanceText(got))), got?.checked_ms > 0 && h('span.sub', t('查于 {0}', moment(got.checked_ms))), action(t('刷新'), key, async () => {
    await api('POST', 'accounts/' + account.id + '/balance');
    await refresh();
  }, { kind: 'quiet' })), trouble(key)];
}

// 用量接口的失败原因网关只给中文，认得出的这一句换成当前语言。
function usageReason(why) {
  const [, got] = /^用量接口返回 (.*)$/.exec(why) || [];
  return got ? t('用量接口返回 {0}', got) : why;
}

// 今天剩下的次数不够这一轮时，按之前就说发了几个、几点（本地时间）起可以再测。
const overLimit = (one, need) => one && one.daily - one.sent_today < need
  ? t('今天发了 {0} 个检测请求（上限 {1}），这次要 {2} 个，{3} 起可以再测', one.sent_today, one.daily, need, moment(one.reset_ms)) : '';

function guardLine(account, found) {
  if (!found) return null;
  const key = 'guard' + account.id;
  const word = { clear: t('没有降智'), suspect: t('可疑'), degraded: t('降智了'), unknown: t('还没测') }[found.state] || found.state;
  const act = name => async () => {
    const answer = await api('POST', 'guard/' + account.id + '/' + name);
    // 网关不肯检测时回 200 和原因，当错误写在原处。
    if (answer?.['没有发出请求']) throw new Error(answer['没有发出请求']);
    await load('guard');
  };
  const full = overLimit(found, found.need);
  const state = found.still_used ? t('{0}，没有别的账号，仍在用', word) : found.avoided ? t('{0}，已避开', word) : word;
  return [h('div.row', badge(state, { degraded: 'bad', clear: 'ok' }[found.state] || ''),
    found.checking ? h('span.sub', { role: 'status' }, t('正在检测…')) : action(t('检测降智'), key, act('check'), { kind: 'quiet', disabled: !!found.blocked || !!full }),
    found.blocked && h('span.sub.wrap', t(found.blocked)),
    full && h('span.sub.wrap', full),
    !found.checking && found.last?.error && h('span.err.wrap', t('没测成：{0}', t(found.last.error))),
    !found.checking && found.checked_ms > 0 && h('span.sub', t('查于 {0}', moment(found.checked_ms))),
    !found.checking && found.last?.requests > 0 && h('span.sub', found.last.requests === 1 ? t('发了 1 个请求') : t('发了 {0} 个请求', found.last.requests)), found.avoided && action(t('放回'), key, act('release'), { kind: 'quiet' })), trouble(key)];
}

function accountRow(channel, account, guard) {
  const [dot, text, why] = condition(account);
  const key = 'account' + account.id;
  const test = 'test' + account.id;
  const model = channel.discovery.models[0];
  return h('div.box.pad.tight', { key: account.id },
    h('div.row', h('span.dot', { class: dot }), h('button.plain.wrap.grow', { onclick: () => accountDialog(channel.id, account.id) }, labelOf(account.label)),
      account.kind !== 'client_login' && h('button', { disabled: busy(test) || (account.kind === 'api_key' && !model), onclick: () => tryModel(test, channel, '', account) }, busy(test) ? t('正在测…') : t('测试')),
      setter(account.enabled, t('启用 {0}', labelOf(account.label)), at('upstream', channel.id, 'account', account.id, 'enabled'))),
    account.kind === 'api_key' && !model && h('span.sub', t('还没有模型，暂时测不了')),
    h('span.sub.wrap', [text, kindOf(account), account.plan, account.key_tail && '…' + account.key_tail, expiry(account)].filter(Boolean).join(' · ')),
    dot === 'bad' && why && h('span.sub.wrap', why),
    account.notice && h('span.err.sub.wrap', account.notice),
    (account.limited || []).map(limit => h('span.sub.wrap', { key: limit.what }, t('{0} 暂时不用，{1}恢复', limit.what, until(limit.until_ms)))),
    health(account.recent),
    account.enabled && quota(account.windows),
    account.note && h('span.sub.wrap', account.note),
    account.plan_expires_ms && h('span.sub', t('订阅到 {0}', moment(account.plan_expires_ms))),
    account.enabled && account.reset_credits && h('span.sub', t('重置券 {0} 张', account.reset_credits.available)),
    account.usage_error && h('span.err.sub.wrap', t('额度查询失败：{0}', usageReason(account.usage_error))),
    account.kind === 'api_key' && balanceLine(account),
    account.kind === 'codex' && guardLine(account, guard),
    account.status.state === 'needs_login' && subscription(account) && h('div', h('button', { onclick: () => loginDialog(channel.id, account.kind) }, t('重新登录'))),
    account.status.state === 'needs_login' && account.status.cause === 'reused' ? h('div', h('button', { onclick: () => run(key, async () => {
      const done = await api('POST', 'upstreams/' + channel.id + '/import', { local: account.kind });
      await refresh();
      if (!done.updated.length && !done.added.length) throw new Error(done.rejected[0]?.[1] || t('本机的登录没有更新这个账号。'));
    }) }, t('从本机重新导入'))) : null,
    triedLine(test), trouble(key));
}

// 一个入口：粘密钥或登录内容，选文件，从本机导入，或浏览器登录。
function addAccount(channel) {
  const key = 'add' + channel.id;
  let files = [];
  const offered = state.presets.find(one => one.id === channel.preset)?.logins || ['api_key'];
  const send = (path, body) => run(key, async () => settle(dialog, await api('POST', 'upstreams/' + channel.id + '/' + path, body)));
  const dialog = openDialog({
    title: () => t('添加账号'),
    closed: () => {
      drafts.delete(key);
      ops.delete(key);
    },
    body: () => h('form.stack', { onsubmit: event => {
      event.preventDefault();
      const text = (typed(key, 'text') || '').trim();
      run(key, async () => {
        const content = [...await Promise.all(files.map(one => one.text())), ...(text.startsWith('{') || text.startsWith('[') ? [text] : [])];
        if (content.length) await settle(dialog, await api('POST', 'upstreams/' + channel.id + '/import', { content }));
        else if (text) await settle(dialog, await api('POST', 'upstreams/' + channel.id + '/accounts', { keys: text }));
        else throw new Error(t('先选文件，或把内容粘进来。'));
      });
    } },
      input(key, 'text', { area: true, autofocus: true, 'aria-label': t('密钥或登录内容'), placeholder: t('密钥一行一把，或粘登录文件的内容') }),
      trouble(key),
      h('div.foot', h('button.primary', { disabled: busy(key) }, busy(key) ? t('正在添加…') : t('添加'))),
      offered.includes('oauth') && h('div.tight', h('p.sub', RISK()), h('div.row', h('button', { type: 'button', onclick: () => {
        closeDialog(dialog);
        loginDialog(channel.id, channel.preset === 'anthropic' ? 'claude' : 'codex');
      } }, t('账号登录')))),
      h('details', h('summary', t('导入登录')), h('div.tight', h('p.sub', ONCE()),
        h('input', { type: 'file', multiple: true, accept: '.json,application/json', 'aria-label': t('选文件'), onchange: event => {
          files = [...event.target.files];
        } }),
        h('div.row', [['codex', 'Codex'], ['claude', 'Claude']].map(([kind, name]) => h('button', { type: 'button', disabled: busy(key), onclick: () => send('import', { local: kind }) }, t('从本机导入 {0}', name)))))),
      offered.includes('client') && !channel.accounts.some(account => account.kind === 'client_login') && h('div.row', h('button', { type: 'button', onclick: () => send('accounts', { kind: 'client_login', label: t('客户端登录') }) }, t('用客户端自己的登录')))),
  });
}

function accountDialog(channelId, id) {
  const key = 'account' + id;
  const dialog = openDialog({
    title: () => labelOf(accountOf(id)?.label) || t('账号'),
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
        account.enabled && quota(account.windows), trouble(key),
        h('div.row', 
          ['cooling', 'restricted', 'needs_login'].includes(account.status.state) || account.limited?.length ? act('reset', t('清掉冷却'), t('马上再试这个账号')) : null,
          subscription(account) && [act('usage', t('查额度'), t('问官方还剩多少，不耗额度')), act('refresh', t('刷新令牌')),
            account.reset_credits?.available > 0 && h('button', { onclick: async () => {
              if (!await ask({ title: t('用一张重置券'), text: t('用掉就收不回来。确定现在用吗？'), yes: t('用一张'), danger: false })) return;
              await run(key, async () => {
                const { message } = await api('POST', 'accounts/' + id + '/reset-credit');
                await refresh();
                toast(message);
              });
            } }, t('用重置券')),
            account.kind !== 'api_key' && action(t('导出'), key, async () => {
              const { content } = await api('POST', 'accounts/export', { ids: [id] });
              const link = h('a', { href: URL.createObjectURL(new Blob([content], { type: 'application/json' })), download: 'account-' + id + '.json' });
              link.click();
              URL.revokeObjectURL(link.href);
              toast(t('文件里是登录令牌，别发给别人；导出后两边共用一个刷新令牌。'));
            }, { title: t('换电脑时用') }), h('button', { onclick: () => loginDialog(channelId, account.kind) }, t('重新登录'))],
          pluginActions('account', { account: id, channel: channelId })),
        form('edit' + id, [
          { path: path('label'), type: 'text', label: t('名称'), value: account.label },
          { path: path('note'), type: 'text', label: t('备注'), value: account.note },
          account.kind === 'api_key' && { path: path('secret'), type: 'secret', label: t('换一把密钥'), was: account.key_tail, placeholder: account.key_tail ? t('现在的以 {0} 结尾', account.key_tail) : '' },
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
        pluginLinks('account', id, () => closeDialog(dialog)),
        h('div.row', remover(t('删除账号'), key, t('删除「{0}」，它的密钥或登录也一起删。', labelOf(account.label)), async () => {
          await api('DELETE', 'accounts/' + id);
          await refresh();
        }, () => closeDialog(dialog))));
    },
  });
}

const reasons = list => list.map(([which, why]) => h('li', which + t('：'), why));
function report(done) {
  const dialog = openDialog({
    title: () => t('导入结果'),
    body: () => h('div.stack',
      kv([[t('新增'), t('{0} 个', done.added.length)], [t('更新'), done.updated.length ? t('{0} 个', done.updated.length) : null], [t('空行'), done.blank || null]]),
      done.rejected.length > 0 && h('div.tight', h('h3', t('没有加进去的，{0} 个', done.rejected.length)), h('ul', reasons(done.rejected.map(([n, why]) => [t('第 {0} 个', n), why])))),
      done.notes.length > 0 && h('div.tight', h('h3', t('说明')), h('ul', reasons(done.notes.map(([id, why]) => [labelOf(accountOf(id)?.label) || String(id), why])))),
      h('div.foot', h('button.primary', { autofocus: true, onclick: () => closeDialog(dialog) }, t('知道了')))),
  });
}
async function settle(dialog, done) {
  await refresh();
  closeDialog(dialog);
  if (done.rejected.length || done.notes.length) report(done);
  else toast(done.updated.length ? t('加了 {0} 个，更新了 {1} 个', done.added.length, done.updated.length) : t('加了 {0} 个', done.added.length));
}

const ONCE = () => t('刷新令牌只能用一次。导入后由网关负责刷新，原来的 Codex 或 Claude Code 可能要重新登录。想两边都用，请选浏览器登录。');

function loginDialog(channelId, only, started, fresh) {
  const key = 'login' + channelId;
  let now = started || null;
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
      const pending = now?.state === 'waiting' && now.ticket;
      if (pending || fresh) run('cancel-login', async () => {
        if (pending) await api('DELETE', 'login/' + encodeURIComponent(pending));
        await refresh();
        if (fresh && channelOf(channelId)?.accounts.length === 0) {
          await api('DELETE', 'upstreams/' + channelId);
          await refresh();
          go('channels', 'new');
        }
      });
    },
    body: () => h('div.stack', h('div.note', h('div', RISK())), trouble(key), trouble('login-progress'),
      now?.state === 'failed' && h('div.note.error', { role: 'alert' }, h('div', t('没有登录成：{0}', now.reason))),
      now?.state === 'waiting' ? h('div.stack',
        h('p', t('在浏览器里打开这个链接，登录后会自动回到这里。{0}前有效。', moment(now.expires_at_ms))),
        h('div.row', h('a.button', { href: now.url, target: '_blank', rel: 'noreferrer' }, t('打开浏览器')), h('button', { onclick: () => copy(now.url) }, t('复制链接'))),
        now.note && h('p.sub.wrap', said(now.note)),
        now.listening === false && h('div.note', h('div', t('本机的回调端口被占用，登录后不会自动回来。请把浏览器最后停住的网址粘到下面。'))),
        h('details', h('summary', t('没有自动回来？')), h('form.tight', { onsubmit: event => {
          event.preventDefault();
          run(key, async () => {
            now = { ...now, ...await api('POST', 'login/' + encodeURIComponent(now.ticket) + '/callback', { url: typed(key, 'url') || '' }) };
          });
        } }, field(t('把跳转后的网址粘到这里'), input(key, 'url', { required: true })), h('div.foot', h('button', { disabled: busy(key) }, t('提交网址'))))),
        h('p.dim', { role: 'status' }, t('正在等你登录…')))
        : h('div.row', buttons())),
  });
  if (started) watch(started.ticket);
  else if (only) start(only);
}
