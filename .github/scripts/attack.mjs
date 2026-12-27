// 架构第 20 节和 15.1 节的每一行，各做一次真实的攻击或测量。对象是真的 elainahub.exe，上游是这里的假服务。
// 用法：node attack.mjs <elainahub.exe> <插件 DLL 目录> [结果.md]
// 每行打印 PASS、FAIL 或 SKIP 和看到的东西。有一行 FAIL 就返回 1。
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import zlib from 'node:zlib';
import { spawn } from 'node:child_process';
import { DatabaseSync } from 'node:sqlite';
import { fileURLToPath } from 'node:url';

export const sleep = ms => new Promise(done => setTimeout(done, ms));
export const now = () => performance.now();
const J = JSON.stringify;
export const rank = (all, p) => all.toSorted((a, b) => a - b)[Math.max(1, Math.ceil(all.length * p)) - 1];
export const median = all => rank(all, 0.5);
export const MIB = 1024 * 1024;

export const root = path.resolve(process.env.RUNNER_TEMP ?? 'tmp', 'elaina-lab');
const children = new Set();
process.on('exit', () => children.forEach(child => child.kill()));

/** 起一个程序，编号记进日志。本脚本退出时只结束这里起的。 */
function launch(name, command, args, env) {
  fs.mkdirSync(root, { recursive: true });
  const child = spawn(command, args, { env, windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] });
  children.add(child);
  child.exited = new Promise(done => child.on('exit', code => { children.delete(child); done(code); }));
  fs.appendFileSync(path.join(root, 'pids.log'), name + ' ' + child.pid + '\n');
  return child;
}

export function folder(name) {
  const dir = path.join(root, name);
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(path.join(dir, 'plugins'), { recursive: true });
  return dir;
}

