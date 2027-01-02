import { batch, lifecycle, locale, signal, Storage, UrlScheme } from "nsh";
import { availableLocales, setLocale, t, type TranslationKey } from "nsh/i18n";
import { accountName, ago, lasted, money, until } from "./text";

/** 网关给页面的话：键加参数，页面按当前语言写出来。 */
export interface Said { key: string; args?: Record<string, SaidArg> }
export type SaidArg = string | number | Said | SaidArg[];

function arg(name: string, value: SaidArg): string {
  if (Array.isArray(value)) return new Intl.ListFormat(locale()).format(value.map((one) => arg(name, one)));
  if (typeof value === "object") return say(value);
  // _ms 大到是时刻就写“几分钟前/后”，否则是一段时长。
  if (typeof value === "number" && name.endsWith("_ms")) return value < 1e11 ? lasted(value) : value > Date.now() ? until(value) : ago(value);
  if (typeof value === "number" && name.endsWith("_usd")) return money(value);
  return String(value);
}
/** 网关没话时给 null、"" 或 0。 */
export function say(said: Said | "" | 0 | null | undefined): string {
  if (!said) return "";
  // 网关对没名字的账号只知道编号，名字照页面的写法。
  const id = Number(said.args?.id);
  if (said.key === "login.account_n") return accountName(known.get(id)?.account ?? { id });
  const args = Object.fromEntries(Object.entries(said.args ?? {}).map(([name, value]) => [name, arg(name, value)]));
  if (said.key === "login.key_twice") args.id = [accountName(known.get(id)?.account ?? { id }), known.get(id)?.channel].filter(Boolean).join(" · ");
  return t(said.key as TranslationKey, args as never);
}

// 默认中文，不跟浏览器语言；浏览器另存一份，首屏和登录前不闪。
setLocale("zh");
/** 换界面语言。没有这种语言的文件时用中文。 */
export function useLanguage(code: string) {
  const next = availableLocales().includes(code) ? code : "zh";
  if (next !== locale()) setLocale(next);
  Storage.setItem("language", next).catch((error) => console.warn("language", error));
}

export const why = (error: unknown) => (error instanceof Failure && error.said ? say(error.said) : error instanceof Error ? error.message : String(error));

/** 服务器说不行，或者连不上。message 可以直接给人看。 */
export class Failure extends Error {
  constructor(message: string, readonly code: string, readonly status: number, readonly said?: Said) { super(message); }
}

const KEY = "admin-token";
let base = "";
/** 管理口令。空着就要登录。 */
export const adminToken = signal("");
export const locked = signal(false);

function keep(token: string) {
  adminToken.set(token);
  locked.set(false);
  return Storage.setItem(KEY, token);
}
/** 先拿口令问一次服务器，认了才存。不认抛 Failure。 */
export async function signIn(token: string) {
  await call("GET", "requests?limit=1", undefined, token).catch((error) => { throw error instanceof Failure && error.status === 403 ? new Failure(t("shell.token_refused"), error.code, 403) : error; });
  await keep(token);
}
/** 用托盘给的一次性票换口令。 */
export async function redeem(ticket: string) {
  await keep((await call<{ token: string }>("POST", "session", { ticket })).token);
}
/** 登录前问网关：能不能由它打开浏览器，是不是本机，界面用什么语言。 */
export interface Session { tray: boolean; local: boolean; language: string; version: string; ui_digest: string | null }
export const getSession = () => call<Session>("GET", "session", undefined, "").then((got) => (sawBuild(got.version, got.ui_digest), got));
/** 让网关在默认浏览器里打开一页并登录。 */
export const openSignIn = (open: string) => call<{}>("POST", "session/open", { open }, "");
/** 别的标签页登录后把口令存进了浏览器，读到新的就用。 */
export async function adopt() {
  const token = await Storage.getItem(KEY);
  if (token && token !== adminToken()) batch(() => { adminToken.set(token); locked.set(false); });
}
/** 开机时读回上次的口令。 */
export async function restore() {
  const language = await Storage.getItem("language");
  if (language) useLanguage(language);
  const token = await Storage.getItem(KEY);
  if (token && !adminToken()) adminToken.set(token);
}
/** 托盘不在网页里，由它给地址。 */
export function configure(address: string) { base = address; }
const address = (path: string) => new URL("/api/" + path, base || (UrlScheme.url() ?? "")).href;

function explain(error: unknown) {
  if (error instanceof Error && error.name === "TimeoutError") return new Failure(t("api.timeout"), "timeout", 0);
  return new Failure(t("api.network"), "network", 0);
}

type Method = "GET" | "POST" | "PATCH" | "DELETE";
const writes = new Map<string, Promise<unknown>>();

/** 连点同一个管理动作时，共用正在等待的写入。 */
export async function call<T>(method: Method, path: string, body?: unknown, token = adminToken(), wait = method === "GET" ? 15_000 : 180_000): Promise<T> {
  const url = address(path);
  const payload = body === undefined ? undefined : JSON.stringify(body);
  if (method === "GET") return request<T>(method, url, payload, token, AbortSignal.timeout(wait));
  const key = JSON.stringify([token, method, url, payload]);
  const active = writes.get(key);
  if (active) return active as Promise<T>;
  const pending = request<T>(method, url, payload, token, AbortSignal.timeout(wait)).finally(() => writes.delete(key));
  writes.set(key, pending);
  return pending;
}

