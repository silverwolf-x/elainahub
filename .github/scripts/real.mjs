// 真客户端对着网关做完一次工具对话：先走原生协议的渠道，再走只会 Chat 的渠道（translate 转换）。
// 上游是这里的假服务：第一次要求运行 echo，看到结果后回一句话。只在 GitHub Actions 上跑。
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';

const [exe] = process.argv.slice(2).map(file => path.resolve(file));
const root = path.join(process.env.RUNNER_TEMP, 'real');
const MARK = 'tool-ok';
const LIMIT = 180_000;
let failed = 0;

function check(name, good, detail = '') {
  if (!good) failed++;
  console.log(good ? 'PASS' : 'FAIL', name, detail);
}

function folder(name) {
  const dir = path.join(root, name);
  fs.mkdirSync(dir, { recursive: true });
  return dir;
}

const usage = { input_tokens: 10, output_tokens: 3 };
const args = name => JSON.stringify(name === 'exec_command' ? { cmd: 'echo ' + MARK } : name === 'shell' ? { command: ['cmd', '/c', 'echo ' + MARK] } : { command: 'echo ' + MARK, description: 'say' });

/** 每种协议的回答：[事件名, 数据] 的列表。`tool` 是要叫的工具名，没有就只说一句话。 */
const replies = {
  messages(model, tool) {
    const block = tool
      ? [{ type: 'tool_use', id: 'toolu_1', name: tool, input: {} }, { type: 'input_json_delta', partial_json: args(tool) }]
      : [{ type: 'text', text: '' }, { type: 'text_delta', text: 'done' }];
    return [
      ['message_start', { message: { id: 'msg_1', type: 'message', role: 'assistant', model, content: [], usage } }],
      ['content_block_start', { index: 0, content_block: block[0] }],
      ['content_block_delta', { index: 0, delta: block[1] }],
      ['content_block_stop', { index: 0 }],
      ['message_delta', { delta: { stop_reason: tool ? 'tool_use' : 'end_turn' }, usage }],
      ['message_stop', {}],
    ].map(([type, data]) => [type, { type, ...data }]);
  },
  responses(model, tool) {
    const item = tool
      ? { type: 'function_call', id: 'fc_1', call_id: 'call_1', name: tool, arguments: args(tool), status: 'completed' }
      : { type: 'message', id: 'msg_1', role: 'assistant', status: 'completed', content: [{ type: 'output_text', text: 'done', annotations: [] }] };
    const response = { id: 'resp_1', object: 'response', status: 'in_progress', model, output: [] };
    return [
      ['response.created', { response }],
      ['response.output_item.added', { output_index: 0, item: tool ? item : { ...item, status: 'in_progress', content: [] } }],
      ...(tool ? [] : [['response.output_text.delta', { item_id: 'msg_1', output_index: 0, content_index: 0, delta: 'done' }]]),
      ['response.output_item.done', { output_index: 0, item }],
      ['response.completed', { response: { ...response, status: 'completed', output: [item], usage: { ...usage, total_tokens: 13 } } }],
    ].map(([type, data]) => [type, { type, ...data }]);
  },
  chat(model, tool) {
    const chunk = (delta, finish_reason = null) => [null, { id: 'chat_1', object: 'chat.completion.chunk', model, choices: [{ index: 0, delta, finish_reason }] }];
    const first = tool ? { role: 'assistant', tool_calls: [{ index: 0, id: 'call_1', type: 'function', function: { name: tool, arguments: args(tool) } }] } : { role: 'assistant', content: 'done' };
    return [chunk(first), chunk({}, tool ? 'tool_calls' : 'stop'), [null, { id: 'chat_1', object: 'chat.completion.chunk', model, choices: [], usage: { prompt_tokens: 10, completion_tokens: 3, total_tokens: 13 } }]];
  },
};

function protocolOf(url) {
  if (url.includes('/count_tokens')) return null;
  return url.includes('/chat/completions') ? 'chat' : url.includes('/responses') ? 'responses' : url.includes('/messages') ? 'messages' : null;
}

async function upstream() {
  const seen = [];
  const server = http.createServer(async (request, response) => {
    const parts = [];
    for await (const part of request) parts.push(part);
    const protocol = protocolOf(request.url);
    if (request.method !== 'POST' || !protocol) {
      response.writeHead(404, { 'content-type': 'application/json' });
      return response.end('{"error":{"message":"not here"}}');
    }
    const body = Buffer.concat(parts).toString();
    const asked = JSON.parse(body);
    seen.push({ protocol, body });
    const names = (asked.tools || []).map(tool => tool.name || tool.function?.name);
    const tool = body.includes('call_1') || body.includes('toolu_1') ? undefined : ['Bash', 'shell_command', 'exec_command', 'shell'].find(name => names.includes(name));
    const events = replies[protocol](asked.model, tool);
    if (!asked.stream) {
      response.writeHead(400, { 'content-type': 'application/json' });
      return response.end('{"error":{"message":"this mock only streams"}}');
    }
    response.writeHead(200, { 'content-type': 'text/event-stream' });
    for (const [name, data] of events) response.write((name ? 'event: ' + name + '\n' : '') + 'data: ' + JSON.stringify(data) + '\n\n');
    response.end(protocol === 'chat' ? 'data: [DONE]\n\n' : undefined);
  });
  await new Promise(ready => server.listen(0, '127.0.0.1', ready));
  return { seen, url: 'http://127.0.0.1:' + server.address().port, close: () => { server.closeAllConnections(); server.close(); } };
}