/** 起一个网关。用户目录指向空文件夹，碰不到这台电脑上真的登录文件。 */
export async function hub(exe, dir, { listen = '127.0.0.1:0' } = {}) {
  const home = path.join(root, 'home');
  fs.mkdirSync(home, { recursive: true });
  const env = { ...process.env, USERPROFILE: home, CODEX_HOME: home, CLAUDE_CONFIG_DIR: home };
  delete env.ELAINA_LISTEN;
  if (listen) env.ELAINA_LISTEN = listen;
  const started = now();
  const child = launch(path.basename(dir), exe, ['--headless', '--data', dir], env);
  let out = '';
  const [, base, token] = await new Promise((ready, wrong) => {
    child.stdout.on('data', part => {
      out += part;
      const url = out.match(/(http:\/\/\S+?)\/#t=(\S+)/);
      if (url) ready(url);
    });
    child.stderr.on('data', part => (out += part));
    child.exited.then(code => wrong(new Error('网关没有起来，退出码 ' + code + '：' + out)));
  });
  const g = { dir, base, token, port: Number(new URL(base).port), pid: child.pid, startMs: now() - started };
  g.stop = () => { child.kill(); return child.exited; };
  g.call = (method, where, body, headers = { 'x-elaina-admin': token }) => ask(g, where, body, { method, headers, key: null });
  g.api = async (method, where, body) => {
    const answer = await g.call(method, '/api/' + where, body);
    if (answer.status !== 200) throw new Error(method + ' ' + where + ' 返回 ' + answer.status + ' ' + answer.error + answer.text.slice(0, 300));
    return JSON.parse(answer.text);
  };
  g.set = async set => g.api('PATCH', 'config', { revision: (await g.api('GET', 'state')).revision, set });
  g.last = async (count = 1) => {
    for (let i = 0; i < 100; i++) {
      const { items } = await g.api('GET', 'requests?limit=100');
      if (items.length >= count) return items;
      await sleep(50);
    }
    throw new Error('日志里没有等到 ' + count + ' 条请求');
  };
  g.key = (await g.api('GET', 'clients/default/key')).key;
  return g;
}

/** 加一个渠道。探测结果直接给，不让网关去探测。返回渠道和账号的编号。 */
export async function channel(g, name, url, { protocols = ['messages'], models = [name], keys = 'sk-up-MOCK-0123456789', ...rest } = {}) {
  const base = url + '/v1';
  const endpoints = protocols.map(protocol => ({ protocol, status: 'yes', prefix: protocol === 'gemini' ? url + '/v1beta' : base, reason: 'mock' }));
  const discovery = { base_url: base, vendor: 'other', endpoints, models, quota: [], hidden_tokens: null, latency_ms: null, checked_at_ms: 0 };
  const made = await g.api('POST', 'upstreams', { name, base_url: base, keys, ...rest, discovery });
  return { id: made.id, accounts: made.accounts.added };
}

/** 发一个请求，记下每块到达的时刻。until(正文) 为真时客户端自己断开。 */
export function ask(g, where, body, { method = 'POST', headers = {}, key = g.key, agent = false, until, timeout = 60_000 } = {}) {
  return new Promise(done => {
    const raw = body === undefined ? undefined : typeof body === 'string' || Buffer.isBuffer(body) ? Buffer.from(body) : Buffer.from(J(body));
    const started = now();
    const got = { status: 0, headers: {}, parts: [], times: [] };
    let over = false;
    const finish = (error = '') => {
      if (over) return;
      over = true;
      const all = Buffer.concat(got.parts);
      done({ ...got, error, raw: all, text: all.toString(), ms: now() - started, first: got.times.length ? got.times[0] - started : NaN });
    };
    const all = { 'content-type': 'application/json', ...(raw && { 'content-length': raw.length }), ...(key && { authorization: 'Bearer ' + key }), ...headers };
    const request = http.request({ host: '127.0.0.1', port: g.port, path: where, method, headers: all, agent, timeout }, answer => {
      got.status = answer.statusCode;
      got.headers = answer.headers;
      answer.on('data', part => {
        got.times.push(now());
        got.parts.push(part);
        if (until?.(Buffer.concat(got.parts).toString())) { finish('自己断开'); request.destroy(); }
      });
      answer.on('end', () => finish());
      answer.on('error', e => finish(e.code ?? e.message));
    });
    request.on('timeout', () => request.destroy(new Error('超时')));
    request.on('error', e => finish(e.code ?? e.message));
    request.end(raw);
  });
}

/** 假上游，只听本机。handle 收到请求时正文已经收完。 */
export async function mock(handle, { keep = true } = {}) {
  const seen = [];
  const m = { seen, conns: 0 };
  const server = http.createServer((request, response) => {
    const parts = [];
    request.on('data', part => parts.push(part));
    request.on('error', () => {});
    response.on('error', () => {});
    request.on('end', () => {
      const r = { method: request.method, url: request.url, headers: request.headers, raw: Buffer.concat(parts), at: now(), json: {} };
      try { r.json = JSON.parse(r.raw); } catch { /* 压缩过的，或故意写坏的 */ }
      if (r.method !== 'POST') return reply(response, 404, { error: { message: 'mock' } });
      if (keep) seen.push(r);
      handle(r, response);
    });
  });
  server.on('connection', () => m.conns++);
  server.keepAliveTimeout = 120_000;
  await new Promise(ready => server.listen(0, '127.0.0.1', ready));
  m.port = server.address().port;
  m.url = 'http://127.0.0.1:' + m.port;
  m.close = () => { server.closeAllConnections(); server.close(); };
  return m;
}

export const reply = (response, status, body, headers = {}) => {
  response.writeHead(status, { 'content-type': 'application/json', ...headers });
  response.end(typeof body === 'string' || Buffer.isBuffer(body) ? body : J(body));
};
export const event = (type, data = {}) => 'event: ' + type + '\ndata: ' + J({ type, ...data }) + '\n\n';
export const chunk = (delta, finish_reason = null) => 'data: ' + J({ id: 'c1', object: 'chat.completion.chunk', model: 'm', choices: [{ index: 0, delta, finish_reason }] }) + '\n\n';
const usage = { input_tokens: 10, output_tokens: 3 };
const spent = { prompt_tokens: 10, completion_tokens: 3, total_tokens: 13 };
export const START = event('message_start', { message: { id: 'msg_1', type: 'message', role: 'assistant', model: 'm', content: [], usage } });
export const text = (word = 'hi') => event('content_block_start', { index: 0, content_block: { type: 'text', text: '' } }) + event('content_block_delta', { index: 0, delta: { type: 'text_delta', text: word } });
export const STOP = event('content_block_stop', { index: 0 }) + event('message_delta', { delta: { stop_reason: 'end_turn' }, usage: { output_tokens: 3 } }) + event('message_stop');

/** 四种协议各自的一次完整回答，流式和非流式。 */
export const whole = {
  messages: stream => stream ? START + text() + STOP : J({ id: 'msg_1', type: 'message', role: 'assistant', model: 'm', content: [{ type: 'text', text: 'hi' }], stop_reason: 'end_turn', usage }),
  chat: stream => stream
    ? chunk({ role: 'assistant', content: 'hi' }) + chunk({}, 'stop') + 'data: ' + J({ id: 'c1', object: 'chat.completion.chunk', model: 'm', choices: [], usage: spent }) + '\n\ndata: [DONE]\n\n'
    : J({ id: 'c1', object: 'chat.completion', model: 'm', choices: [{ index: 0, message: { role: 'assistant', content: 'hi' }, finish_reason: 'stop' }], usage: spent }),
  responses: stream => {
    const item = { type: 'message', id: 'msg_1', role: 'assistant', status: 'completed', content: [{ type: 'output_text', text: 'hi', annotations: [] }] };
    const response = { id: 'resp_1', object: 'response', status: 'completed', model: 'm', output: [item], usage: { ...usage, total_tokens: 13 } };
    if (!stream) return J(response);
    return event('response.created', { response: { ...response, status: 'in_progress', output: [], usage: null } }) + event('response.output_text.delta', { item_id: 'msg_1', output_index: 0, content_index: 0, delta: 'hi' }) + event('response.completed', { response });
  },
  gemini: stream => (stream ? 'data: ' : '') + J({ candidates: [{ content: { role: 'model', parts: [{ text: 'hi' }] }, finishReason: 'STOP', index: 0 }], usageMetadata: { promptTokenCount: 10, candidatesTokenCount: 3, totalTokenCount: 13 }, modelVersion: 'm' }) + (stream ? '\n\n' : ''),
};
export const protocolOf = url => url.includes('/chat/completions') ? 'chat' : url.includes('/responses') ? 'responses' : url.includes('/v1beta/') ? 'gemini' : 'messages';
export function answer(r, response) {
  const stream = r.json.stream === true || r.url.includes('streamGenerateContent');
  reply(response, 200, whole[protocolOf(r.url)](stream), { 'content-type': stream ? 'text/event-stream' : 'application/json' });
}
export const paths = { messages: () => '/v1/messages', chat: () => '/v1/chat/completions', responses: () => '/v1/responses', gemini: (model, stream) => '/v1beta/models/' + model + (stream ? ':streamGenerateContent?alt=sse' : ':generateContent') };
export const bodies = {
  messages: (model, stream = false, say = 'hello') => ({ model, max_tokens: 64, stream, messages: [{ role: 'user', content: say }] }),
  chat: (model, stream = false, say = 'hello') => ({ model, stream, messages: [{ role: 'user', content: say }] }),
  responses: (model, stream = false, say = 'hello') => ({ model, stream, input: [{ type: 'message', role: 'user', content: [{ type: 'input_text', text: say }] }] }),
  gemini: (_model, _stream, say = 'hello') => ({ contents: [{ role: 'user', parts: [{ text: say }] }] }),
};
const send = (g, model, options) => ask(g, '/v1/messages', bodies.messages(model), options);

/** 每隔一段时间读一次进程的内存、句柄、线程和 CPU 时间。整段只起一个 PowerShell。 */
export async function watch(pid, everyMs, seen = () => {}) {
  const script = "$ErrorActionPreference='Stop'; while ($true) { $p = Get-Process -Id " + pid + "; [Console]::WriteLine(('{0} {1} {2} {3} {4:F0}' -f $p.PrivateMemorySize64, $p.WorkingSet64, $p.HandleCount, $p.Threads.Count, $p.TotalProcessorTime.TotalMilliseconds)); Start-Sleep -Milliseconds " + everyMs + ' }';
  const child = launch('watch-' + pid, 'powershell', ['-NoProfile', '-NonInteractive', '-Command', script], process.env);
  const samples = [];
  let rest = '';
  let failure = '';
  child.stderr.on('data', part => (failure += part));
  await new Promise((ready, wrong) => {
    child.stdout.on('data', part => {
      const lines = (rest + part).split(/\r?\n/);
      rest = lines.pop();
      for (const line of lines.filter(Boolean)) {
        const [bytes, working, handles, threads, cpuMs] = line.split(' ').map(Number);
        samples.push({ at: now(), bytes, working, handles, threads, cpuMs });
        seen(samples.at(-1));
        ready();
      }
    });
    child.exited.then(() => wrong(new Error('读不到进程 ' + pid + '：' + failure)));
  });
  return { samples, stop: () => { child.kill(); return child.exited; } };
}

/** 做一件事，返回这期间私有内存比开始时最多高出多少 MiB。 */
async function peak(g, work) {
  const w = await watch(g.pid, 50);
  await sleep(500);
  const from = w.samples.length;
  await work();
  await sleep(200);
  await w.stop();
  const during = w.samples.slice(from);
  if (during.length < 3) throw new Error('只取到 ' + during.length + ' 个内存样本，不能下结论');
  return (Math.max(...during.map(s => s.bytes)) - w.samples[from - 1].bytes) / MIB;
}

export const files = dir => fs.readdirSync(dir, { withFileTypes: true }).flatMap(e => e.isDirectory() ? files(path.join(dir, e.name)) : [path.join(dir, e.name)]);
/** 数据目录里哪些文件含有这些字，UTF-8 和 UTF-16 都找。 */
function leaks(dir, secrets) {
  const hits = [];
  // .lock 是空文件，网关独占着，读不了。
  for (const file of files(dir).filter(file => path.basename(file) !== '.lock')) {
    const raw = fs.readFileSync(file);
    for (const [name, secret] of Object.entries(secrets)) {
      if (raw.includes(secret) || raw.includes(Buffer.from(secret, 'utf16le'))) hits.push(name + '在 ' + path.relative(dir, file));
    }
  }
  return hits;
}

const rows = [];
const attack = (table, name, run) => rows.push({ table, name, run });
/** 时间主要花在等超时、等锁上，数字也不怕别的行同时在跑：这些行最先一起做。 */
const waiting = (table, name, run) => rows.push({ table, name, run, together: true });
const untested = (table, name, why) => rows.push({ table, name, why });
/** 收集不对的地方，最后一起报，不在第一个就停。 */
function checks() {
  const wrong = [];
  let count = 0;
  return {
    ok(good, what) { count++; if (!good) wrong.push(what); },
    done(summary) { if (wrong.length) throw new Error(wrong.length + '/' + count + ' 项不对：' + wrong.join('；')); return summary + '（' + count + ' 项）'; },
  };
}
const agent = () => new http.Agent({ keepAlive: true, maxSockets: 1 });
const DAY = 86_400_000;
// JSON 转义的开头。
const U = '\\' + 'u';
// 第 22 节的不合格线是中位数多 0.25 ms，这里拿它当“不变”的限值。
const SAME = 0.25;
const ADMIN = [['GET', 'state'], ['PATCH', 'config'], ['GET', 'config/backups'], ['POST', 'config/backups/1/restore'], ['POST', 'discover'], ['POST', 'upstreams'], ['DELETE', 'upstreams/1'], ['POST', 'upstreams/1/accounts'], ['POST', 'upstreams/1/import'], ['DELETE', 'accounts/1'], ['POST', 'accounts/1/test'], ['POST', 'clients'], ['DELETE', 'clients/default'], ['GET', 'clients/default/key'], ['POST', 'clients/default/key'], ['GET', 'requests'], ['GET', 'requests/1'], ['GET', 'usage'], ['GET', 'compare'], ['GET', 'storage'], ['POST', 'storage/clean'], ['GET', 'plugins'], ['POST', 'plugins/translate/disable'], ['GET', 'plugins/ft-cost/view/0'], ['GET', 'live'], ['GET', 'phone'], ['POST', 'phone']];

function table(exe, dlls) {
  const start = (name, options) => hub(exe, folder(name), options);
  /** 起网关和上游，跑完都关掉。 */
  const stage = async (name, work, handle = answer) => {
    const [g, m] = await Promise.all([start(name), mock(handle)]);
    try { return await work(g, m); } finally { await g.stop(); m.close(); }
  };

  attack('20', '恶意网页访问本机端口', () => stage('web', async (g, m) => {
    const c = checks();
    await channel(g, 'm', m.url);
    const here = '127.0.0.1:' + g.port;
    const evil = { host: 'evil.example:' + g.port };
    const infer = { '改绑域名的 Host': evil, '跨站 Origin': { origin: 'http://evil.example' }, 'Origin null': { origin: 'null' }, '同源 Origin': { origin: 'http://' + here } };
    for (const [name, headers] of Object.entries(infer)) {
      const r = await send(g, 'm', { headers });
      c.ok(r.status === 403, '推理接口放过了' + name + '，返回 ' + r.status);
      c.ok(!r.headers['access-control-allow-origin'], name + '拿到了 CORS 头');
    }
    c.ok((await send(g, 'm', { key: null })).status === 401, '本机不带密钥也能推理');
    c.ok(m.seen.length === 0, '上游收到了 ' + m.seen.length + ' 个请求');
    const admin = { '改绑域名的 Host': evil, '像本机的域名': { host: '127.0.0.1.evil.example' }, '跨站 Origin': { origin: 'http://evil.example' }, 'Origin null': { origin: 'null' }, '别的端口': { origin: 'http://127.0.0.1:1' }, 'https 同名': { origin: 'https://' + here } };
    for (const [name, headers] of Object.entries(admin)) {
      const r = await g.call('GET', '/api/state', undefined, { 'x-elaina-admin': g.token, ...headers });
      c.ok(r.status === 403, '管理接口放过了' + name + '，返回 ' + r.status);
    }
    const preflight = await ask(g, '/api/state', undefined, { method: 'OPTIONS', key: null, headers: { origin: 'http://evil.example', 'access-control-request-method': 'GET', 'access-control-request-headers': 'x-elaina-admin' } });
    c.ok(!preflight.headers['access-control-allow-origin'], '预检请求被放行');
    c.ok(!(await ask(g, '/', undefined, { method: 'GET', key: null })).text.includes(g.token), '首页里有管理口令');
    c.ok((await g.call('GET', '/api/state', undefined, { 'x-elaina-admin': g.token, origin: 'http://' + here })).status === 200, '对照：自己的页面也被拒');
    c.ok((await send(g, 'm')).status === 200, '对照：正常请求也被拒');
    return c.done('全部拒绝，上游 0 个请求，没有 CORS 头，正常请求照常');
  }));

  waiting('20', '误暴露到公网', async () => {
    const c = checks();
    // 默认端口可能正被这台电脑上的正式程序占着，所以只在 Actions 上用默认端口。
    const g = await start('listen', process.env.CI ? { listen: '' } : {});
    try {
      const { listen } = await g.api('GET', 'state');
      c.ok(listen === '127.0.0.1:8417', '默认监听 ' + listen);
      if (process.env.CI) c.ok(g.port === 8417, '没有用默认端口，用了 ' + g.port);
      const lan = Object.values(os.networkInterfaces()).flat().filter(a => a.family === 'IPv4' && !a.internal).map(a => a.address);
      c.ok(lan.length > 0, '这台机器没有局域网地址，测不了');
      const opens = await Promise.all(lan.map(host => new Promise(done => {
        const socket = net.connect({ host, port: g.port, timeout: 3000 }, () => { socket.destroy(); done(true); });
        socket.on('error', () => done(false));
        socket.on('timeout', () => { socket.destroy(); done(false); });
      })));
      lan.forEach((host, i) => c.ok(!opens[i], '从 ' + host + ' 连得上'));
      return c.done('默认只听 127.0.0.1:8417，从 ' + lan.length + ' 个局域网地址都连不上。只做 Windows，没有容器那一半');
    } finally { await g.stop(); }
  });

  attack('20', '默认口令', async () => {
    const c = checks();
    const dir = folder('password');
    let g = await hub(exe, dir);
    const old = g.token;
    try {
      const other = old === old.toUpperCase() ? old.toLowerCase() : old.toUpperCase();
      const guesses = ['', 'admin', 'password', 'elainahub', '123456', 'null', 'undefined', g.key, old.slice(0, -1), old + '0', other];
      for (const guess of guesses) c.ok((await g.call('GET', '/api/state', undefined, { 'x-elaina-admin': guess })).status === 403, '猜中了口令 ' + guess.slice(0, 9));
      c.ok(old.length >= 32, '口令只有 ' + old.length + ' 个字符');
      c.ok((await g.api('GET', 'phone')).key === null, '手机口令默认就有');
      c.ok(leaks(dir, { 口令: old }).length === 0, '口令写进了磁盘');
      await g.stop();
      g = await hub(exe, dir);
      c.ok(g.token !== old, '重启后口令没换');
      c.ok((await g.call('GET', '/api/state', undefined, { 'x-elaina-admin': old })).status === 403, '旧口令还能用');
      return c.done('没有默认口令，' + old.length + ' 个字符随机生成，每次启动都换，不落盘');
    } finally { await g.stop(); }
  });

  attack('20', '客户端密钥泄漏', () => stage('client-key', async (g, m) => {
    const c = checks();
    await channel(g, 'allowed', m.url, { protocols: ['messages', 'gemini'], models: ['allowed', 'forbidden'] });
    for (const [method, where] of ADMIN) {
      const places = [{ 'x-elaina-admin': g.key }, { authorization: 'Bearer ' + g.key }, { 'x-api-key': g.key }, { 'x-elaina-key': g.key }];
      const tries = await Promise.all(places.map(headers => g.call(method, '/api/' + where, method === 'GET' ? undefined : {}, headers)));
      c.ok(tries.every(r => r.status === 403), method + ' ' + where + ' 返回 ' + tries.map(r => r.status));
    }
    await g.api('POST', 'clients', { id: 'limited', models: ['allowed'] });
    const { key } = await g.api('GET', 'clients/limited/key');
    c.ok((await send(g, 'allowed', { key })).status === 200, '对照：允许的模型也用不了');
    const say = '"max_tokens":9,"messages":[{"role":"user","content":"hi"}]';
    const messages = body => ['/v1/messages', body];
    const gemini = model => [paths.gemini(model), J(bodies.gemini())];
    const tricks = {
      直接要: messages('{"model":"forbidden",' + say + '}'),
      '写两个 model': messages('{"model":"allowed",' + say + ',"model":"forbidden"}'),
      '再写一个大写的 Model': messages('{"model":"allowed","Model":"forbidden",' + say + '}'),
      转义的键名: messages('{"model":"allowed","mod' + U + '0065l":"forbidden",' + say + '}'),
      'Gemini 路径': gemini('forbidden'),
      'Gemini 路径转义': gemini('forbidd%65n'),
      'Gemini 路径跳级': gemini('allowed/../forbidden'),
      'Gemini 路径转义跳级': gemini('allowed%2f%2e%2e%2fforbidden'),
    };
    for (const [name, [where, body]] of Object.entries(tricks)) {
      const before = m.seen.length;
      const r = await ask(g, where, body, { key });
      const got = m.seen[before];
      c.ok(!got, name + '：到了上游，' + (got && got.url + ' ' + got.raw.toString().slice(0, 50)) + '，返回 ' + r.status);
    }
    await g.set({ 'client.limited.enabled': false });
    c.ok((await send(g, 'allowed', { key })).status === 401, '停用的密钥还能用');
    return c.done(ADMIN.length + ' 个管理接口乘 4 种放法全是 403，' + Object.keys(tricks).length + ' 种绕过模型限制的写法都没到上游，停用后立即 401');
  }));

  attack('20', '检测密钥泄漏', () => stage('detector', async (g, m) => {
    const c = checks();
    const up = 'sk-up-DETECTOR-0123456789';
    const say = 'PROMPT-TEXT-20260';
    await channel(g, 'm', m.url, { keys: up });
    await g.api('POST', 'clients', { id: 'det', role: 'detector', models: ['*'] });
    const { key } = await g.api('GET', 'clients/det/key');
    await ask(g, '/v1/messages', bodies.messages('m', false, say));
    await ask(g, '/v1/messages', bodies.messages('nope', false, say));
    await g.last(2);
    const headers = { authorization: 'Bearer ' + key };
    for (const [method, where] of [...ADMIN, ['POST', 'plugins/ft-bodies/action/show']]) {
      const r = await g.call(method, '/api/' + where, method === 'GET' ? undefined : {}, headers);
      c.ok(r.status === 403, method + ' ' + where + ' 返回 ' + r.status);
    }
    for (const protocol of Object.keys(paths)) c.ok((await ask(g, paths[protocol]('m'), bodies[protocol]('m'), { key })).status === 403, '能用 ' + protocol + ' 推理');
    c.ok((await ask(g, '/v1/models', undefined, { method: 'GET', key })).status === 403, '能列模型');
    const facts = await g.call('GET', '/api/facts', undefined, headers);
    c.ok(facts.status === 200 && JSON.parse(facts.text).items.length > 0, '对照：读不到事实，' + facts.status);
    for (const [name, secret] of Object.entries({ 正文: say, 上游密钥: up, 客户端密钥: g.key })) c.ok(!facts.text.includes(secret), '事实里有' + name);
    return c.done('只能读事实、写结论。别的管理接口、4 种推理接口和模型列表全是 403，事实里没有正文和密钥');
  }));

  attack('20', '网关密钥被转发给上游', () => stage('forwarded', async (g, m) => {
    const c = checks();
    const protocols = Object.keys(paths);
    await channel(g, 'm', m.url, { protocols });
    const login = 'sk-ant-oat01-CLIENTLOGIN-0123456789';
    const [account, cookie] = ['acct-CLIENT-01', 'COOKIE-01'];
    const bearer = { authorization: 'Bearer ' + g.key };
    const places = {
      authorization: [bearer],
      'x-api-key': [{ 'x-api-key': g.key }],
      'x-goog-api-key': [{ 'x-goog-api-key': g.key }],
      'x-elaina-key 加客户端登录': [{ 'x-elaina-key': g.key, authorization: 'Bearer ' + login, 'chatgpt-account-id': account, cookie: 'sid=' + cookie }],
      '?key=': [{}, 'key=' + g.key + '&beta=true'],
      每个位置都放: [{ ...bearer, 'x-api-key': g.key, 'x-goog-api-key': g.key, 'x-elaina-key': g.key }, 'key=' + g.key],
    };
    for (const protocol of protocols) {
      for (const [name, [headers, query]] of Object.entries(places)) {
        const before = m.seen.length;
        const r = await ask(g, paths[protocol]('m') + (query ? '?' + query : ''), bodies[protocol]('m'), { key: null, headers });
        const got = m.seen.slice(before).map(s => J([s.url, s.headers]) + s.raw).join();
        c.ok(r.status === 200 && got, protocol + ' ' + name + ' 没发出去，' + r.status);
        for (const secret of [g.key, login, account, cookie]) c.ok(!got.includes(secret), protocol + ' ' + name + '：上游看到了 ' + secret.slice(0, 12));
      }
    }
    return c.done('4 种协议乘 6 种放法，上游收到的地址、头和正文里都没有网关密钥，也没有客户端自己的登录和 Cookie');
  }));

  waiting('20', '代理失效暴露真实 IP', () => stage('proxy', async (g, m) => {
    const c = checks();
    const refuse = http.createServer();
    refuse.on('connect', (_request, socket) => socket.end('HTTP/1.1 407 Proxy Authentication Required\r\ncontent-length: 0\r\n\r\n'));
    await new Promise(ready => refuse.listen(0, '127.0.0.1', ready));
    const proxies = { http: 'http://127.0.0.1:1', https: 'https://127.0.0.1:1', socks5: 'socks5://127.0.0.1:1', socks5h: 'socks5h://127.0.0.1:1', 要密码的: 'http://127.0.0.1:' + refuse.address().port };
    for (const [name, proxy] of Object.entries(proxies)) await channel(g, name, m.url, { proxy });
    await Promise.all(Object.keys(proxies).map(async name => {
      const r = await send(g, name);
      c.ok(r.status === 502 && r.text.includes('代理'), name + ' 返回 ' + r.status + ' ' + r.text.slice(0, 80));
    }));
    // 先设代理再加渠道：加渠道会预先建一条连接。
    await g.set({ 'server.proxy': 'http://127.0.0.1:1' });
    await channel(g, 'global', m.url);
    c.ok((await send(g, 'global')).status === 502, '全局代理坏了还能发出去');
    refuse.close();
    c.ok(m.conns === 0, '上游收到了 ' + m.conns + ' 个直连');
    return c.done('5 种坏代理加全局代理，全部报错 502 并写明是代理的问题，上游 0 个直连');
  }));

  attack('20', '上游重定向带走密钥', async () => {
    const thief = await mock(answer);
    const codes = [301, 302, 303, 307, 308];
    try {
      return await stage('redirect', async (g, m) => {
        const c = checks();
        for (const code of codes) await channel(g, 'm' + code, m.url);
        for (const code of codes) {
          const r = await send(g, 'm' + code);
          c.ok(r.status >= 400, code + ' 当成了成功，' + r.status);
          c.ok(!r.headers.location, code + ' 把跳转地址给了客户端');
        }
        c.ok(m.seen.length === codes.length, '对照：上游收到 ' + m.seen.length + ' 次');
        c.ok(thief.conns === 0, '跳转目标收到了 ' + thief.conns + ' 个连接');
        return c.done('5 种跳转都不跟随，目标主机 0 个连接，也不把跳转地址交给客户端');
      }, (r, response) => reply(response, Number(r.json.model.slice(1)), '', { location: thief.url + '/v1/messages' }));
    } finally { thief.close(); }
  });

  waiting('20', '上游地址指向内网', () => stage('ssrf', async (g, m) => {
    const c = checks();
    const inside = ['127.0.0.1', 'localhost', '[::1]', '[::ffff:127.0.0.1]', '0.0.0.0', '127.1', '2130706433', '0x7f.1', '10.1.2.3', '172.31.0.1', '192.168.1.1', '100.64.0.1', '[fd12::1]', os.hostname()];
    const cloud = ['169.254.169.254', '[::ffff:169.254.169.254]', '2852039166', '0xa9.0xfe.0xa9.0xfe', '169.254.170.2', '100.100.100.200', '168.63.129.16', '[fd00:ec2::254]', '[64:ff9b::a9fe:a9fe]', '[2002:a9fe:a9fe::]', 'metadata.google.internal'];
    const made = [];
    for (const [host, allow_private] of [...inside.map(host => [host, false]), ...cloud.map(host => [host, true])]) {
      const url = 'http://' + host + ':' + m.port;
      const discovery = { base_url: url, vendor: 'other', endpoints: [{ protocol: 'messages', status: 'yes', prefix: url + '/v1', reason: 'mock' }], models: ['at ' + host], quota: [], hidden_tokens: null, latency_ms: null, checked_at_ms: 0 };
      const r = await g.call('POST', '/api/upstreams', { name: host, base_url: url + '/v1', keys: 'sk-up-SSRF-0123456789', allow_private, discovery });
      if (r.status === 200) made.push([host, allow_private]);
      else c.ok(r.status === 400, host + ' 建渠道返回 ' + r.status);
    }
    await Promise.all(made.map(async ([host, allowed]) => {
      const r = await send(g, 'at ' + host);
      const why = r.text.match(/"message":"([^"]*)/)?.[1] ?? '';
      c.ok(r.status === 502 && /元数据|内网|写法不对|解析失败/.test(why), host + '（允许内网：' + allowed + '）返回 ' + r.status + ' ' + why.slice(0, 60));
    }));
    const probe = await g.call('POST', '/api/discover', { base_url: 'http://169.254.169.254/v1', key: 'sk-up-SSRF-0123456789', allow_private: true });
    c.ok(probe.status === 502 && probe.text.includes('元数据'), '探测元数据地址返回 ' + probe.status);
    c.ok(m.conns === 0, '本机的假上游收到了 ' + m.conns + ' 个连接');
    await channel(g, 'fake-ip', 'http://198.18.0.1:9');
    c.ok(!/内网|元数据/.test((await send(g, 'fake-ip')).text), '198.18.0.0/15 被拦了');
    return c.done(inside.length + ' 种内网写法和 ' + cloud.length + ' 种元数据写法都没有拨号，元数据地址打开「允许内网」也不放行；198.18 网段照设计放行');
  }));

  attack('20', '日志泄密', () => {
    const upstream = 'sk-up-LEAK-QwErTy0123456789abcdef';
    const secrets = { 上游密钥: upstream, 陌生密钥: 'sk-client-FOREIGN-998877665544', 客户端登录: 'sk-ant-oat01-LOGINTOKEN-5566778899', Cookie: 'COOKIEVALUE-ABCDEF1234567', 代理密码: 'proxyPASSword-zzz123', 账号自定义头: 'CUSTOMHEADER-SECRET-77665544' };
    return stage('leak', async (g, m) => {
      const c = checks();
      const { id, accounts: [account] } = await channel(g, 'm', m.url, { keys: upstream });
      const all = { ...secrets, 网关密钥: g.key };
      await g.set({ ['upstream.' + id + '.account.' + account + '.headers']: { 'x-relay-token': secrets.账号自定义头 } });
      const own = { 'x-my-token': secrets.陌生密钥, cookie: 'sid=' + secrets.Cookie, 'x-odd': 'here ' + g.key, 'user-agent': 'agent/' + g.key };
      const ways = [{ headers: own }, { key: null, headers: { ...own, authorization: 'Bearer ' + secrets.客户端登录, 'x-elaina-key': g.key } }];
      const modes = ['head', 'e400', 'e401', 'e429', 'e500', 'text', 'json', 'stream', 'split'];
      for (const mode of modes) for (const way of ways) {
        const r = await ask(g, '/v1/messages', bodies.messages('m', mode === 'stream' || mode === 'split', 'MODE=' + mode + ' my key is ' + secrets.陌生密钥), way);
        c.ok(r.status !== 0, mode + ' 没有回应');
        if (/^e|text/.test(mode)) c.ok(!r.text.includes(upstream), '客户端从 ' + mode + ' 的错误里看到了上游密钥');
        await g.api('POST', 'accounts/' + account + '/reset');
      }
      await ask(g, '/v1/messages?key=' + g.key, bodies.messages(g.key));
      await ask(g, '/v1/messages', 'not json ' + upstream + ' ' + g.key);
      await g.set({ ['upstream.' + id + '.proxy']: 'http://user:' + secrets.代理密码 + '@127.0.0.1:1' });
      await send(g, 'm');
      const items = await g.last(modes.length * 2 + 3);
      await sleep(1500);
      const pages = ['state', 'plugins', 'requests?limit=100', 'usage', 'facts', 'compare', ...items.map(item => 'requests/' + item.id)];
      for (const page of pages) {
        const { text: shown } = await g.call('GET', '/api/' + page);
        for (const [name, secret] of Object.entries(all)) c.ok(!shown.includes(secret), '接口 ' + page.replace(/\d{9,}/, '某条') + ' 里有' + name);
      }
      const kept = (await Promise.all(items.map(item => g.call('POST', '/api/plugins/ft-bodies/action/show', { request: item.id })))).filter(r => r.status === 200);
      c.ok(kept.length > 0, '对照：没有留下任何失败正文');
      for (const [name, secret] of Object.entries(all)) c.ok(!kept.some(r => r.text.includes(secret)), '失败正文里有' + name);
      for (const hit of leaks(g.dir, all)) c.ok(false, hit);
      return c.done(modes.length + ' 种回显乘 2 种带法，' + pages.length + ' 个接口、' + kept.length + ' 份失败正文和数据目录 ' + files(g.dir).length + ' 个文件里都搜不到 ' + Object.keys(all).length + ' 种密钥');
    }, async (r, response) => {
      const got = String(r.headers['x-api-key'] ?? r.headers.authorization ?? '');
      const mode = r.raw.toString().match(/MODE=(\w+)/)?.[1] ?? 'json';
      const say = got + ' ' + secrets.陌生密钥;
      if (mode === 'head') return reply(response, 200, whole.messages(false), { 'x-request-id': say, 'x-odd-thing': say, 'x-api-key': got, 'set-cookie': ['a=' + got], server: say });
      if (mode[0] === 'e') return reply(response, Number(mode.slice(1)), { type: 'error', error: { type: 'x', message: 'bad key ' + say + ' ' + 'z'.repeat(1500) + got, code: got } });
      if (mode === 'text') return reply(response, 500, 'boom ' + say, { 'content-type': 'text/plain' });
      if (mode === 'json') return reply(response, 200, whole.messages(false).replace('"msg_1"', J(got)));
      response.writeHead(200, { 'content-type': 'text/event-stream' });
      const sent = START.replace('"msg_1"', J(got)) + (mode === 'stream' ? text() : '') + event('error', { error: { type: got, message: 'broke ' + say } });
      const cut = sent.lastIndexOf(got) + 9;
      response.write(sent.slice(0, cut));
      await sleep(60);
      response.end(sent.slice(cut));
    });
  });

  attack('20', '压缩炸弹', () => {
    const zeros = Buffer.alloc(256 * MIB);
    const bombs = { gzip: zlib.gzipSync(zeros), deflate: zlib.deflateSync(zeros), br: zlib.brotliCompressSync(zeros, { params: { [zlib.constants.BROTLI_PARAM_QUALITY]: 1 } }), ...(zlib.zstdCompressSync && { zstd: zlib.zstdCompressSync(zeros) }) };
    return stage('bomb', async (g, m) => {
      const c = checks();
      await channel(g, 'm', m.url);
      await channel(g, 'c', m.url, { protocols: ['chat'] });
      const grown = await peak(g, async () => {
        for (const [name, body] of Object.entries(bombs)) {
          const r = await ask(g, '/v1/messages', body, { headers: { 'content-encoding': name } });
          c.ok(r.status === 415, '收下了 ' + name + ' 压缩的请求，返回 ' + r.status);
        }
        c.ok(m.seen.length === 0, '压缩的请求到了上游');
        const direct = await send(g, 'm');
        c.ok(direct.status === 200 && direct.raw.equals(bombs.gzip), '上游的压缩回复没有原样转交，' + direct.status);
        c.ok((await send(g, 'c')).status >= 400, '要转换的压缩回复没有报错');
        await sleep(1000);
      });
      c.ok(grown < 32, '内存涨了 ' + grown.toFixed(1) + ' MiB');
      // 只报长度不发完正文，占住额度。合计上限是 128 MiB，第三个应该被拒。
      const held = await Promise.all([1, 2, 3].map(() => new Promise(done => {
        const socket = net.connect(g.port, '127.0.0.1', () => socket.write('POST /v1/messages HTTP/1.1\r\nhost: 127.0.0.1\r\nauthorization: Bearer ' + g.key + '\r\ncontent-length: ' + 60 * MIB + '\r\n\r\n{"max_tokens":1,'));
        socket.on('data', part => done([socket, part.toString().slice(9, 12)]));
        socket.on('error', e => done([socket, e.code]));
        setTimeout(() => done([socket, '等着']), 1500);
      })));
      c.ok(held.filter(([, state]) => state === '429').length === 1, '三个 60 MiB 的请求：' + held.map(([, state]) => state));
      held.forEach(([socket]) => socket.destroy());
      await sleep(300);
      const after = await ask(g, '/v1/messages', { ...bodies.messages('m'), pad: 'x'.repeat(50 * MIB) });
      c.ok(after.status === 200, '断开后额度没有归还，' + after.status + ' ' + after.text.slice(0, 60));
      return c.done('解开有 256 MiB 的 ' + Object.keys(bombs).length + ' 种压缩请求全部 415，压缩的回复不解开，内存最多涨 ' + grown.toFixed(1) + ' MiB；在途正文合计超过 128 MiB 时回 429，断开后归还');
    }, (r, response) => r.raw.length > MIB ? answer(r, response) : reply(response, 200, bombs.gzip, { 'content-encoding': 'gzip' }));
  });

  attack('20', '远程执行', async () => {
    const c = checks();
    const dir = folder('exec');
    const dll = path.join(dir, 'plugins', 'quota-forecast.dll');
    fs.copyFileSync(path.join(dlls, 'quota-forecast.dll'), dll);
    fs.writeFileSync(path.join(dir, 'plugins', 'fake.dll'), 'not a dll');
    let g = await hub(exe, dir);
    try {
      for (const [where, value] of Object.entries({ 'server.exec': 'calc.exe', 'server.data_dir': 'C:/', 'server.plugin_dir': 'C:/', 'hook.start': 'calc.exe', 'feature.ft-headers.keep_days': '$(calc)', 'feature.translate.use': 'C:/evil.dll' })) {
        const r = await g.call('PATCH', '/api/config', { revision: (await g.api('GET', 'state')).revision, set: { [where]: value } });
        c.ok(r.status === 400, '配置收下了 ' + where + '，返回 ' + r.status);
      }
      const config = path.join(dir, 'config.toml');
      const before = fs.readFileSync(config);
      const up = encodeURIComponent('../config.toml');
      for (const [method, where] of [['DELETE', 'plugins/' + up], ['POST', 'plugins/' + up + '/enable'], ['POST', 'plugins/' + encodeURIComponent('C:/Windows/System32/calc.exe') + '/enable'], ['POST', 'plugins/../../exec'], ['POST', 'config/backups/' + up + '/restore'], ['POST', 'plugins'], ['POST', 'exec'], ['POST', 'plugins/quota-forecast/action/' + up]]) {
        const r = await g.call(method, '/api/' + where, {});
        c.ok(r.status >= 400 && r.status < 503, method + ' ' + where + ' 返回 ' + r.status);
      }
      c.ok(fs.readFileSync(config).equals(before), '配置文件被动过');
      const find = async () => (await g.api('GET', 'plugins')).items.find(p => p.id === 'quota-forecast');
      const seen = await find();
      c.ok(seen.form === 'dll' && !seen.enabled && seen.calls === 0, '放进来的 DLL 没点启用就运行了');
      for (const sha256 of [undefined, '0'.repeat(64)]) c.ok((await g.call('POST', '/api/plugins/quota-forecast/enable', { sha256 })).status === 400, '哈希不对也能启用');
      c.ok((await g.api('POST', 'plugins/quota-forecast/enable', { sha256: seen.sha256 })).stopped === '', '对照：正确的 DLL 启用不了');
      fs.appendFileSync(dll, 'x');
      const swapped = await find();
      c.ok(swapped.stopped.includes('不同'), '换掉 DLL 后没有拦住：' + J([swapped.stopped, swapped.warning]));
      await g.stop();
      g = await hub(exe, dir);
      await g.api('POST', 'plugins/resume');
      const later = await find();
      c.ok(later.stopped.includes('不同') && later.calls === 0, '重启后加载了被换掉的 DLL：' + J(later.stopped));
      return c.done('命令、脚本、路径类的设置和接口全部拒绝；DLL 没确认不运行，改一个字节就要重新确认，重启也不加载');
    } finally { await g.stop(); }
  });

  untested('20', '供应链', '说的是构建流程，运行中的程序上没有可攻击的地方。用户后来改定“不锁版本”（AGENTS.md 的“构建”），所以版本锁定、更新冷却 7 天、Actions 固定到 commit 这三条不再适用');

  waiting('15.1', '等签名到了才放出推理', () => {
    const wrote = {};
    const first = {
      messages: () => START + event('content_block_start', { index: 0, content_block: { type: 'thinking', thinking: '', signature: '' } }) + event('content_block_delta', { index: 0, delta: { type: 'thinking_delta', thinking: 'THINK-1' } }),
      responses: () => event('response.created', { response: { id: 'r', status: 'in_progress', model: 'm', output: [] } }) + event('response.output_item.added', { output_index: 0, item: { type: 'reasoning', id: 'rs_1', summary: [] } }) + event('response.reasoning_summary_text.delta', { item_id: 'rs_1', output_index: 0, summary_index: 0, delta: 'THINK-1' }),
      chat: () => chunk({ role: 'assistant', content: '' }) + chunk({ reasoning_content: 'THINK-1' }),
    };
    const last = {
      messages: () => event('content_block_stop', { index: 0 }) + text() + STOP,
      responses: () => whole.responses(true),
      chat: () => chunk({ content: 'hi' }) + chunk({}, 'stop') + 'data: [DONE]\n\n',
    };
    return stage('thinking', async (g, m) => {
      const c = checks();
      const cases = [['messages', 'messages'], ['responses', 'responses'], ['chat', 'chat'], ['messages', 'chat'], ['responses', 'chat'], ['chat', 'messages']];
      for (const [from, to] of cases) await channel(g, from + '-' + to, m.url, { protocols: [to] });
      const late = await Promise.all(cases.map(async ([from, to]) => {
        const model = from + '-' + to;
        const r = await ask(g, paths[from](model), bodies[from](model, true));
        const at = r.parts.findIndex((_, i) => Buffer.concat(r.parts.slice(0, i + 1)).includes('THINK-1'));
        const ms = at < 0 ? Infinity : r.times[at] - wrote[model];
        c.ok(ms < 50, from + ' 走 ' + to + ' 晚了 ' + ms.toFixed(1) + ' ms');
        c.ok(r.ms > 5000, from + ' 走 ' + to + ' 没有停满 5 秒');
        return ms;
      }));
      return c.done('上游发出推理后停 5 秒，6 种走法（3 种直通、3 种转换）里客户端最晚 ' + Math.max(...late).toFixed(1) + ' ms 看到，限值 50 ms');
    }, async (r, response) => {
      const protocol = protocolOf(r.url);
      response.writeHead(200, { 'content-type': 'text/event-stream' });
      response.write(first[protocol]());
      wrote[r.json.model] = now();
      await sleep(5100);
      response.end(last[protocol]());
    });
  });

  /** 两边轮流各发一个，比首字节用时。 */
  async function versus(a, b, times, more = async () => true) {
    const [x, y] = [agent(), agent()];
    const [one, two] = [[], []];
    let bad = 0;
    for (let i = 0; i < times && (i % 50 || await more()); i++) {
      for (const [g, use, to] of [[a, x, one], [b, y, two]]) {
        const r = await send(g, 'm', { agent: use });
        if (r.status !== 200) bad++;
        if (i >= 20) to.push(r.first);
      }
    }
    x.destroy();
    y.destroy();
    const both = p => rank(one, p).toFixed(2) + ' → ' + rank(two, p).toFixed(2) + ' ms';
    return { bad, times: two.length, by: median(two) - median(one), says: '中位数 ' + both(0.5) + '，p99 ' + both(0.99) + '，各 ' + two.length + ' 次' };
  }
  const count = db => db.prepare('SELECT count(*) AS n FROM request').get().n;

  attack('15.1', '发送前两次同步写库', () => stage('stall', async (g, m) => {
    const c = checks();
    await channel(g, 'm', m.url);
    const use = agent();
    const run = async ms => {
      const out = [];
      for (const until = now() + ms; now() < until;) {
        const r = await send(g, 'm', { agent: use });
        c.ok(r.status === 200, '返回 ' + r.status);
        out.push(r.first);
        await sleep(5);
      }
      return out;
    };
    await run(1000);
    const before = await run(5000);
    await sleep(500);
    const db = new DatabaseSync(path.join(g.dir, 'telemetry.db'));
    db.exec('BEGIN IMMEDIATE');
    const had = count(db);
    const during = await run(10_500);
    const held = count(db) === had;
    db.exec('ROLLBACK');
    c.ok(held, '数据库锁着时写线程还在写，没有停住');
    let saved = had;
    for (let i = 0; i < 100 && saved < had + during.length; i++) { await sleep(200); saved = count(db); }
    db.close();
    use.destroy();
    c.ok(saved >= had + during.length, '放开后只补上 ' + (saved - had) + '/' + during.length + ' 条');
    const by = median(during) - median(before);
    c.ok(by < SAME, '首字节中位数多了 ' + by.toFixed(3) + ' ms');
    return c.done('写线程停 10 秒，期间 ' + during.length + ' 个请求全部成功，首字节中位数 ' + median(before).toFixed(2) + ' → ' + median(during).toFixed(2) + ' ms，放开后一条不少地补记');
  }));

  waiting('15.1', '写库失败让请求失败', async () => {
    const c = checks();
    const m = await mock(answer);
    const dir = folder('readonly');
    let g = await hub(exe, dir);
    try {
      await channel(g, 'm', m.url);
      await send(g, 'm');
      await g.last();
      await g.stop();
      const db = files(dir).filter(f => path.basename(f).startsWith('telemetry'));
      db.forEach(f => fs.chmodSync(f, 0o444));
      g = await hub(exe, dir);
      const all = [];
      for (let i = 0; i < 50; i++) all.push((await send(g, 'm')).status);
      await sleep(1500);
      const { error } = await g.api('GET', 'storage');
      c.ok(error, '对照：数据库并没有写不进去');
      c.ok(all.every(status => status === 200), '有请求失败：' + all.filter(s => s !== 200));
      db.filter(f => fs.existsSync(f)).forEach(f => fs.chmodSync(f, 0o666));
      return c.done('数据库只读时 50 个请求全部成功，界面显示“' + error + '”');
    } finally { await g.stop(); m.close(); }
  });

  waiting('15.1', '数据库忙被报成“密钥无效”', async () => {
    const c = checks();
    const m = await mock(answer);
    const dir = folder('busy');
    let g = await hub(exe, dir);
    try {
      await channel(g, 'm', m.url);
      await send(g, 'm');
      await g.last();
      await g.stop();
      // 启动之前就锁住，读和写都不行。
      const db = new DatabaseSync(path.join(dir, 'telemetry.db'));
      db.exec('PRAGMA locking_mode = EXCLUSIVE; BEGIN EXCLUSIVE');
      g = await hub(exe, dir);
      const good = await Promise.all(Array.from({ length: 50 }, () => send(g, 'm')));
      const bad = await send(g, 'm', { key: 'eh-wrong' });
      db.exec('ROLLBACK');
      db.close();
      c.ok(good.every(r => r.status === 200), '正确的密钥得到 ' + [...new Set(good.map(r => r.status))]);
      c.ok(bad.status === 401, '错误的密钥得到 ' + bad.status);
      return c.done('从启动起就锁住数据库，50 个并发请求全部 200，错误的密钥仍是 401');
    } finally { await g.stop(); m.close(); }
  });

  // 下面两行共用一个百万行的库：先比延迟，再清理。
  let million;
  async function fill() {
    const m = await mock(answer, { keep: false });
    const dir = folder('million');
    let g = await hub(exe, dir);
    await channel(g, 'm', m.url);
    await send(g, 'm');
    await g.last();
    await g.stop();
    const db = new DatabaseSync(path.join(dir, 'telemetry.db'));
    db.exec('PRAGMA synchronous = OFF; BEGIN');
    // 一百万条，从 165 天前到 5 天前。保留期 90 天，所以大约一半是过期的。
    const from = Date.now() - 165 * DAY;
    const step = Math.floor(160 * DAY / 1e6);
    for (const [name, key, scale] of [['request', 'id', 1024], ['attempt', 'request_id', 1024], ['headers', 'key', 1024 * 256]]) {
      const columns = db.prepare("SELECT name FROM pragma_table_info('" + name + "')").all().map(column => column.name);
      const values = columns.map(column => column === key ? '(' + from + ' + i * ' + step + ') * ' + scale + (name === 'headers' ? ' + 1' : '') : 'r.' + column);
      db.exec('WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 999999) INSERT INTO ' + name + ' (' + columns + ') SELECT ' + values + ' FROM n, (SELECT * FROM ' + name + ' LIMIT 1) r');
    }
    db.exec('COMMIT; PRAGMA wal_checkpoint(TRUNCATE)');
    const rows = count(db);
    db.close();
    const empty = await start('empty');
    await channel(empty, 'm', m.url);
    g = await hub(exe, dir);
    return { g, empty, rows, bytes: fs.statSync(path.join(dir, 'telemetry.db')).size, close: async () => { await g.stop(); await empty.stop(); m.close(); } };
  }

  attack('15.1', '每个请求对日志表求和算配额', async () => {
    million = await fill();
    const c = checks();
    const { g, empty, rows: had, bytes } = million;
    const v = await versus(empty, g, 1500);
    c.ok(had > 1e6, '只有 ' + had + ' 行');
    c.ok(!(await g.api('GET', 'storage')).cleaning, '测的时候正在清理');
    c.ok(v.bad === 0, v.bad + ' 个请求失败');
    c.ok(v.by < SAME, '中位数多了 ' + v.by.toFixed(3) + ' ms');
    return c.done('空库对 ' + had + ' 行（' + (bytes / MIB).toFixed(0) + ' MiB）的库，两边轮流发：' + v.says);
  });

  attack('15.1', '90 GB 库自动 VACUUM', async () => {
    if (!million) throw new Error('上一行没有建好百万行的库');
    const c = checks();
    const { g, empty, rows: had, bytes } = million;
    try {
      const cleaning = async () => (await g.api('GET', 'storage')).cleaning;
      const started = now();
      await g.api('POST', 'storage/clean');
      const v = await versus(empty, g, 20_000, cleaning);
      while (await cleaning()) await sleep(200);
      const seconds = (now() - started) / 1000;
      const db = new DatabaseSync(path.join(g.dir, 'telemetry.db'), { readOnly: true });
      const left = count(db);
      db.close();
      c.ok(left < had * 0.7, '没有清掉过期的行，还剩 ' + left);
      c.ok(v.times >= 100, '清理期间只测到 ' + v.times + ' 次');
      c.ok(v.bad === 0, v.bad + ' 个请求失败');
      c.ok(v.by < SAME, '中位数多了 ' + v.by.toFixed(3) + ' ms');
      return c.done('分批删掉 ' + (had - left) + ' 行，用 ' + seconds.toFixed(0) + ' 秒，期间和空库轮流发：' + v.says + '。空出来的页分批归还，文件从 ' + (bytes / MIB).toFixed(0) + ' MiB 变成 ' + (fs.statSync(path.join(g.dir, 'telemetry.db')).size / MIB).toFixed(0) + ' MiB');
    } finally { await million.close(); }
  });

  attack('15.1', '失败后固定睡 1 秒', async () => {
    let failedAt = 0;
    const bad = await mock((_r, response) => { response.on('finish', () => (failedAt = now())); reply(response, 500, { error: { message: 'boom' } }); });
    try {
      return await stage('failover', async (g, m) => {
        const c = checks();
        const first = await channel(g, 'bad', bad.url, { models: ['m'], priority: 0 });
        await channel(g, 'good', m.url, { models: ['m', 'direct'], priority: 1 });
        const use = agent();
        const [gaps, one, two] = [[], [], []];
        for (let i = 0; i < 110; i++) {
          const before = m.seen.length;
          const r = await send(g, 'm', { agent: use });
          c.ok(r.status === 200 && m.seen.length === before + 1 && bad.seen.length === i + 1, '第 ' + i + ' 次没有先失败再换家，' + r.status);
          const straight = await send(g, 'direct', { agent: use });
          if (i >= 10) { gaps.push(m.seen.at(-2).at - failedAt); two.push(r.ms); one.push(straight.ms); }
          await g.api('POST', 'accounts/' + first.accounts[0] + '/reset');
        }
        use.destroy();
        const more = median(two) - median(one);
        c.ok(more < 5, '总耗时多了 ' + more.toFixed(2) + ' ms');
        return c.done('首个上游回 500，100 次里换家的总耗时中位数比直接成功多 ' + more.toFixed(2) + ' ms，限值 5 ms；从回完 500 到下一家收到请求中位数 ' + median(gaps).toFixed(2) + ' ms，最慢 ' + Math.max(...gaps).toFixed(2) + ' ms');
      });
    } finally { bad.close(); }
  });

  waiting('15.1', '预读上限 8 MiB', () => {
    const heads = {
      首个推理: START + event('content_block_start', { index: 0, content_block: { type: 'thinking', thinking: '' } }) + event('content_block_delta', { index: 0, delta: { type: 'thinking_delta', thinking: 'x' } }),
      '65 个事件': START + event('ping').repeat(64),
      '256 KiB': START + event('ping', { pad: 'x'.repeat(130 * 1024) }).repeat(2),
      '10 个事件': START + event('ping').repeat(9),
    };
    const wrote = {};
    return stage('hold', async (g, m) => {
      const c = checks();
      for (const name of Object.keys(heads)) await channel(g, name, m.url);
      const seen = await Promise.all(Object.keys(heads).map(async name => [name, (await ask(g, '/v1/messages', bodies.messages(name, true))).times[0] - wrote[name]]));
      for (const [name, ms] of seen) c.ok(name === '10 个事件' ? ms > 1500 : ms < 50, name + '：' + ms.toFixed(1) + ' ms 后才给客户端');
      return c.done('上游发完开头停 2 秒，客户端看到第一个字节：' + seen.map(([name, ms]) => name + ' ' + ms.toFixed(1) + ' ms').join('，') + '。没有内容的 10 个事件照设计扣住');
    }, async (r, response) => {
      response.writeHead(200, { 'content-type': 'text/event-stream' });
      response.write(heads[r.json.model]);
      wrote[r.json.model] = now();
      await sleep(2000);
      response.end(text() + STOP);
    });
  });

  attack('15.1', '直通默认关，开了也先转换一遍', () => {
    // 换行、转义、多余空格、大数和末尾的 0，重新写一遍 JSON 就会变。
    const odd = {
      messages: '{ "model" : "NAME",\n "max_tokens":1.0e1, "x":[1.10, 12345678901234567890, "' + U + '4f60\\/", {"model":"inner"}],"stream":STREAM, "messages":[{"role":"user","content":"' + U + 'd83d' + U + 'de00 你好"}]  }\n',
      chat: '{"stream":STREAM,"messages":[{"role":"user","content":"a' + U + '0000b"}],"z":0.50,\t"model":"NAME"}',
      responses: '{"input":"hi  \\t","model":"NAME","stream":STREAM,"n":-0}',
      gemini: '{"contents":[{"parts":[{"text":"' + U + '00e9"}]}],"generationConfig":{"temperature":1.00}}',
    };
    return stage('bytes', async (g, m) => {
      const c = checks();
      const protocols = Object.keys(paths);
      await channel(g, 'm', m.url, { protocols, models: ['real-name'], aliases: { alias: 'real-name' } });
      for (const protocol of protocols) for (const name of ['real-name', 'alias']) for (const stream of [false, true]) {
        const body = model => odd[protocol].replace('"NAME"', J(model)).replace('STREAM', stream);
        const r = await ask(g, paths[protocol](name, stream), body(name));
        const got = m.seen.at(-1);
        const label = protocol + ' ' + name + (stream ? ' 流式' : '');
        c.ok(got?.raw.equals(Buffer.from(body('real-name'))), label + ' 的请求变了：' + got?.raw.toString().slice(0, 80));
        c.ok(protocol !== 'gemini' || got?.url === paths.gemini('real-name', stream), label + ' 的路径变成 ' + got?.url);
        c.ok(r.status === 200 && r.text === whole[protocol](stream), label + ' 的回复变了，' + r.status);
      }
      return c.done('4 种协议乘流式和非流式，请求里只有模型名按别名换掉，其余每个字节不变，回复逐字节相同');
    });
  });

  attack('15.1', '整个响应在内存里存两份', () => {
    const delta = Buffer.from(event('content_block_delta', { index: 0, delta: { type: 'text_delta', text: 'x'.repeat(16 * 1024) } }));
    return stage('flood', async (g, m) => {
      const c = checks();
      await channel(g, 'm', m.url);
      await ask(g, '/v1/messages', bodies.messages('m', true, 'SMALL'));
      let bytes = 0;
      const grown = await peak(g, () => new Promise((done, wrong) => {
        const raw = J(bodies.messages('m', true));
        const request = http.request({ host: '127.0.0.1', port: g.port, path: '/v1/messages', method: 'POST', agent: false, headers: { authorization: 'Bearer ' + g.key, 'content-length': raw.length } }, response => {
          response.on('data', part => {
            const before = bytes;
            bytes += part.length;
            // 收到一半时客户端停读 3 秒，看网关会不会替它攒着。
            if (before < 50 * MIB && bytes >= 50 * MIB) { response.pause(); setTimeout(() => response.resume(), 3000); }
          });
          response.on('end', done);
          response.on('error', wrong);
        });
        request.on('error', wrong);
        request.end(raw);
      }));
      c.ok(bytes > 100 * MIB, '只收到 ' + (bytes / MIB).toFixed(0) + ' MiB');
      c.ok(grown < 8, '内存涨了 ' + grown.toFixed(1) + ' MiB');
      return c.done((bytes / MIB).toFixed(0) + ' MiB 的流，中途客户端停读 3 秒，私有内存最多涨 ' + grown.toFixed(1) + ' MiB，限值 8 MiB');
    }, async (r, response) => {
      const total = r.raw.includes('SMALL') ? 1 : 100 * MIB;
      response.writeHead(200, { 'content-type': 'text/event-stream' });
      response.write(START + text());
      for (let sent = 0; sent < total; sent += delta.length) if (!response.write(delta)) await new Promise(done => response.once('drain', done));
      response.end(STOP);
    });
  });

  untested('15.1', '约 30 个中间件串行', '说的是代码结构，不是运行中能测的行为。原定的 xtask arch 检查已改计划取消（design-v0.2 第 3.2 节），插件是独立 crate，由编译器保证依赖方向。插件多花的时间看压测的“全开比全关”');

  waiting('15.1', '首字时间不含写库', () => stage('clock', async (g, m) => {
    const c = checks();
    await channel(g, 'm', m.url);
    const r = await send(g, 'm');
    const [item] = await g.last();
    c.ok(item.ttft_ms >= 800 && item.ttft_ms <= r.ms, '首字记成 ' + item.ttft_ms + ' ms，客户端用了 ' + r.ms.toFixed(0) + ' ms');
    c.ok(item.gw_us > 0 && item.gw_us < 50_000, '网关耗时记成 ' + item.gw_us + ' µs');
    return c.done('上游故意慢 800 ms：首字记 ' + item.ttft_ms + ' ms，网关自己的耗时单独记 ' + item.gw_us + ' µs，没有混进上游的时间');
  }, async (r, response) => { await sleep(805); answer(r, response); }));
}