async function request<T>(method: Method, url: string, body: string | undefined, token: string, signal: AbortSignal): Promise<T> {
  // x-elaina-admin 是本机管理接口认的口令头，不会发给上游。
  const headers: Record<string, string> = { "x-elaina-admin": token };
  if (body !== undefined) headers["content-type"] = "application/json";
  let response: Awaited<ReturnType<typeof fetch>>;
  try {
    response = await fetch(url, { method, headers, body, signal });
  } catch (error) {
    throw explain(error);
  }
  const status = response.status;
  const text = await response.text().catch((error) => { throw explain(error); });
  let data: unknown;
  try {
    data = text ? JSON.parse(text) : null;
  } catch {
    throw new Failure(t("api.bad_json", { status }), "bad_json", status);
  }
  if (status >= 200 && status < 300) return data as T;
  const error = (data as { error?: { code?: string; say?: Said } } | null)?.error;
  if (status === 403 && error?.code === "forbidden" && token && token === adminToken()) locked.set(true);
  throw new Failure(error?.say ? say(error.say) : t("api.failed", { status }), error?.code ?? "http", status, error?.say);
}

const escape = (part: string) => part.replaceAll("~", "~0").replaceAll("/", "~1");
/** 设置项的路径，例如 pointer("clients", id)。 */
export const pointer = (...at: string[]) => at.map((part) => "/" + escape(part)).join("");
/** 改设置。revision 过期时抛 code 为 conflict 的 Failure，刷新后重试。 */
export const configureServer = (revision: number, set: Record<string, unknown>) =>
  call<{ revision: number; restart_required: boolean }>("PATCH", "config", { revision, set });

/** 撤销前的核对。look 现读我这次改过的那些值；现在就记下改完的样子，撤销时不一样了就不退。
 * 不比版本号：检测结果落盘也会让版本号变。 */
export function guard(look: () => Promise<unknown>) {
  const mine = look().then((now) => JSON.stringify(now));
  mine.catch((error) => console.warn("guard", error)); // 读失败在撤销时由 await mine 抛给用户
  return async () => {
    if (JSON.stringify(await look()) !== (await mine)) throw new Failure(t("common.undo_stale"), "stale", 409);
  };
}
export type Check = ReturnType<typeof guard>;

