import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createConnection } from 'node:net';
import { join, resolve } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { downloadBuild, root } from './build.mjs';
import { handle } from './demo/upstream.mjs';
import { seedAccounts } from './demo/accounts.mjs';
import { seedRequests } from './demo/requests.mjs';

const tmp = join(root, 'tmp');
const arg = process.argv[2];
if (!arg || process.argv.length !== 3) {
  console.error('用法 node .github/scripts/demo.mjs <PR 号、运行号或程序目录 | --stop>');
  process.exit(1);
}
if (arg === '--stop') {
  const runs = existsSync(tmp) ? readdirSync(tmp, { withFileTypes: true })
    .filter(entry => entry.isDirectory() && /^demo-run-[a-zA-Z0-9]{6}$/.test(entry.name))
    .map(entry => join(tmp, entry.name)) : [];
  for (const run of runs) writeFileSync(join(run, 'stop'), '');
  for (let i = 0; i < 200 && runs.some(existsSync); i++) await sleep(100);
  if (runs.some(existsSync)) throw new Error('演示进程未在 20 秒内清理完毕');
} else {
  await runDemo();
}

async function runDemo() {
  const started = performance.now();
  mkdirSync(tmp, { recursive: true });
  const run = mkdtempSync(join(tmp, 'demo-run-'));
  const data = join(run, 'data');
  const stop = new AbortController();
  const interrupt = () => stop.abort();
  const monitor = setInterval(() => {
    if (existsSync(join(run, 'stop'))) interrupt();
  }, 100);
  process.on('SIGINT', interrupt);
  process.on('SIGTERM', interrupt);
  const upstream = createServer((req, res) => {
    handle(req, res).catch(error => {
      console.error('假上游', error.message);
      if (res.headersSent) res.destroy(error);
      else { res.writeHead(400); res.end(); }
    });
  });
  let gateway;
  let exited;
  const fail = (name, error) => {
    missing.add(name);
    if (error) console.error(name, error.message);
  };
  const missing = new Set();

  try {
    const build = existsSync(arg) ? resolve(arg) : join(run, 'app');
    if (!existsSync(arg)) {
      if (!/^\d+$/.test(arg)) throw new Error('程序目录不存在 ' + arg);
      await downloadBuild(arg, build);
    }
    const exe = join(build, process.platform === 'win32' ? 'elainahub.exe' : 'elainahub');
    if (!existsSync(exe)) throw new Error('便携版程序不存在 ' + exe);
    upstream.listen(0, '127.0.0.1');
    await once(upstream, 'listening');
    const authority = '127.0.0.1:' + upstream.address().port;
    const F = 'http://' + authority;
    // 网关对站点使用全局代理。这个隧道只允许连接本次假上游。
    upstream.on('connect', (req, socket, head) => {
      if (req.url !== authority) return socket.end('HTTP/1.1 403 Forbidden\r\n\r\n');
      const target = createConnection({ host: '127.0.0.1', port: upstream.address().port });
      const close = () => { socket.destroy(); target.destroy(); };
      socket.on('error', error => { console.error('演示隧道', error.message); close(); });
      target.on('error', error => { console.error('演示隧道', error.message); close(); });
      socket.once('close', close);
      target.once('close', close);
      stop.signal.addEventListener('abort', close, { once: true });
      target.once('close', () => stop.signal.removeEventListener('abort', close));
      target.once('connect', () => {
        socket.write('HTTP/1.1 200 Connection Established\r\n\r\n');
        if (head.length) target.write(head);
        socket.pipe(target).pipe(socket);
      });
    });
    mkdirSync(data);
    const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !/proxy|^elaina|^node_use_env_proxy$/i.test(key)));
    const dead = 'http://127.0.0.1:9';
    gateway = spawn(exe, ['--headless', '--data', data], {
      cwd: build, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true,
      env: { ...env, TEMP: run, TMP: run, USERPROFILE: run, APPDATA: run, LOCALAPPDATA: run,
        ELAINA_LISTEN: '127.0.0.1:0', ELAINAHUB_TEST_ENDPOINT: F,
        HTTP_PROXY: dead, HTTPS_PROXY: dead, ALL_PROXY: dead, NO_PROXY: '127.0.0.1,localhost' },
    });
    exited = new Promise(resolve => gateway.once('close', resolve));
    const url = await new Promise((resolve, reject) => {
      let output = '';
      const timer = setTimeout(() => reject(new Error('网关启动超时，未输出登录地址')), 10000);
      const finish = (callback, value) => { clearTimeout(timer); callback(value); };
      gateway.once('error', error => finish(reject, error));
      gateway.once('close', code => finish(reject, new Error('网关启动退出 ' + code)));
      const read = chunk => {
        output = (output + chunk.toString()).slice(-8192);
        const match = output.match(/http:\/\/127\.0\.0\.1:\d+\/#t=[\w-]+/);
        if (match) finish(resolve, match[0]);
      };
      gateway.stdout.on('data', read);
      gateway.stderr.on('data', read);
    });
    const G = new URL(url).origin;
    const token = new URLSearchParams(new URL(url).hash.slice(1)).get('t');
    const request = (url, options = {}) => fetch(url, {
      ...options, redirect: 'error', signal: AbortSignal.any([stop.signal, options.signal ?? AbortSignal.timeout(10000)]),
    });
    const admin = async (method, path, body) => {
      const res = await request(G + path, { method, headers: { 'x-elaina-admin': token },
        body: body === undefined ? undefined : JSON.stringify(body) });
      if (!res.ok) throw new Error(method + ' ' + path + ' HTTP ' + res.status);
      return res.json();
    };
    const set = async fields => {
      for (let attempt = 0; ; attempt++) {
        const { revision } = await admin('GET', '/api/state');
        try { return await admin('PATCH', '/api/config', { revision, set: fields }); }
        catch (error) {
          if (attempt === 5 || !error.message.endsWith('HTTP 409')) throw error;
          console.error('配置版本已变更，重试');
          await sleep(65, undefined, { signal: stop.signal });
        }
      }
    };
    const context = { F, G, request, admin, set, fail, data, token, stop: stop.signal };
    await set({ 'update.auto': false, 'server.proxy': F });
    const accounts = await seedAccounts(context);
    await seedRequests(context, accounts);
    if (missing.size) process.exitCode = 1;
    console.log(url);
    console.log('缺少情况 ' + ([...missing].join('、') || '无'));
    console.log('就绪耗时 ' + ((performance.now() - started) / 1000).toFixed(2) + ' 秒');
    if (!stop.signal.aborted) {
      const code = await Promise.race([exited, once(stop.signal, 'abort')]);
      if (!stop.signal.aborted) throw new Error('网关意外退出 ' + code);
    }
  } catch (error) {
    if (!stop.signal.aborted) throw error;
  } finally {
    interrupt();
    clearInterval(monitor);
    process.off('SIGINT', interrupt);
    process.off('SIGTERM', interrupt);
    if (gateway?.pid && gateway.exitCode === null && gateway.signalCode === null) gateway.kill();
    if (exited) await exited;
    const closed = new Promise(resolve => upstream.close(resolve));
    upstream.closeAllConnections();
    await closed;
    rmSync(run, { recursive: true, force: true, maxRetries: 5 });
  }
}