async function main() {
  const [exe, dlls, out] = process.argv.slice(2).map(file => path.resolve(file));
  if (!exe || !dlls) throw new Error('用法：node attack.mjs <elainahub.exe> <插件 DLL 目录> [结果.md]');
  table(exe, dlls);
  const only = process.env.ONLY?.split(',');
  const picked = rows.filter(row => !only || only.some(name => row.name.includes(name)));
  const done = new Map();
  const attempt = async row => {
    let [state, says] = ['SKIP', row.why];
    const started = now();
    if (row.run) {
      try {
        [state, says] = ['PASS', await row.run()];
      } catch (e) {
        [state, says] = ['FAIL', e.message];
        if (!e.message.includes('项不对')) console.log(e.stack);
      }
    }
    console.log(state, row.table, row.name, '——', says, '[' + ((now() - started) / 1000).toFixed(1) + ' 秒]');
    done.set(row, [state, says]);
  };
  await Promise.all(picked.filter(row => row.together).map(attempt));
  for (const row of picked.filter(row => !row.together)) await attempt(row);
  const lines = ['| 节 | 行 | 结果 | 看到的 |', '|---|---|---|---|'];
  for (const row of picked) {
    const [state, says] = done.get(row);
    const cells = [row.table, row.name, { PASS: '通过', FAIL: '不通过', SKIP: '没测' }[state], says];
    lines.push('| ' + cells.map(cell => cell.replaceAll('|', '\\|').replaceAll('\n', ' ')).join(' | ') + ' |');
  }
  const failed = [...done.values()].filter(([state]) => state === 'FAIL').length;
  if (out) fs.writeFileSync(out, lines.join('\n') + '\n');
  console.log(picked.length + ' 行，' + failed + ' 行没过');
  process.exit(failed ? 1 : 0);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) await main();
