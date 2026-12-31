// 前端检查和压力测试：起一个无头网关和假上游，用本机 Chrome/Edge 无头走 CDP 打开页面，截图并检查重叠、截断、横向滚动和脚本报错。
// 用法：node .github/scripts/test-ui.mjs <程序目录> [--only 页面,页面] [--out 目录] [--stress]
// 没问题退出 0，有问题（含没进到目标页）退出 1，环境不对（参数、浏览器、网关起不来、一项都没查）退出 2。只结束自己记下进程号的进程。
// 每次运行在 --out 下新建 run-* 目录放截图，--out 里原有的东西不动；只删自己在里面建的 work 临时目录。
// 重压（一万条请求、几百个渠道，记录耗时和内存）只在带 --stress 时跑，默认和发版测试都不带。
// 场景不做全排列：常规数据配全部宽度（每个断点上下），极端内容配每档布局各一个宽度，海量、空、报错、慢只看一个常用宽度，
// 深色、英文各挑极端内容里最容易撑破的宽度。托盘面板是原生窗口，无头浏览器打不开，不在这里测。
import { execFileSync, spawn } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { createServer } from "node:http";
import { basename, dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const WIDTHS = [380, 759, 760, 1180, 1400, 1700, 2560];
const MASS_CHANNELS = 300;
const MASS_ACCOUNTS = 1200;
const MASS_REQUESTS = 10_000;
/** 不重压时造的请求数：够请求页分页就行。 */
const SOME_REQUESTS = 200;
const PAGES = ["board", "requests", "channels", "models", "plugins", "settings", "login"];
const USAGE = "用法：node .github/scripts/test-ui.mjs <带 elainahub.exe 和 ui/ 的目录> [--only " + PAGES.join(",") + "] [--out 目录] [--stress]";
const MASS_GROUPS = 40;
const PARALLEL = 4;
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
const argv = process.argv.slice(2);
const refuse = (why) => { console.error(why + "\n" + USAGE); process.exit(2); };
const option = (name) => {
  const at = argv.indexOf(name);
  if (at < 0) return undefined;
  const value = argv.splice(at, 2)[1];
  if (!value || value.startsWith("--")) refuse(name + " 后面缺值");
  return value;
};
const only = option("--only")?.split(",");
const unknown = only?.filter((page) => !PAGES.includes(page));
if (unknown?.length) refuse("--only 里没有这些页面：" + unknown.map((page) => JSON.stringify(page)).join(" "));
const out = resolve(option("--out") ?? join(root, "tmp", "test-ui"));
const stress = argv.includes("--stress");
if (stress) argv.splice(argv.indexOf("--stress"), 1);
if (argv.length !== 1 || !existsSync(join(argv[0], "elainahub.exe")) || !existsSync(join(argv[0], "ui"))) refuse("程序目录不对或有认不出的参数：" + argv.join(" "));
const app = resolve(argv[0]);
if (!existsSync(join(app, "ui", "index.html"))) {
  console.error("缺 " + join(app, "ui", "index.html") + "：程序目录要放整份 build 产物，或解开的便携包");
  process.exit(2);
}

const INSTALL = "装 Edge 或 Chrome（官方安装版），或运行 npx @puppeteer/browsers install chrome-headless-shell@stable --path <用户目录>/.cache/puppeteer，也可以用 UI_TEST_BROWSER 指定其中之一";
function findBrowser() {
  // 只认无头专用的 shell 和官方安装的 Edge、Chrome：便携版等别的浏览器可能把命令转给用户正在用的那个。
  const known = (path) => existsSync(path) && /(chrome-headless-shell\.exe|\\(Microsoft\\Edge|Google\\Chrome)\\Application\\(msedge|chrome)\.exe)$/i.test(resolve(path));
  const given = process.env.UI_TEST_BROWSER;
  if (given) {
    if (!known(given)) throw new Error("UI_TEST_BROWSER 不是认得的浏览器：" + given + "。" + INSTALL);
    return given;
  }
  const paths = [];
  const cache = join(homedir(), ".cache", "puppeteer", "chrome-headless-shell");
  if (existsSync(cache)) for (const version of readdirSync(cache).sort().reverse()) paths.push(join(cache, version, "chrome-headless-shell-win64", "chrome-headless-shell.exe"));
  for (const base of [process.env.ProgramFiles, process.env["ProgramFiles(x86)"], process.env.LOCALAPPDATA].filter(Boolean))
    paths.push(join(base, "Microsoft", "Edge", "Application", "msedge.exe"), join(base, "Google", "Chrome", "Application", "chrome.exe"));
  const found = paths.find(known);
  if (!found) throw new Error("找不到可用的浏览器。" + INSTALL);
  return found;
}

const children = [];
let closeBrowser;
/** 本次运行建的临时目录（网关数据、浏览器配置），只删它。 */
let work;
const gone = (child) => child.exitCode !== null || child.signalCode !== null;
function cleanup() {
  for (const child of children.splice(0)) {
    if (gone(child)) continue;
    // 带 /T 连子进程一起结束。128 是进程刚好已经退出，不算失败。
    try { execFileSync("taskkill", ["/PID", String(child.pid), "/T", "/F"], { stdio: "pipe", windowsHide: true }); }
    catch (error) { if (error.status !== 128) console.error("结束进程 " + child.pid + " 失败：" + error.message); }
  }
  if (!work) return;
  // 进程刚结束时文件可能还占着，多试几次。
  try { rmSync(work, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 }); }
  catch (error) { console.error("临时目录没删掉 " + work + "：" + error.message); }
}
process.on("exit", cleanup);
process.on("SIGINT", () => process.exit(2));