// ---- 请求，字段照 docs/plans/91-backend-backlog.md 的“请求接口”
export type Protocol = "chat" | "responses" | "messages" | "gemini";
export interface Usage { input: number; cache_read: number; cache_write: number; cache_write_1h: number; output: number; reasoning: number }
export type Result = "ok" | "error" | "empty" | "canceled" | "incomplete";
export type RequestClass = "main" | "subagent" | "workflow" | "compaction" | "auxiliary" | "unknown";
/** 上下文压缩，见 docs/plans/94-compaction.md。 */
export interface Compact { kind: "prompt" | "remote" | "inline"; before: number; out: number; failed: boolean }
export interface Search { count: number; failed: boolean }
export interface Row {
  id: number; time_ms: number;
  key: string; client: string;
  protocol: Protocol; upstream_protocol: Protocol | null;
  task_query: boolean;
  /** 独立搜索接口 /alpha/search，接口一栏不算 Chat。 */
  search_api: boolean;
  model: string; upstream_model: string; reported_model: string; model_mismatch: boolean;
  channel_id: number; channel: string; account_id: number; account: string;
  stream: boolean;
  /** 上游走的是 WebSocket。 */
  upstream_ws: boolean;
  /** null 是不知道，"" 是没有写。effort_sent、tier 同。 */
  effort: string | null; effort_sent: string | null;
  tier: string | null; tier_used: string | null;
  session: string | null;
  result: Result; status: number; attempts: number; aborted: boolean; error: Said | "";
  gw_us: number; ttft_ms: number | null; duration_ms: number;
  /** 输出速率的分子和分母：最后一次尝试的输出（含推理）和它从发给上游到上游说完的毫秒数。不算速率的两个都是 0。合计里是这些请求的和。 */
  gen_ms: number; gen_tokens: number;
  usage: Usage;
  /** 实时快照才有：已收字节和等待数据库行的状态。 */
  flying?: boolean; bytes?: number; awaiting_record?: boolean; model_names?: string[]; handed_ms?: number | null;
  origin: "client" | "plugin" | "probe" | "hidden" | "test"; plugin: string;
  cost_usd: number | null; cost_state: CostState; cost_pending: boolean;
  /** 只有该计价因素让这次请求变贵时才提供：高峰时段、长上下文门槛。 */
  cost_peak?: boolean; cost_over?: number | null;
  class?: RequestClass; compact?: Compact | null; search?: Search | null;
}
/** 输入的总数：没命中的、读缓存的、写缓存的。 */
export const inputOf = (usage: Usage) => usage.input + usage.cache_read + usage.cache_write;
/** 缓存命中率。没有输入就没有比例。 */
export const rateOf = (usage: Usage) => (inputOf(usage) ? usage.cache_read / inputOf(usage) : null);
/** 平均首字延迟。延迟和速率都给总和，几段合起来还是准的。 */
export const firstOf = (sum: { ttft_sum_ms: number; ttft_n: number }) => (sum.ttft_n ? sum.ttft_sum_ms / sum.ttft_n : null);
export const paceOf = (sum: { gen_ms: number; gen_tokens: number }) => (sum.gen_ms ? sum.gen_tokens / (sum.gen_ms / 1000) : null);
/** 筛选条件下全部请求的合计。 */
export type CostState = "ok" | "partial" | "unpriced" | "unknown" | "off" | "pending" | "unclassified";
export type CostCounts = Partial<Record<CostState, number>>;
export interface Totals {
  count: number; rows: number; failed: number; usage: Usage; cost_usd: number | null; cost_counts: CostCounts;
  /** 首字和总耗时各自只加成功且有数据的，次数分开给。 */
  ttft_sum_ms: number; ttft_n: number; duration_sum_ms: number; duration_n: number; first_ms: number | null; last_ms: number | null;
  gen_ms: number; gen_tokens: number;
  account_changes: number; compactions: number; compaction_cost_usd: number | null;
}
type Pairs = [name: string, value: string][];
interface AttemptTiming {
  sent_ms: number | null; first_byte_ms: number | null; first_content_ms: number | null;
  first_text_ms: number | null; last_output_ms: number | null; upstream_end_ms: number | null;
  cleanup_ms: number | null; unknown_event: string | null;
}
export interface Try {
  seq: number; channel: string; account: string; channel_id: number; account_id: number; model_sent: string;
  status: number; started_ms: number | null; duration_ms: number; ttft_ms: number | null; why: Said | ""; protocol: Protocol | null;
  rule: Said | 0; error: Said | null; usage: Usage; usage_state: "complete" | "partial" | "missing";
  timing: AttemptTiming | null;
  req_headers: Pairs; res_headers: Pairs; stream_headers: Pairs;
  effort_sent: string | null;
  effort_reported: string | null;
  model_last: string | null;
  model_matches_sent: boolean;
  tier_sent: string | null;
  tier_reported: string | null;
  top_p_sent: number | null;
  top_p_reported: number | null;
  header_trace?: {
    send: "not_sent" | "unknown" | "http" | "websocket" | "reused_websocket";
    ws_request: Pairs;
    ws_response: Pairs;
  } | null;
  /** ws_fallback：0 没退回，1 冷却中，2 握手状态码，3 连不上，4 超时，5 升级失败，6 请求体不是 JSON，7 没给消息就关闭。ws_error 是原文。 */
  upstream_ws: boolean; ws_fallback: number; ws_error: string | null;
}
export interface Bill {
  seq: number; state: Row["cost_state"]; usd: number | null; source: string; note: Said[];
  /** 没算出来，等着补算。 */
  pending?: boolean;
  /** 按次计费的搜索。 */
  search?: boolean;
  /** 这次尝试里的搜索：次数、每次单价（null 是没有单价）、金额。 */
  searches?: { count: number; per_call: number | null; usd: number | null };
  lines: { kind: "input" | "cache_read" | "cache_write" | "cache_write_1h" | "output"; tokens: number; per_million: number; usd: number }[];
}
/** first_text_ms 是首段正文交给客户端的时间，没有正文和旧记录是 null。 */
export interface Detail extends Row { first_text_ms: number | null; req_headers: Pairs; sent_headers: Pairs; early_headers?: boolean | null; tries: Try[]; bill: Bill[]; can_reprice: boolean; earlier: Try[]; earlier_omitted: number }

/** 能排序的列。 */
export type RequestSort = "time" | "input" | "output" | "cache_rate" | "cost" | "duration" | "ttft";
export interface RequestQuery {
  since?: number; until?: number; channel?: string; account?: string; model?: string; client?: string; key?: string;
  protocol?: string; transport?: string; status?: string; effort?: string; result?: string; session?: string; origin?: string; q?: string; class?: string; cost_state?: string;
  /** 只要编号不大于它的。 */
  upto?: number;
}
const search = (query: object) => Object.entries(query).filter(([, value]) => value !== undefined && value !== "").map(([name, value]) => `${name}=${encodeURIComponent(String(value))}`).join("&");
/** 请求记录的读取上限覆盖响应正文和补查账号名。 */
export async function readRequestLog<T>(run: (signal: AbortSignal) => Promise<T>): Promise<T> {
  const controller = new AbortController();
  let timer: ReturnType<typeof setTimeout> | undefined;
  const deadline = new Promise<never>((_, reject) => {
    timer = setTimeout(() => {
      const error = new Failure(t("api.timeout"), "timeout", 0);
      reject(error);
      controller.abort(error);
    }, 8000);
  });
  try {
    return await Promise.race([run(controller.signal), deadline]);
  } finally {
    clearTimeout(timer);
  }
}

const readAdmin = <T>(path: string, signal?: AbortSignal) => signal
  ? request<T>("GET", address(path), undefined, adminToken(), signal)
  : call<T>("GET", path);

/** 一页请求，默认新的在前。offset 是跳过前面几条。 */
export const listRequests = async (query: RequestQuery & { limit?: number; offset?: number; sort?: RequestSort; asc?: "1" }, signal?: AbortSignal) =>
  named((await readAdmin<{ items: Row[] }>("requests?" + search(query), signal)).items, signal);
