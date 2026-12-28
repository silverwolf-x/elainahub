
const h = E.h;
const wait = ms => new Promise(done => setTimeout(done, ms));
const FAKE = 'EXAMPLE-not-a-real-key-';
const GROUPS = [
  { id: 'default', text: '默认分组', ratio: 1, protocols: ['chat', 'responses', 'messages', 'gemini'], keys: ['7c2e'], lines: { Claude: ['anthropic', ['claude-opus-5-6', 'claude-sonnet-5', 'claude-haiku-4-5']], GPT: ['openai', ['gpt-6.3-astra', 'gpt-5.5', 'gpt-5.5-codex']], Gemini: ['gemini', ['gemini-3.5-pro', 'gemini-3.5-flash']] } },
  { id: 'claude-max', text: 'Max 号池，稳定', ratio: 0.8, protocols: ['messages'], keys: ['a1b2', 'c3d4'], lines: { Claude: ['anthropic', ['claude-opus-5-6', 'claude-sonnet-5']] } },
  { id: 'codex-特价', text: '限 Codex 客户端', ratio: 0.12, protocols: ['responses'], keys: [], lines: { GPT: ['openai', ['gpt-5.5', 'gpt-5.5-codex']] } },
  { id: 'auto', text: '站点自动选分组', ratio: null, protocols: ['chat', 'messages'], keys: [], lines: { Claude: ['anthropic', ['claude-opus-5-6']], GPT: ['openai', ['gpt-5.5']] } },
  { id: '企业专线-海外直连-不限并发-really-long-group-name', text: '需要先联系站长开通，按量结算', ratio: 12.5, protocols: ['chat', 'responses', 'messages'], keys: [], lines: { Claude: ['anthropic', ['claude-opus-5-6']] } },
  { id: 'embedding', text: '没有可用模型', ratio: 0, protocols: ['chat'], keys: [], lines: {} },
];
const TYPE = { 'new-api': 'New API', sub2api: 'Sub2API' };
const LOGIN = { 'new-api': [{ value: 'token', text: '系统访问令牌', icon: 'key' }, { value: 'password', text: '用户名密码', icon: 'login' }], sub2api: [{ value: 'password', text: '邮箱密码', icon: 'login' }, { value: 'token', text: '刷新令牌', icon: 'key' }] };
const fresh = () => ({ step: 1, url: '', type: 'auto', found: null, login: 'token', user: '', pass: '', token: '', uid: '', rows: [], query: '', split: 'group', results: [], channel: null });
let st = fresh();
const originOf = text => {
  text = text.trim().replace(/：/g, ':');
  if (!text) return { error: '先填站点地址' };
  if (!/^https?:\/\//i.test(text)) text = (/^(localhost|127\.|10\.|192\.168\.)/.test(text) ? 'http://' : 'https://') + text;
  try { const url = new URL(text); return url.hostname.includes('.') || url.port || url.hostname === 'localhost' ? { origin: url.origin, host: url.host } : { error: '域名还不完整' }; } catch { return { error: '这不是一个地址' }; }
};
const modelsOf = group => [...new Set(Object.values(group.lines).flatMap(one => one[1]))];
const parts = (row, site) => {
  const group = row.group, head = site + ' · ' + group.id;
  if (row.split === 'model') return Object.entries(group.lines).map(([name, [provider, models]], i) => ({ id: group.id + '/' + name, name: head + ' · ' + name, provider, models, key: i === 0 && group.keys[0] || 'new' }));
  if (row.split === 'key' && group.keys.length) return group.keys.map(key => ({ id: group.id + '/' + key, name: head + ' · …' + key, provider: Object.values(group.lines)[0]?.[0] || 'other', models: modelsOf(group), key }));
  const lines = Object.values(group.lines);
  return [{ id: group.id, name: head, provider: lines.length === 1 ? lines[0][0] : 'site', models: modelsOf(group), key: group.keys[0] || 'new' }];
};

E.page({
  id: 'site', title: '导入站点', icon: 'site', nav: false,
  render(root) {
    let alive = true, timer;
    const box = h('div.si-box');
    const steps = h('ol.si-steps');
    const draw = () => {
      steps.replaceChildren(...['站点', '分组', '完成'].map((text, i) => h('li' + (i + 1 === st.step ? '.si-now' : i + 1 < st.step ? '.si-past' : ''), { 'aria-current': i + 1 === st.step ? 'step' : null }, h('b', i + 1 < st.step ? E.icon('ok') : i + 1), text)));
      box.replaceChildren(...[one, two, three][st.step - 1]().filter(Boolean));
    };
    const detect = async (url, kind) => {
      const got = originOf(url);
      if (got.error) return got;
      await wait(700);
      if (/timeout|unreachable/.test(got.host)) return { error: '连不上 ' + got.host };
      if (kind === 'auto' && /unknown/.test(got.host)) return { error: '认不出站点类型，请手动选 New API 或 Sub2API' };
      const type = kind !== 'auto' ? kind : /sub/.test(got.host) ? 'sub2api' : 'new-api';
      return { type, url: got.origin, name: type === 'sub2api' ? '云梯 Sub2API' : '极光 API' };
    };

    function one() {
      const badge = h('div.si-badge');
      const login = h('div.si-login');
      const showBadge = node => badge.replaceChildren(...[node].flat().filter(Boolean));
      const known = () => st.found ? [E.pill({ text: TYPE[st.found.type], tone: 'grn', icon: 'ok' }), h('b', st.found.name), h('span.dim.mono', st.found.url)] : h('span.dim', '填好地址自动识别类型');
      let turn = 0;
      const look = async () => {
        const mine = ++turn;
        st.found = null; login.replaceChildren();
        if (!st.url.trim()) { showBadge(known()); return; }
        showBadge([E.spinner(), h('span', '正在识别')]);
        const got = await detect(st.url, st.type);
        if (!alive || mine !== turn) return;
        if (got.error) { showBadge([h('span.red', E.icon('warn'), ' ' + got.error), E.button({ text: '重试', size: 'sm', onclick: look })]); return; }
        st.found = got;
        st.login = LOGIN[got.type][0].value;
        showBadge(known()); form();
      };
      const url = E.input({ value: st.url, label: '站点地址', icon: 'site', mono: true, clear: true, placeholder: 'api.example.com', oninput: value => { st.url = value; clearTimeout(timer); timer = setTimeout(() => alive && look(), 500); } });
      const kind = E.segmented({ value: st.type, label: '站点类型', options: [{ value: 'auto', text: '自动' }, { value: 'new-api', text: 'New API' }, { value: 'sub2api', text: 'Sub2API' }], onchange: value => { st.type = value; look(); } });
      const sample = value => { st = fresh(); st.url = value; draw(); };
      function form() {
        const isNew = st.found.type === 'new-api';
        const field = (label, key, help, extra) => { const input = E.input({ value: st[key], label, oninput: value => { st[key] = value; node.error(''); }, ...extra }); const node = E.field({ label, help, control: input }); node.fill = value => { st[key] = value; input.set(value); node.error(''); }; node.key = key; return node; };
        const fields = st.login === 'password'
          ? [field(isNew ? '用户名' : '邮箱', 'user', null, { placeholder: isNew ? 'username' : 'me@example.com' }), field('密码', 'pass', '只用来登录一次，不保存', { type: 'password' })]
          : isNew ? [field('系统访问令牌', 'token', '在站点的「个人设置」里生成', { type: 'password' }), field('用户 ID', 'uid', '同一页上的数字', { placeholder: '1024' })]
            : [field('刷新令牌', 'token', '站点有人机验证时用这个', { type: 'password' })];
        const problem = h('div.si-problem', { role: 'alert' });
        const values = { user: isNew ? 'maple' : 'me@example.com', pass: 'example-password', token: 'EXAMPLE-access-token', uid: '1024' };
        login.replaceChildren(E.field({ label: '登录方式', control: E.segmented({ value: st.login, label: '登录方式', options: LOGIN[st.found.type], onchange: value => { st.login = value; form(); } }) }),
          h('div.si-fields', fields), problem,
          h('div.row.si-end', E.button({ text: '填入示例', kind: 'ghost', onclick: () => fields.forEach(node => node.fill(values[node.key])) }), h('span.grow'),
            E.button({ text: '登录并读取分组', icon: 'next', kind: 'primary', onclick: async () => {
              const empty = fields.filter(node => !st[node.key].trim());
              empty.forEach(node => node.error('必填'));
              if (empty.length) return;
              if (st.login === 'token' && isNew && !/^\d+$/.test(st.uid.trim())) { fields[1].error('用户 ID 是数字'); return; }
              problem.replaceChildren();
              await wait(800);
              if (!alive) return;
              if (/wrong/.test(st.pass + st.token)) { problem.replaceChildren(E.icon('warn'), document.createTextNode('登录失败 401，凭据不对')); return; }
              st.pass = '';
              st.rows = GROUPS.map((group, i) => { const row = { group, on: i < 2, split: 'group', parts: [] }; row.parts = parts(row, short()); return row; });
              st.split = 'group'; st.query = ''; st.step = 2; draw();
            } })));
      }
      showBadge(known());
      if (st.found) form(); else if (st.url) look();
      return [h('p.si-what', E.icon('info'), h('span', '站点就是一整个 New API 或 Sub2API。登录一次，把它的分组变成渠道，之后显示在', h('a', { href: E.link('channels') }, '渠道'), '页，归在这个站点名下。')),
        h('div.si-first', h('section.card.si-pad', E.field({ label: '站点地址', help: '首页地址，带不带 https:// 和 /v1 都行', control: url }), h('div.row.si-kind', kind, badge), login),
          h('ul.card.si-next', [['site', '站点类型', 'New API 和 Sub2API，自动识别'], ['key', '登录', '读分组、倍率和余额'], ['import', '导入', '勾选分组，变成渠道']].map(([name, title, text]) => h('li', E.icon(name), h('div', h('b', title), h('span', text)))))),
        h('div.row.si-tries', h('span.dim', '试一试'), [['New API', 'api.jiguang-relay.example/v1'], ['Sub2API', 'sub.yunti.example'], ['认不出', 'unknown.example.com'], ['连不上', 'timeout.example.com']].map(([text, value]) => E.button({ text, size: 'sm', onclick: () => sample(value) })))];
    }
    const short = () => st.found.name.split(' ')[0];

    function two() {
      const sum = h('span.si-sum'), list = h('div.si-list');
      const act = E.button({ text: '导入', icon: 'import', kind: 'primary', onclick: () => run() });
      const picked = () => st.rows.filter(row => row.on);
      const total = () => {
        const all = picked().flatMap(row => row.parts), made = all.filter(part => part.key === 'new').length;
        sum.replaceChildren(h('b', all.length), ' 个渠道', E.icon('key'), h('b', made), ' 把新密钥');
        act.disabled = !all.length;
      };
      const all = E.checkbox({ on: false, label: '全选分组', onchange: on => { st.rows.forEach(row => { if (modelsOf(row.group).length) row.on = on; }); rows(); } });
      const keyPick = (row, part) => E.select({ value: part.key, label: part.name + ' 的密钥', width: 170, options: [...row.group.keys.map(key => ({ value: key, text: '…' + key, icon: 'key' })), { value: 'new', text: '创建密钥', icon: 'plus' }], onchange: value => { part.key = value; total(); } });
      function rows() {
        const ready = st.rows.filter(row => modelsOf(row.group).length);
        all.set(ready.every(row => row.on));
        const seen = st.rows.filter(row => (row.group.id + row.group.text).toLowerCase().includes(st.query.toLowerCase()));
        list.replaceChildren(...(seen.length ? seen.map(row => {
          const group = row.group, models = modelsOf(group);
          const count = E.button({ text: models.length + ' 个模型', size: 'sm', kind: 'ghost', disabled: !models.length, onclick: () => E.pop(count, h('div.si-models', models.map(model => E.pill({ text: model }))), { label: group.id + ' 的模型' }) });
          return h('div.si-group' + (row.on ? '.si-on' : ''), h('div.si-row',
            models.length ? E.checkbox({ on: row.on, label: '导入 ' + group.id, onchange: on => { row.on = on; rows(); } }) : h('span'),
            h('div.si-name', h('b.cut', { title: group.id }, group.id), h('small.dim.cut', group.text)),
            h('div', group.ratio == null ? E.pill({ text: '自动', tip: '由站点决定，倍率不固定' }) : E.ratio({ value: group.ratio, source: '公示', at: Date.now() })),
            h('div.si-protocols', group.protocols.map(E.protocol)), count,
            row.on ? E.select({ value: row.split, label: group.id + ' 的拆分', width: 112, options: [{ value: 'group', text: '按分组' }, { value: 'model', text: '按模型' }, { value: 'key', text: '按密钥', disabled: !group.keys.length, hint: group.keys.length ? null : '没有密钥' }], onchange: value => { row.split = value; row.parts = parts(row, short()); rows(); } }) : h('span')),
          row.on && row.parts.map(part => h('div.si-part', E.provider(part.provider), E.input({ value: part.name, label: '渠道名', onchange: value => { part.name = value.trim() || part.name; } }), h('small.dim', part.models.length + ' 个模型'), keyPick(row, part))));
        }) : [E.empty({ icon: 'search', title: '没有这个分组', action: E.button({ text: '清除搜索', onclick: () => { st.query = ''; draw(); } }) })]));
        total();
      }
      async function run() {
        const work = picked().flatMap(row => row.parts.map(part => ({ part, group: row.group })));
        st.results = work.map(one => ({ ...one, state: 'wait' }));
        st.step = 3; draw();
        await go(st.results);
      }
      rows();
      return [h('section.card', h('div.si-site', E.provider('site', 'lg'), h('div.grow', h('div.row', h('b', st.found.name), E.pill({ text: TYPE[st.found.type], tone: 'grn' })), h('small.dim.mono', st.found.url)), E.stat({ icon: 'balance', text: '余额', value: E.fmt.money(126.4) })),
        h('div.si-bar', h('span', '拆成渠道'), E.segmented({ value: st.split, label: '全部拆分方式', options: [{ value: 'group', text: '按分组' }, { value: 'model', text: '按模型' }, { value: 'key', text: '按密钥' }], onchange: value => { st.split = value; st.rows.forEach(row => { row.split = value === 'key' && !row.group.keys.length ? 'group' : value; row.parts = parts(row, short()); }); rows(); } }), h('span.grow'), E.input({ value: st.query, label: '搜索分组', icon: 'search', placeholder: '分组', width: 170, clear: true, oninput: value => { st.query = value; rows(); } })),
        h('div.si-row.si-head', all, h('span', '分组'), E.tip(h('span', { tabindex: 0 }, '倍率 ', E.icon('info')), '站点倍率只展示，费用按官方价'), h('span', '接口'), h('span', '模型'), h('span', '拆分')), list),
        h('div.si-foot', sum, E.button({ text: '上一步', onclick: () => { st.step = 1; draw(); } }), act)];
    }

    async function go(rows) {
      for (const row of rows) {
        row.state = 'run'; draw(); await wait(450);
        if (!alive) return;
        const failed = row.part.key === 'new' && !row.tried && rows.length > 1 && row === rows.findLast(one => one.part.key === 'new');
        row.tried = true; row.state = failed ? 'bad' : 'ok'; row.why = failed ? '创建密钥太频繁 429，稍后重试' : '';
      }
      store(); draw();
    }
    function store() {
      const good = st.results.filter(row => row.state === 'ok');
      if (!good.length) return;
      // 每个分组存成一条普通渠道，站点信息放在 site 里
      const site = { id: st.found.url, name: st.found.name, type: st.found.type, url: st.found.url, balance: { value: 126.4, currency: 'USD' }, at: Date.now() };
      const made = st.made ||= new Set();
      let id = Math.max(0, ...E.store.get('channels').map(one => Number(one.id) || 0));
      const undos = [];
      for (const row of good) {
        if (made.has(row.part.name)) continue;
        made.add(row.part.name);
        st.channel ??= id + 1;
        undos.push(E.store.insert('channels', { id: ++id, name: row.part.name, provider: row.part.provider, kind: 'site', url: st.found.url, on: true, protocols: row.group.protocols, models: row.part.models, rotation: 'round', sticky: true, stickyMin: 60, balance: null, ratio: row.group.ratio == null ? null : { value: row.group.ratio, source: '站点公示', at: Date.now() }, verdict: 'untested', hidden: 0, testedAt: null, proxy: '', tags: [], note: '', ws: false, map: [], site: { ...site, group: row.part.name },
          accounts: [{ id: 'a1', name: row.part.name + ' 组密钥', auth: 'apikey', plan: '', priority: 1, on: true, state: 'ok', until: null, secret: { key: 'sk-' + FAKE + (row.part.key === 'new' ? 'new' + id : row.part.key) }, expiresAt: null, limit: 0, quota: null, balance: null }] }));
      }
      if (undos.length) E.toast('已导入 ' + st.found.name, { undo: () => { undos.reverse().forEach(undo => undo()); st = fresh(); E.go('channels'); } });
    }
    function three() {
      const busy = st.results.some(row => row.state === 'wait' || row.state === 'run');
      const good = st.results.filter(row => row.state === 'ok').length, bad = st.results.filter(row => row.state === 'bad');
      return [h('section.card', h('div.hd', E.icon('site'), st.found.name, h('span.grow'), E.pill({ text: good + ' 成功', tone: 'grn' }), bad.length > 0 && E.pill({ text: bad.length + ' 失败', tone: 'red' })),
        st.results.map(row => h('div.si-result', { ok: E.icon('ok', '成功'), bad: E.icon('bad', '失败'), run: E.spinner(), wait: h('i') }[row.state], E.provider(row.part.provider), h('div.si-name', h('b.cut', row.part.name), row.why ? h('small.red', row.why) : h('small.dim', row.part.models.length + ' 个模型 · ' + (row.part.key === 'new' ? '新密钥' : '密钥 …' + row.part.key))), h('span.grow'), E.ratio(row.group.ratio == null ? null : { value: row.group.ratio, source: '公示', at: Date.now() })))),
        h('div.si-foot', h('span.si-sum', busy ? '正在导入' : '成功的已经在渠道页'), !busy && bad.length > 0 && E.button({ text: '重试失败的', icon: 'refresh', onclick: () => { go(bad); } }), E.button({ text: '再导入一个', disabled: busy, onclick: () => { st = fresh(); draw(); } }), E.button({ text: '打开这个站点', kind: 'primary', disabled: busy || !good, onclick: () => { st = fresh(); E.go('channels'); } }))];
    }
    if (st.step === 3 && st.results.some(row => row.state === 'wait' || row.state === 'run')) st = fresh();
    root.append(E.header({ title: '导入站点', back: ['添加渠道', '#/add'] }), h('div.page.si-page', steps, box));
    draw();
    return () => { alive = false; clearTimeout(timer); };
  },
});