/** 启动子进程，等某一路输出里出现 pattern。 */
function start(exe, args, pattern, env) {
  const child = spawn(exe, args, { env: { ...process.env, ...env }, windowsHide: true, stdio: ["ignore", "pipe", "pipe"] });
  children.push(child);
  return new Promise((done, fail) => {
    let text = "";
    const timer = setTimeout(() => fail(new Error(exe + " 启动超时：" + text)), 20_000);
    const hear = (chunk) => { text += chunk; const found = text.match(pattern); if (found) { clearTimeout(timer); done(found[1]); } };
    child.stdout.on("data", hear);
    child.stderr.on("data", hear);
    child.on("error", fail);
    child.on("exit", (code) => fail(new Error(exe + " 退出 " + code + "：" + text)));
  });
}

async function cdp(endpoint) {
  const socket = new WebSocket(endpoint);
  await new Promise((done, fail) => { socket.onopen = done; socket.onerror = () => fail(new Error("连不上浏览器")); });
  let next = 0;
  const waiting = new Map();
  const listeners = [];
  socket.onmessage = ({ data }) => {
    const message = JSON.parse(data);
    if (!message.id) return listeners.forEach((one) => one(message));
    if (!waiting.has(message.id)) return; // 超时后迟到的回话
    const { done, fail } = waiting.get(message.id);
    waiting.delete(message.id);
    message.error ? fail(new Error(message.error.message)) : done(message.result);
  };
  const send = (method, params = {}, sessionId) => new Promise((done, fail) => {
    const id = ++next;
    // 每条命令都有上限：浏览器不回话时报出是哪一条，不无限等。
    const timer = setTimeout(() => { waiting.delete(id); fail(new Error(method + " 20 秒没有回话：" + JSON.stringify(params).slice(0, 120))); }, 20_000);
    waiting.set(id, { done: (got) => { clearTimeout(timer); done(got); }, fail: (error) => { clearTimeout(timer); fail(error); } });
    socket.send(JSON.stringify({ id, method, params, sessionId }));
  });
  return { send, on: (one) => listeners.push(one) };
}