export const getTotals = (query: RequestQuery) => readRequestLog((signal) => readAdmin<Totals>("requests/totals?" + search(query), signal));
export const repriceRequest = (id: number) => call("POST", `requests/${id}/cost`);
/** 筛选里能选的模型或客户端，只有来过的。 */
export const getValues = async (field: "model" | "client") => (await call<{ items: string[] }>("GET", "requests/values?field=" + field)).items;
/** 渠道状态里见过的账号，getState 记下，say 和请求记录照它起名。 */
const known = new Map<number, { account: Parameters<typeof accountName>[0]; channel?: string }>();
export async function learn(ids: number[], signal?: AbortSignal) {
  if (ids.every((id) => known.has(id))) return;
  await getState(signal);
  for (const id of ids) if (!known.has(id)) known.set(id, { account: { id } }); // 删掉的账号不再反复查
}
/** 请求记录里只有账号的编号和名字。没名字的从渠道状态里查，页面直接用；账号删了才剩编号。 */
async function named<T extends { account: string; account_id: number }>(rows: T[], signal?: AbortSignal): Promise<T[]> {
  await learn(rows.filter((row) => !row.account && row.account_id).map((row) => row.account_id), signal);
  return rows.map(nameRow);
}
/** 记录和实时行同一处取名。还没见过的账号原样返回，先 `learn`。 */
export function nameRow<T extends { account: string; account_id: number }>(row: T): T {
  const found = !row.account && row.account_id ? known.get(row.account_id) : undefined;
  return found ? { ...row, account: accountName(found.account) } : row;
}
export const getRequest = (id: number) => readRequestLog(async (signal) => {
  const got = await readAdmin<Detail>(`requests/${id}`, signal);
  const [row] = await named([got], signal);
  return { ...row, earlier: await named(got.earlier, signal), tries: await named(got.tries, signal) };
});

// ---- 实时推送
/** 实时连接还通着。断了会自己重连。 */
export const online = signal(true);
type Listener = (event: string, data: unknown) => void;
const listeners = new Set<Listener>();
let running = false;
let stream: AbortController | undefined;
const rest = (ms: number) => new Promise<void>((done) => setTimeout(done, ms));

/** 听 /api/live。每次连上先来一个 open：断开时漏掉的要靠它重取。返回停止函数。 */
export function listen(listener: Listener) {
  listeners.add(listener);
  if (!running) void run();
  return () => { listeners.delete(listener); if (!listeners.size) { stream?.abort(); stream = undefined; } };
}
function hear(frame: string) {
  let event = "message";
  const data: string[] = [];
  for (const line of frame.split("\n")) {
    if (line.startsWith("event:")) event = line.slice(6).trim();
    else if (line.startsWith("data:")) data.push(line.slice(5).trim());
  }
  if (event === "revoked") locked.set(true);
  if (data.length) for (const one of listeners) one(event, JSON.parse(data.join("\n")));
}
async function run() {
  running = true;
  while (listeners.size) {
    // 浏览器对一个主机最多 6 条连接，藏起来的页面不占。
    if (locked() || !adminToken() || lifecycle() === "background") { await rest(500); continue; }
    const mine = stream = new AbortController();
    let heard = Date.now();
    let parked = false;
    const watch = setInterval(() => {
      parked = lifecycle() === "background";
      if (parked || Date.now() - heard > 40000) mine.abort(); // 服务器每 15 秒必发一条
    }, 5000);
    try {
      const reply = await fetch(address("live"), { headers: { "x-elaina-admin": adminToken() }, signal: mine.signal });
      if (reply.status === 403) { locked.set(true); continue; }
      if (!reply.ok || !reply.body) throw new Error(`HTTP ${reply.status}`);
      online.set(true);
      for (const one of listeners) one("open", null);
      const reader = reply.body.getReader();
      const decoder = new TextDecoder();
      for (let pending = ""; ;) {
        const { value, done } = await reader.read();
        if (done) break;
        heard = Date.now();
        const frames = (pending + decoder.decode(value, { stream: true })).split("\n\n");
        pending = frames.pop()!;
        // 一次读到的一起处理，页面只重画一遍：整站导入后一次能来上百条。
        batch(() => frames.forEach(hear));
      }
    } catch (error) {
      if (!mine.signal.aborted) console.warn("live", error);
    } finally {
      clearInterval(watch);
    }
    if (stream !== mine || parked) continue; // 没人听了自己停的，不算断线
    online.set(false);
    await rest(3000);
  }
  running = false;
}

