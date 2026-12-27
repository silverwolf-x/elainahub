// 浸泡：全部不花钱的插件打开，混合流量跑 60 分钟，看内存、句柄和线程会不会一直涨。
// 用法：node soak.mjs run <elainahub.exe> <外部插件目录> <输出目录> [分钟，默认 60]
//       node soak.mjs size <elainahub.exe> <外部插件目录> <输出目录>   （体积、冷启动、空闲和突发后的内存，全关对全开）
//
// 判定规则，先写好再跑，跑完不改：
//   每 30 秒取一个样。只看最后三分之二（60 分钟就是最后 40 分钟），前面算预热。
//   斜率用 Theil-Sen：所有样本两两连线，取斜率的中位数，偶尔的尖峰不影响它。
//   同时满足两条才算“在涨”：
//   1. 斜率的 95% 置信下限大于 0，也就是涨的方向是真的；
//   2. 斜率乘以这段时长，超过：私有内存 2 MiB，句柄 10 个，线程 2 个。
//   私有内存这条线折合每个请求约 17 字节（每秒 50 个，40 分钟 12 万个），每天 72 MiB。比它慢的泄漏这次看不出来。
//   另外，任何一个请求得到意料之外的结果、网关中途退出、日志有丢弃或写失败、插件出错或停用，都算不通过。
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { MIB, START, STOP, answer, ask, bodies, channel, chunk, event, files, folder, hub, median, mock, now, paths, protocolOf, rank, reply, sleep, text, watch } from './attack.mjs';

// 这三个只有点了按钮才发请求，一发就花钱。sample 是给写插件的人看的，不随包发布。
const LEFT_OUT = ['ft-anchor', 'codex-guard', 'replay', 'sample'];
const EVERY = 30_000;
const PER_SECOND = 50;
const WORKERS = 16;
const LIMITS = { bytes: 2 * MIB, handles: 10, threads: 2 };

/** 打开或关掉所有不花钱的插件，返回开着的有几个。 */
async function plugins(g, on) {
  const { items } = await g.api('GET', 'plugins');
  for (const { id, sha256 } of items) {
    const use = on && !LEFT_OUT.includes(id);
    const { stopped } = await g.api('POST', 'plugins/' + id + '/' + (use ? 'enable' : 'disable'), use ? { sha256 } : {});
    if (use && stopped) throw new Error('插件 ' + id + ' 没有运行：' + stopped);
  }
  // 上限给得很高，只为让预算插件真的去数。
  if (on) await g.set({ 'feature.ft-key-budget.day_requests': { default: 1_000_000_000 }, 'feature.ft-affinity.minutes': 5 });
  return (await g.api('GET', 'plugins')).items.filter(p => p.enabled).length;
}

function prepare(name, dlls) {
  const dir = folder(name);
  for (const file of fs.readdirSync(dlls).filter(f => f.endsWith('.dll'))) fs.copyFileSync(path.join(dlls, file), path.join(dir, 'plugins', file));
  return dir;
}

/** 斜率（每毫秒）和它 95% 置信区间的下限。时间 O(n² log n)，n 不过几百。 */
export function slope(points) {
  const n = points.length;
  const all = points.flatMap(([x, y], i) => points.slice(i + 1).map(([x2, y2]) => (y2 - y) / (x2 - x))).sort((a, b) => a - b);
  const spread = 1.96 * Math.sqrt(n * (n - 1) * (2 * n + 5) / 18);
  return { mid: all[all.length >> 1], low: all[Math.max(0, Math.floor((all.length - spread) / 2))] };
}

/** 按文件开头的规则判定。 */
export function judge(samples) {
  const end = samples.at(-1).at;
  const from = samples[0].at + (end - samples[0].at) / 3;
  const late = samples.filter(s => s.at >= from);
  return Object.entries(LIMITS).map(([field, limit]) => {
    const { mid, low } = slope(late.map(s => [s.at, s[field]]));
    const grew = mid * (end - from);
    return { field, limit, grew, low: low * (end - from), grows: low > 0 && grew > limit, first: median(late.slice(0, 10).map(s => s[field])), last: median(late.slice(-10).map(s => s[field])), count: late.length };
  });
}

const cut = { messages: () => START + text('half'), chat: () => chunk({ role: 'assistant', content: 'half' }), responses: () => event('response.created', { response: { id: 'r', status: 'in_progress', model: 'm', output: [] } }) + event('response.output_text.delta', { item_id: 'msg_1', output_index: 0, content_index: 0, delta: 'half' }), gemini: () => 'data: ' + JSON.stringify({ candidates: [{ content: { parts: [{ text: 'half' }] } }] }) + '\n\n' };

