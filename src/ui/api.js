// 手机的口令重启后不变，所以存久一点。本机窗口的每次都换，关掉就忘。
const vault = ['127.0.0.1', 'localhost'].includes(location.hostname) ? sessionStorage : localStorage;
let token = vault.getItem('token') || '';
// 正在用一次性口令换会话。
let entering = null;
let state = null;
let locked = false;
let online = true;

class Failure extends Error {
  constructor(message, code, status) {
    super(message);
    this.code = code;
    this.status = status;
  }
}

function explain(error) {
  if (error.name === 'TimeoutError') return t('等太久了，没有回应。请重试。');
  if (error.name === 'TypeError' && /fetch|network|load failed/i.test(error.message)) return t('连不上 elainahub。请确认程序还在运行，然后重试。');
  return error.message || String(error);
}

async function api(method, path, body) {
  await entering;
  const reply = await fetch('/api/' + path, {
    method,
    headers: { 'x-elaina-admin': token, ...(method === 'GET' ? {} : { 'content-type': 'application/json' }) },
    body: method === 'GET' ? undefined : JSON.stringify(body ?? {}),
    signal: AbortSignal.timeout(method === 'GET' ? 15000 : 180000),
  });
  const text = await reply.text();
  let data;
  try {
    data = text ? JSON.parse(text) : {};
  } catch {
    throw new Failure(t('elainahub 的回答读不懂（HTTP {0}）：{1}', reply.status, text.slice(0, 200)), 'unreadable', reply.status);
  }
  if (reply.ok) return data;
  const error = data.error?.message_zh ? data.error : data;
  if (reply.status === 403 && error.code === 'forbidden') {
    locked = true;
    draw();
  }
  const message = lang === 'en' ? error.message_en || error.message_zh : error.message_zh || error.message_en;
  throw new Failure(message || t('失败了，HTTP {0}', reply.status), error.code, reply.status);
}

const ops = new Map();
const seen = new Set();
async function run(key, work, ok) {
  // 丢掉的点击一定要让人看见：正常情况下按钮忙时是灰的，走到这里多半是同一个 key 套了两层。
  if (ops.get(key)?.busy) {
    console.warn('run: busy, dropped', key);
    toast(t('上一步还没做完，这次没有执行。'), 'warn');
    return undefined;
  }
  ops.set(key, { busy: true });
  draw();
  try {
    const result = await work();
    ops.delete(key);
    if (ok) toast(ok);
    return result ?? true;
  } catch (error) {
    if (error.code === 'conflict') refresh();
    ops.set(key, { error: explain(error) });
    return undefined;
  } finally {
    draw();
  }
}
const busy = key => Boolean(ops.get(key)?.busy);

function trouble(key) {
  seen.add(key);
  const op = ops.get(key);
  return op?.error && h('div.note.error', { role: 'alert', key: 'trouble-' + key }, h('div', op.error), h('button', {
    'aria-label': t('关闭提示'),
    onclick: () => {
      ops.delete(key);
      draw();
    },
  }, '✕'));
}
let leftovers = [];

const cache = new Map();
let round = 0;
async function load(path) {
  const entry = cache.get(path);
  if (!entry || entry.busy) return;
  entry.busy = true;
  // 从开始读的时候算起：读的途中写进来的请求，这份数据里可能没有。
  const started = Date.now();
  try {
    entry.data = await api('GET', path);
    entry.error = undefined;
  } catch (error) {
    entry.error = explain(error);
  }
  entry.busy = false;
  entry.at = started;
  draw();
  // 读的途中又要求重读（刚保存或刚同步过），手上这份可能是旧的，再读一次。
  if (entry.again) {
    entry.again = false;
    await load(path);
  }
}
function get(path, every) {
  let entry = cache.get(path);
  if (!entry) {
    entry = { at: 0 };
    cache.set(path, entry);
    load(path);
  } else if (entry.round < round - 1 || (every && Date.now() - entry.at > every)) load(path);
  entry.round = round;
  return entry;
}
function reload(prefix) {
  for (const [path, entry] of cache) {
    if (!path.startsWith(prefix)) continue;
    if (entry.round !== round) cache.delete(path);
    else if (entry.busy) entry.again = true;
    else load(path);
  }
}
function forget() {
  for (const [path, entry] of cache) if (entry.round < round - 200) cache.delete(path);
}

function show(path, render, { every, empty } = {}) {
  const entry = get(path, every);
  const again = entry.error && h('div.note.error', { role: 'alert' }, h('div', t('读取失败：{0}', entry.error)),
    h('button', { onclick: () => load(path), disabled: entry.busy }, t('重试')));
  if (entry.data === undefined) return again || skeleton();
  return h('div.stack', again, empty && !(entry.data.items || entry.data).length ? empty() : render(entry.data));
}

