// 全部页面共用的一套假数据。汇总都从请求里算，页面之间的数对得上。密钥和邮箱都是编的。
(() => {
let seed = 20261228;
const rnd = () => { seed = (seed * 1664525 + 1013904223) >>> 0; return seed / 4294967296; };
const int = (a, b) => Math.floor(a + rnd() * (b - a + 1));
const pick = list => list[int(0, list.length - 1)];
const NOW = Date.now(), MIN = 60000, HOUR = 60 * MIN, DAY = 24 * HOUR;
const hex = n => Array.from({ length: n }, () => pick([...'abcdefghijkmnpqrstuvwxyz23456789'])).join('');
const price = (input, cacheRead, cacheWrite, cacheWrite1h, output) => ({ input, cacheRead, cacheWrite, cacheWrite1h, output });
const E4 = ['low', 'medium', 'high', 'xhigh'];
const models = [
  ['claude-opus-5-6', 'anthropic', price(5, 0.5, 6.25, 10, 25), 1e6, [...E4, 'max']], ['claude-sonnet-5', 'anthropic', price(3, 0.3, 3.75, 6, 15), 1e6, E4], ['claude-haiku-5', 'anthropic', price(1, 0.1, 1.25, 2, 5), 2e5, []],
  ['gpt-6.3-astra', 'openai', price(2.5, 0.25, 0, 0, 15), 4e5, E4], ['gpt-6.2-sol', 'openai', price(1.75, 0.175, 0, 0, 14), 4e5, E4], ['gemini-3.6-flash', 'gemini', price(0.3, 0.03, 0, 0, 2.5), 1e6, ['minimal', 'low', 'medium', 'high']],
  ['deepseek-v4-pro', 'deepseek', price(0.14, 0.014, 0, 0, 0.21), 128e3, []], ['kimi-k3', 'kimi', price(0.6, 0.1, 0, 0, 2.5), 256e3, []], ['glm-5.2', 'zhipu', price(0.6, 0.11, 0, 0, 2.2), 2e5, []], ['qwen4-max-instruct', 'qwen', null, 256e3, []],
].map(([id, provider, p, context, efforts]) => ({ id, provider, price: p, context, efforts, on: true }));
const oauth = (id, name, plan, priority, more = {}) => ({ id, name, auth: 'oauth', plan, priority, on: true, state: 'ok', until: null, limit: 0, secret: { access_token: 'eyJhbGciOi' + hex(60), refresh_token: 'rt_' + hex(40), id_token: 'eyJhbGciOi' + hex(40), account_id: 'acc-' + hex(12) }, expiresAt: NOW + int(2, 9) * HOUR, quota: { h5: int(8, 60), h5At: NOW + int(20, 280) * MIN, d7: int(20, 70), d7At: NOW + int(1, 6) * DAY }, balance: null, ...more });
const apikey = (id, name, priority, more = {}) => ({ id, name, auth: 'apikey', plan: '', priority, on: true, state: 'ok', until: null, limit: 0, secret: { key: 'sk-' + hex(36) }, expiresAt: null, quota: null, balance: null, ...more });
const C = ['claude-opus-5-6', 'claude-sonnet-5', 'claude-haiku-5'], G = ['gpt-6.3-astra', 'gpt-6.2-sol'];
const base = { on: true, rotation: 'round', sticky: true, stickyMin: 60, balance: null, ratio: null, verdict: 'untested', hidden: 0, testedAt: NOW - 12 * MIN, proxy: '', tags: [], note: '', ws: false, map: [] };
const from = (value, source) => ({ value, source, at: NOW - 26 * MIN });
const channels = [
  { name: 'Claude Max 拼车 · 上海机房', provider: 'anthropic', kind: 'claude-oauth', url: 'https://api.anthropic.com', protocols: ['chat', 'messages'], models: C, verdict: 'match', tags: ['拼车', '主力'], accounts: [oauth('a1', 'team-a@shanghai.example', 'Max 20x', 1), oauth('a2', 'team-b@shanghai.example', 'Max 20x', 1, { quota: { h5: 81, h5At: NOW + 74 * MIN, d7: 57, d7At: NOW + 3 * DAY } }), oauth('a3', '拼车-第三位-周五到期', 'Max 5x', 2, { state: 'cooling', until: NOW + 37 * MIN, quota: { h5: 100, h5At: NOW + 37 * MIN, d7: 74, d7At: NOW + 2 * DAY } }), oauth('a4', '旧账号（对账用）', 'Pro', 3, { on: false, state: 'expired', expiresAt: NOW - 3 * DAY })] },
  { name: 'Codex 官方', provider: 'openai', kind: 'codex-oauth', url: 'https://chatgpt.com/backend-api/codex', protocols: ['responses'], models: G, verdict: 'match', ws: true, rotation: 'quota', accounts: [oauth('a1', 'dev-01@corp.example', 'Pro', 1), oauth('a2', 'dev-02@corp.example', 'Business', 1, { quota: { h5: 0, h5At: NOW + 5 * HOUR, d7: 83, d7At: NOW + 19 * HOUR } }), oauth('a3', 'spare@corp.example', 'Plus', 2)] },
  { name: 'Claude 企业 API', provider: 'anthropic', kind: 'claude-key', url: 'https://api.anthropic.com', protocols: ['messages', 'chat'], models: C, verdict: 'match', tags: ['企业'], accounts: [apikey('a1', '生产密钥', 1, { plan: '企业' }), apikey('a2', '备用密钥', 2, { plan: '企业' })] },
  { name: '小马中转 2', provider: 'other:小马中转 2', kind: 'key', url: 'https://api.xiaoma-relay.example/v1', protocols: ['chat', 'responses', 'messages', 'gemini'], models: [...C, ...G, 'gemini-3.6-flash'], rotation: 'round', verdict: 'match', hidden: 312, balance: { value: 38.2, currency: 'USD' }, ratio: from(0.8, '上游 /api/pricing'), accounts: [apikey('a1', '账号 1', 1), apikey('a2', '账号 2', 1), apikey('a3', '账号 3', 1, { state: 'cooling', until: NOW + 4 * MIN }), apikey('a4', '账号 4', 2, { state: 'invalid' })] },
  { name: 'AnyRouter · claude-官转', provider: 'anthropic', kind: 'site', url: 'https://any.newapi-site.example', protocols: ['messages', 'chat'], models: C, verdict: 'match', ratio: from(0.6, '上游 /api/pricing'), site: { id: 'any', name: 'AnyRouter 整站', type: 'new-api', url: 'https://any.newapi-site.example', group: 'claude-官转', balance: { value: 126.4, currency: 'USD' }, at: NOW - 12 * MIN }, accounts: [apikey('a1', 'claude-官转 组密钥', 1)] },
  { name: 'Google AI Studio', provider: 'gemini', kind: 'key', url: 'https://generativelanguage.googleapis.com', protocols: ['chat', 'gemini'], models: ['gemini-3.6-flash'], verdict: 'unknown', accounts: [apikey('a1', '个人', 1), apikey('a2', '工作', 2)] },
  { name: '硅基流动（公司报销，月底前用完）', provider: 'siliconflow', kind: 'key', url: 'https://api.siliconflow.cn/v1', protocols: ['chat', 'messages'], models: ['deepseek-v4-pro', 'glm-5.2'], rotation: 'round', verdict: 'match', balance: { value: 480.38, currency: 'CNY' }, map: [{ from: 'deepseek-v4-pro', to: 'deepseek-ai/DeepSeek-V4-Pro' }], accounts: [apikey('a1', 'nightly-batch', 1), apikey('a2', '备用', 1)] },
  { name: 'Moonshot 直连', provider: 'kimi', kind: 'key', url: 'https://api.moonshot.cn/v1', protocols: ['chat', 'messages'], models: ['kimi-k3'], accounts: [apikey('a1', '主密钥', 1), apikey('a2', '旧密钥', 2, { state: 'invalid' })] },
  { name: '智谱 Coding Plan', provider: 'zhipu', kind: 'key', url: 'https://open.bigmodel.cn/api/coding/paas/v4', protocols: ['chat', 'messages'], models: ['glm-5.2'], verdict: 'match', accounts: [apikey('a1', '套餐密钥', 1, { plan: 'Pro' })] },
  { name: '聚合站-备用-really-long-name-without-any-break-2026', provider: 'other:聚合站', kind: 'key', url: 'https://gateway.very-long-subdomain.aggregator.example/openai/v1', protocols: ['chat', 'messages'], models: ['claude-opus-5-6', 'claude-sonnet-5'], verdict: 'mismatch', hidden: 1842, balance: { value: 4.12, currency: 'CNY' }, ratio: from(1.2, 'sub2api 分组'), accounts: [apikey('a1', '主密钥', 1)] },
  { name: '自建 vLLM（机房 B 内网）', provider: 'vllm', kind: 'local', url: 'http://10.20.4.17:8000/v1', protocols: ['chat'], models: ['qwen4-max-instruct'], verdict: 'unknown', sticky: false, rotation: 'idle', accounts: [apikey('a1', '节点 1', 1), apikey('a2', '节点 2', 1)] },
  { name: '本机 Ollama', provider: 'ollama', kind: 'local', url: 'http://127.0.0.1:11434/v1', protocols: ['chat'], models: ['qwen4-max-instruct'], sticky: false, accounts: [{ ...apikey('a1', '不用密钥', 1), auth: 'none', secret: { key: '' } }] },
  { name: 'OpenRouter', provider: 'openrouter', kind: 'key', url: 'https://openrouter.ai/api/v1', protocols: ['chat', 'responses', 'messages'], models: [...C, ...G, 'kimi-k3'], on: false, balance: { value: 12.77, currency: 'USD' }, accounts: [apikey('a1', '主密钥', 1)] },
  { name: 'Codex 订阅 2（新加的）', provider: 'openai', kind: 'codex-oauth', url: 'https://chatgpt.com/backend-api/codex', protocols: ['responses'], models: G, ws: true, accounts: [oauth('a1', 'new-seat@corp.example', 'Plus', 1, { quota: { h5: 12, h5At: NOW + 3 * HOUR, d7: 6, d7At: NOW + 6 * DAY } })] },
  { id: 15, name: 'AnyRouter · codex', provider: 'openai', kind: 'site', url: 'https://any.newapi-site.example', protocols: ['responses', 'chat'], models: G, verdict: 'match', ratio: from(0.3, '上游 /api/pricing'), site: { id: 'any', name: 'AnyRouter 整站', type: 'new-api', url: 'https://any.newapi-site.example', group: 'codex', balance: { value: 126.4, currency: 'USD' }, at: NOW - 12 * MIN }, accounts: [apikey('a1', 'codex 组密钥', 1)] },
  { id: 16, name: 'AnyRouter · default', provider: 'newapi', kind: 'site', url: 'https://any.newapi-site.example', protocols: ['chat'], models: ['deepseek-v4-pro', 'glm-5.2'], verdict: 'match', ratio: from(1, '上游 /api/pricing'), site: { id: 'any', name: 'AnyRouter 整站', type: 'new-api', url: 'https://any.newapi-site.example', group: 'default', balance: { value: 126.4, currency: 'USD' }, at: NOW - 12 * MIN }, accounts: [apikey('a1', 'default 组密钥', 1)] },
].map((one, i) => ({ id: i + 1, ...structuredClone(base), ...one }));
channels.splice(5, 0, ...channels.splice(-2));
const keys = [['k1', '本机', true], ['k2', '同事', true], ['k3', '夜间任务', true]].map(([id, name, on]) => ({ id, name, key: 'el-' + hex(32), on }));

const modelOf = id => (E.store.get('models') || models).find(one => one.id === id);
const inputTotal = r => r.tokens ? r.tokens.input + r.tokens.cacheRead + r.tokens.cacheWrite + r.tokens.cacheWrite1h : null;
const costOf = r => {
  const p = modelOf(r.model)?.price;
  if (!p || !r.tokens) return null;
  const cost = Object.fromEntries(['input', 'cacheRead', 'cacheWrite', 'cacheWrite1h', 'output'].map(name => [name, r.tokens[name] * p[name] / 1e6]));
  if (r.offPeak) for (const name in cost) cost[name] /= 2;
  return { ...cost, total: Object.values(cost).reduce((a, b) => a + b, 0) };
};
// 取消的请求：有耗时，只出了一部分。
const cut = (r, share) => {
  const output = Math.max(1, Math.round(r.tokens.output * share));
  Object.assign(r, { state: 'cancel', code: 499, firstMs: r.firstMs === null ? null : Math.min(r.firstMs, Math.round(r.durMs * share * 0.6)), durMs: Math.max(800, Math.round(r.durMs * share)), tokens: { ...r.tokens, output, reasoning: Math.min(r.tokens.reasoning, output) } });
};
const ERRORS = [[429, '限流', '上游限流，稍后再试'], [502, '上游断开', '上游中途断开连接'], [401, '密钥无效', '上游不认这个密钥'], [529, '上游过载', '上游忙不过来']];
const BUSY = [1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 3, 3, 4, 4, 4, 5, 5, 6, 7, 7, 8, 9, 10, 11, 12, 14];
let count = 0;
function make(at) {
  const chosen = pick(BUSY), channel = channels.find(one => one.id === chosen), usable = channel.accounts.filter(one => one.on && one.state !== 'invalid' && one.state !== 'expired');
  const top = Math.min(...usable.map(one => one.priority)), account = pick(usable.filter(one => one.priority === top)), model = pick(channel.models.filter(modelOf)), info = modelOf(model);
  const claude = info.provider === 'anthropic', gpt = info.provider === 'openai';
  const wanted = claude ? 'messages' : gpt ? 'responses' : info.provider === 'gemini' ? 'gemini' : 'chat';
  const native = channel.protocols.includes(wanted) && rnd() < 0.9 ? wanted : pick(channel.protocols);
  // 客户端偶尔用上游原生不支持的接口，由网关转换。
  const foreign = ['messages', 'responses'].find(one => !channel.protocols.includes(one));
  const protocol = foreign && rnd() < 0.12 ? foreign : native;
  const target = channel.convert?.[protocol];
  const upProtocol = target && target !== 'native' && target !== 'off' ? target : channel.protocols.includes(protocol) ? protocol : native;
  const agent = (claude && protocol === 'messages') || (gpt && protocol === 'responses');
  // 连接和接口、流式无关：两端各记一个。走 WebSocket 的一轮一定是流式，一轮一条记录。
  const clientTransport = agent && protocol === 'responses' && rnd() < 0.55 ? 'ws' : 'http';
  const refused = !channel.ws ? '渠道没开 WebSocket' : upProtocol !== 'responses' ? '接口要转换' : rnd() < 0.12 ? '上游拒绝升级（426）' : null;
  const upTransport = clientTransport === 'ws' && !refused ? 'ws' : 'http', fallback = clientTransport === 'ws' ? refused : null;
  const stream = clientTransport === 'ws' ? 'stream' : rnd() < (agent ? 0.04 : 0.3) ? 'sync' : 'stream';
  const total = agent ? int(18000, 330000) : int(300, 40000), hit = agent ? 0.7 + rnd() * 0.28 : rnd() < 0.4 ? 0 : 0.4 + rnd() * 0.5;
  const cacheRead = Math.round(total * hit), written = claude ? Math.round((total - cacheRead) * 0.7) : 0, long = written && rnd() < 0.5;
  const output = int(80, agent ? 6000 : 2400), effort = info.efforts.length && rnd() < 0.8 ? pick(info.efforts) : null, firstMs = Math.round(500 + rnd() ** 3 * 21000), tps = 14 + rnd() * 120;
  const r = { id: 'r' + ++count, at, state: 'done', code: 200, channel: channel.id, account: account.id, key: pick(keys).id, client: claude && agent ? (count % 3 ? 'pi' : 'claude-cli') : gpt && agent ? ['pi', 'codex-tui', 'pi', 'codex-tui', 'codex_exec'][count % 5] : pick(['pi', 'zed', 'T3']), model, upstream: channel.map.find(one => one.from === model)?.to || null, protocol, upProtocol, stream, clientTransport, upTransport, fallback, effort, tier: gpt && rnd() < 0.2 ? 'fast' : gpt && rnd() < 0.15 ? 'flex' : null, offPeak: info.provider === 'deepseek' && rnd() < 0.6,
    tokens: { input: total - cacheRead - written, cacheRead, cacheWrite: long ? 0 : written, cacheWrite1h: long ? written : 0, output, reasoning: effort ? Math.round(output * rnd() * 0.6) : 0 }, cost: null, firstMs: stream === 'sync' ? null : firstMs, durMs: Math.round(firstMs + output / tps * 1000), session: 's-' + int(1000, 1040), error: null, tries: [], liveOut: 0 };
  const luck = rnd();
  if (luck < 0.05) {
    const [code, title, text] = pick(ERRORS);
    Object.assign(r, { state: 'error', code, tokens: null, firstMs: null, durMs: int(200, 9000), error: { title, text } });
  } else if (luck < 0.08) cut(r, 0.4);
  if (luck < 0.05 || luck > 0.92) {
    const other = channel.accounts.filter(one => one !== account), [code, title] = pick(ERRORS);
    if (other.length) r.tries.push({ channel: channel.id, account: pick(other).id, code, ms: int(120, 2400), error: title });
  }
  r.tries.push({ channel: r.channel, account: r.account, code: r.code, ms: r.durMs, error: r.error?.title || null });
  r.cost = costOf(r);
  return r;
}
// 都落在今天，刚过零点时也一样。
const midnight = new Date(NOW).setHours(0, 0, 0, 0), reach = Math.min(8 * HOUR, NOW - midnight);
const requests = Array.from({ length: 200 }, (_, i) => make(Math.round(NOW - reach * ((i + 0.3) / 200) ** 1.3)));

// 固定的几条样例，放在最前面几行：两种接口转换，和强度写进模型名的 Gemini。
const sample = (slot, name, patch) => {
  const channel = channels.find(one => one.name === name), r = requests[slot];
  Object.assign(r, { channel: channel.id, account: channel.accounts[0].id, state: 'done', code: 200, error: null, stream: 'stream', clientTransport: 'http', upTransport: 'http', fallback: null, tier: null, offPeak: false, upstream: null, firstMs: 900, durMs: 6200,
    tokens: { input: 2400, cacheRead: 18000, cacheWrite: 0, cacheWrite1h: 0, output: 640, reasoning: 120 }, ...patch });
  r.tries = [{ channel: r.channel, account: r.account, code: 200, ms: r.durMs, error: null }];
  r.cost = costOf(r);
};
sample(1, 'Codex 官方', { model: channels.find(one => one.name === 'Codex 官方').models[0], protocol: 'messages', upProtocol: 'responses', client: 'claude-cli', effort: 'high' });
sample(3, '硅基流动（公司报销，月底前用完）', { model: 'deepseek-v4-pro', upstream: 'deepseek-ai/DeepSeek-V4-Pro', protocol: 'responses', upProtocol: 'chat', client: 'codex-tui', effort: null });
// 前几行把每一档思考都露一遍。
const levels = ['xhigh', 'medium', 'max', 'minimal', 'low', 'high'];
requests.slice(0, 40).forEach(r => { const at = levels.findIndex(one => modelOf(r.model)?.efforts.includes(one)); if (at < 0) return;
  r.effort = levels[at]; levels.push(...levels.splice(at, 1)); if (r.tokens && !r.tokens.reasoning) r.tokens.reasoning = Math.round(r.tokens.output * 0.37); });
sample(5, '小马中转 2', { model: 'gemini-3.6-flash', upstream: 'gemini-3.6-flash-high', protocol: 'gemini', upProtocol: 'gemini', client: 'T3', effort: 'high' });

// 会话：按客户端和渠道把请求归成对话；剩下的是起标题之类的小请求，没有会话。
const uuid = () => [8, 4, 4, 4, 12].map(n => Array.from({ length: n }, () => pick([...'0123456789abcdef'])).join('')).join('-');
const TITLES = ['帮我看看为什么请求页的缓存率对不上', '把这个仓库的错误处理改成统一的返回类型', '这是一个很长的开头：我们的网关在夜里跑批量任务的时候偶尔会出现上游中途断开连接，客户端拿到半截回复以后还会自己重试，结果同一段内容扣了两次钱，请你从转发、重试和计费三处一起查清楚原因再给出改法', null, '写一个脚本清理三十天前的请求正文', '解释一下 WebSocket 连接为什么退回 HTTP', '给渠道列表加一个拖动排序', '翻译这份发布说明', '这段 SQL 为什么走不到索引', '帮我起草周报', '核对一下本月的上游账单', '重构选路代码，去掉权重', '看下这个 401 是哪把密钥', '设计一个任务栏面板', '总结这次线上问题'];
const groups = new Map();
requests.forEach((r, i) => { r.session = null; if (![1, 3, 5].includes(i)) { const k = r.client + '|' + r.channel; if (!groups.has(k)) groups.set(k, []); groups.get(k).push(r); } });
const bySize = [...groups.values()].sort((a, b) => b.length - a.length);
const talks = [...bySize.slice(0, 13).map(list => list.slice(0, 40)), ...bySize.filter(list => list.length === 1).slice(0, 2)];
const sessions = talks.map((list, i) => ({ id: uuid(), title: TITLES[i % TITLES.length] }));
const move = (r, account) => { r.account = account; r.tries[r.tries.length - 1].account = account; };
let switched = false;
talks.forEach((list, i) => {
  const channel = channels.find(one => one.id === list[0].channel), usable = channel.accounts.filter(one => one.on && one.state !== 'invalid' && one.state !== 'expired');
  for (const r of list) { r.session = sessions[i].id; if (channel.sticky) move(r, usable[0].id); }
  // 同一会话的前文大多命中缓存，第一轮没有。
  [...list].reverse().filter(r => r.tokens).forEach((r, n) => { const t = r.tokens, all = inputTotal(r), read = n ? Math.round(all * (0.86 + (n * 7 % 12) / 100)) : 0, write = t.cacheWrite + t.cacheWrite1h > 0 ? Math.round((all - read) * 0.8) : 0;
    Object.assign(t, { input: all - read - write, cacheRead: read, [t.cacheWrite1h ? 'cacheWrite1h' : 'cacheWrite']: write }); r.cost = costOf(r); });
  if (!switched && channel.sticky && usable.length > 1 && list.length >= 8) {
    switched = true;
    const old = [...list].reverse().filter(r => r.tokens);
    const from = Math.floor(old.length / 2), back = Math.min(old.length - 1, from + 3);
    old.slice(from, back).forEach(r => move(r, usable[1].id));
    for (const r of [old[from], old[back]]) { const t = r.tokens; t.input += t.cacheRead; t.cacheRead = 0; r.cost = costOf(r); }
  }
});
const sessionFor = r => {
  const at = talks.findIndex(list => list[0].client === r.client && list[0].channel === r.channel);
  if (at < 0) return null;
  if (channels.find(one => one.id === r.channel).sticky) move(r, talks[at][0].account);
  return sessions[at].id;
};

const sum = (list, get) => list.reduce((all, one) => all + (get(one) || 0), 0);
const mean = (list, get) => { const known = list.map(get).filter(one => one !== null && one !== undefined); return known.length ? sum(known, one => one) / known.length : null; };
const speed = r => r.tokens && r.firstMs !== null && r.durMs > r.firstMs ? r.tokens.output / ((r.durMs - r.firstMs) / 1000) : null;
function stats(all) {
  const rows = all.filter(r => r.state !== 'run'), withTokens = rows.filter(r => r.tokens), errors = rows.filter(r => r.state === 'error').length;
  const input = sum(withTokens, inputTotal), output = sum(withTokens, r => r.tokens.output), cacheRead = sum(withTokens, r => r.tokens.cacheRead);
  return { count: rows.length, running: all.length - rows.length, errors, okRate: rows.length ? (1 - errors / rows.length) * 100 : null, cost: sum(rows, r => r.cost?.total), unpriced: withTokens.filter(r => !r.cost).length, input, output, cacheRead, cacheWrite: sum(withTokens, r => r.tokens.cacheWrite + r.tokens.cacheWrite1h), reasoning: sum(withTokens, r => r.tokens.reasoning), tokens: input + output, cacheRate: input ? cacheRead / input * 100 : null, firstMs: mean(rows, r => r.firstMs), speed: mean(rows, speed) };
}
E.data = {
  stats, inputTotal, speed,
  cacheRate: r => r.tokens && inputTotal(r) ? r.tokens.cacheRead / inputTotal(r) * 100 : null,
  long: r => r.tokens ? inputTotal(r) > 272000 : null,
  group(rows, by) {
    const sets = new Map();
    for (const r of rows) { const id = by === 'account' ? r.channel + '/' + r.account : r[by]; if (!sets.has(id)) sets.set(id, []); sets.get(id).push(r); }
    return [...sets].map(([id, list]) => ({ id, rows: list, ...stats(list) })).sort((a, b) => b.cost - a.cost || b.count - a.count);
  },
  channel: id => E.store.get('channels.' + id),
  account: (channel, id) => E.store.get('channels.' + channel + '.accounts.' + id),
  model: modelOf,
  recent: (id, n = 12) => E.store.get('requests').filter(r => String(r.channel) === String(id) && (r.state === 'done' || r.state === 'error')).slice(0, n).reverse().map(r => r.state === 'done'),
};

const today = stats(requests), byModel = rows => Object.fromEntries(E.data.group(rows, 'model').map(one => [one.id, one.cost]));
const days = Array.from({ length: 30 }, (_, i) => {
  const at = midnight - (29 - i) * DAY, now = i === 29, scale = now ? 1 : i === 11 ? 0 : 0.35 + rnd() * 1.6;
  const split = Object.fromEntries(Object.entries(byModel(requests)).map(([id, cost]) => [id, now ? cost : cost * scale * (0.6 + rnd() * 0.8)]));
  return { date: E.fmt.date(at), at, count: Math.round(today.count * scale), errors: Math.round(today.errors * scale), cost: sum(Object.values(split), one => one), input: Math.round(today.input * scale), output: Math.round(today.output * scale), cacheRead: Math.round(today.cacheRead * scale * (now ? 1 : 0.93 + rnd() * 0.07)), byModel: split };
});
const plugins = [{"id":"translate","name":"协议转换","group":"proto","use":"让一种接口的渠道也能给另一种客户端用，例如只有 Chat 的中转接 Claude Code","off":"渠道只能给用同一种接口的客户端","every":true,"watch":false,"paid":false,"builtin":true,"on":true,"lines":5999,"advice":"keep","why":"四种协议互通的根本","where":"请求详情的协议","icon":"sync"},{"id":"agent-claude-code","name":"认出 Claude Code","group":"proto","use":"认出是哪段对话、是主对话还是小任务，并给它模型列表","off":"Claude Code 看不到别家模型，也不再按用途给它换模型","every":true,"watch":true,"paid":false,"builtin":true,"on":true,"lines":71,"advice":"keep","why":"很小，别处要靠它","where":"请求列表的客户端","icon":"client"},{"id":"agent-codex","name":"认出 Codex","group":"proto","use":"认出是哪段对话、是主对话还是小任务，并给它模型目录","off":"Codex 拿不到模型目录，也不再按用途给它换模型","every":true,"watch":true,"paid":false,"builtin":true,"on":true,"lines":97,"advice":"keep","why":"很小，别处要靠它","where":"请求列表的客户端","icon":"client"},{"id":"ft-affinity","name":"会话固定账号","group":"route","use":"同一个会话一直用同一个账号，缓存不浪费","off":"每次换账号，缓存费钱","every":true,"watch":false,"paid":false,"builtin":true,"on":true,"lines":142,"advice":"merge","why":"选路本来是主程序的事","where":"请求详情的账号","icon":"session"},{"id":"ft-quota-window","name":"避开快用完的账号","group":"route","use":"额度用到 95% 就先用别的账号","off":"快用完的账号照样发，容易撞限额","every":true,"watch":false,"paid":false,"builtin":true,"on":true,"lines":59,"advice":"merge","why":"做成一种选号策略","where":"请求详情的选路原因","icon":"quota"},{"id":"ft-turnstate","name":"会话状态隔离","group":"route","use":"换账号时删掉上一个账号给 Codex 留下的记号","off":"旧记号发给新账号，可能出错","every":true,"watch":false,"paid":false,"builtin":true,"on":true,"lines":80,"advice":"keep","why":"Codex 专用，防串号","where":"请求详情","icon":"key"},{"id":"ft-empty-guard","name":"空回复换一家","group":"route","use":"上游回了空内容就换一家重试","off":"客户端直接收到空回复","every":true,"watch":false,"paid":true,"builtin":true,"on":false,"lines":20,"advice":"merge","why":"只有一个判断，做成开关","where":"请求详情的尝试","icon":"retry"},{"id":"ft-scene","name":"按用途换模型","group":"route","use":"起标题、压缩对话等小请求改用便宜模型","off":"全部按客户端要的模型发","every":true,"watch":false,"paid":false,"builtin":true,"on":true,"lines":51,"advice":"keep","why":"省钱；不填模型就不生效","where":"请求详情的模型","icon":"priority"},{"id":"codex-guard","name":"Codex 防降智","group":"check","use":"账号像是被降智时再测一次，先用别的账号","off":"被降智的账号照样用","every":true,"watch":false,"paid":true,"builtin":true,"on":true,"lines":869,"advice":"keep","why":"常用 Codex 就有用","where":"渠道账号、任务栏面板","icon":"test"},{"id":"ft-model-check","name":"模型被换提醒","group":"check","use":"上游报告的模型、强度和你要的不一样时提醒","off":"被偷换了看不出来","every":true,"watch":true,"paid":false,"builtin":true,"on":true,"lines":384,"advice":"keep","why":"白看，不花钱","where":"看板提醒、请求详情","icon":"fingerprint"},{"id":"cache-check","name":"缓存有没有生效","group":"check","use":"本该命中缓存却没命中时提醒","off":"缓存失效要自己看用量","every":true,"watch":true,"paid":false,"builtin":true,"on":true,"lines":125,"advice":"drop","why":"看板已有缓存命中率","where":"渠道和账号页","icon":"cache"},{"id":"ft-anchor","name":"模型有没有变差","group":"check","use":"出 40 道题考账号，和它过去的正确率比","off":"没法按正确率看变差","every":false,"watch":true,"paid":true,"builtin":false,"on":false,"lines":713,"advice":"drop","why":"花钱多，和模型指纹重叠","where":"账号页","icon":"test"},{"id":"replay","name":"换渠道重发","group":"check","use":"把失败的请求发给另一个渠道对比","off":"要自己手动重试对比","every":true,"watch":true,"paid":true,"builtin":false,"on":false,"lines":336,"advice":"drop","why":"很少用","where":"请求详情","icon":"refresh"},{"id":"ft-cost","name":"模型和价格","group":"cost","use":"按官方美元价算每个请求花了多少钱","off":"看不到花费，密钥金额上限和扣费核对失效","every":true,"watch":true,"paid":false,"builtin":true,"on":true,"lines":1321,"advice":"keep","why":"看板和请求页都靠它","where":"看板、请求、渠道","icon":"cost"},{"id":"ft-key-budget","name":"密钥预算","group":"cost","use":"给每把访问密钥设每天、每月上限，超了就拒绝","off":"密钥不限次数和金额","every":true,"watch":false,"paid":false,"builtin":true,"on":false,"lines":398,"advice":"drop","why":"一个人用基本用不上","where":"访问密钥、拒绝的请求","icon":"key"},{"id":"bill-check","name":"核对中转扣费","group":"cost","use":"查渠道余额，看扣的钱和算出的花费差多少","off":"中转多扣钱发现不了","every":true,"watch":true,"paid":false,"builtin":false,"on":false,"lines":437,"advice":"keep","why":"用中转站时才开","where":"渠道页、插件视图","icon":"balance"},{"id":"quota-forecast","name":"额度还能用多久","group":"cost","use":"按最近速度估计订阅额度什么时候用完","off":"只看得到已用百分比","every":true,"watch":true,"paid":false,"builtin":false,"on":false,"lines":169,"advice":"drop","why":"额度条已经够看","where":"账号页","icon":"quota"},{"id":"ft-facts","name":"请求明细","group":"log","use":"记下每次尝试用的模型和用时","off":"「模型有没有变差」没数据，「模型被换提醒」漏掉的不能补查","every":true,"watch":true,"paid":false,"builtin":true,"on":true,"lines":85,"advice":"merge","why":"主程序一直要读它","where":"请求详情","icon":"requests"},{"id":"ft-headers","name":"请求头记录","group":"log","use":"记下请求和回复附带的头信息，密钥打码","off":"请求详情里看不到头信息","every":true,"watch":true,"paid":false,"builtin":true,"on":true,"lines":16,"advice":"merge","why":"没有自己的代码逻辑","where":"请求详情","icon":"headers"},{"id":"ft-loss-report","name":"转换丢了什么","group":"log","use":"记下协议转换时丢掉的字段","off":"不知道转换少了什么","every":true,"watch":true,"paid":false,"builtin":true,"on":true,"lines":37,"advice":"merge","why":"跟着协议转换走就行","where":"请求详情","icon":"warn"},{"id":"ft-bodies","name":"失败请求全文","group":"log","use":"本机保存失败请求全文 7 天，里面有你的提示词","off":"报错时看不到发了什么，也没法换渠道重发","every":true,"watch":true,"paid":false,"builtin":true,"on":true,"lines":208,"advice":"keep","why":"排错要用","where":"请求详情","icon":"export"},{"id":"notify","name":"系统通知","group":"log","use":"全部渠道失败或密钥失效时弹 Windows 通知","off":"出事只能自己打开看","every":true,"watch":true,"paid":false,"builtin":false,"on":false,"lines":165,"advice":"keep","why":"不打开页面也知道","where":"Windows 通知","icon":"warn"},{"id":"sample","name":"样例插件","group":"dev","use":"给写插件的人看的例子，日常用不到","off":"没有影响","every":true,"watch":false,"paid":false,"builtin":false,"on":false,"lines":211,"advice":"drop","why":"只给开发用，不发给用户","where":"请求头 x-sample","icon":"plugins"},{"id":"fingerprint","name":"模型指纹","group":"check","use":"用固定问题核对上游给的是不是声称的模型","off":"不能主动验模型","icon":"fingerprint","planned":true,"on":false,"builtin":true,"every":false,"watch":true,"paid":true,"advice":"keep","why":"还没做"},{"id":"hidden-prompt","name":"隐藏提示词","group":"check","use":"查出上游偷偷多塞了多少输入 token","off":"多收的 token 看不出来","icon":"hidden","planned":true,"on":false,"builtin":true,"every":false,"watch":true,"paid":true,"advice":"keep","why":"还没做"},{"id":"upstream-ratio","name":"上游倍率","group":"cost","use":"读上游公开的倍率，只展示，不参与计费","off":"要自己去上游网站看","icon":"ratio","planned":true,"on":false,"builtin":true,"every":false,"watch":true,"paid":false,"advice":"keep","why":"还没做"}];
// 带强度后缀的上游名；请求已生成完，这里再加。qwen4-max、kimi-k2-thinking 是真名，不拆。
channels.find(one => one.id === 4).models.push('gemini-3.6-flash-low', 'gemini-3.6-flash-medium', 'gemini-3.6-flash-high', 'gpt-6.3-astra-xhigh', 'qwen4-max', 'kimi-k2-thinking');
// 同一会话在同一渠道上的 WebSocket 请求算一条连接，按时间编第几轮。
const rounds = new Map();
for (const r of [...requests].reverse()) if (r.clientTransport === 'ws') { r.conn = 'c-' + r.session + '-' + r.channel; r.turn = (rounds.get(r.conn) || 0) + 1; rounds.set(r.conn, r.turn); }
E.store.init({ sessions, channels, requests, models, keys, days, plugins, settings: { address: 'http://127.0.0.1:8417', port: 8417, autostart: true, proxy: 'http://127.0.0.1:7890', proxyOn: true, theme: 'auto', version: '0.1.1', latest: '0.1.2', gateway: true, sticky: true, stickyMin: 60, timeoutFirst: 30, timeoutIdle: 60, retries: 2 } });

E.data.costOf = costOf;

// ---- 模拟请求 ----
const ears = new Set(), timers = new Set(), running = new Map();
const say = (type, request) => { for (const ear of [...ears]) ear({ type, request }); };
const later = (work, ms) => { const timer = setTimeout(() => { timers.delete(timer); work(); }, ms); timers.add(timer); };
function begin() {
  const end = make(Date.now());
  end.session = sessionFor(end);
  const quick = end.state === 'error', first = quick ? null : Math.min(end.firstMs ?? 1500, 3500), total = quick ? Math.min(end.durMs, 1500) : first + 2000 + rnd() * 5000;
  // 模拟里把时长压短了，输出量跟着缩，速度才合理。
  if (end.tokens) { end.tokens.output = Math.max(20, Math.round((total - first) / 1000 * (30 + rnd() * 90))); end.tokens.reasoning = Math.min(end.tokens.reasoning, end.tokens.output); end.cost = costOf(end); }
  if (end.state === 'cancel') { end.state = 'done'; end.code = 200; }
  const r = { ...structuredClone(end), state: 'run', code: null, tokens: null, cost: null, firstMs: null, durMs: 0, error: null, tries: [] };
  running.set(r.id, end);
  E.store.insert('requests', r, 0);
  E.store.update('requests', list => { if (list.length > 300) list.length = 300; });
  say('started', r);
  const change = (type, next) => { if (!running.has(r.id) || !E.store.get('requests.' + r.id)) { running.delete(r.id); return false; } E.store.update('requests.' + r.id, next); say(type, E.store.get('requests.' + r.id)); return true; };
  const finish = () => { change('finished', { ...end, at: r.at, durMs: Math.round(total), firstMs: end.firstMs === null ? null : Math.round(first), tries: end.tries.map((one, i) => i === end.tries.length - 1 ? { ...one, ms: Math.round(total) } : one) }); running.delete(r.id); };
  if (quick || end.stream === 'sync') return later(finish, total);
  later(() => {
    if (!change('first', { firstMs: Math.round(first), durMs: Math.round(first) })) return;
    const steps = Math.max(1, Math.floor((total - first) / 500));
    for (let i = 1; i <= steps; i++) later(() => { if (running.has(r.id)) change('progress', { liveOut: Math.round(end.tokens.output * i / (steps + 1)), durMs: Date.now() - r.at }); }, i * (total - first) / (steps + 1));
    later(finish, total - first);
  }, first);
}
function next() { if (!E.live.on) return; if (running.size < 4) begin(); later(next, 900 + rnd() * 2600); }
E.live = {
  on: false,
  start() { if (E.live.on) return; E.live.on = true; next(); },
  // 停下时把没跑完的标成取消，不留永远转圈的行。
  stop() { E.live.on = false; for (const timer of timers) clearTimeout(timer); timers.clear(); for (const [id, plan] of running) {
    const now = E.store.get('requests.' + id);
    if (!now) continue;
    const durMs = Math.max(800, Date.now() - now.at), output = now.liveOut || 1;
    const next = { ...now, state: 'cancel', code: 499, durMs, tokens: plan.tokens && { ...plan.tokens, output, reasoning: 0 }, tries: [{ channel: now.channel, account: now.account, code: 499, ms: durMs, error: null }] };
    E.store.update('requests.' + id, { ...next, cost: costOf(next) });
  }
  running.clear(); },
  listen(ear) { ears.add(ear); return () => ears.delete(ear); },
};
})();