async function upstream(r, response) {
  const model = r.json.model ?? r.url.match(/models\/([^:]+)/)?.[1];
  const protocol = protocolOf(r.url);
  const sse = { 'content-type': 'text/event-stream' };
  const broken = (status, headers) => reply(response, status, { error: { type: 'x', message: 'mock ' + status } }, headers);
  if (model === 'refused') return broken(400);
  if (model === 'down') return broken(500);
  if (model === 'empty') return reply(response, 200, { id: 'm', type: 'message', role: 'assistant', model, content: [], stop_reason: 'end_turn', usage: { input_tokens: 1, output_tokens: 0 } });
  if (model === 'keys') {
    // 三把密钥轮流坏，每把坏 20 秒，一半时候限流，一半时候出错。
    const turn = Math.floor(Date.now() / 20_000);
    const key = r.headers['x-api-key'] ?? '';
    if (key.endsWith(String(turn % 3))) return turn % 2 ? broken(429, { 'retry-after': '1' }) : broken(500);
  }
  if (model === 'cut' || model === 'left') {
    response.writeHead(200, sse);
    response.write(cut[protocol]());
    await sleep(100);
    if (model === 'cut') return response.destroy();
    return response.end(protocol === 'messages' ? STOP : '');
  }
  answer(r, response);
}

const FOUR = Object.keys(paths);
const pick = all => all[Math.floor(Math.random() * all.length)];
/** 流量的种类：占几份、怎么发、什么样的结果算对。 */
const KINDS = {
  直通: { parts: 50, make: () => [pick(FOUR), 'native', Math.random() < 0.6], good: r => r.status === 200 && !r.error },
  转换: { parts: 20, make: () => [...pick([['messages', 'chat-only'], ['responses', 'chat-only'], ['chat', 'messages-only']]), Math.random() < 0.6], good: r => r.status === 200 && !r.error },
  密钥故障转移: { parts: 10, make: () => ['messages', 'keys', false], good: r => r.status === 200 || r.status === 429 || r.status === 500 },
  客户端中途断开: { parts: 5, make: () => [pick(FOUR), 'left', true], until: seen => seen.includes('half'), good: r => r.status === 200 && r.error === '自己断开' },
  上游中途断开: { parts: 5, make: () => [pick(FOUR), 'cut', true], good: r => r.status === 200 && r.text.includes('half') },
  上游报错: { parts: 4, make: () => ['messages', pick(['refused', 'down']), false], good: r => r.status >= 400 },
  空回复: { parts: 2, make: () => ['messages', 'empty', false], good: r => r.status === 200 },
  没有的模型: { parts: 2, make: () => ['chat', 'nobody', false], good: r => r.status === 404 },
  密钥不对: { parts: 1, make: () => ['chat', 'native', false], key: 'eh-wrong', good: r => r.status === 401 },
  大正文: { parts: 1, make: () => ['messages', 'native', false], say: 'x'.repeat(MIB), good: r => r.status === 200 },
};
const LOTS = Object.entries(KINDS).flatMap(([name, kind]) => Array(kind.parts).fill(name));