/** 网关的版本，登录页或连上以后才有。断线不清空。 */
export const version = signal("");
const RELOADED = "elainahub-reloaded-build";
const page = (globalThis as { top?: {
  document?: { querySelector(selector: string): { content: string } | null };
  sessionStorage?: { getItem(key: string): string | null; setItem(key: string, value: string): void; removeItem(key: string): void };
  history: { state: unknown; replaceState(state: unknown, unused: string, url: string): void };
  location: { href: string; reload(): void; replace(url: string): void };
} }).top;
let loadedDigest: string | undefined;
let seenDigest: string | null = null;
let reloaded = "";
/** 浏览器重新加载最外层页面。托盘没有 top。 */
function sawBuild(now?: string, digest?: string | null) {
  if (loadedDigest === undefined) {
    loadedDigest = "";
    try {
      loadedDigest = page?.document?.querySelector('meta[name="elainahub-ui-digest"]')?.content ?? "";
    } catch (error) {
      console.warn("UI digest", error);
    }
  }
  const before = loadedDigest || seenDigest;
  const changedUi = before && digest !== before ? digest : "";
  const changedVersion = now && version() && now !== version();
  if (now) version.set(now);
  if (digest) seenDigest = digest;
  if (!page) return;
  const target = changedUi || (changedVersion ? now : "");
  const loaded = loadedDigest === digest ? loadedDigest : "";
  try {
    const url = new URL(page.location.href);
    const attempted = url.searchParams.get(RELOADED);
    if (target && (attempted === target || reloaded === target)) return;
    if (!target && attempted && (attempted === loaded || attempted === now)) {
      url.searchParams.delete(RELOADED);
      page.history.replaceState(page.history.state, "", url.href);
    }

    let saved = false;
    try {
      const stored = page.sessionStorage;
      const last = stored?.getItem(RELOADED);
      if (loaded && last === loaded) stored?.removeItem(RELOADED);
      if (target && last === target) return;
      if (target && stored) {
        stored.setItem(RELOADED, target);
        saved = true;
      }
    } catch (error) {
      console.warn("reload storage", error instanceof Error ? error.name : "unavailable");
    }
    if (!target) return;
    reloaded = target;
    if (saved) {
      page.location.reload();
    } else {
      url.searchParams.set(RELOADED, target);
      page.location.replace(url.href);
    }
  } catch (error) {
    console.warn("reload page", error instanceof Error ? error.name : "unavailable");
  }
}
/** 跟着网关的界面语言走，别处改的也跟上。返回停止函数。 */
export function followHello() {
  let seen = "";
  return listen((event, data) => {
    if (event !== "hello" && event !== "config") return;
    const { language, version: now, ui_digest } = data as { language: string; version?: string; ui_digest?: string | null };
    sawBuild(now, ui_digest);
    if (language !== seen) useLanguage(seen = language);
  });
}

// ---- 模型名和价格，形状照 src/admin/state.rs 的 names() 和 plugins/cost
/** effort 是从名字里拆出来的强度。 */
export interface Member { channel_id: number; model: string; effort: string | null }
export type Ability = "vision" | "pdf" | "audio_in" | "audio_out" | "video_in" | "image_out" | "tools" | "parallel_tools" | "tool_choice" | "schema" | "web_search" | "cache" | "computer";
/** 价表对这个模型的说明。can 只列价表写 true 的；efforts 从低到高，空的是会思考但没写档位。 */
export interface About { context: number | null; output: number | null; can: Ability[]; efforts: string[]; thinks: "no" | "yes" | "always" | "default" | null; effort: string | null; deprecated: boolean; released: string | null }
export interface Official { official: string; vendor: string; pattern: string; builtin: boolean; changed: boolean; enabled: boolean; members: Member[]; about: About | null }
export interface Loose { model: string; channel_ids: number[]; enabled: boolean; unsplit: boolean }
/** 配置里的 [[model]]：别名和分组，targets 前面的先用。 */
export interface Target { upstream: number; model: string }
export interface ModelsState { revision: number; restrict_models: boolean; names: Official[]; unnamed: Loose[]; exposed: { n: number; custom: number; total: number }; channels: { id: number; name: string; enabled: boolean }[]; models: { name: string; targets: Target[] }[] }
/** 一档价格，美元每百万 token。 */
export interface Rate { in: number; out: number; read?: number; write?: number; write_1h?: number; over?: number; week?: unknown; tier?: string; from?: string }
/** 搜索单价是美元/次。没有 search 是没有单价，0 是不另收费；没有 alpha_search 就用 search。 */
export interface SearchPrices { search?: number; alpha_search?: number }
export interface PriceEntry extends Rate, SearchPrices { more?: Rate[]; kept?: string }
/** 手填的价：只有 token 价是“输入/输出/…”字符串（0 可能存成数字），带搜索单价的是对象。 */
export type OwnPrice = string | number | (Partial<Pick<Rate, "in" | "out" | "read" | "write" | "write_1h">> & SearchPrices);
export interface Held { name: string; known: boolean; changes: { tier?: string; over?: number; week?: boolean; field: string; old: number | null; new: number | null }[] }
export interface Prices { updated: string; models: Record<string, PriceEntry>; held: Held[] | null; own: Record<string, OwnPrice> | null; fetched_ms: number | null; error: Said | null }
export const getModels = () => call<ModelsState>("GET", "state");
export const getPrices = () => call<Prices>("GET", "prices");
export const refreshPrices = () => call<Prices>("POST", "prices/refresh");
export const acceptPrices = (models: string[]) => call<Prices>("POST", "prices/accept", { models });
export const previewNames = async (name: string, pattern: string) => (await call<{ models: string[] }>("POST", "names/preview", { name, pattern })).models;

// ---- 渠道，字段照 src/types.rs 的 ChannelView、AccountView 和 LoginStatus
export type AccountKind = "api_key" | "codex" | "claude" | "client_login";
export type Strategy = "round_robin" | "random" | "most_left" | "least_busy";
export type AccountState =
  | { state: "ready" | "disabled" | "full" | "refreshing" }
  | { state: "cooling"; until_ms: number; rule: number; reason: Said }
  | { state: "needs_login" | "restricted"; reason: Said; cause?: string };