/** 在页面里跑的检查。按文字实际画出来的矩形判断，时间 O(文字块数 × 同一横带内的块数)。 */
function inspect() {
  const boxes = [];
  const problems = [];
  const name = (el) => el.tagName.toLowerCase() + (el.getAttribute("role") ? "[" + el.getAttribute("role") + "]" : "");
  const walk = (node) => {
    for (const child of node.childNodes) {
      if (child.nodeType === 1) { if (child.shadowRoot) walk(child.shadowRoot); walk(child); continue; }
      if (child.nodeType !== 3 || !child.textContent.trim()) continue;
      const el = child.parentElement;
      // 看不见的不算；只给读屏软件的 1px 元素会被下面按裁剪矩形去掉。
      if (!el || !el.checkVisibility({ opacityProperty: true, visibilityProperty: true })) continue;
      const range = document.createRange();
      range.selectNodeContents(child);
      for (const raw of range.getClientRects()) {
        let { left, right, top, bottom } = raw;
        // 被祖先裁掉或滚出去的部分用户看不见，按裁剪后的矩形算。
        for (let up = el; up; up = up.parentElement) {
          const style = getComputedStyle(up);
          if (style.overflowX === "visible" && style.overflowY === "visible") continue;
          const clip = up.getBoundingClientRect();
          left = Math.max(left, clip.left); right = Math.min(right, clip.right); top = Math.max(top, clip.top); bottom = Math.min(bottom, clip.bottom);
        }
        if (right - left > 1 && bottom - top > 1) boxes.push({ el, text: child.textContent.trim().slice(0, 40), left, right, top, bottom });
      }
    }
  };
  walk(document.body);
  // 分层比较：只有同一层里的字互相盖住才算。层是最近的对话框（抽屉、弹窗）或固定、吸附祖先，
  // 上层盖住下层页面是有意的。页面里的普通卡片和面板不算层，跨卡片边缘盖住照样报。
  const layer = (el) => { for (let up = el; up; up = up.parentElement) if (up.matches("dialog, [role=dialog], [role=alertdialog]") || ["fixed", "sticky"].includes(getComputedStyle(up).position)) return up; return null; };
  boxes.sort((a, b) => a.top - b.top);
  for (let i = 0; i < boxes.length; i++)
    for (let j = i + 1; j < boxes.length && boxes[j].top < boxes[i].bottom; j++) {
      const a = boxes[i], b = boxes[j];
      // 行高留白会让上下两行的矩形咬住几像素，所以纵向要超过 4px、横向超过 2px 才算盖住。
      if (a.el === b.el || Math.min(a.right, b.right) - Math.max(a.left, b.left) <= 2 || Math.min(a.bottom, b.bottom) - b.top <= 4) continue;
      if (layer(a.el) !== layer(b.el)) continue;
      problems.push({ kind: "重叠", what: "“" + a.text + "”(" + name(a.el) + ") 与 “" + b.text + "”(" + name(b.el) + ")" });
    }
  for (const el of document.querySelectorAll("body *")) {
    const style = getComputedStyle(el);
    if (el.scrollWidth <= el.clientWidth + 1 || el.clientWidth <= 1 || style.overflowX !== "hidden" || !el.innerText?.trim()) continue;
    // 有省略号或提示的截断是有意的。
    if (style.textOverflow === "ellipsis" || el.closest("[title]")) continue;
    problems.push({ kind: "截断无省略号", what: "“" + el.innerText.trim().slice(0, 40) + "”(" + name(el) + ")" });
  }
  if (document.documentElement.scrollWidth > innerWidth + 1) problems.push({ kind: "页面横向滚动条", what: document.documentElement.scrollWidth + " > " + innerWidth });
  if (!boxes.length) problems.push({ kind: "白屏", what: "页面上没有可见文字" });
  return { problems, texts: boxes.length, nodes: document.querySelectorAll("*").length, frames: document.querySelectorAll("iframe").length };
}

/** 在页面里跑：现在画出来的是不是目标页。nav 是侧栏里第几项（登录页 -1），part 是地址里页名后面那段，section 是设置的第几节。 */
function arrived(nav, part, section) {
  const links = [...document.querySelectorAll("[role=link]")];
  if (nav < 0) return !document.querySelector("[role=navigation]") && !!document.querySelector("input");
  // 侧栏、设置目录都是一组并列的链接，当前项带 aria-selected。
  const selected = (total, at) => links.some((link) => {
    const all = [...link.parentElement.children].filter((one) => one.getAttribute("role") === "link");
    return all.length === total && all[at] === link && link.getAttribute("aria-selected") === "true";
  });
  if (!selected(6, nav)) return false;
  if (section >= 0) return selected(7, section);
  if (part === null) return true;
  if (/渠道不存在|请求记录不存在|Channel not found/.test(document.body.innerText)) return false;
  // 请求详情是盖在列表上的对话框；渠道、站点、添加渠道是叠上去的一页，带返回按钮。
  return location.hash.includes(part) && (nav === 1 ? !!document.querySelector("[role=dialog]") : links.some((link) => /^(返回|Back)/.test(link.getAttribute("aria-label") ?? "")));
}

