
const h = E.h;
const code = text => h('code.ad-code', text);
const wait = ms => new Promise(done => setTimeout(done, ms));
const hash = text => [...text].reduce((sum, one) => (sum * 31 + one.charCodeAt(0)) >>> 0, 7);

/* 地址识别：纯函数，不碰界面。规则按顺序执行，时间 O(长度) */
const ENDPOINTS = /\/(chat\/completions|completions|responses|messages\/count_tokens|messages|embeddings|models\/[^/]+:(?:stream)?generateContent|models)$/i;
const isLan = host => /^(localhost|0\.0\.0\.0|\[::1\]|127\.|10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.)/i.test(host) || /\.local$/i.test(host);
function parseAddress(input) {
  let text = String(input || '').trim().replace(/：/g, ':').replace(/／/g, '/').replace(/。/g, '.');
  if (!text) return { empty: true };
  if (/\s/.test(text)) return { error: '地址里有空格' };
  const done = [];
  const asIs = text.endsWith('#');
  text = text.replace(/#.*$/, '');
  if (text.includes('?')) { text = text.replace(/\?.*$/, ''); done.push('去掉 ? 后面的参数'); }
  const typo = text.match(/^(https?):?\/{0,2}(?=[^:/])/i);
  const scheme = text.match(/^([a-z][a-z0-9+.-]*):\/\//i);
  if (scheme && !/^https?$/i.test(scheme[1])) return { error: '只支持 http 和 https' };
  if (!scheme && typo && /^https?(:|\/)/i.test(text)) { text = text.replace(/^(https?):?\/*/i, '$1://'); done.push('改正协议写法'); }
  else if (!scheme) {
    const lan = isLan(text) || /^[^./:]+:\d+/.test(text);
    text = (lan ? 'http://' : 'https://') + text;
    done.push(lan ? '本机或内网，补 http://' : '补 https://');
  }
  let url;
  try { url = new URL(text); } catch { return { error: '这不是一个地址' }; }
  if (url.username || url.password) return { error: '地址里不能带用户名和密码' };
  if (!url.hostname.includes('.') && !isLan(url.hostname) && !url.port) return { error: '域名还不完整' };
  let path = url.pathname.replace(/\/+$/, '');
  if (!asIs) {
    let cut = '';
    while (ENDPOINTS.test(path)) { cut = path.match(ENDPOINTS)[0] + cut; path = path.replace(ENDPOINTS, ''); }
    if (cut) done.push('去掉 ' + cut);
    if (/\/v1(beta)?$/i.test(path)) path = path.replace(/\/v1(beta)?$/i, '');
  }
  const base = url.protocol + '//' + url.host + path;
  const versioned = asIs || /\/v\d+\w*$/i.test(path);
  if (asIs) done.push('末尾有 #，原样使用');
  else if (!versioned) done.push('请求时补 /v1');
  const at = protocol => asIs ? base : protocol === 'gemini' ? base + (versioned ? '' : '/v1beta') + '/models/{model}:generateContent'
    : base + (versioned ? '' : '/v1') + { chat: '/chat/completions', responses: '/responses', messages: '/messages' }[protocol];
  return { base, asIs, host: url.host, done, at, plain: url.protocol === 'http:' && !isLan(url.hostname) };
}
const WAYS = [
  ['只写域名', 'api.openai.com'], ['带 /v1', 'https://api.openai.com/v1'], ['完整接口', 'https://relay.example.com/v1/chat/completions'],
  ['本机端口', 'localhost:11434'], ['内网', '192.168.1.5:3000'], ['自带版本', 'open.bigmodel.cn/api/paas/v4'],
  ['带子路径', 'api.deepseek.com/anthropic'], ['末尾 # 原样用', 'https://x.example.com/custom/path#'],
];

/* 凭据识别：按前缀分类 */
const KINDS = [
  { id: 'browser', icon: 'login', name: '浏览器登录', hold: '有 Claude Pro / Max 订阅', marks: ['claude.ai'] },
  { id: 'oauth', icon: 'account', name: 'OAuth Token', hold: '订阅账号的长期令牌', marks: ['CLAUDE_CODE_OAUTH_TOKEN', 'sk-ant-oat…'] },
  { id: 'key', icon: 'key', name: 'API Key', hold: 'Console 或企业发的 Key', marks: ['ANTHROPIC_API_KEY', 'sk-ant-api…'] },
  { id: 'gateway', icon: 'address', name: '企业网关', hold: '公司给了地址和令牌', marks: ['ANTHROPIC_BASE_URL', 'ANTHROPIC_AUTH_TOKEN'] },
  { id: 'local', icon: 'import', name: '从本机导入', hold: '这台电脑登录过 Claude Code', marks: ['~/.claude'] },
];
const ENV = /^(CLAUDE_CODE_OAUTH_TOKEN|ANTHROPIC_API_KEY|ANTHROPIC_AUTH_TOKEN|ANTHROPIC_BASE_URL)(.*)$/;
const KIND_NAME = { oauth: 'OAuth Token', key: 'API Key', gateway: '企业网关' };
function judge(value, env, base) {
  if (/^sk-ant-admin/.test(value)) return { bad: '管理密钥不能调用模型' };
  if (/^sk-ant-ort/.test(value)) return { bad: '这是刷新令牌，请用浏览器登录' };
  if (/^sk-ant-sid/.test(value)) return { bad: '这是网页会话，不能调用接口' };
  if (/^sk-ant-oat/.test(value)) return { kind: 'oauth' };
  if (/^(rt_|sk-proj-|AIza)/.test(value)) return { bad: '不是 Claude 的凭据' };
  if (base && /^ANTHROPIC_(API_KEY|AUTH_TOKEN)/.test(env || '')) return { kind: 'gateway' };
  if (/^sk-ant-api/.test(value)) return { kind: 'key' };
  if (value.length < 12) return { bad: '太短，不像令牌' };
  return { kind: 'gateway' };
}
function parseClaude(text) {
  const out = { rows: [], base: '', ignored: 0 };
  text = text.trim();
  if (!text) return out;
  let pairs = [];
  try {
    const json = JSON.parse(text);
    const login = json && json.claudeAiOauth;
    if (login) return { ...out, rows: [login.refreshToken ? { kind: 'oauth', login: true, env: 'credentials.json', value: login.accessToken || '' } : { bad: '缺 refreshToken，到期就失效', env: 'credentials.json', value: login.accessToken || '' }] };
    const env = (json && json.env) || json;
    if (env && typeof env === 'object') pairs = Object.entries(env).filter(([, value]) => typeof value === 'string');
  } catch {
    const found = [...text.matchAll(/["']?\b([A-Z][A-Z0-9_]{3,})["']?\s*[:=]\s*["']?([^"',\s;]+)/g)];
    pairs = found.length ? found.map(one => [one[1], one[2]]) : text.split(/[\s,;]+/).filter(Boolean).map(value => ['', value.replace(/^["']|["']$/g, '')]);
  }
  const seen = new Set();
  const base = pairs.find(([name]) => /^ANTHROPIC_BASE_URL/.test(name));
  if (base) out.base = base[1];
  for (const [env, value] of pairs) {
    if (/^ANTHROPIC_BASE_URL/.test(env)) continue;
    if (env && !ENV.test(env) && !/^sk-ant-/.test(value)) { out.ignored++; continue; }
    if (!value) continue;
    const row = { env, value, ...judge(value, env, out.base) };
    if (seen.has(value)) { row.kind = ''; row.bad = '和上面重复'; }
    seen.add(value);
    row.old = /OUTDATED|OLD|EXPIRED|DISABLED/i.test(env);
    out.rows.push(row);
  }
  return out;
}
function parseCodex(text) {
  text = text.trim();
  if (!text) return [];
  const one = json => {
    const box = json.tokens || json;
    const mail = json.email || box.email || '';
    if (box.refresh_token) return { value: box.refresh_token, access: box.access_token, name: mail };
    if (box.access_token) return { value: box.access_token, name: mail, bad: '只有 access_token，缺 refresh_token' };
    if (json.OPENAI_API_KEY) return { value: json.OPENAI_API_KEY, name: mail, bad: '这是 API Key，请到 OpenAI 添加' };
    return { value: '', name: mail, bad: '没有找到 refresh_token' };
  };
  try {
    const json = JSON.parse(text);
    return (Array.isArray(json) ? json : json.accounts || [json]).map(one);
  } catch {
    if (/^[[{]/.test(text)) return [{ value: '', name: '', bad: 'JSON 不完整，请重新复制' }];
    return text.split(/[\s,;]+/).filter(Boolean).map(value => /^rt[_-]/.test(value) ? { value }
      : { value, bad: /^sk-/.test(value) ? '这是 API Key，请到 OpenAI 添加' : /^eyJ/.test(value) ? '只有 access_token，缺 refresh_token' : '认不出的内容' });
  }
}

const TYPES = [
  { id: 'codex', name: 'Codex', sub: 'ChatGPT 订阅', provider: 'openai', group: 'sub', protocols: ['responses'] },
  { id: 'claude', name: 'Claude', sub: '订阅 · Key · 网关', provider: 'anthropic', group: 'sub', protocols: ['messages'] },
  { id: 'openai', name: 'OpenAI', provider: 'openai', url: 'https://api.openai.com', protocols: ['chat', 'responses'], models: ['gpt-6.3-astra', 'gpt-5.5', 'gpt-5.5-codex'] },
  { id: 'gemini', name: 'Gemini', provider: 'gemini', url: 'https://generativelanguage.googleapis.com', protocols: ['gemini', 'chat'], models: ['gemini-3.5-pro', 'gemini-3.5-flash'] },
  { id: 'deepseek', name: 'DeepSeek', provider: 'deepseek', url: 'https://api.deepseek.com', protocols: ['chat', 'messages'], models: ['deepseek-v4', 'deepseek-v4-flash'] },
  { id: 'kimi', name: 'Kimi', provider: 'kimi', url: 'https://api.moonshot.cn', protocols: ['chat', 'messages'], models: ['kimi-k3'] },
  { id: 'zhipu', name: '智谱', provider: 'zhipu', url: 'https://open.bigmodel.cn/api/paas/v4', protocols: ['chat'], models: ['glm-5.5', 'glm-5.5-air'] },
  { id: 'qwen', name: '通义千问', provider: 'qwen', url: 'https://dashscope.aliyuncs.com/compatible-mode', protocols: ['chat'], models: ['qwen4-max', 'qwen4-coder'] },
  { id: 'openrouter', name: 'OpenRouter', provider: 'openrouter', url: 'https://openrouter.ai/api', protocols: ['chat', 'responses', 'messages'], models: ['anthropic/claude-opus-5-6', 'openai/gpt-5.5', 'google/gemini-3.5-pro', 'moonshotai/kimi-k3'] },
  { id: 'ollama', name: 'Ollama', provider: 'ollama', url: 'http://localhost:11434', protocols: ['chat', 'responses'], models: ['qwen3:32b', 'gpt-oss:20b'], noKey: true },
  { id: 'custom', name: '自定义地址', provider: 'other', url: '', protocols: ['chat', 'responses', 'messages', 'gemini'], wide: true,
    models: ['claude-opus-5-6', 'claude-sonnet-5', 'gpt-5.5', 'gpt-5.5-codex', 'gemini-3.5-flash', 'deepseek-v4', '[官转]claude-opus-5-6-thinking-限时特价-不限并发', 'kimi-k3', 'glm-5.5', 'qwen4-max', 'gpt-6.3-astra', 'claude-haiku-4-5'] },
];
const LONG = { 'claude-sonnet-5': '200K', 'gpt-5.5': '272K', 'gpt-5.5-codex': '272K', 'gpt-6.3-astra': '272K', 'openai/gpt-5.5': '272K' };
const LINES = { openai: /gpt/, anthropic: /claude/, gemini: /gemini/, deepseek: /deepseek/, kimi: /kimi/, zhipu: /glm/, qwen: /qwen/ };
const maker = model => Object.keys(LINES).find(one => LINES[one].test(model)) || 'other';
const FAKE = 'EXAMPLE-not-a-real-key-';

const drafts = {};
let target = null;
const fresh = type => ({ name: '', rotation: 'round', sticky: true, stickyMin: 60, proxy: '', items: [], url: type.url || '', keys: '', way: 'browser', paste: '', ws: true, tier: 'client', image: 'client', found: null, detecting: null, gatewayUrl: '', nextId: 1 });

E.page({
  id: 'add', title: '添加渠道', icon: 'plus', nav: false,
  render(root, params) {
    const type = TYPES.find(one => one.id === params[0]) || TYPES[0];
    target = params[1] === 'to' ? E.store.get('channels.' + params[2]) || null : null;
    const key = target ? type.id + ':' + target.id : type.id;
    const draft = drafts[key] ||= fresh(type);
    if (target && !draft.url) draft.url = target.url;
    const timers = new Set();
    let alive = true;
    const later = (fn, ms) => { const id = setTimeout(() => { timers.delete(id); if (alive) fn(); }, ms); timers.add(id); return id; };
    const slot = (tag, fn) => { const node = h(tag); node.draw = () => node.replaceChildren(...h('div', fn()).childNodes); node.draw(); return node; };
    const main = h('div.ad-main');
    const foot = slot('div.ad-foot', footer);
    const go = id => id === 'site' ? E.go('site') : E.go('add', id);

    const card = one => h('a.ad-card' + (one.wide ? '.ad-wide' : ''), { href: E.link('add', one.id), 'aria-current': one.id === type.id ? 'true' : null },
      E.provider(one.provider, 'lg'), h('span.ad-card-name', one.name, one.sub && h('small', one.sub)));
    const side = h('nav.ad-side', { 'aria-label': '渠道类型' },
      h('div.ad-cap', E.icon('account'), '官方账号'), h('div.ad-cards', TYPES.filter(one => one.group).map(card)),
      h('div.ad-cap', E.icon('key'), 'API Key'), h('div.ad-cards', TYPES.filter(one => !one.group).map(card)),
      h('div.ad-cap', E.icon('import'), '整站'),
      h('a.ad-card.ad-wide', { href: E.link('site') }, E.provider('site', 'lg'), h('span.ad-card-name', '站点导入', h('small', 'new-api · sub2api'))));

    root.append(E.header({ title: target ? '加到 ' + target.name : '添加渠道', back: target ? [target.name, E.link('channels', target.id)] : ['渠道', '#/channels'] }), h('div.page.ad-page', { class: target ? 'ad-into' : '' }, !target && side, h('div.ad-body', main, foot)));

    /* 账号清单：Claude 和 Codex 共用 */
    function usable() { return draft.items.filter(one => !one.bad && one.on); }
    const add = one => {
      const exists = E.store.get('channels').flatMap(ch => ch.accounts.map(account => ({ ch, account }))).find(({ account }) => Object.values(account.secret || {}).includes(one.value));
      const same = one.value && draft.items.find(item => item.value === one.value);
      if (same) return same;
      const item = { id: 'n' + draft.nextId++, priority: 1, on: !one.bad && !one.old, name: '', ...one, update: exists ? exists.ch.name : '' };
      draft.items.push(item);
      return item;
    };
    const drop = item => {
      const at = draft.items.indexOf(item);
      draft.items.splice(at, 1); list.draw(); foot.draw();
      E.toast('已移除 ' + (item.name || '这一条'), { undo: () => { draft.items.splice(at, 0, item); if (alive) { list.draw(); foot.draw(); } } });
    };
    const priority = item => {
      item.priority ||= 1;
      const box = E.input({ value: item.priority, type: 'number', label: '优先级 ' + (item.name || E.fmt.mask(item.value || '')), width: 62, onchange: value => { item.priority = Math.max(1, Math.round(Number(value)) || 1); box.set(item.priority); } });
      return box;
    };
    const quota = item => item.quota && h('span.ad-quota', [['5h', item.quota.h5], ['7d', item.quota.d7]].map(([name, value]) => h('span', h('small', name), E.bar(value, value >= 95 ? 'red' : value >= 80 ? 'yel' : ''), h('b', E.amount('percent', value)))));
    const list = slot('div.ad-list', () => draft.items.length ? [
      h('div.ad-list-head', h('b', '识别结果 ' + draft.items.length),
        E.pill({ text: usable().length + ' 个可添加', tone: 'grn' }), draft.items.some(one => one.bad) && E.pill({ text: draft.items.filter(one => one.bad).length + ' 个不能用', tone: 'red' }),
        h('span.grow'), E.button({ text: '清空', icon: 'trash', size: 'sm', kind: 'ghost', onclick: () => { const old = draft.items; draft.items = []; list.draw(); foot.draw(); E.toast('已清空', { undo: () => { draft.items = old; if (alive) { list.draw(); foot.draw(); } } }); } })),
      h('div.ad-rows', draft.items.map(item => h('div.ad-row' + (item.bad ? '.ad-bad' : ''), { dataset: { key: item.id } },
        item.bad ? h('span.ad-x', E.icon('bad')) : E.checkbox({ on: item.on, label: '添加 ' + item.name, onchange: on => { item.on = on; foot.draw(); list.draw(); } }),
        h('div.ad-who', item.bad ? h('b.cut', item.name || '第 ' + (draft.items.indexOf(item) + 1) + ' 条') : E.input({ value: item.name, label: '账号名称', onchange: value => { item.name = value.trim() || item.name; } }),
          h('span.mono.dim.cut', item.value ? E.fmt.mask(item.value) : '')),
        h('div.ad-kind', item.bad ? null : type.id === 'claude' ? [E.pill({ text: item.login ? '浏览器登录' : KIND_NAME[item.kind], icon: { oauth: 'account', key: 'key', gateway: 'address' }[item.kind], tone: { oauth: 'purple', key: 'blue', gateway: 'yel' }[item.kind] }), item.plan && E.plan(item.plan)] : [E.plan(item.plan), quota(item)]),
        item.bad ? h('span.ad-why', item.bad) : h('label.ad-pri', h('small', '优先级'), priority(item)),
        h('div.ad-res', item.bad ? E.pill({ text: '不能用', tone: 'red', icon: 'bad' }) : item.old ? E.pill({ text: '名字标了过期', tone: 'yel', tip: '默认不添加，要用就勾上' }) : item.update ? E.pill({ text: '已有', tone: 'blue', tip: '已经在「' + item.update + '」里' }) : E.pill({ text: '可添加', tone: 'grn', icon: 'ok' })),
        E.iconButton({ icon: 'trash', label: '移除', size: 'sm', kind: 'ghost', onclick: () => drop(item) })))),
      h('p.ad-help', '优先级：数字小的先用，同数字按下面的调度策略分配。')] : null);

    /* 渠道设置：所有类型共用 */
    const ROTATE = { round: '同一优先级里轮流用', random: '同一优先级里随机挑一个', quota: '剩余额度最多的先用', idle: '正在处理请求最少的先用' };
    const settings = () => {
      if (target) return document.createTextNode('');
      const help = h('small.ad-help', ROTATE[draft.rotation]);
      const minutes = E.select({ value: draft.stickyMin, label: '保持时间', width: 110, options: [{ value: 5, text: '5 分钟' }, { value: 60, text: '1 小时' }, { value: 1440, text: '24 小时' }], onchange: value => { draft.stickyMin = value; } });
      minutes.hidden = !draft.sticky;
      const name = E.input({ value: draft.name, label: '渠道名称', placeholder: autoName(), oninput: value => { draft.name = value; } });
      nameBox = name;
      return h('section.card.ad-set', h('div.hd', '渠道设置'),
        h('div.ad-set-grid',
          E.field({ label: '名称', control: name }),
          E.field({ label: '代理', help: '留空用全局代理，填 direct 直连', control: E.input({ value: draft.proxy, label: '代理', placeholder: '全局代理', oninput: value => { draft.proxy = value; } }) }),
          h('div.ad-opt', h('div.ad-opt-name', E.icon('rotation'), h('b', '调度策略'), help), E.segmented({ value: draft.rotation, label: '调度策略', options: [{ value: 'round', text: '轮询' }, { value: 'random', text: '随机' }, { value: 'quota', text: '余量优先' }, { value: 'idle', text: '最少并发' }], onchange: value => { draft.rotation = value; help.textContent = ROTATE[value]; } })),
          h('div.ad-opt', h('div.ad-opt-name', E.icon('session'), h('b', '粘性会话'), h('small.ad-help', '同一会话固定用一个账号，利于缓存')), h('div.row', minutes, E.switch({ on: draft.sticky, label: '粘性会话', onchange: on => { draft.sticky = on; minutes.hidden = !on; } })))));
    };
    let nameBox;
    function autoName() {
      if (type.id === 'claude') return 'Claude';
      if (type.id === 'custom') return parseAddress(draft.url).host || '自动用域名';
      return type.name;
    }

    /* 浏览器登录 */
    const people = ['dev.lin@example.com', 'studio-long-team-alias@shanghai-office.example', 'maple@example.net', 'ops@example.org'];
    const finish = extra => {
      const n = draft.nextId;
      const item = add({ kind: 'oauth', login: true, name: people[n % people.length], value: (type.id === 'claude' ? 'sk-ant-ort01-' : 'rt_') + FAKE + n, plan: type.id === 'claude' ? ['Max 20x', 'Pro', 'Max 5x'][n % 3] : ['Pro', 'Plus', 'Business'][n % 3], quota: { h5: (n * 23) % 101, d7: (n * 41) % 101 }, ...extra });
      list.draw(); foot.draw(); E.toast('已登录 ' + item.name, { tone: 'grn' });
    };
    const clock = (end, over) => {
      const node = h('b.num.ad-clock');
      const tick = () => { const left = Math.max(0, end - Date.now()); node.textContent = String(Math.floor(left / 60000)).padStart(2, '0') + ':' + String(Math.floor(left / 1000) % 60).padStart(2, '0'); left ? later(tick, 1000) : over(); };
      tick();
      return node;
    };
    const browser = () => {
      const claude = type.id === 'claude';
      const link = claude ? 'https://claude.ai/oauth/authorize?code=true&state=example' : 'https://auth.openai.com/oauth/authorize?originator=codex_cli_rs&state=example';
      let phase = 'idle', end = 0, codeText = '';
      const submit = () => {
        const text = codeText.trim();
        if (claude ? !/^\S{6,}#\S+$/.test(text) : !/[?&]code=/.test(text)) { field.error(claude ? '授权码的样子是 code#state' : '网址里没有 code='); return; }
        field.error(''); phase = 'idle'; codeText = ''; box.set(''); state.draw(); finish();
      };
      const box = E.input({ value: '', label: claude ? '授权码' : '回调网址', mono: true, placeholder: claude ? 'code#state' : 'http://localhost:1455/auth/callback?code=…', oninput: value => { codeText = value; } });
      const field = E.field({ label: claude ? '授权码' : '没有自动返回？粘贴浏览器最后的网址', help: claude ? '登录后页面上会显示' : null, control: h('div.row.ad-line', box, E.button({ text: '填入示例', kind: 'ghost', onclick: () => { codeText = claude ? 'ac_example9f3c#state42' : 'http://localhost:1455/auth/callback?code=ac_example&state=42'; box.set(codeText); } }), E.button({ text: '提交', onclick: submit })) });
      const state = slot('div.ad-state', () => phase === 'idle' ? null : phase === 'over' ? h('div.ad-wait.ad-over', E.icon('warn'), h('span.grow', '登录超时，请重新打开登录页'))
        : h('div.ad-wait', E.spinner(), h('span.grow', claude ? '等待授权码' : '等待登录完成'), clock(end, () => { phase = 'over'; state.draw(); }), E.button({ text: '取消', size: 'sm', kind: 'ghost', onclick: () => { phase = 'idle'; state.draw(); } })));
      return h('div.ad-pane',
        h('div.row.ad-line', E.button({ text: '打开登录页', icon: 'external', kind: 'primary', onclick: () => {
          phase = 'wait'; end = Date.now() + 600000; state.draw(); E.toast('原型不会真的打开网页，这里模拟登录');
          if (!claude) later(() => { if (phase === 'wait') { phase = 'idle'; state.draw(); finish(); } }, 3000);
        } }), E.button({ text: '复制链接', icon: 'copy', onclick: () => E.copyText(link) }), h('span.ad-help', '可以重复登录，加入多个账号')),
        state, field);
    };
    const local = (path, text) => h('div.ad-pane', h('div.ad-local', E.icon('import'), h('div.grow', code(path), h('small.ad-help', '只在点击时读一次')), E.button({ text: '读取本机登录', kind: 'primary', onclick: async () => { await wait(700); if (alive) finish({ name: text }); } })),
      h('p.ad-note', E.icon('warn'), '刷新令牌只能用一次：导入后，原来的客户端可能要重新登录。两边都要用就选浏览器登录。'));

    /* Claude */
    const drawClaude = () => {
      const url = E.input({ value: draft.gatewayUrl, label: '网关地址', icon: 'address', mono: true, placeholder: 'gateway.example.com', oninput: value => { draft.gatewayUrl = value; urlInfo.draw(); foot.draw(); } });
      const urlInfo = slot('div', () => addressInfo(draft.gatewayUrl, ['messages']));
      const take = text => {
        const found = parseClaude(text);
        if (found.base) { draft.gatewayUrl = found.base; url.set(found.base); urlInfo.draw(); }
        found.rows.forEach((row, i) => add({ ...row, name: row.env || (row.kind ? KIND_NAME[row.kind] + ' ' + (draft.items.length + 1) : ''), plan: row.login ? 'Max 5x' : '' }));
        list.draw(); foot.draw();
        const kind = found.rows.find(row => row.kind);
        if (kind) { draft.way = kind.login ? 'browser' : kind.kind; ways.draw(); pane.draw(); }
        return found;
      };
      const told = slot('div.ad-told', () => draft.told ? [E.icon(draft.told.bad ? 'warn' : 'ok'), draft.told.text] : null);
      const paste = E.input({ value: draft.paste, label: '粘贴 Claude 凭据', rows: 4, mono: true, placeholder: '粘贴令牌、多行令牌，或整段 settings.json', oninput: value => { draft.paste = value; } });
      const read = () => {
        const found = take(draft.paste);
        const count = {}; found.rows.forEach(row => { const name = row.bad ? '不能用' : row.login ? '登录凭据' : KIND_NAME[row.kind]; count[name] = (count[name] || 0) + 1; });
        const text = Object.entries(count).map(([name, n]) => n + ' 个 ' + name).concat(found.base ? '网关地址' : [], found.ignored ? '忽略 ' + found.ignored + ' 个无关变量' : []).join('，');
        draft.told = text ? { text: '认出 ' + text } : { bad: true, text: draft.paste.trim() ? '没有认出 Claude 凭据' : '先粘贴内容' };
        told.draw();
      };
      const sample = text => { draft.paste = text; paste.set(text); read(); };
      const settingsJson = JSON.stringify({ env: { CLAUDE_CODE_OAUTH_TOKEN: 'sk-ant-oat01-' + FAKE + 'main', CLAUDE_CODE_OAUTH_TOKEN1: 'sk-ant-oat01-' + FAKE + 'one', CLAUDE_CODE_OAUTH_TOKEN_OUTDATED: 'sk-ant-oat01-' + FAKE + 'old', ANTHROPIC_API_KEY: 'sk-ant-api03-' + FAKE + 'corp', DISABLE_TELEMETRY: '1' } }, null, 2);
      const ways = slot('div.ad-ways', () => KINDS.map(one => h('button.ad-way', { type: 'button', 'aria-pressed': String(draft.way === one.id), dataset: { key: one.id }, onclick: () => { draft.way = one.id; ways.draw(); pane.draw(); ways.querySelector('[data-key=' + one.id + ']').focus(); } },
        h('span.ad-way-name', E.icon(one.icon), h('b', one.name)), h('span.ad-way-hold', one.hold), h('span.ad-marks', one.marks.map(code)))));
      const single = (kind, label, holder, help, before) => {
        let value = '';
        const box = E.input({ value: '', label, mono: true, placeholder: holder, oninput: text => { value = text; field.error(''); } });
        const put = () => {
          const text = value.trim();
          if (!text) { field.error('先填入' + label); return; }
          const got = judge(text, kind === 'gateway' ? 'ANTHROPIC_AUTH_TOKEN' : '', kind === 'gateway');
          if (got.bad) { field.error(got.bad); return; }
          if (kind !== 'gateway' && got.kind === 'gateway') { field.error('开头不是 ' + holder + '，公司给的令牌请选企业网关'); return; }
          add({ kind: got.kind, value: text, name: KIND_NAME[got.kind] + ' ' + (draft.items.length + 1) });
          if (got.kind !== kind) E.toast('这是 ' + KIND_NAME[got.kind] + '，已按它添加');
          value = ''; box.set(''); list.draw(); foot.draw();
        };
        box.input && box.input.addEventListener('keydown', event => { if (event.key === 'Enter') put(); });
        const field = E.field({ label, help, control: h('div.row.ad-line', box, E.button({ text: '填入示例', kind: 'ghost', onclick: () => { value = (kind === 'oauth' ? 'sk-ant-oat01-' : kind === 'key' ? 'sk-ant-api03-' : 'corp-') + FAKE + draft.nextId; box.set(value); } }), E.button({ text: '加入', icon: 'plus', onclick: put })) });
        return h('div.ad-pane', before, field);
      };
      const pane = slot('div', () => ({
        browser,
        oauth: () => single('oauth', 'OAuth Token', 'sk-ant-oat…', '运行 claude setup-token 得到，长期有效，不会自动刷新'),
        key: () => single('key', 'API Key', 'sk-ant-api…', '在 Claude Console 创建，按量计费，企业 Key 也填这里'),
        gateway: () => single('gateway', '令牌', 'ANTHROPIC_AUTH_TOKEN 的值', '用 Authorization: Bearer 发送', E.field({ label: '网关地址', control: h('div', url, urlInfo) })),
        local: () => local('~/.claude/.credentials.json', 'me@example.com'),
      })[draft.way]());
      main.replaceChildren(title('Claude', ['messages']),
        h('section.card.ad-paste', h('div.hd', E.icon('copy'), '粘贴识别', h('span.grow'), E.menu({ label: '填入示例', text: '填入示例', size: 'sm', items: [
          { text: 'settings.json', onclick: () => sample(settingsJson) },
          { text: '企业网关的环境变量', onclick: () => sample('export ANTHROPIC_BASE_URL=gateway.corp.example/anthropic\nexport ANTHROPIC_AUTH_TOKEN=corp-' + FAKE + 'team') },
          { text: '多行令牌', onclick: () => sample(['sk-ant-oat01-' + FAKE + 'a', 'sk-ant-api03-' + FAKE + 'b', 'sk-ant-admin01-' + FAKE + 'c', 'sk-ant-ort01-' + FAKE + 'd'].join('\n')) },
        ] })), h('div.ad-pad', paste, h('div.row.ad-line', E.button({ text: '识别', icon: 'search', kind: 'primary', onclick: read }), told))),
        h('h3.ad-h3', '或者选你手里有的'), ways, pane, list, settings());
    };

    /* Codex */
    const drawCodex = () => {
      draft.way = ['browser', 'device', 'json', 'local'].includes(draft.way) ? draft.way : 'browser';
      const device = () => {
        let phase = 'idle', end = 0, value = '';
        const view = slot('div', () => phase === 'wait' ? h('div.ad-device', h('div', h('small.ad-help', '验证码'), h('div.row', h('b.ad-big.mono', value), E.copy(value, '复制验证码'))),
          h('div.ad-wait', E.spinner(), h('span.grow', '等待确认'), clock(end, () => { phase = 'over'; view.draw(); })), h('div.row.ad-line', E.button({ text: '打开验证页', icon: 'external', kind: 'primary', onclick: () => { E.toast('原型不会真的打开网页，这里模拟确认'); later(() => { if (phase === 'wait') { phase = 'idle'; view.draw(); finish(); } }, 2500); } }), E.button({ text: '换一个码', icon: 'refresh', onclick: start })))
          : h('div.ad-local', E.icon('client'), h('div.grow', h('b', phase === 'over' ? '验证码过期了' : '在任意设备上登录'), h('small.ad-help', '在手机或另一台电脑打开验证页，输入这个码')), E.button({ text: '获取验证码', kind: 'primary', onclick: start })));
        function start() { value = 'EX4M-' + String(hash(String(Date.now())) % 90000 + 10000); phase = 'wait'; end = Date.now() + 900000; view.draw(); }
        return h('div.ad-pane', view);
      };
      const json = () => {
        const paste = E.input({ value: draft.paste, label: '账号内容', rows: 5, mono: true, placeholder: 'auth.json、CLIProxyAPI 账号文件，或每行一个 refresh_token', oninput: value => { draft.paste = value; } });
        const problem = h('div.ad-told');
        const read = (text = draft.paste, from = '') => {
          const rows = parseCodex(text);
          problem.replaceChildren(...(rows.length ? [] : [E.icon('warn'), document.createTextNode('先粘贴内容')]));
          rows.forEach((row, i) => add({ ...row, kind: 'oauth', name: row.name || (from || (row.bad ? '' : people[(draft.nextId + i) % people.length])), plan: row.bad ? '' : ['Pro', 'Business', 'Plus', 'Free'][i % 4], quota: row.bad ? null : { h5: (i * 37 + 12) % 101, d7: (i * 53 + 38) % 101 } }));
          list.draw(); foot.draw();
        };
        const files = async all => { for (const one of all) { if (one.size > 5e6) { E.toast(one.name + ' 超过 5 MB', { tone: 'red' }); continue; } const text = await one.text(); if (alive) read(text, one.name); } };
        const pick = h('input', { type: 'file', multiple: true, accept: '.json,.txt', hidden: true, onchange: event => { files([...event.target.files]); event.target.value = ''; } });
        const zone = h('button.ad-drop', { type: 'button', onclick: () => pick.click(), ondragover: event => { event.preventDefault(); zone.classList.add('ad-over'); }, ondragleave: () => zone.classList.remove('ad-over'), ondrop: event => { event.preventDefault(); zone.classList.remove('ad-over'); files([...event.dataTransfer.files]); } }, E.icon('import'), h('b', '拖入文件，或点击选择'), h('span.ad-marks', code('auth.json'), code('CLIProxyAPI')));
        const sample = JSON.stringify([{ email: 'dev02@corp.example', tokens: { access_token: 'eyJ' + FAKE, refresh_token: 'rt_' + FAKE + 'json1' } }, { email: 'zhang.long-team-alias@shanghai-office.example', type: 'codex', refresh_token: 'rt_' + FAKE + 'json2' }, { email: 'session@example.org', access_token: 'eyJ' + FAKE + '3' }], null, 2);
        return h('div.ad-pane', h('div.ad-two', paste, h('div', zone, pick)), h('div.row.ad-line', E.button({ text: '识别', icon: 'search', kind: 'primary', onclick: () => read() }), E.button({ text: '填入示例', kind: 'ghost', onclick: () => { draft.paste = sample; paste.set(sample); read(sample); } }), problem));
      };
      const pane = slot('div', () => ({ browser, device, json, local: () => local('~/.codex/auth.json', 'me@example.com') })[draft.way]());
      main.replaceChildren(...[title('Codex', ['responses'], 'ChatGPT 订阅账号'),
        h('div.ad-seg', E.segmented({ value: draft.way, label: '登录方式', options: [{ value: 'browser', text: '浏览器登录', icon: 'login' }, { value: 'device', text: '设备码', icon: 'client' }, { value: 'json', text: '粘贴 JSON', icon: 'copy' }, { value: 'local', text: '从本机导入', icon: 'import' }], onchange: value => { draft.way = value; pane.draw(); } })),
        pane, list, settings(),
        !target && h('section.card.ad-set', h('div.hd', E.provider('openai'), 'ChatGPT 专用'), h('div.ad-three',
          h('div', h('div.row', E.icon('ws'), h('b.grow', 'WebSocket'), E.switch({ on: draft.ws, label: 'WebSocket', onchange: on => { draft.ws = on; } })), h('small.ad-help', '连不上时退回 HTTP')),
          h('div', h('div.row', E.icon('speed'), h('b', '服务档位')), E.segmented({ value: draft.tier, label: '服务档位', options: [{ value: 'client', text: '跟随客户端' }, { value: 'fast', text: 'Fast' }, { value: 'default', text: '标准' }], onchange: value => { draft.tier = value; } }), h('small.ad-help', 'Fast 更快，也更耗额度')),
          h('div', h('div.row', E.icon('edit'), h('b', '图片生成工具')), E.segmented({ value: draft.image, label: '图片生成工具', options: [{ value: 'client', text: '跟随客户端' }, { value: 'off', text: '关闭' }], onchange: value => { draft.image = value; } }), h('small.ad-help', '关闭后去掉 image_generation'))))].filter(Boolean));
    };

    /* 地址说明 */
    function addressInfo(text, protocols) {
      const got = parseAddress(text);
      if (got.empty) return null;
      if (got.error) return h('p.ad-note.ad-err', E.icon('warn'), got.error);
      return h('dl.ad-addr', h('dt', '识别为'), h('dd', h('b.mono', got.base)), h('dt', '请求到'), h('dd.mono', got.at(protocols[0])),
        got.done.length > 0 && [h('dt', '已处理'), h('dd.ad-marks', got.done.map(one => E.pill({ text: one })))],
        got.plain && [h('dt', E.icon('warn')), h('dd.yel', 'http 是明文，密钥可能被看到')]);
    }

    /* API Key 和自定义地址 */
    const drawKeys = () => {
      let timer;
      const keysOf = () => type.noKey ? ['none'] : [...new Set((draft.keys.match(/[^\s,;"']+/g) || []).filter(one => one.length >= 8 && !/^[A-Z_]+=?$/.test(one)).map(one => one.replace(/^[A-Z][A-Z0-9_]*=/, '')))];
      const info = slot('div', () => addressInfo(draft.url, type.protocols));
      const soon = () => { clearTimeout(timer); timers.delete(timer); info.draw(); if (nameBox && nameBox.input) nameBox.input.placeholder = autoName(); draft.found = null; draft.detecting = null; result.draw(); foot.draw(); if (parseAddress(draft.url).base && keysOf().length) timer = later(detect, 700); };
      const url = E.input({ value: draft.url, label: '地址', icon: 'address', mono: true, clear: true, placeholder: 'relay.example.com', oninput: value => { draft.url = value; soon(); } });
      const keys = !type.noKey && E.input({ value: draft.keys, label: 'API Key', rows: 5, mono: true, placeholder: '一行一个', oninput: value => { draft.keys = value; soon(); } });
      const fill = (address, text) => { if (address) { draft.url = address; url.set(address); } if (keys) { draft.keys = text; keys.set(text); } soon(); };
      const helpButton = E.button({ text: '支持的写法', icon: 'info', size: 'sm', kind: 'ghost', onclick: () => {
        const pop = E.pop(helpButton, h('div.ad-pop', WAYS.map(([name, text]) => h('button.ad-pop-row', { type: 'button', onclick: () => { pop.close(); draft.url = text; url.set(text); soon(); } }, h('span', name), h('code', text)))), { label: '支持的写法' });
      } });
      const STEPS = ['连接地址', '识别接口', '读取模型', '检查 Key', '读取余额和倍率', '测模型指纹'];
      async function detect() {
        const run = draft.detecting = { step: 0 };
        draft.found = null; result.draw(); foot.draw();
        const got = parseAddress(draft.url);
        for (let i = 0; i < STEPS.length; i++) {
          run.step = i; result.draw();
          await wait(320);
          if (!alive || draft.detecting !== run) return;
          if (i === 0 && /timeout|unreachable/.test(got.host)) { draft.detecting = null; draft.found = { error: '连不上 ' + got.host + '，10 秒没有响应' }; result.draw(); return; }
        }
        const official = type.id !== 'custom';
        const old = new Map((draft.oldRows || []).map(row => [row.key, row.priority]));
        const rows = keysOf().map((key, i) => {
          const n = hash(key);
          const bad = /bad|invalid/i.test(key);
          const verdict = type.noKey ? 'untested' : official ? 'match' : ['match', 'match', 'mismatch', 'unknown'][i % 4];
          const ratio = official ? null : [{ value: 0.8, source: '公示' }, { value: 0.82, source: '历史平均' }, { value: 1.15, source: '实测' }, null][i % 4];
          return { id: 'k' + i, key, priority: old.get(key) || 1, bad, balance: bad || type.noKey || type.id === 'openai' || type.id === 'gemini' ? null : [25.7, 12.5, 0, 1284905][i % 4], ms: 300 + n % 900, verdict, hidden: official ? 0 : [0, 1284, 0, 18730][i % 4], ratio, why: ['', '', '', '还没有调用记录'][i % 4] };
        });
        draft.oldRows = rows;
        draft.detecting = null;
        draft.found = { rows, models: type.models, official };
        result.draw(); foot.draw();
      }
      const ratioCell = (row, official) => official ? h('span.dim', '官方') : row.ratio ? h('span.row.ad-ratio', E.ratio({ ...row.ratio, at: Date.now() }), h('small.dim', row.ratio.source)) : E.pill({ text: '倍率未知', tip: row.why || '上游没有公开倍率接口' });
      let allModels = false;
      const result = slot('section.card.ad-result', () => {
        const found = draft.found, run = draft.detecting;
        const head = h('div.hd', E.icon('test'), '自动检测', h('span.grow'), found && !found.error && type.protocols.map(E.protocol), (found || run) && E.iconButton({ icon: 'refresh', label: '重新检测', size: 'sm', kind: 'ghost', onclick: detect }));
        if (run) return [head, h('ol.ad-steps', STEPS.map((text, i) => h('li' + (i < run.step ? '.ad-done' : i === run.step ? '.ad-now' : ''), i < run.step ? E.icon('ok') : i === run.step ? E.spinner() : h('i'), text)))];
        if (!found) return [head, E.empty({ icon: 'test', title: type.noKey ? '填好地址就会检测' : '填好地址和 Key 就会检测', text: '接口、模型、余额、延迟、上游倍率、模型指纹、隐藏提示词', action: type.noKey ? E.button({ text: '开始检测', onclick: detect }) : null })];
        if (found.error) return [head, E.empty({ icon: 'bad', title: found.error, text: '检查地址，或者换代理再试', action: E.button({ text: '重试', icon: 'refresh', onclick: detect }) })];
        const good = found.rows.filter(row => !row.bad);
        const sum = good.some(row => row.balance != null) ? good.reduce((all, row) => all + (row.balance || 0), 0) : null;
        const shown = allModels ? found.models : found.models.slice(0, 8);
        return [head,
          h('div.stats.ad-stats', E.stat({ icon: 'key', text: '可用 Key', value: good.length + ' / ' + found.rows.length }), E.stat({ icon: 'models', text: '模型', value: found.models.length }), E.stat({ icon: 'balance', text: '余额', value: E.fmt.money(sum) }), E.stat({ icon: 'duration', text: '最低延迟', value: E.amount('time', good.length ? Math.min(...good.map(row => row.ms)) : null, { int: 0 }) })),
          h('div.ad-scroll', E.table({ label: 'Key 检测结果', rows: found.rows, key: row => row.id, columns: [
            { id: 'key', text: 'Key', render: row => h('span.mono', type.noKey ? '不需要' : E.fmt.mask(row.key)) },
            { id: 'pri', text: '优先级', width: 84, tip: '数字小的先用', render: row => row.bad ? '—' : priority(Object.assign(row, { name: E.fmt.mask(row.key) })) },
            { id: 'state', text: '状态', render: row => row.bad ? E.pill({ text: '无效 401', tone: 'red', icon: 'bad', tip: '不会保存' }) : E.pill({ text: '可用', tone: 'grn', icon: 'ok' }) },
            { id: 'balance', text: '余额', align: 'right', render: row => h('span' + (row.balance === 0 ? '.red' : ''), E.amount('money', row.balance, { int: 5 })) },
            { id: 'ms', text: '延迟', align: 'right', render: row => E.amount('time', row.bad ? null : row.ms) },
            { id: 'ratio', text: '上游倍率', tip: '只展示，费用按官方价', render: row => row.bad ? '—' : ratioCell(row, found.official) },
            { id: 'verdict', text: '模型指纹', render: row => row.bad ? '—' : E.verdict(row.verdict) },
            { id: 'hidden', text: '隐藏提示词', render: row => row.bad ? '—' : row.hidden ? E.hidden(row.hidden) : h('span.dim', '无') },
          ] })),
          h('div.ad-models', shown.map(model => h('span.ad-model', E.provider(maker(model)), h('span.cut', model), LONG[model] && E.pill({ text: LONG[model], tone: 'purple', tip: '输入超过 ' + LONG[model] + ' 按长上下文计价' }))), found.models.length > 8 && E.button({ text: allModels ? '收起' : '+' + (found.models.length - 8), size: 'sm', onclick: () => { allModels = !allModels; result.draw(); } }))];
      });
      const samples = ['sk-relay-' + FAKE + 'a1b2', 'sk-relay-' + FAKE + 'c3d4', 'sk-relay-bad-' + FAKE + 'e5f6', 'sk-relay-' + FAKE + '07k9'].join('\n');
      main.replaceChildren(title(type.name, [], type.id === 'custom' ? '中转站、公司网关、自己搭的服务' : ''),
        h('section.card.ad-pad.ad-form',
          h('div', h('div.row.ad-label', h('b', '地址'), h('span.grow'), helpButton), url, info),
          h('div', h('div.row.ad-label', h('b', type.noKey ? '不需要 Key' : 'API Key'), h('span.grow'), type.noKey ? E.button({ text: '开始检测', size: 'sm', onclick: detect }) : type.id === 'custom' ? E.menu({ label: '填入示例', text: '填入示例', size: 'sm', items: [{ text: '中转站，4 把 Key', onclick: () => fill('relay.example.com/v1', samples) }, { text: '连不上的地址', onclick: () => fill('timeout.example.com', samples) }] }) : E.button({ text: '填入示例', size: 'sm', kind: 'ghost', onclick: () => fill('', samples) })), keys)),
        result, settings());
    };
    function title(name, protocols, sub) { return h('div.ad-title', E.provider(type.provider, 'lg'), h('div', h('h2', name), sub && h('small.ad-help', sub)), h('span.grow'), h('div.ad-marks', protocols.map(E.protocol))); }

    /* 保存 */
    function plan() {
      if (type.group) {
        const all = usable();
        const official = all.filter(one => one.kind !== 'gateway'), gateway = all.filter(one => one.kind === 'gateway');
        const problem = !all.length ? '先加入一个账号' : gateway.length && !parseAddress(draft.gatewayUrl).base ? '企业网关还缺地址' : '';
        return { problem, groups: [official.length && { items: official }, gateway.length && { items: gateway, gateway: true }].filter(Boolean) };
      }
      const rows = draft.found && draft.found.rows ? draft.found.rows.filter(row => !row.bad) : [];
      return { problem: draft.detecting ? '正在检测' : !draft.found ? '还没有检测' : draft.found.error ? '地址连不上' : rows.length ? '' : '没有可用的 Key', groups: [{ items: rows }], bad: draft.found && draft.found.rows ? draft.found.rows.length - rows.length : 0 };
    }
    function footer() {
      const now = plan();
      const count = now.groups.reduce((all, one) => all + one.items.length, 0);
      return [h('span.ad-sum', now.problem ? [E.icon('info'), now.problem] : [E.pill({ text: count + (type.group ? ' 个账号' : type.noKey ? ' 个服务' : ' 把 Key'), icon: type.group ? 'account' : 'key' }), target ? '加到 ' + target.name : now.groups.length > 1 ? '官方和网关地址不同，存成 2 个渠道' : now.bad ? '无效的 ' + now.bad + ' 把不保存' : '存进一个渠道']),
        E.button({ text: '取消', onclick: () => { delete drafts[key]; target ? E.go('channels', target.id) : E.go('channels'); } }), E.button({ text: target ? '加到这个渠道' : '添加渠道', kind: 'primary', disabled: !!now.problem, onclick: save })];
    }
    function saveInto(items) {
      let next = Math.max(0, ...target.accounts.map(one => Number(String(one.id).slice(1)) || 0));
      const added = items.map(item => {
        next++;
        const isKey = item.key || item.kind === 'key' || item.kind === 'gateway';
        return { id: 'a' + next, name: item.key ? 'Key ' + next : item.name, auth: isKey ? 'apikey' : item.login || type.id === 'codex' ? 'oauth' : 'setup-token', plan: item.plan || '', priority: item.priority || 1, on: true, state: 'ok', until: null, limit: 0,
          secret: isKey ? { key: item.key || item.value } : { access_token: item.access || item.value, refresh_token: item.value, id_token: '', account_id: '' }, expiresAt: null, balance: null, quota: null };
      });
      const id = target.id;
      delete drafts[key];
      E.toast('已加到 ' + target.name, { undo: E.store.update('channels.' + id + '.accounts', [...target.accounts, ...added]) });
      E.go('channels', id);
    }
    function save() {
      const now = plan();
      if (now.problem) return;
      if (target) return saveInto(now.groups.flatMap(one => one.items));
      let id = Math.max(0, ...E.store.get('channels').map(one => Number(one.id) || 0));
      const undos = [], first = id + 1;
      for (const group of now.groups) {
        const claude = type.id === 'claude', codex = type.id === 'codex';
        const address = parseAddress(claude ? (group.gateway ? draft.gatewayUrl : 'https://api.anthropic.com') : draft.url);
        const name = draft.name.trim() || (group.gateway ? address.host : autoName());
        const accounts = group.items.map((item, i) => ({
          id: 'a' + (i + 1), name: item.key ? 'Key ' + (i + 1) : item.name, auth: type.noKey ? 'none' : item.key || item.kind === 'key' || item.kind === 'gateway' ? 'apikey' : item.login || codex ? 'oauth' : 'setup-token',
          plan: item.plan || '', priority: item.priority, on: true, state: 'ok', until: null, limit: 0,
          secret: type.noKey ? {} : item.key || item.kind === 'key' || item.kind === 'gateway' ? { key: item.key || item.value } : item.login || codex ? { access_token: item.access || 'eyJ' + FAKE + i, refresh_token: item.value, id_token: '', account_id: 'acct_example_' + i } : { access_token: item.value, refresh_token: '', id_token: '', account_id: '' },
          expiresAt: item.login || codex ? Date.now() + 8 * 3600000 : null, balance: item.balance == null ? null : { value: item.balance, currency: 'USD' },
          quota: item.quota ? { h5: item.quota.h5, h5At: Date.now() + 9000000, d7: item.quota.d7, d7At: Date.now() + 300000000 } : null,
        }));
        const rows = group.items;
        const money = rows.filter(row => row.balance != null);
        undos.push(E.store.insert('channels', {
          id: ++id, name: group.gateway && draft.name.trim() && now.groups.length > 1 ? name + ' 网关' : name, provider: type.provider,
          kind: codex ? 'codex-oauth' : claude ? (accounts.some(one => one.auth !== 'apikey') ? 'claude-oauth' : 'claude-key') : type.noKey ? 'local' : 'key',
          url: codex ? 'https://chatgpt.com/backend-api/codex' : address.base + (address.asIs ? '#' : ''), on: true, protocols: type.protocols,
          models: codex ? ['gpt-6.3-astra', 'gpt-5.5', 'gpt-5.5-codex'] : claude ? ['claude-opus-5-6', 'claude-sonnet-5', 'claude-haiku-4-5'] : draft.found.models,
          rotation: draft.rotation, sticky: draft.sticky, stickyMin: draft.stickyMin, accounts,
          balance: money.length ? { value: money.reduce((all, row) => all + row.balance, 0), currency: 'USD' } : null,
          ratio: (rows.find(row => row.ratio) || {}).ratio ? { ...rows.find(row => row.ratio).ratio, at: Date.now() } : null,
          verdict: type.group ? 'untested' : rows.some(row => row.verdict === 'mismatch') ? 'mismatch' : rows[0].verdict, hidden: type.group ? 0 : Math.max(0, ...rows.map(row => row.hidden)), testedAt: type.group ? null : Date.now(),
          proxy: draft.proxy.trim(), tags: [], note: '', ws: codex && draft.ws, tier: codex ? draft.tier : undefined, imageTool: codex ? draft.image : undefined, map: [],
        }));
      }
      const kept = drafts[type.id];
      delete drafts[type.id];
      E.toast(undos.length > 1 ? '已添加 2 个渠道' : '已添加 ' + E.store.get('channels.' + first).name, { undo: () => { undos.reverse().forEach(undo => undo()); drafts[type.id] = kept; E.go('add', type.id); } });
      E.go('channels', first);
    }

    (type.id === 'claude' ? drawClaude : type.id === 'codex' ? drawCodex : drawKeys)();
    foot.draw();
    return () => { alive = false; timers.forEach(clearTimeout); draft.detecting = null; };
  },
});