/** 读不到时只有 error，数字是空的，不是 0。 */
export interface Balance { left: number | null; used: number | null; total: number | null; currency: string; low: boolean; unlimited: boolean; checked_ms: number; error: Said | null; rate: number | null; rate_why: Said | null }
export interface QuotaWindow { total_usd?: number; quota_source?: "estimate" | "lower" | "borrowed" | "pending"; label: string; used_permille: number; reset_at_ms: number; seen_at_ms: number }
export interface Account {
  id: number; label: string; note: string; kind: AccountKind; key_tail: string; email: string; plan: string;
  enabled: boolean; priority: number; concurrency: number; rpm: number; proxy: string;
  status: AccountState; limited: { what: Said; until_ms: number; reason: Said }[]; notice: Said[];
  windows: QuotaWindow[]; balance: Balance | null; plan_quota: boolean; usage_checked_ms: number; usage_error: Said | null;
  plan_expires_ms: number | null; reset_credits: { available: number; expires_ms: number | null } | null;
  inflight: number; token_expires_at_ms: number | null; last_error: Said | null; last_used_ms: number;
  recent: boolean[];
  /** 请求头覆盖，值已遮住。 */
  headers: Record<string, string>;
}
export interface Endpoint { protocol: Protocol; status: "yes" | "no" | "unknown"; prefix: string; reason: Said; manual: boolean }
export interface Discovery { messages_web_search?: WebSearchModels; base_url: string; vendor: string; endpoints: Endpoint[]; models: string[]; quota: Said[]; latency_ms: number | null; checked_at_ms: number }
export interface HiddenCheck { account: number; model: string; tokens: number | null; checked_at_ms: number; error: Said | null; verdict: "signal" | "no_evidence" | "insufficient"; say: Said }
export interface Spent { spent: number; today: number; estimated: boolean; unpriced_tokens: number; start: string; resets: string | null; price_error: Said | null }
/** 一个地址下哪些上游模型能联网搜索。 */
export interface WebSearchModels { prefix: string; models: Record<string, boolean> }
export interface Channel {
  web_search: Partial<Record<Protocol, WebSearchModels>>;
  /** discovery.models 是手写的列表。 */
  models_written: boolean;
  id: number; name: string; enabled: boolean; strategy: Strategy; sticky: boolean; proxy: string;
  own_strategy: Strategy | null; own_sticky: boolean | null;  accounts: Account[]; discovery: Discovery; aliases: Record<string, string>; base_url: string; preset: string; allow_private: boolean;
  websocket: boolean;
  own_stream_timeout: number | null;
  own_first_timeout: number | null;
  /** 写成 "429, 500-599"，空串是只用内置规则。 */
  retry_codes: string;
  /** 官方 Anthropic 渠道才有。 */
  spend: { has_key: boolean; credit: number; credit_day: number; credit_since: string } | null;
  hidden: HiddenCheck[]; check: { state: "waiting" | "running" | "failed"; account: number; reason: Said | null; retry_ms: number } | null;
}
export type LoginWay = "oauth" | "api_key" | "client";
export interface Preset { id: string; name: string; base_url: string; allow_private: boolean; logins: LoginWay[] }
export interface ServerState { revision: number; presets: Preset[]; channels: Channel[]; sites: Site[]; clients: ClientKey[] }
export const getState = async (signal?: AbortSignal) => {
  const got = await readAdmin<ServerState>("state", signal);
  for (const channel of got.channels) for (const account of channel.accounts) known.set(account.id, { account, channel: channel.name });
  return got;
};

