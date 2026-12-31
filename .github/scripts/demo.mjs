import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, renameSync, rmSync, statSync, watch, writeFileSync } from 'node:fs';
import { createServer, request as httpRequest } from 'node:http';
import { createConnection } from 'node:net';
import { basename, extname, join, resolve, sep } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { downloadBuild, root } from './build.mjs';
import { handle, upgrade } from './demo/upstream.mjs';
import { seedAccounts } from './demo/accounts.mjs';
import { seedRequests } from './demo/requests.mjs';

const tmp = join(root, 'tmp');
const args = process.argv.slice(2);
const arg = args[0] === '--ui' ? undefined : args.shift();
const ui = args[0] === '--ui' && args.length === 2 && !args[1].startsWith('--') ? resolve(args[1]) : undefined;
if ((!arg && !ui) || (args.length && !ui) || (arg === '--stop' && ui)) {
  console.error('用法 node .github/scripts/demo.mjs [PR 号、运行号或程序目录] [--ui 工作树目录] | --stop');
  process.exit(1);
}
const runs = existsSync(tmp) ? readdirSync(tmp, { withFileTypes: true })
  .filter(entry => entry.isDirectory() && /^demo-run-[a-zA-Z0-9]{6}$/.test(entry.name))
  .map(entry => join(tmp, entry.name)) : [];
if (arg === '--stop') {
  for (const run of runs) writeFileSync(join(run, 'stop'), '');
  for (let i = 0; i < 200 && runs.some(existsSync); i++) await sleep(100);
  if (runs.some(existsSync)) throw new Error('演示进程未在 20 秒内清理完毕');
} else if (arg) {
  await runDemo();
} else {
  const active = runs.filter(run => existsSync(join(run, 'draft-source')) &&
    readFileSync(join(run, 'draft-source'), 'utf8') === ui);
  if (active.length !== 1) throw new Error('需要恰好一个使用此工作树的演示，请先带程序参数启动');
  const stop = new AbortController();
  const monitor = setInterval(() => {
    if (existsSync(join(active[0], 'stop'))) stop.abort();
  }, 100);
  try { await packageDraft(active[0], stop.signal); }
  finally { clearInterval(monitor); }
}

async function packageDraft(run, signal) {
  const started = performance.now();
  const lock = join(run, 'draft-lock');
  for (;;) {
    signal.throwIfAborted();
    try { mkdirSync(lock); break; }
    catch (error) {
      if (error.code !== 'EEXIST') throw error;
      await sleep(100, undefined, {signal});
    }
  }
  let output;
  let published = false;
  try {
    output = mkdtempSync(join(run, 'web-'));
    const pack = spawn(process.env.NSH || 'nsh', ['package', '--target', 'web', '-o', output], {
      cwd: join(ui, 'ui'), env: { ...process.env, CARGO: 'none' }, stdio: 'inherit', windowsHide: true,
    });
    const cancel = () => pack.kill();
    signal.addEventListener('abort', cancel, {once:true});
    let code;
    try { [code] = await once(pack, 'close'); }
    catch (error) {
      if (error.code !== 'ENOENT') throw error;
      throw new Error('找不到 nsh 或界面目录，请安装 NSH CLI（见 .claude/skills/nsh），加入 PATH 或将 NSH 设为可执行文件路径，并确认工作树包含 ui/');
    } finally { signal.removeEventListener('abort', cancel); }
    signal.throwIfAborted();
    if (code !== 0) throw new Error('界面打包失败，退出码 ' + code);
    const pages = readdirSync(output).map(name => join(output, name));
    const web = [output, ...pages].find(dir => existsSync(join(dir, 'index.html')));
    if (!web) throw new Error('打包结果缺少 index.html');
    const current = join(run, 'draft-current');
    const previous = existsSync(current) ? readFileSync(current, 'utf8') : undefined;
    const next = join(lock, 'current');
    writeFileSync(next, web);
    renameSync(next, current);
    published = true;
    if (previous) rmSync(pagesRoot(run, previous), { recursive: true, force: true });
    console.log('界面打包耗时 ' + ((performance.now() - started) / 1000).toFixed(2) + ' 秒');
  } finally {
    if (!published && output) rmSync(output, { recursive: true, force: true });
    rmSync(lock, { recursive: true, force: true });
  }
}

function watchUi(run, signal) {
  let timer;
  let building;
  let dirty = false;
  const rebuild = async () => {
    do {
      dirty = false;
      try { await packageDraft(run, signal); }
      catch (error) { if (!signal.aborted) console.error('草稿重新打包', error.message); }
    } while (dirty && !signal.aborted);
    building = undefined;
  };
  const watcher = watch(join(ui, 'ui'), {recursive:true, signal}, (_, file) => {
    if (file?.split(/[\\/]/)[0] === '.nsh') return;
    clearTimeout(timer);
    timer = setTimeout(() => {
      if (building) dirty = true;
      else building = rebuild();
    }, 300);
  });
  watcher.on('error', error => console.error('监听界面目录', error.message));
  signal.addEventListener('abort', () => clearTimeout(timer), {once:true});
  return () => building;
}

function pagesRoot(run, web) {
  return join(run, web.slice(run.length + 1).split(sep)[0]);
}