async function run(exe, dlls, out, minutes) {
  const m = await mock(upstream, { keep: false });
  const g = await hub(exe, prepare('soak', dlls));
  let gone = false;
  const channels = { native: { protocols: FOUR, models: ['native', 'left', 'cut'], keys: 'sk-up-a\nsk-up-b' }, 'chat-only': { protocols: ['chat'] }, 'messages-only': { protocols: ['messages'] }, keys: { keys: 'sk-up-key-0\nsk-up-key-1\nsk-up-key-2' }, refused: {}, down: {}, empty: { keys: 'sk-up-a\nsk-up-b' } };
  for (const [name, options] of Object.entries(channels)) await channel(g, name, m.url, options);
  const running = await plugins(g, true);
  console.log('插件开着 ' + running + ' 个，没开：' + LEFT_OUT.join('、'));

  // 像有一个窗口开着：连着实时接口，每 30 秒看一遍各页。
  let events = 0;
  const live = http.get({ host: '127.0.0.1', port: g.port, path: '/api/live', headers: { 'x-elaina-admin': g.token } }, r => r.on('data', () => events++).on('error', () => {}));
  live.on('error', () => {});

  const tally = {};
  const surprises = [];
  const started = now();
  const until = started + minutes * 60_000;
  const agents = new http.Agent({ keepAlive: true, maxSockets: WORKERS });
  const worker = async at => {
    await sleep(at * 1000 / PER_SECOND);
    for (let n = 0; now() < until && !gone; n++) {
      const next = now() + WORKERS * 1000 / PER_SECOND;
      const name = pick(LOTS);
      const kind = KINDS[name];
      const [protocol, model, stream] = kind.make();
      // 每 20 个请求换一个会话，会话表要靠过期来保持大小。
      const headers = { 'x-claude-code-session-id': 'soak-' + at + '-' + Math.floor(n / 20), 'user-agent': 'claude-cli/2.0.0 (external, cli)' };
      const r = await ask(g, paths[protocol](model, stream), bodies[protocol](model, stream, kind.say), { headers, agent: kind.until ? false : agents, until: kind.until, ...(kind.key && { key: kind.key }) });
      const key = name + ' ' + r.status;
      tally[key] = (tally[key] ?? 0) + 1;
      if (!kind.good(r)) surprises.push([Math.round((now() - started) / 1000) + 's', name, protocol, model, stream, r.status, r.error, r.text.slice(0, 200)].join(' '));
      await sleep(Math.max(0, next - now()));
    }
  };
  const window = async () => {
    while (now() < until && !gone) {
      for (const page of ['state', 'plugins', 'usage', 'compare', 'requests?limit=50']) {
        const r = await g.call('GET', '/api/' + page);
        if (r.status !== 200) surprises.push('界面 ' + page + ' ' + r.status + ' ' + r.error);
      }
      await sleep(EVERY);
    }
  };
  const w = await watch(g.pid, EVERY, s => {
    const total = Object.values(tally).reduce((a, b) => a + b, 0);
    console.log([((s.at - started) / 60_000).toFixed(1) + ' 分', '私有 ' + (s.bytes / MIB).toFixed(2) + ' MiB', '工作集 ' + (s.working / MIB).toFixed(1), '句柄 ' + s.handles, '线程 ' + s.threads, 'CPU ' + (s.cpuMs / 1000).toFixed(1) + ' 秒', '请求 ' + total, '意外 ' + surprises.length].join('  '));
  });
  watchExit(g, () => (gone = true));
  await Promise.all([window(), ...Array.from({ length: WORKERS }, (_, at) => worker(at))]);
  await w.stop();

  const problems = [];
  if (gone) problems.push('网关中途退出');
  const samples = w.samples.filter(s => s.at <= until);
  fs.writeFileSync(path.join(out, 'soak.csv'), 'seconds,private_bytes,working_set,handles,threads,cpu_ms\n' + samples.map(s => [((s.at - started) / 1000).toFixed(0), s.bytes, s.working, s.handles, s.threads, s.cpuMs].join()).join('\n') + '\n');
  const total = Object.values(tally).reduce((a, b) => a + b, 0);
  const lines = ['## 浸泡 ' + minutes + ' 分钟', '', '插件开着 ' + running + ' 个。' + total + ' 个请求，每秒 ' + (total / minutes / 60).toFixed(1) + ' 个，网关共用 CPU ' + (samples.at(-1).cpuMs / 1000).toFixed(0) + ' 秒。', ''];
  if (samples.length < 6) problems.push('只有 ' + samples.length + ' 个样本，判不了');
  else {
    lines.push('| 项 | 这段开头 | 这段结尾 | 按斜率涨了 | 95% 下限 | 限值 | 在涨吗 |', '|---|---|---|---|---|---|---|');
    for (const j of judge(samples)) {
      const [name, show] = { bytes: ['私有内存 MiB', v => (v / MIB).toFixed(2)], handles: ['句柄', v => v.toFixed(1)], threads: ['线程', v => v.toFixed(1)] }[j.field];
      lines.push('| ' + [name, show(j.first), show(j.last), show(j.grew), show(j.low), show(j.limit), j.grows ? '在涨' : '没有'].join(' | ') + ' |');
      if (j.grows) problems.push(name + '在涨');
    }
  }
  if (!gone) {
    await sleep(3000);
    const [storage, state, page] = await Promise.all(['storage', 'state', 'plugins'].map(name => g.api('GET', name)));
    for (const field of ['bodies_lost', 'headers_lost', 'details_lost', 'write_errors', 'parse_errors', 'plugin_errors', 'restarts']) {
      if (storage[field]) problems.push(field + ' = ' + storage[field] + ' ' + storage.last_error);
    }
    for (const p of page.items.filter(p => p.enabled && (p.stopped || p.errors))) problems.push('插件 ' + p.id + ' 出错 ' + p.errors + ' 次：' + (p.stopped || p.last_error));
    if (!events) problems.push('实时接口没有推送');
    const size = files(g.dir).reduce((sum, file) => sum + fs.statSync(file).size, 0);
    lines.push('', '网关自己的耗时：中位数 ' + state.stats.gw_p50_us + ' µs，p99 ' + state.stats.gw_p99_us + ' µs。实时接口推送 ' + events + ' 次。数据目录 ' + (size / MIB).toFixed(0) + ' MiB。', '横幅：' + (state.banners.map(b => b.message_zh).join('；') || '无'));
  }
  if (surprises.length) problems.push(surprises.length + ' 个意料之外的结果');
  lines.push('', '| 流量和状态码 | 次数 |', '|---|---|', ...Object.entries(tally).sort().map(([key, n]) => '| ' + key + ' | ' + n + ' |'), '', problems.length ? '不通过：' + problems.join('；') : '通过');
  fs.writeFileSync(path.join(out, 'surprises.txt'), surprises.join('\n') + '\n');
  if (surprises.length) console.log('意料之外的结果，前 20 个：\n' + surprises.slice(0, 20).join('\n'));
  live.destroy();
  agents.destroy();
  gone = true;
  await g.stop();
  m.close();
  return [lines, problems.length];
}