// ---- 整站导入（new-api、sub2api）
type SiteKind = "new_api" | "sub2api";
/** 一个站点就是页面上的一个渠道。groups 是分组名对渠道编号，ratios 里没有的是没读到倍率。粘贴密钥来的 kind 是空的，不能同步。synced_at_ms 在网关重启后是空的。 */
export interface Site {
  id: number; name: string; kind: SiteKind | null; base_url: string; user: string; enabled: boolean;
  /** ratio 是倍率低的先用，manual 是用户自己排。 */
  order: "ratio" | "manual";
  groups: Record<string, number>; ratios: Record<string, number>; /** 导过几把密钥。 */ keys: number; can_sync: boolean; synced_at_ms: number | null;
  /** 整站共用的余额；null 是这个站点的分组仍逐个密钥查（贴密钥导入的）。 */
  balance: Balance | null;
  /** 看不到余额、倍率时的原因码，看得到是 null。站点的原话在 balance.error。 */
  why: { balance: "site.no_login" | "site.login_expired" | "site.not_checked" | "site.query_failed" | null; ratio: "site.no_login" | "site.no_ratio" | null };
}
/** 能导的一把密钥。id 是它在站点上的编号，粘贴来的是第几把。channel 是导进了哪个渠道。能用的也可能有 why：sub2api 没问到模型。 */
export interface SiteKey { id: number; name: string; key_tail: string; group: string; platform: string; ratio: number | null; models: string[]; channel: number | null; usable: boolean; why: Said | null; /** 只有粘贴来的有：对上的是名单里哪一把。 */ token?: number | null }
/** 导过的给编号就行；user 空着时 secret 是访问令牌；keys 是粘贴的密钥，一行一把，可以写“密钥,名称”。 */
export type SiteSource = { id: number } | { base_url: string; user: string; secret: string; user_id?: number } | { base_url: string; keys: string };
export interface Importing { done: number; total: number; failed: number }
export interface Skipped { name: string; why: Said }
/** 同步停用了哪些：站点上没了的分组，和没了的密钥对应的账号；还有哪些分组的倍率变了，from 空着是以前没读到。 */
type SyncedAccount = { channel: string; id: number; label: string };
/** 同步改了什么。removed 是挪空删掉的渠道，kept 是挪空了但还有模型指着的渠道，keyless 是没有密钥加不了的分组，linked 是本地已有、对上了站点密钥的账号，need_paste 是站点不让读明文的密钥。 */
export interface Synced {
  added: { name: string; group: string }[]; linked: { id: number; label: string; group: string }[]; need_paste: { name: string; group: string }[]; moved: { id: number; label: string; from: string; to: string }[];
  restored: SyncedAccount[]; restored_groups: string[]; accounts: SyncedAccount[]; groups: string[]; removed: string[]; kept: string[];
  ratios: { group: string; from: number | null; to: number }[]; keyless: string[]; skipped: Skipped[];
  /** 站点上启用着、以前没选的密钥。 */
  unpicked: { name: string; group: string }[];
}
export const getImporting = async () => (await call<{ importing: Importing | null }>("GET", "sites")).importing;
export const stopImport = () => call("POST", "sites/stop");
/** reveal 是能不能读到完整密钥，null 是问不出来。keyless 是站点列出、没有任何密钥的分组。粘贴到没登录过的地址不知道是哪种站点，kind 是空的。 */
export interface SiteListing { kind: Site["kind"]; base_url: string; reveal: boolean | null; keys: SiteKey[]; keyless: { group: string; ratio: number | null; platform: string }[] }
export const lookSite = (from: SiteSource) => call<SiteListing>("POST", "sites/look", from);
/** 登录来的用 tokens 说导哪几把，粘贴来的只交要导的那几行。几百把要好几分钟，最多等一小时。同地址有粘贴来的站点就给它补上登录，回答里多了同步的那几项。 */
export const importSite = (from: SiteSource & { tokens?: number[] }) => call<{ id: number | null; channels: number[]; added: number; skipped: Skipped[] } & (Omit<Synced, "added"> | { linked?: undefined; need_paste?: undefined })>("POST", "sites/import", from, undefined, 3_600_000);
/** 给粘贴来的站点补登录，或者换登录，接着同步一次。user 空着时 secret 是访问令牌。 */
export const loginSite = (id: number, login: { user: string; secret: string; user_id?: number }) => call<Synced>("POST", `sites/${id}/login`, login, undefined, 3_600_000);
export const syncSite = (id: number) => call<Synced>("POST", `sites/${id}/sync`, undefined, undefined, 3_600_000);

/** 加了、更新了、没加进去的账号。rejected 是第几条和原因，notes 是账号编号和要说的话。 */
export interface ImportReport { added: number[]; updated: number[]; rejected: [number, Said][]; blank: number; notes: [number, Said][] }
export type LoginStatus = { ticket: string } & (
  | { state: "waiting"; url: string; expires_at_ms: number; listening: boolean; note: Said | null; code: string | null }
  | { state: "done"; account: number }
  | { state: "failed"; reason: Said });
export interface NewChannel { name?: string; base_url?: string; keys?: string; discovery?: Discovery; preset?: string; login?: LoginWay; channel?: string }
export const discover = (base_url: string, key: string) => call<Discovery>("POST", "discover", { base_url, key });
export const createChannel = (fields: NewChannel) => call<{ id: number; accounts: ImportReport; login?: LoginStatus }>("POST", "upstreams", fields);
/** 重新检测接口和模型。 */
export const rediscover = (id: number) => call<Channel>("POST", `upstreams/${id}/rediscover`);
/** match 是像它自称的那个模型，mismatch 是不像，unknown 是看不准或参考库里没有，"" 是没有有效样本。 */
export type Verdict = "match" | "mismatch" | "unknown" | "";
export interface Fingerprint { account: number; model: string; valid: number; verdict: Verdict; top: [string, number][]; error: Said | null; hidden: HiddenCheck | null }
/** 测试只有这一种：发 3 个请求让上游报随机数，拿分布和参考库比；hidden 是同时再发一句 hi 量隐藏提示词。都记账。 */
export const fingerprint = (channel_id: number, account_id?: number, model = "", hidden = true) => call<Fingerprint>("POST", "try", { channel_id, account_id, model, hidden });
export const addKeys = (id: number, keys: string) => call<ImportReport>("POST", `upstreams/${id}/accounts`, { keys });
export const addClientLogin = (id: number) => call<ImportReport>("POST", `upstreams/${id}/accounts`, { kind: "client_login" });
/** content 是登录文件的内容；local 读这台电脑上的登录，只在用户点了以后用。 */
export const importAccounts = (id: number, from: { content: string } | { local: "codex" | "claude" }) => call<ImportReport>("POST", `upstreams/${id}/import`, from);
export const startLogin = (id: number, kind: "codex" | "claude") => call<LoginStatus>("POST", `upstreams/${id}/login`, { kind });
export const loginStatus = (ticket: string) => call<LoginStatus>("GET", `login/${ticket}`);
export const deviceLogin = (ticket: string) => call<LoginStatus>("POST", `login/${ticket}/device`);
export const cancelLogin = (ticket: string) => call<unknown>("DELETE", `login/${ticket}`);
export const finishLogin = (ticket: string, url: string) => call<LoginStatus>("POST", `login/${ticket}/callback`, { url });
export const accountAction = (id: number, action: "reset" | "refresh" | "quota" | "reset-credit") => call<{ message?: Said | null; balance?: Balance }>("POST", `accounts/${id}/${action}`);
/** 账号的凭据原文。不带 value 是查看，带上是改成它。 */
export const accountSecret = async (id: number, value?: string) => (await call<{ content?: string }>("POST", `accounts/${id}/secret`, { value })).content ?? "";

