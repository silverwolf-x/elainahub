import { batch, signal } from "nsh";
import { type BoardAccount, getAccounts, getUsage, listRequests, type Stats, type UsageBy, type UsageRow } from "../../api";
import { go, setQuery } from "../../shell/routes";
import * as T from "../../text";
import { toast } from "../../ui";

export type Range = "today" | "week" | "month" | "all";
export type Metric = "cost" | "count" | "tokens";
export type Dim = "model" | "channel" | "account" | "client";
export const RANGES = [{ value: "today" as const, text: "今天" }, { value: "week" as const, text: "7 天" }, { value: "month" as const, text: "30 天" }, { value: "all" as const, text: "全部" }];
export const METRICS = [{ value: "cost" as const, text: "花费" }, { value: "count" as const, text: "请求" }, { value: "tokens" as const, text: "Token" }];
export const DIMS = [{ value: "model" as const, text: "模型" }, { value: "channel" as const, text: "渠道" }, { value: "account" as const, text: "账号" }, { value: "client" as const, text: "客户端" }];
const BY: Record<Dim, UsageBy> = { model: "model", channel: "upstream", account: "account", client: "client" };
const HOUR = 3600000;

export const range = signal<Range>("month");
export const metric = signal<Metric>("cost");
export const dim = signal<Dim>("model");
/** 在图上点中的那一天（当天零点）。 */
export const day = signal<number | null>(null);

/** first*、speed* 由每行的平均值还原，只是近似：接口不给首字和速度各算了几个请求。 */
export interface Sum { requests: number; errors: number; input: number; cacheRead: number; output: number; cost: number; unpriced: number; firstSum: number; firstN: number; speedTokens: number; speedSeconds: number }
export const zero = (): Sum => ({ requests: 0, errors: 0, input: 0, cacheRead: 0, output: 0, cost: 0, unpriced: 0, firstSum: 0, firstN: 0, speedTokens: 0, speedSeconds: 0 });
function add(into: Sum, row: UsageRow, sign = 1) {
  const u = row.usage;
  into.requests += sign * row.requests;
  into.errors += sign * row.errors;
  into.input += sign * (u.input + u.cache_read + u.cache_write);
  into.cacheRead += sign * u.cache_read;
  into.output += sign * u.output;
  into.cost += sign * (row.cost_usd ?? 0);
  into.unpriced += sign * (row.unpriced ?? 0);
  if (row.ttft_ms != null) { const n = Math.max(1, row.requests - row.errors); into.firstSum += sign * row.ttft_ms * n; into.firstN += sign * n; }
  if (row.tokens_per_s) { into.speedTokens += sign * u.output; into.speedSeconds += (sign * u.output) / row.tokens_per_s; }
}
export const firstOf = (s: Sum) => (s.firstN > 0 ? s.firstSum / s.firstN : null);
export const speedOf = (s: Sum) => (s.speedSeconds > 0 ? s.speedTokens / s.speedSeconds : null);
export const valueOf = (s: Sum, m: Metric) => (m === "cost" ? s.cost : m === "count" ? s.requests : s.input + s.output);
export const show = (value: number, m: Metric) => (m === "cost" ? T.money(value) : m === "count" ? T.count(value) : T.tokens(value));

export interface Bucket extends Sum { at: number; label: string }
export interface Group extends Sum { id: string; name: string; before: Sum | null; rank: number; move: number | null; ttft: number | null; speed: number | null }

const midnight = (at = Date.now()) => new Date(at).setHours(0, 0, 0, 0);
/** 用日历加减，夏令时那天也落在零点。 */
const shift = (at: number, days: number) => { const d = new Date(at); d.setDate(d.getDate() + days); return d.getTime(); };
function span() {
  const picked = day();
  if (picked !== null) return { from: picked, to: shift(picked, 1), prev: shift(picked, -1) };
  const days = { today: 1, week: 7, month: 30, all: 0 }[range()];
  const to = shift(midnight(), 1);
  if (!days) return { from: 0, to, prev: null };
  return { from: shift(to, -days), to, prev: shift(to, -2 * days) };
}

export const phase = signal<"loading" | "ready" | "failed">("loading");
export const problem = signal("");
export const hours = signal<UsageRow[]>([]);
export const buckets = signal<Bucket[]>([]);
export const days = signal<Bucket[]>([]);
export const totals = signal<Sum>(zero());
export const previous = signal<Sum | null>(null);
export const timing = signal<Stats | null>(null);
export const groups = signal<Group[]>([]);
export const accounts = signal<{ channel: number; channelName: string; account: BoardAccount }[]>([]);