/** 假上游：四种接口都认。 */
async function fakeUpstream() {
  const server = createServer((request, response) => {
    request.resume();
    request.on("end", () => {
      response.writeHead(200, { "content-type": "application/json" });
      if (request.url.includes("models")) return response.end(JSON.stringify({ data: [{ id: "gpt-5" }, { id: "claude-sonnet-4-5" }], models: [{ name: "models/gemini-2.5-pro" }] }));
      response.end(JSON.stringify({ id: "x", object: "chat.completion", model: "gpt-5", choices: [{ index: 0, message: { role: "assistant", content: "ok" }, finish_reason: "stop" }], usage: { prompt_tokens: 1234567, completion_tokens: 7654321 } }));
    });
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  server.unref();
  return "http://127.0.0.1:" + server.address().port;
}

/** 改接口响应里的字段。字段不在就报错：接口改名时这里要跟着改，不能悄悄不生效。 */
function put(target, fields) {
  for (const [key, value] of Object.entries(fields)) {
    if (!(key in target)) throw new Error("响应里没有字段 " + key + "，对照 ui/src/api.ts 改脚本。现有：" + Object.keys(target).join(","));
    target[key] = value;
  }
  return target;
}
const LONG = "超长名称 ExtremelyLongNameWithoutAnyBreakpoint-0123456789-超长名称超长名称 <b>&\"'%_😀";
const copies = (items, n, change) => Array.from({ length: n }, (_, at) => change(structuredClone(items[at % items.length]), at));
function extreme(path, body) {
  if (path === "state" && body.channels) {
    body.channels.forEach((channel, at) => {
      put(channel, { name: LONG + at, base_url: "https://" + "very-long-subdomain.".repeat(6) + "example.invalid/v1", websocket: true });
      for (const account of channel.accounts) put(account, { label: LONG, last_error: null, windows: [{ label: LONG, used_permille: 1000, reset_at_ms: Date.now() + 9e9, seen_at_ms: Date.now() }], balance: { left: 123456789012.34, used: 0, total: null, currency: "USD", low: true, unlimited: false, checked_ms: 0, error: null, rate: 999.999, rate_why: null }, status: { state: "needs_login", reason: { key: LONG.repeat(3) } } });
    });
  }
  if (path === "requests") for (const row of body.items) put(row, { model: LONG, channel: LONG, cost_usd: 9876543210.123, result: "error", status: 599, error: { key: LONG.repeat(6) }, usage: { input: 999999999999, cache_read: 0, cache_write: 0, cache_write_1h: 0, output: 999999999999, reasoning: 0 }, ttft_ms: null, duration_ms: 0 });
}
function mass(path, body) {
  if (path === "state" && body.channels?.length) {
    let account = 0;
    body.channels = copies(body.channels, MASS_CHANNELS, (channel, at) => put(channel, { id: at + 1, name: "渠道 " + (at + 1), accounts: copies(channel.accounts, MASS_ACCOUNTS / MASS_CHANNELS, (one) => put(one, { id: ++account })) }));
  }
}

const SECTIONS = ["access", "network", "forward", "storage", "program", "updates", "advanced"].map((part) => "settings/" + part);
/** 一个聚合站点带几十个分组。分组是照第一个渠道复制的。 */
function grouped(path, body) {
  if (path !== "state" || !body.channels?.length) return;
  const groups = copies(body.channels.slice(0, 1), MASS_GROUPS, (channel, at) => put(channel, { id: 5000 + at, name: "分组渠道 " + at, accounts: channel.accounts.map((account, n) => put(account, { id: 100_000 + at * 100 + n })) }));
  body.channels.push(...groups);
  const names = groups.map((_, at) => (at % 5 ? "group-" + at : LONG + at));
  body.sites.push({ id: 9001, name: "聚合站点 " + LONG, kind: "new_api", base_url: "https://relay.example.invalid", user: "fake", enabled: true, order: "ratio", groups: Object.fromEntries(names.map((name, at) => [name, 5000 + at])), ratios: Object.fromEntries(names.map((name, at) => [name, at % 3 ? at / 7 : 123456.789])), keys: MASS_GROUPS, can_sync: true, synced_at_ms: Date.now(), balance: { left: 987654321.12, used: 1, total: null, currency: "USD", low: false, unlimited: false, checked_ms: Date.now(), error: null, rate: null, rate_why: null }, why: { balance: null, ratio: null } });
}

async function main() {
  mkdirSync(out, { recursive: true });
  const run = mkdtempSync(join(out, "run-"));
  work = join(run, "work");
  mkdirSync(join(work, "data"), { recursive: true });
  const browserPath = findBrowser();
  const upstream = await fakeUpstream();
  // 配置里的端口不能写 0：先向系统要一个空闲端口。
  const probe = createServer();
  await new Promise((done) => probe.listen(0, "127.0.0.1", done));
  const listen = "127.0.0.1:" + probe.address().port;
  await new Promise((done) => probe.close(done));
  writeFileSync(join(work, "data", "config.toml"), 'schema = 2\n[server]\nlisten = "' + listen + '"\n[[client]]\nid = "default"\nkey = "sk-fake-client"\nmodels = ["*"]\n');
  const home = join(work, "home");
  mkdirSync(home);
  const url = await start(join(app, "elainahub.exe"), ["--headless", "--data", join(work, "data")], /(http:\/\/\S+#t=\w+)/, { ELAINA_LISTEN: listen, LOCALAPPDATA: home, APPDATA: home });
  const [origin, token] = url.split("/#t=");
  if (new URL(origin).port === "8417") throw new Error("拿到了默认端口 8417，停止");
  const api = async (method, path, body) => {
    const response = await fetch(origin + "/api/" + path, { method, headers: { "x-elaina-admin": token, "content-type": "application/json" }, body: body && JSON.stringify(body) });
    const text = await response.text();
    if (!response.ok) throw new Error(method + " " + path + " " + response.status + " " + text);
    return JSON.parse(text);
  };

  const endpoint = await start(browserPath, ["--headless=new", "--remote-debugging-port=0", "--user-data-dir=" + join(work, "browser"), "--no-first-run", "--no-default-browser-check", "--disable-extensions", "about:blank"], /DevTools listening on (ws:\S+)/);
  const browser = await cdp(endpoint);
  closeBrowser = async () => {
    const child = children.at(-1);
    await browser.send("Browser.close");
    if (!gone(child)) await Promise.race([new Promise((done) => child.once("exit", done)), sleep(3000)]);
  };
  const sessions = new Map();
  browser.on((message) => sessions.get(message.sessionId)?.(message));

  // 先验检测器本身：面板里、面板边缘、小药丸底色的真重叠必须抓到，对话框盖住页面不能报。改坏了退出 2。
  {
    const at = (text, x, y, more = "") => '<span style="position:absolute;left:' + x + 'px;top:' + y + 'px;' + more + '">' + text + "</span>";
    const panel = '<div style="position:absolute;left:0;top:0;width:400px;height:300px;background:#eee">';
    const html = panel + at("面板内甲", 20, 20) + at("面板内乙", 30, 22) + at("边缘内", 350, 100) + "</div>" + at("边缘外", 370, 102) +
      at("药丸", 20, 150, "background:#cde;padding:0 20px") + at("数字", 30, 150) + at("页面字", 500, 50) +
      '<div role="dialog" style="position:absolute;left:480px;top:0;width:400px;height:300px;background:#fff">' + at("对话框字", 25, 52) + "</div>";
    const { targetId } = await browser.send("Target.createTarget", { url: "about:blank" });
    const { sessionId } = await browser.send("Target.attachToTarget", { targetId, flatten: true });
    const got = await browser.send("Runtime.evaluate", { expression: "document.body.innerHTML = " + JSON.stringify(html) + "; (" + inspect.toString() + ")().problems.map(p => p.what).join()", returnByValue: true }, sessionId);
    const said = got.result.value;
    for (const word of ["面板内甲", "边缘外", "药丸"]) if (!said.includes(word)) throw new Error("重叠检测漏了 " + word + "：" + said);
    if (said.includes("对话框字")) throw new Error("重叠检测把对话框盖住页面当成了问题：" + said);
    console.log("检测器自检通过");
    await browser.send("Target.closeTarget", { targetId });
  }
  const found = [];
  /** 实际查过几项，各页面各几项。 */
  const checked = new Map();
  const shots = new Map();
  const numbers = [];
  /** 一个场景一个独立的浏览器上下文，主题和语言互不影响。 */
  async function scenario({ label, widths, pages, change, fail, delay = 0, dark = false, signedOut = false }) {
    pages = pages.filter((page) => !only || only.includes(page.split("/")[0]));
    if (!pages.length) return;
    const { browserContextId } = await browser.send("Target.createBrowserContext");
    const { targetId } = await browser.send("Target.createTarget", { url: "about:blank", browserContextId, newWindow: true });
    const { sessionId } = await browser.send("Target.attachToTarget", { targetId, flatten: true });
    const tab = (method, params) => browser.send(method, params, sessionId);
    let errors = [];
    const intercept = async ({ requestId, request, responseStatusCode }) => {
      const path = new URL(request.url).pathname.slice("/api/".length);
      // 实时推送是长连接，登录信息接口不改。
      if (path === "live" || path === "session") return tab("Fetch.continueRequest", { requestId });
      // 带口令打开页面时先拿 requests?limit=1 校验一次，放过第一次，否则停在登录页，测不到各页。
      if (fail && !passed && request.url.endsWith("/api/requests?limit=1")) { passed = true; return tab("Fetch.continueRequest", { requestId }); }
      if (delay) await sleep(delay);
      if (fail) return tab("Fetch.fulfillRequest", { requestId, responseCode: 500, body: Buffer.from('{"error":{"code":"test"}}').toString("base64") });
      if (!change || responseStatusCode !== 200) return tab("Fetch.continueRequest", { requestId });
      const got = await tab("Fetch.getResponseBody", { requestId });
      const body = JSON.parse(Buffer.from(got.body, got.base64Encoded ? "base64" : "utf8"));
      change(path, body);
      return tab("Fetch.fulfillRequest", { requestId, responseCode: 200, body: Buffer.from(JSON.stringify(body)).toString("base64") });
    };
    let broken;
    let passed = false;
    sessions.set(sessionId, ({ method, params }) => {
      if (method === "Runtime.exceptionThrown") errors.push(params.exceptionDetails.exception?.description ?? params.exceptionDetails.text);
      // 报错场景里浏览器自己记的 500 是脚本造的，不是页面的错。
      if (method === "Runtime.consoleAPICalled" && params.type === "error") errors.push(params.args.map((one) => one.value ?? one.description).join(" "));
      if (method === "Fetch.requestPaused") intercept(params).catch((error) => {
        // 页面重新加载时，还在路上的请求被浏览器取消，这两种错就是它，不是脚本坏了。
        if (!/Invalid InterceptionId|No resource with given identifier/.test(error.message)) broken ??= error;
      });
    });
    await tab("Runtime.enable");
    await tab("Page.enable");
    await tab("Performance.enable");
    // 记下页面最后一次变化的时刻，用来等内容出现，不用固定等待。
    await tab("Page.addScriptToEvaluateOnNewDocument", { source: "new MutationObserver(() => { window.__last = performance.now(); }).observe(document, { subtree: true, childList: true, characterData: true, attributes: true })" });
    await tab("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: dark ? "dark" : "light" }] });
    if (change || fail || delay) await tab("Fetch.enable", { patterns: [{ urlPattern: "*/api/*", requestStage: "Response" }] });
    const evaluate = async (expression) => {
      const got = await tab("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true });
      if (got.exceptionDetails) throw new Error(got.exceptionDetails.exception?.description ?? got.exceptionDetails.text);
      return got.result.value;
    };
    await tab("Emulation.setDeviceMetricsOverride", { width: widths[0], height: 900, deviceScaleFactor: 1, mobile: false });
    const began = Date.now();
    await tab("Page.navigate", { url: signedOut ? origin + "/" : url });
    const ready = "!!document.querySelector('.nsh-root') && document.querySelector('.nsh-root').innerText.trim().length > 0" + (signedOut ? "" : " && !!document.querySelector('[role=navigation]')");
    let rendered = false;
    while (!(rendered = await evaluate(ready)) && Date.now() - began < 15_000 + delay) await sleep(50);
    /** 等页面连续 300ms 没有变化，返回最后一次变化的时刻；一直在动就最多等 4 秒。 */
    const quiet = () => evaluate("new Promise(done => { const began = performance.now(); const poll = () => performance.now() - (window.__last ?? 0) > 300 || performance.now() - began > 4000 ? done(window.__last ?? 0) : setTimeout(poll, 30); poll(); })");
    for (const page of pages)
      for (const width of widths) {
        await tab("Emulation.setDeviceMetricsOverride", { width, height: 900, deviceScaleFactor: 1, mobile: false });
        await quiet();
        const switched = await evaluate("performance.now()");
        if (!signedOut) await evaluate("location.hash = '#/" + page + "'");
        const settled = await quiet();
        const switching = Math.max(0, Math.round(settled - switched));
        // 确认真的进了目标页：地址对不代表页面对，页面崩了或数据里没有它时，画出来的还是别的页。
        const [kind, part] = page.split("/");
        const at = JSON.stringify([signedOut ? -1 : PAGES.indexOf(kind), part ?? null, SECTIONS.indexOf(page)]);
        let entered;
        const limit = Date.now() + 10_000 + delay;
        while (!(entered = await evaluate("(" + arrived.toString() + ")(..." + at + ")")) && Date.now() < limit) await sleep(100);
        // 聚合分组改成原地展开后，这里把收起的行点开。
        if (page === "channels") { await evaluate("[...document.querySelectorAll('[aria-expanded=false]:not([aria-haspopup])')].slice(0, 3).forEach(el => el.click())"); await quiet(); }
        const result = await evaluate("(" + inspect.toString() + ")()");
        const shot = join(run, [label, page.replaceAll("/", "_"), width].join("-") + ".png");
        writeFileSync(shot, Buffer.from((await tab("Page.captureScreenshot")).data, "base64"));
        checked.set(kind, (checked.get(kind) ?? 0) + 1);
        shots.set(kind, [...(shots.get(kind) ?? []), shot]);
        const problems = [...result.problems, ...errors.splice(0).filter((what) => !(fail && /500|test|api/i.test(what))).map((what) => ({ kind: "脚本报错", what: String(what).slice(0, 200) }))];
        if (!entered) problems.push({ kind: "没进到目标页", what: (await evaluate("location.hash + ' ' + document.body.innerText")).slice(0, 120) });
        if (!rendered) problems.push({ kind: "页面没渲染", what: (await evaluate("document.body.innerText")).slice(0, 120) });
        if (fail && !(await evaluate("/失败|错误|出错|没有保存|failed|error|500/i.test(document.body.innerText)"))) problems.push({ kind: "请求失败没有提示", what: "接口全部 500，页面上没有任何说明" });
        for (const problem of problems) found.push({ scenario: label, page, width, ...problem, shot });
        if (label === "海量") {
          // 滚动最大的滚动容器，量最长的一帧间隔。
          const stall = await evaluate("new Promise(done => { const el = [...document.querySelectorAll('*')].filter(e => e.scrollHeight > e.clientHeight + 50 && /auto|scroll/.test(getComputedStyle(e).overflowY)).sort((a, b) => b.scrollHeight - a.scrollHeight)[0]; if (!el) return done(null); let last = performance.now(), worst = 0, n = 0; const step = now => { worst = Math.max(worst, now - last); last = now; el.scrollTop += 600; ++n < 30 ? requestAnimationFrame(step) : done(Math.round(worst)); }; requestAnimationFrame(step); })");
          const metrics = Object.fromEntries((await tab("Performance.getMetrics")).metrics.map((one) => [one.name, one.value]));
          const firsts = [];
          for (let round = 0; round < 3; round++) {
            await tab("Page.navigate", { url: origin + "/?round=" + round + page + "#/" + page });
            const until = Date.now() + 10_000;
            while (!(await evaluate(ready).catch(() => false))) {
              if (Date.now() > until) throw new Error("重新打开 " + page + " 10 秒没渲染出来");
              await sleep(30);
            }
            firsts.push(Math.round(await quiet()));
          }
          numbers.push({ page, width, "首屏ms(3次中位)": firsts.sort((a, b) => a - b)[1], "切页ms": switching, "滚动最长帧ms": stall, "JS堆MB": Math.round(metrics.JSHeapUsedSize / 1048576), "DOM节点": result.nodes });
        }
      }
    if (broken) throw broken;
    await browser.send("Target.disposeBrowserContext", { browserContextId });
  }
  /** 最多同时开 PARALLEL 个页面。 */
  async function all(list) {
    const queue = [...list];
    await Promise.all(Array.from({ length: PARALLEL }, async () => { while (queue.length) await scenario(queue.shift()); }));
  }

  const MAIN = ["board", "requests", "channels", "models", "plugins", "settings"];
  await all([
    { label: "空", widths: [380, 1400], pages: MAIN },
    { label: "登录", widths: [380, 1400], pages: ["login"], signedOut: true },
  ]);
  for (const [name, key] of [["常规渠道", "sk-fake-1"], ["第二个渠道", "sk-fake-2"]]) await api("POST", "upstreams", { name, base_url: upstream, keys: key });
  // 新渠道要先检测完才能接请求。
  const limit = Date.now() + 30_000;
  while ((await api("GET", "state")).channels.some((one) => one.check && one.check.state !== "failed")) {
    if (Date.now() > limit) throw new Error("渠道 30 秒还没检测完");
    await sleep(200);
  }
  const requests = stress ? MASS_REQUESTS : SOME_REQUESTS;
  let sent = 0;
  await Promise.all(Array.from({ length: 64 }, async () => {
    while (sent < requests) {
      sent++;
      const response = await fetch(origin + "/v1/chat/completions", { method: "POST", headers: { authorization: "Bearer sk-fake-client", "content-type": "application/json" }, body: '{"model":"gpt-5","messages":[{"role":"user","content":"hi"}]}' });
      const text = await response.text();
      if (!response.ok) throw new Error("造请求数据失败：" + response.status + " " + text);
    }
  }));
  const state = await api("GET", "state");
  const channel = "channels/" + state.channels[0].id.toString(36).padStart(6, "0");
  const request = "requests/" + (await api("GET", "requests?limit=1")).items[0].id;
  const DETAILS = [channel, "channels/new", request];
  const sweep = (language) => [
    { label: language + "极端", widths: [380, 760, 1400, 2560], pages: [...MAIN, ...DETAILS], change: extreme },
  ];
  await all([
    { label: "常规", widths: WIDTHS, pages: MAIN },
    { label: "常规详情", widths: [380, 1400], pages: DETAILS },
    ...sweep(""),
    { label: "设置各节", widths: [380, 1400], pages: SECTIONS },
    { label: "聚合站点", widths: [380, 1180, 1400], pages: ["channels", "channels/" + (9001).toString(36).padStart(6, "0")], change: grouped },
    { label: "深色极端", widths: [380, 1400], pages: ["board", "requests", "channels", "settings"], change: extreme, dark: true },
    ...(stress ? [{ label: "海量", widths: [1400], pages: ["channels", "requests", "board", "models"], change: mass }] : []),
    { label: "接口报错", widths: [1400], pages: MAIN, fail: true },
    { label: "接口很慢", widths: [1400], pages: ["board", "requests", "channels"], delay: 4000 },
  ]);
  await api("PATCH", "config", { revision: (await api("GET", "state")).revision, set: { "/language": "en" } });
  await all([{ label: "英文极端", widths: [760, 1180], pages: [...MAIN, channel], change: extreme }]);

  const total = [...checked.values()].reduce((sum, n) => sum + n, 0);
  const missed = (only ?? []).filter((page) => !checked.has(page));
  if (!total || missed.length) throw new Error(total ? "--only 里这些页面一项都没查到：" + missed.join(",") : "一项都没查");

  // 总览图：同一页的截图排成网格，再截一张整图。
  const { targetId } = await browser.send("Target.createTarget", { url: "about:blank" });
  const { sessionId } = await browser.send("Target.attachToTarget", { targetId, flatten: true });
  const sheets = [];
  await browser.send("Page.enable", {}, sessionId);
  await browser.send("Emulation.setDeviceMetricsOverride", { width: 1940, height: 900, deviceScaleFactor: 1, mobile: false }, sessionId);
  for (const [page, list] of shots) {
    const html = join(work, page + ".html");
    writeFileSync(html, '<meta charset="utf-8"><body style="margin:0;display:flex;flex-wrap:wrap;gap:4px;background:#888;font:12px sans-serif">' + list.map((shot) => '<figure style="margin:0;width:480px;background:#fff">' + basename(shot) + '<img style="width:480px;display:block" src="' + pathToFileURL(shot) + '"></figure>').join(""));
    await browser.send("Page.navigate", { url: pathToFileURL(html).href }, sessionId);
    const limit = Date.now() + 15_000;
    while (!(await browser.send("Runtime.evaluate", { expression: "location.href.endsWith('.html') && document.readyState === 'complete'", returnByValue: true }, sessionId)).result.value) {
      if (Date.now() > limit) throw new Error("总览图 " + page + " 15 秒没加载完");
      await sleep(50);
    }
    const { cssContentSize } = await browser.send("Page.getLayoutMetrics", {}, sessionId);
    const sheet = join(run, "总览-" + page + ".png");
    writeFileSync(sheet, Buffer.from((await browser.send("Page.captureScreenshot", { captureBeyondViewport: true, clip: { x: 0, y: 0, width: 1940, height: cssContentSize.height, scale: 1 } }, sessionId)).data, "base64"));
    sheets.push(sheet);
  }

  writeFileSync(join(run, "problems.json"), JSON.stringify(found, null, 1));
  // 同一处问题常在多个场景和宽度重复，打印时按内容合并。
  const groups = new Map();
  for (const one of found) {
    const id = one.page.split("/")[0] + "，" + one.kind + "：" + one.what;
    groups.set(id, [...(groups.get(id) ?? []), one]);
  }
  for (const [id, list] of groups) console.log(id + "｜" + list.length + " 处，场景 " + [...new Set(list.map((one) => one.scenario))].join("/") + "，宽 " + [...new Set(list.map((one) => one.width))].join("/") + "｜" + list[0].shot);
  if (stress) {
    console.log("压力数字（只记录，不设上限）：");
    console.table(numbers);
  }
  console.log("总览图：\n" + sheets.join("\n"));
  console.log("查了 " + total + " 项（" + [...checked].map(([page, n]) => page + " " + n).join("，") + "）");
  console.log("共 " + found.length + " 处、" + groups.size + " 种问题，截图在 " + run);
  process.exitCode = found.length ? 1 : 0;
}

try {
  await main();
} catch (error) {
  console.error("跑不下去：" + (error.stack ?? error));
  process.exitCode = 2;
} finally {
  try { await closeBrowser?.(); }
  catch (error) { console.error("关浏览器失败：" + error.message); }
  cleanup();
}
process.exit();