async function refresh() {
  try {
    state = await api('GET', 'state');
    state.started_ms = Date.now() - state.uptime_s * 1000;
    ops.delete('state');
  } catch (error) {
    ops.set('state', { error: t('读不到当前状态：{0}', explain(error)) });
  }
  draw();
}

const at = (...parts) => '/' + parts.map(part => String(part).replaceAll('~', '~0').replaceAll('/', '~1')).join('/');
// `from` 是改动所依据的版本。网关的版本更新了就回 409，不会写。
async function configure(set, from = state.revision) {
  const { revision, restart_required } = await api('PATCH', 'config', { revision: from, set });
  await refresh();
  if (restart_required) toast(t('已保存。重启 elainahub 后生效。'), 'warn');
  return { revision };
}

const rest = ms => new Promise(done => setTimeout(done, ms));
let stream = null;
// HTTP/1.1 下浏览器对一个主机最多 6 条连接，每个标签页的事件流占一条。隐藏久一点就放开，切回来时补读。
let parking;
let parked = false;
document.addEventListener('visibilitychange', () => {
  clearTimeout(parking);
  if (document.hidden) parking = setTimeout(() => {
    parked = true;
    stream?.abort();
  }, 5000);
});
async function live() {
  let first = true;
  for (;;) {
    if (document.hidden) {
      await new Promise(done => document.addEventListener('visibilitychange', done, { once: true }));
      continue;
    }
    if (locked) {
      await rest(500);
      continue;
    }
    const again = !first;
    first = false;
    stream = new AbortController();
    parked = false;
    let watchdog;
    const alive = () => {
      clearTimeout(watchdog);
      watchdog = setTimeout(() => stream.abort(), 40000);
    };
    try {
      await entering;
      alive();
      const reply = await fetch('/api/live', { headers: { 'x-elaina-admin': token }, signal: stream.signal });
      if (reply.status === 403) {
        locked = true;
        draw();
        continue;
      }
      if (!reply.ok) throw new Failure('HTTP ' + reply.status);
      const reader = reply.body.pipeThrough(new TextDecoderStream()).getReader();
      // 订上事件以后才读状态：中间发生的变化不会漏。读的时候来的事件在流里排着。
      await refresh();
      // 断开期间的推送收不到了，读过的数据也要重读。
      if (again) {
        reload('');
        missed();
      }
      online = true;
      draw();
      let pending = '';
      for (;;) {
        const { value, done } = await reader.read();
        if (done) break;
        alive();
        const frames = (pending + value).split('\n\n');
        pending = frames.pop();
        frames.forEach(frame);
      }
    } catch (error) {
      // 事件流一开始就连不上时，也要读一次状态，页面上才有原因和“重试”。
      if (!state && !document.hidden) await refresh();
      if (error.name !== 'AbortError') console.warn('live', error);
    } finally {
      clearTimeout(watchdog);
    }
    // 口令作废了，不算断线，不用等。
    if (document.hidden || locked) continue;
    // 自己放开的连接：刚放开就切回来了，直接重连，不算断线。
    if (parked) continue;
    online = false;
    draw();
    await rest(5000);
  }
}

function frame(text) {
  let name = 'message';
  const data = [];
  for (const line of text.split('\n')) {
    if (line.startsWith('event:')) name = line.slice(6).trim();
    else if (line.startsWith('data:')) data.push(line.slice(5).trim());
  }
  if (!data.length) return;
  const body = JSON.parse(data.join('\n'));
  if (!state) return;
  heard[name]?.(body);
  draw();
}

const heard = {
  revoked: () => {
    locked = true;
  },
  hello: body => body.revision !== state.revision && refresh(),
  config: body => {
    if (body.checks || body.revision !== state.revision) refresh();
    reload('plugins');
    reload('config');
  },
  account: body => {
    for (const channel of state.channels) {
      if (channel.id !== body.channel_id) continue;
      const index = channel.accounts.findIndex(account => account.id === body.id);
      if (index >= 0) channel.accounts[index] = body;
    }
  },
  banners: body => {
    state.banners = body;
  },
  plugin: () => reload('plugins'),
  request: body => arrived(body),
  // 以前没算成的花费补上了。
  costs: () => {
    reload('usage');
    reload('plugins');
  },
  totals: body => {
    const { skipped, ...totals } = body;
    Object.assign(state, totals);
    if (skipped) missed();
  },
};