/** 接口只有开始时间：某一段 = 从段首到现在 减 从段尾到现在。 */
async function between(by: UsageBy, from: number, to: number) {
  const [all, later] = await Promise.all([getUsage(by, from), to < Date.now() ? getUsage(by, to) : { items: [] as UsageRow[] }]);
  const out = new Map<string, Sum & { name: string; ttft: number | null; speed: number | null }>();
  for (const row of all.items) { const one = { ...zero(), name: row.name, ttft: row.ttft_ms, speed: row.tokens_per_s }; add(one, row); out.set(row.key, one); }
  // 平均值减不出来：段尾之后还有请求的组，首字和速度留空。接口有了结束时间就删掉 later。
  for (const row of later.items) { const one = out.get(row.key); if (one) { add(one, row, -1); one.ttft = one.speed = null; } }
  for (const [key, one] of out) if (!one.requests) out.delete(key);
  return out;
}
const ranked = (map: Map<string, Sum>) => [...map].sort((a, b) => b[1].cost - a[1].cost || b[1].requests - a[1].requests);

/** 名次定下后不随实时数字换行，切换范围、维度、日期或点刷新才重排。 */
let held = { key: "", ids: [] as string[] };
export function refresh() { held = { key: "", ids: [] }; void load(); }
function steady<V extends Sum>(key: string, map: Map<string, V>) {
  const sorted = ranked(map) as [string, V][];
  const at = new Map((held.key === key ? held.ids : []).map((id, i) => [id, i]));
  sorted.sort((a, b) => (at.get(a[0]) ?? at.size) - (at.get(b[0]) ?? at.size));
  held = { key, ids: sorted.map(([id]) => id) };
  return sorted;
}

let turn = 0;
/** 时间 O(小时行数 + 组数 log 组数)，空间 O(天数 + 组数)。 */
export async function load() {
  const mine = ++turn;
  const { from, to, prev } = span();
  const by = BY[dim()];
  const order = `${range()}|${day()}|${dim()}`;
  if (phase() === "failed") phase.set("loading");
  try {
    const year = shift(midnight(), -370);
    const [all, now, before, stats, state] = await Promise.all([
      getUsage("hour", year),
      between(by, from, to),
      prev === null ? null : between(by, prev, from),
      listRequests({ since: from, until: to - 1, limit: 1, stats: "1" }),
      getAccounts(),
    ]);
    if (mine !== turn) return;
    const byDay = new Map<number, Bucket>();
    const first = all.items.reduce((low, row) => Math.min(low, Number(row.key)), Date.now());
    // 热力图总是铺满一年，没有请求的天画淡格。
    for (let at = year; at <= Date.now(); at = shift(at, 1)) byDay.set(at, { ...zero(), at, label: T.date(at) });
    for (const row of all.items) { const one = byDay.get(midnight(Number(row.key))); if (one) add(one, row); }
    const list = [...byDay.values()];
    const total = zero();
    const last = prev === null ? null : zero();
    for (const row of all.items) {
      const at = Number(row.key);
      if (at >= from && at < to) add(total, row);
      else if (last && at >= prev! && at < from) add(last, row);
    }
    let bars: Bucket[];
    if (to - from <= 25 * HOUR) {
      bars = [];
      for (let at = from; at < Math.min(to, Date.now()); at += HOUR) bars.push({ ...zero(), at: from, label: T.clock(at).slice(0, 5) });
      for (const row of all.items) { const i = Math.floor((Number(row.key) - from) / HOUR); if (bars[i]) add(bars[i], row); }
    } else {
      const start = from || midnight(first);
      bars = [];
      for (let at = start; at < Math.min(to, Date.now()); at = shift(at, 1)) bars.push(byDay.get(at) ?? { ...zero(), at, label: T.date(at) });
    }
    const places = new Map(ranked(before ?? new Map()).map(([id], i) => [id, i + 1]));
    batch(() => {
      hours.set(all.items); days.set(list); buckets.set(bars); totals.set(total); previous.set(last?.requests ? last : null);
      timing.set(stats.stats ?? null);
      // 账号默认都叫“账号 1”，带上渠道名才分得清。
      const owner = new Map(by === "account" ? state.channels.flatMap((c) => c.accounts.map((a) => [String(a.id), c.name] as const)) : []);
      groups.set(steady(order, now).map(([id, sum], i) => {
        const old = places.get(id);
        return { ...sum, id, name: [sum.name || id || "没有名字", owner.get(id)].filter(Boolean).join(" · "), before: before?.get(id) ?? null, rank: i + 1, move: old ? old - i - 1 : null };
      }));
      accounts.set(state.channels.flatMap((c) => c.accounts.map((account) => ({ channel: c.id, channelName: c.name, account }))));
      phase.set("ready");
    });
  } catch (error) {
    if (mine !== turn) return;
    if (phase() === "ready") { toast({ text: `统计没刷新：${error instanceof Error ? error.message : String(error)}`, tone: "red" }); return; }
    batch(() => { phase.set("failed"); problem.set(error instanceof Error ? error.message : String(error)); });
  }
}

/** 去请求页并筛好。请求页没有“全部”和指定某天，最远给 30 天。 */
export function toRequests(query: Record<string, string> = {}) {
  const picked = day() !== null ? "month" : range() === "all" ? "month" : range();
  go("requests");
  setQuery({ range: picked === "today" ? "" : picked, ...query }, "replace");
}
/** 今天进请求页；更早的一天就在看板里只看那天。 */
export function openDay(at: number) {
  if (at === midnight()) { go("requests"); return; }
  day.set(at);
}