async function gateway(data) {
  const child = spawn(exe, ['--headless', '--data', data], { env: { ...process.env, ELAINA_LISTEN: '127.0.0.1:0' }, stdio: ['ignore', 'pipe', 'inherit'] });
  const [, base, token] = await new Promise((ready, wrong) => {
    let text = '';
    child.stdout.on('data', part => {
      text += part;
      const found = text.match(/(http:\S+)\/#t=(\S+)/);
      if (found) ready(found);
    });
    child.on('exit', code => wrong(new Error('网关退出了：' + code)));
  });
  console.log('::add-mask::' + token);
  const api = async (method, where, body) => {
    const answer = await fetch(base + '/api/' + where, { method, headers: { 'x-elaina-admin': token }, body: body && JSON.stringify(body) });
    const value = await answer.json();
    if (!answer.ok) throw new Error(where + ' ' + answer.status + ' ' + JSON.stringify(value));
    return value;
  };
  return { base, api, stop: () => new Promise(done => { child.removeAllListeners('exit'); child.on('exit', done); child.kill(); }) };
}

/** 跑一个命令行工具，返回退出码和全部输出。超时只结束它自己这一棵进程树。 */
function run(command, name, env) {
  return new Promise(done => {
    const child = spawn(command, { shell: true, cwd: folder('work-' + name), env: { ...process.env, ...env }, stdio: ['ignore', 'pipe', 'pipe'] });
    let text = '';
    child.stdout.on('data', part => (text += part));
    child.stderr.on('data', part => (text += part));
    const timer = setTimeout(() => {
      text += '\n超时';
      spawnSync('taskkill', ['/T', '/F', '/PID', String(child.pid)], { stdio: 'inherit' });
    }, LIMIT);
    child.on('exit', code => {
      clearTimeout(timer);
      done({ code, text });
    });
  });
}

const clients = {
  claude: { protocol: 'messages', model: 'claude-sonnet-4-5' },
  codex: { protocol: 'responses', model: 'mock-model' },
};

function start(client, name, base, key) {
  const home = folder('home-' + name);
  if (client === 'claude') {
    const env = { CLAUDE_CONFIG_DIR: home, ANTHROPIC_BASE_URL: base, ANTHROPIC_AUTH_TOKEN: key, DISABLE_AUTOUPDATER: '1', DISABLE_TELEMETRY: '1' };
    return run('claude -p "run echo" --model ' + clients.claude.model + ' --allowedTools Bash', name, env);
  }
  fs.writeFileSync(path.join(home, 'config.toml'), [
    'model = "' + clients.codex.model + '"', 'model_provider = "hub"', 'approval_policy = "never"', 'sandbox_mode = "danger-full-access"',
    '[model_providers.hub]', 'name = "hub"', 'base_url = "' + base + '/v1"', 'wire_api = "responses"', 'env_key = "HUB_KEY"', '',
  ].join('\n'));
  return run('codex exec --skip-git-repo-check "run echo"', name, { CODEX_HOME: home, HUB_KEY: key });
}

for (const tool of ['claude', 'codex']) console.log(tool, spawnSync(tool + ' --version', { shell: true, encoding: 'utf8' }).stdout.trim());

for (const [kind, protocols] of [['native', ['messages', 'responses']], ['chat-only', ['chat']]]) {
  const mock = await upstream();
  const hub = await gateway(folder('data-' + kind));
  const prefix = mock.url + '/v1';
  await hub.api('POST', 'upstreams', {
    name: kind, base_url: prefix, key: 'mock-upstream-key',
    discovery: {
      base_url: prefix, vendor: 'other', models: Object.values(clients).map(c => c.model), quota: [], hidden_tokens: null, latency_ms: null, checked_at_ms: 0,
      endpoints: protocols.map(protocol => ({ protocol, status: 'yes', prefix, reason: 'mock' })),
    },
  });
  const { key } = await hub.api('GET', 'clients/default/key');
  console.log('::add-mask::' + key);
  for (const [client, { protocol }] of Object.entries(clients)) {
    const name = client + '-' + kind;
    const from = mock.seen.length;
    const { code, text } = await start(client, name, hub.base, key);
    const mine = mock.seen.slice(from);
    const wanted = kind === 'native' ? protocol : 'chat';
    const back = mine.some(call => /call_1|toolu_1/.test(call.body) && call.body.includes(MARK));
    const good = code === 0 && back && mine.every(call => call.protocol === wanted);
    check(name + ' 做完一次工具对话', good, `退出码 ${code}，上游收到 ${mine.map(call => call.protocol).join(' ')}`);
    if (!good) console.log(text.slice(-6000));
  }
  await new Promise(later => setTimeout(later, 1000));
  const { items } = await hub.api('GET', 'requests?limit=50');
  check(kind + ' 日志里没有失败', items.length > 0 && items.every(item => item.outcome === 0), items.map(item => [item.protocol, item.status, item.outcome, item.error].filter(v => v != null && v !== '').join('/')).join(' '));
  await hub.stop();
  mock.close();
}
process.exit(failed ? 1 : 0);