// ---- 用量和额度（看板、渠道页）
export type UsageBy = "minute" | "hour" | "day" | "model" | "hour_model" | "upstream" | "account" | "key" | "protocol";
export interface UsageRow {
  /** 分钟或小时起点的毫秒、模型名、渠道或账号编号、密钥编号、接口名。hour_model 的 name 是模型。 */
  key: string; name: string;
  requests: number; errors: number; rated: number; usage: Usage;
  /** 按渠道和账号分时是上游首字，其余是请求首字。 */
  ttft_sum_ms: number; ttft_n: number; gen_ms: number; gen_tokens: number; cost_usd: number | null;
  cost_counts: CostCounts; cost_listed: CostCounts;
}
/** 从 from 到 to（不含，默认到现在），按整点算；minute 只有最近一小时。不含网关自己发的检测和测试。 */
export const getUsage = (by: UsageBy, from: number, to?: number) => call<{ items: UsageRow[] }>("GET", `usage?by=${by}&from_ms=${from}${to === undefined ? "" : `&to_ms=${to}`}`);
/** 从某一刻起的用量，按渠道或账号合并，key 是编号。 */
export const usageSince = async (by: "upstream" | "account", from: number) => (await getUsage(by, from)).items;

/** 网关挂出来的问题，level 是 error、warn、info。最严重的在前。 */
export interface Banner { code: string; level: string; say: Said; time_ms: number }

// ---- 插件页
/** 插件清单里的文字：直接一串，或者按语言分开写。 */
export type Words = Record<string, string> | string | undefined;
export interface PluginSetting { key: string; type: string; default: unknown; choices?: string[]; label?: Words; note?: Words }
export interface PluginAction { id: string; slot?: string; label: Words; confirm?: Words }
export interface Plugin {
  id: string; version: string; form: "builtin" | "dll" | "missing"; enabled: boolean; stopped: Said | null; warning: Said | null; sha256: string; last_error: Said | null;
  settings: Record<string, unknown> | null;
  manifest: { name?: Words; about?: Words; off?: Words; edits?: boolean; spends?: boolean; group?: string; icon?: string; setting?: PluginSetting[]; action?: PluginAction[]; view?: { slot: string; label: Words }[]; text?: Record<string, Words> };
}
export interface PluginTable { columns: { key: string; kind: string; label: Words; values?: Record<string, Words> }[]; rows: unknown[][]; more?: boolean }
export interface PluginEvent { time_ms: number; plugin: string; kind: string; title: Said | null; text: Said }
export interface PluginList { items: Plugin[]; paused: Said | null; events: PluginEvent[] }

// ---- 设置页
export interface ClientKey { id: string; codex_profile?: string; models: string[]; enabled: boolean; role: "inference" | "detector"; key_tail: string; usable: boolean }
export interface SettingsState {
  version: string; revision: number; language: string; listen: string; address: string; allowed_hosts: string[]; proxy: string; close_to_tray: boolean;
  sticky_minutes: number; quota_percent: number; retry_empty: boolean; retry_search: boolean; strategy: Strategy; sticky: boolean; wait_timeout: number; max_body_mb: number; max_total_body_mb: number; max_tries: number; max_same_channel_retries: number; retry_delay_ms: number; auto_disable_times: number; stream_timeout: number; first_timeout: number;
  stream_header_after: number; stream_keepalive: number; stream_preamble_idle: number; stream_progress_timeout: number;
  image_base_url: string;
  storage: { detail_days: number; finding_days: number; max_mb: number; image_days: number; image_max_mb: number }; data_dir: string; clients: ClientKey[];
  headers: { enabled: boolean; keep_days: number };
}
export interface Phone { key: string | null; addresses: string[]; error: Said | null }
export interface Update { channel: "release" | "prerelease"; auto: boolean; latest: string | null; newer: boolean; url: string | null; checked_ms: number | null; installed: boolean; step: UpdateStep | null; error: Said | null }
/** 正在做的更新走到哪一步。done 和 total 是字节数。 */
export type UpdateStep = { name: "downloading"; done: number; total: number } | { name: "waiting" } | { name: "installing" };
export interface DiskUsage { disk_bytes: number; limit_bytes: number; oldest_ms: number; error: Said | null }
export interface Backup { n: number; bytes: number }
export interface StoragePart { kind: string; bytes: number }