/** 网关退出时说一声。每 5 秒问一次系统这个编号还在不在。 */
async function watchExit(g, tell) {
  for (;;) {
    await sleep(5000);
    try { process.kill(g.pid, 0); } catch { return tell(); }
  }
}

/** 64 个连接各发 100 个请求。 */
async function burst(g) {
  const agent = new http.Agent({ keepAlive: true, maxSockets: 64 });
  let bad = 0;
  await Promise.all(Array.from({ length: 64 }, async () => { for (let i = 0; i < 100; i++) if ((await ask(g, '/v1/messages', bodies.messages('m', i % 2 === 0), { agent })).status !== 200) bad++; }));
  agent.destroy();
  if (bad) throw new Error('突发里有 ' + bad + ' 个请求失败');
}

async function size(exe, dlls, out) {
  const lines = ['## 体积、启动和内存', '', '| 项 | 全关 | 全开 | 不合格线 | 理想值 |', '|---|---|---|---|---|'];
  const m = await mock(answer, { keep: false });
  // 冷启动一个一个来，这时机器上没有别的网关。
  const both = [];
  for (const on of [false, true]) {
    const dir = prepare('size-' + (on ? 'on' : 'off'), dlls);
    let g = await hub(exe, dir);
    await channel(g, 'm', m.url);
    const running = await plugins(g, on);
    const starts = [];
    for (let i = 0; i < 10; i++) {
      await g.stop();
      g = await hub(exe, dir);
      starts.push(g.startMs);
      // 强杀之后外部插件会暂停，恢复一下，每次都带着插件启动。
      if (on) await g.api('POST', 'plugins/resume');
    }
    await g.stop();
    both.push({ on, dir, running, starts });
  }
  // 内存按进程各算各的，两个网关一起等。只有突发轮流来，免得抢 CPU。
  let turn = Promise.resolve();
  const [off, on] = await Promise.all(both.map(async ({ on, dir, running, starts }) => {
    const g = await hub(exe, dir);
    if (on) await g.api('POST', 'plugins/resume');
    await sleep(15_000);
    const w = await watch(g.pid, 1000);
    await sleep(3000);
    const idle = w.samples.at(-1);
    await (turn = turn.then(() => burst(g)));
    await sleep(60_000);
    const after = w.samples.at(-1);
    await w.stop();
    await g.stop();
    return { running, start: median(starts), slowest: rank(starts, 1), idle, after };
  }));
  m.close();
  const pair = show => show(off) + ' | ' + show(on);
  const mib = v => (v / MIB).toFixed(1) + ' MiB';
  lines.push(
    '| 开着的插件 | ' + pair(x => x.running) + ' | | |',
    '| 启动到可服务，10 次中位数（最慢） | ' + pair(x => x.start.toFixed(0) + ' ms（' + x.slowest.toFixed(0) + '）') + ' | 300 ms | 50 ms |',
    '| 空闲内存，私有（工作集） | ' + pair(x => mib(x.idle.bytes) + '（' + mib(x.idle.working) + '）') + ' | 25 MiB | 12 MiB |',
    '| 突发 6400 个请求后 60 秒，比空闲多，私有 | ' + pair(x => mib(x.after.bytes - x.idle.bytes)) + ' | 15 MiB | 5 MiB |',
    '| 主程序体积（线是 Linux 的） | ' + mib(fs.statSync(exe).size) + ' | 同左 | 20 MB | 12 MB |',
  );
  const failed = [off, on].filter(x => x.start > 300 || x.idle.bytes > 25 * MIB || x.after.bytes - x.idle.bytes > 15 * MIB).length;
  lines.push('', failed ? '有数字过了不合格线' : '都在不合格线以内');
  return [lines, failed];
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  const [mode, ...rest] = process.argv.slice(2);
  const [exe, dlls, out] = rest.map(file => path.resolve(file));
  if (!['run', 'size'].includes(mode) || !out) throw new Error('用法见文件开头');
  fs.mkdirSync(out, { recursive: true });
  const [lines, failed] = mode === 'run' ? await run(exe, dlls, out, Number(rest[3] ?? 60)) : await size(exe, dlls, out);
  fs.writeFileSync(path.join(out, mode + '.md'), lines.join('\n') + '\n');
  console.log(lines.join('\n'));
  process.exit(failed ? 1 : 0);
}
