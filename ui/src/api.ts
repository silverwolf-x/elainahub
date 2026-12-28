import { lifecycle, signal, Storage, UrlScheme } from "nsh";

/** 服务器说不行，或者连不上。message 可以直接给人看。 */
export class Failure extends Error {
  constructor(message: string, readonly code: string, readonly status: number) { super(message); }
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
  await call("GET", "requests?limit=1", undefined, token);
  await keep(token);
}
/** 用托盘给的一次性票换口令。 */
export async function redeem(ticket: string) {
  await keep((await call<{ token: string }>("POST", "session", { ticket })).token);
}
/** 开机时读回上次的口令。 */
export async function restore() {
  const token = await Storage.getItem(KEY);
  if (token && !adminToken()) adminToken.set(token);
}
/** 托盘不在网页里，由它给地址。 */
export function configure(address: string) { base = address; }
const address = (path: string) => new URL("/api/" + path, base || (UrlScheme.url() ?? "")).href;

function explain(error: unknown) {
  if (error instanceof Error && error.name === "TimeoutError") return new Failure("等太久了，没有回应。请重试。", "timeout", 0);
  return new Failure("连不上 elainahub。请确认程序还在运行，然后重试。", "network", 0);
}

/** 调用 /api 下的一个接口。失败抛 Failure。 */
export async function call<T>(method: "GET" | "POST" | "PATCH" | "DELETE", path: string, body?: unknown, token = adminToken()): Promise<T> {
  // x-elaina-admin 是本机管理接口认的口令头，不会发给上游。
  const headers: Record<string, string> = { "x-elaina-admin": token };
  if (body !== undefined) headers["content-type"] = "application/json";
  let status = 0;
  let text = "";
  try {
    const response = await fetch(address(path), { method, headers, body: body === undefined ? undefined : JSON.stringify(body), signal: AbortSignal.timeout(method === "GET" ? 15000 : 180000) });
    status = response.status;
    text = await response.text();
  } catch (error) {
    throw explain(error);
  }
  let data: any = null;
  try {
    data = text ? JSON.parse(text) : null;
  } catch {
    throw new Failure(`看不懂服务器的回应（${status}）。`, "bad_json", status);
  }
  if (status >= 200 && status < 300) return data as T;
  if (status === 403 && data?.error?.code === "forbidden" && token === adminToken()) locked.set(true);
  throw new Failure(data?.error?.message_zh ?? `请求失败（${status}）`, data?.error?.code ?? "http", status);
}

const escape = (part: string) => part.replaceAll("~", "~0").replaceAll("/", "~1");
/** 设置项的路径，例如 pointer("clients", id)。 */
export const pointer = (...at: string[]) => at.map((part) => "/" + escape(part)).join("");
/** 改设置。revision 过期时抛 code 为 conflict 的 Failure，刷新后重试。 */
export const configureServer = (revision: number, set: Record<string, unknown>) =>
  call<{ revision: number; restart_required: boolean }>("PATCH", "config", { revision, set });

// ---- 请求，字段照 docs/plans/91-backend-backlog.md 的“请求接口”
export type Protocol = "chat" | "responses" | "messages" | "gemini";
export interface Usage { input: number; cache_read: number; cache_write: number; cache_write_1h: number; output: number; reasoning: number }
export type Result = "ok" | "error" | "empty" | "canceled" | "incomplete";
export interface Row {
  id: number; time_ms: number;
  key: string; client: string;
  protocol: Protocol; upstream_protocol: Protocol | null;
  model: string; upstream_model: string; reported_model: string; model_mismatch: boolean;
  channel_id: number; channel: string; account_id: number; account: string;
  stream: boolean;
  /** ws 后端还没有发，界面先认得。 */
  transport: "http" | "sse" | "ws" | null;
  /** null 是不知道，"" 是没有写。effort_sent、tier 同。 */
  effort: string | null; effort_sent: string | null;
  tier: string | null; tier_used: string | null;
  session: string | null;
  result: Result; status: number; attempts: number; aborted: boolean; error: string;
  gw_us: number; ttft_ms: number | null; duration_ms: number;
  usage: Usage;
  origin: "client" | "plugin" | "probe" | "hidden" | "test"; plugin: string; replay_of: number | null;
  cost_usd: number | null; cost_state: "ok" | "partial" | "unpriced" | "unknown" | "off"; cost_pending: boolean;
}
export interface Stats {
  count: number; failed: number; usage: Usage;
  cache_rate: number | null; cost_usd: number | null; cost_unknown: number | null;
  ttft_ms: number | null; duration_ms: number | null; first_ms: number | null; last_ms: number | null;
  account_changes: number | null;
}
type Pairs = [name: string, value: string][];
export interface Try {
  seq: number; channel: string; account: string; channel_id: number; account_id: number; model_sent: string;
  status: number; duration_ms: number; ttft_ms: number | null; why: string; protocol: Protocol | null;
  req_headers: Pairs; res_headers: Pairs; stream_headers: Pairs;
}
export interface Bill {
  seq: number; state: Row["cost_state"]; usd: number | null; source: string; note: string;
  lines: { kind: "input" | "cache_read" | "cache_write" | "cache_write_1h" | "output"; tokens: number; per_million: number; usd: number }[];
}
export interface Detail extends Row { req_headers: Pairs; sent_headers: Pairs; tries: Try[]; bill: Bill[] }