function serveDraft(run, gateway, signal) {
  const mime = {
    '.html':'text/html; charset=utf-8', '.js':'text/javascript', '.css':'text/css',
    '.wasm':'application/wasm', '.json':'application/json', '.webmanifest':'application/manifest+json',
    '.svg':'image/svg+xml', '.png':'image/png', '.ico':'image/x-icon', '.woff2':'font/woff2',
  };
  const origin = new URL(gateway);
  const current = join(run, 'draft-current');
  const version = web => basename(pagesRoot(run, web));
  const clients = new Set();
  let revision = readFileSync(current, 'utf8');
  const notify = res => {
    if (!res.write('data: '+version(revision)+'\n\n')) res.destroy();
  };
  // 手动打包也通过同一个文件发布，进程间无需另外传消息。
  const watcher = watch(run, {signal}, (_, file) => {
    if (file && file !== 'draft-current') return;
    try {
      const next = readFileSync(current, 'utf8');
      if (next === revision) return;
      revision = next;
      for (const client of clients) notify(client);
    } catch (error) { console.error('读取草稿版本', error.message); }
  });
  watcher.on('error', error => console.error('监听草稿版本', error.message));
  return createServer((req, res) => {
    try {
      if (req.method === 'GET' || req.method === 'HEAD') {
        const path = decodeURIComponent(req.url.split('?')[0]);
        if (path === '/__demo/events' && req.method === 'GET') {
          res.writeHead(200, {'content-type':'text/event-stream', 'cache-control':'no-store'});
          clients.add(res);
          res.once('close', () => clients.delete(res));
          notify(res);
          return;
        }
        if (path === '/__demo/reload.js') {
          res.writeHead(200, {'content-type':'text/javascript', 'cache-control':'no-store'});
          return res.end(`const revision = new URL(document.currentScript.src).searchParams.get('v');
new EventSource('/__demo/events').onmessage = event => {
  if (event.data !== revision) location.reload();
};`);
        }
        const web = readFileSync(current, 'utf8');
        const file = resolve(web, '.' + (path === '/' ? '/index.html' : path));
        if (file.startsWith(web + sep) && statSync(file, { throwIfNoEntry: false })?.isFile()) {
          const index = file === join(web, 'index.html');
          const body = index ? Buffer.from(readFileSync(file, 'utf8').replace('</head>',
            '<script defer src="/__demo/reload.js?v='+version(web)+'"></script></head>')) : readFileSync(file);
          res.writeHead(200, {'content-type': mime[extname(file)] ?? 'application/octet-stream',
            ...(index && {'content-security-policy':"default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; img-src 'self' blob: data:; base-uri 'none'"}),
            'content-length': body.length, 'cache-control': 'no-store'});
          return res.end(req.method === 'HEAD' ? undefined : body);
        }
      }
      const upstream = httpRequest(origin, {
        method: req.method, path: req.url,
        headers: {...req.headers, host: origin.host, ...(req.headers.origin && {origin: origin.origin})},
      }, reply => {
        res.writeHead(reply.statusCode, reply.headers);
        reply.on('error', error => { console.error('草稿网关响应', error.message); res.destroy(error); });
        reply.pipe(res);
      });
      upstream.on('error', error => {
        console.error('草稿网关请求', error.message);
        if (res.headersSent) res.destroy(error);
        else { res.writeHead(502); res.end(); }
      });
      res.once('close', () => upstream.destroy());
      req.pipe(upstream);
    } catch (error) {
      console.error('草稿网页', error.message);
      res.writeHead(error instanceof URIError ? 400 : 500);
      res.end();
    }
  });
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
  upstream.keepAliveTimeout = 120_000; // 让假上游晚于网关的 90 秒空闲连接回收，避免复用时遇到 504。
  let gateway;
  let draft;
  let exited;
  let live;
  let finishBuild;
  const fail = (name, error) => {
    missing.add(name);
    if (error) console.error(name, error.message);
  };
  const missing = new Set();

  try {
    if (ui) {
      await packageDraft(run, stop.signal);
      finishBuild = watchUi(run, stop.signal);
    }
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
    upstream.on('upgrade', (req, socket, head) => upgrade(req, socket, head, stop.signal));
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
    if (ui) {
      draft = serveDraft(run, G, stop.signal);
      draft.listen(0, '127.0.0.1');
      await once(draft, 'listening');
      writeFileSync(join(run, 'draft-source'), ui);
    }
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
    const runLiveRequests = await seedRequests(context, accounts);
    if (missing.size) process.exitCode = 1;
    console.log(url);
    if (draft) console.log('草稿网址 ' + url.replace(G, 'http://127.0.0.1:' + draft.address().port));
    console.log('缺少情况 ' + ([...missing].join('、') || '无'));
    console.log('就绪耗时 ' + ((performance.now() - started) / 1000).toFixed(2) + ' 秒');
    if (!stop.signal.aborted) {
      live = runLiveRequests().catch(error => console.error('演示实时请求', error));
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
    if (draft) {
      const closed = new Promise(resolve => draft.close(resolve));
      draft.closeAllConnections();
      await closed;
    }
    await live;
    await finishBuild?.();
    for (let i = 0; i < 100 && existsSync(join(run, 'draft-lock')); i++) await sleep(100);
    rmSync(run, { recursive: true, force: true, maxRetries: 5 });
  }
}