export interface RequestQuery {
  before?: number; limit?: number; since?: number; until?: number; channel?: string; account?: string; model?: string; client?: string; key?: string;
  protocol?: string; stream?: string; effort?: string; result?: string; session?: string; origin?: string; q?: string; stats?: "1";
}
/** 一页请求，新的在前。往后翻把最后一条的编号给 before。 */
export function listRequests(query: RequestQuery) {
  const search = Object.entries(query).filter(([, value]) => value !== undefined && value !== "").map(([name, value]) => `${name}=${encodeURIComponent(String(value))}`).join("&");
  return call<{ items: Row[]; stats?: Stats }>("GET", "requests?" + search);
}
export const getRequest = (id: number) => call<Detail>("GET", `requests/${id}`);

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
  return () => { listeners.delete(listener); if (!listeners.size) stream?.abort(); };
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
        frames.forEach(hear);
      }
    } catch (error) {
      if (!mine.signal.aborted) console.warn("live", error);
    } finally {
      clearInterval(watch);
    }
    if (!listeners.size || parked) continue;
    online.set(false);
    await rest(3000);
  }
  running = false;
}

// ---- 上下文压缩，见 docs/plans/94-compaction.md。后端没合进来时这些字段都没有。
export type RequestClass = "main" | "subagent" | "workflow" | "compaction" | "auxiliary" | "unknown";
export interface Compact { kind: "prompt" | "remote" | "inline"; before: number; out: number; after: number | null }
export interface Row { class?: RequestClass; compact?: Compact | null }
export interface Stats { compactions?: number; compaction_cost_usd?: number | null }
export interface RequestQuery { class?: string }

// ---- 模型名和价格，形状照 src/admin/state.rs 的 names() 和 plugins/ft-cost
export interface Member { channel_id: number; model: string }
export interface Official { official: string; vendor: string; pattern: string; builtin: boolean; changed: boolean; enabled: boolean; members: Member[] }
export interface Loose { model: string; channel_ids: number[]; enabled: boolean }
export interface ModelsState { revision: number; names: Official[]; unnamed: Loose[]; channels: { id: number; name: string; enabled: boolean }[] }
/** 一档价格，美元每百万 token。 */
export interface Rate { in: number; out: number; read?: number; write?: number; write_1h?: number; over?: number; week?: unknown; tier?: string; from?: string }
export interface PriceEntry extends Rate { more?: Rate[]; kept?: string }
export interface Held { name: string; known: boolean; changes: { tier?: string; over?: number; week?: boolean; field: string; old: number | null; new: number | null }[] }
export interface Prices { updated: string; models: Record<string, PriceEntry>; held: Held[] | null; fetched_ms: number | null; error: string | null }
export const getModels = () => call<ModelsState>("GET", "state");
export const getPrices = () => call<Prices>("GET", "prices");
export const refreshPrices = () => call<Prices>("POST", "prices/refresh");
export const acceptPrices = (models: string[]) => call<Prices>("POST", "prices/accept", { models });
export const previewNames = async (pattern: string) => (await call<{ models: string[] }>("POST", "names/preview", { pattern })).models;
export const tryModel = (channel_id: number, model: string) => call<{ error?: string | null; duration_ms: number }>("POST", "try", { channel_id, model });

// ---- 看板：小时汇总和账号额度
export type UsageBy = "hour" | "model" | "upstream" | "account" | "client";
export interface UsageRow {
  /** 小时起点的毫秒、模型名、渠道或账号编号、客户端程序名。 */
  key: string; name: string;
  requests: number; errors: number; usage: Usage;
  ttft_ms: number | null; tokens_per_s: number | null; cost_usd: number | null; unpriced: number | null;
}
/** 从 from（按整点）到现在。接口没有结束时间。 */
export const getUsage = (by: UsageBy, from: number) => call<{ items: UsageRow[] }>("GET", `usage?by=${by}&from_ms=${from}`);
export interface BoardAccount {
  id: number; label: string; email: string; enabled: boolean;
  kind: "api_key" | "codex" | "claude" | "client_login";
  status: { state: string };
  windows: { label: string; used_permille: number; reset_at_ms: number }[];
}
export const getAccounts = () => call<{ channels: { id: number; name: string; accounts: BoardAccount[] }[] }>("GET", "state");
