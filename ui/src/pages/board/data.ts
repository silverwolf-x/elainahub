import { t } from "nsh/i18n";
import { batch, signal } from "nsh";
import { type BoardAccount, getAccounts, getUsage, listRequests, type Stats, type UsageBy, type UsageRow, why } from "../../api";
import { go, setQuery } from "../../shell/routes";
import * as T from "../../text";
import { toast } from "../../ui";

export type Range = "today" | "week" | "month" | "all";
export type Metric = "cost" | "count" | "tokens";
export type Dim = "model" | "channel" | "account" | "key" | "protocol";
export const RANGES = [{ value: "today" as const, get text() { return t("common.today"); } }, { value: "week" as const, get text() { return t("common.week"); } }, { value: "month" as const, get text() { return t("common.month"); } }, { value: "all" as const, get text() { return t("common.all"); } }];
export const METRICS = [{ value: "cost" as const, get text() { return t("common.cost"); } }, { value: "count" as const, get text() { return t("nav.requests"); } }, { value: "tokens" as const, get text() { return t("common.tokens"); } }];
export const DIMS = [{ value: "model" as const, get text() { return t("common.model"); } }, { value: "channel" as const, get text() { return t("common.channel"); } }, { value: "account" as const, get text() { return t("common.account"); } }, { value: "key" as const, get text() { return t("common.key"); } }, { value: "protocol" as const, get text() { return t("common.api"); } }];
const BY: Record<Dim, UsageBy> = { model: "model", channel: "upstream", account: "account", key: "key", protocol: "protocol" };
const HOUR = 3600000;

export const range = signal<Range>("month");
export const metric = signal<Metric>("cost");
export const dim = signal<Dim>("model");

/** first*、speed* 由每行的平均值还原，只是近似：接口不给首字和速度各算了几个请求。 */
export interface Sum { requests: number; errors: number; probes: number; input: number; cacheRead: number; output: number; cost: number; unpriced: number; firstSum: number; firstN: number; speedTokens: number; speedSeconds: number }
export const zero = (): Sum => ({ requests: 0, errors: 0, probes: 0, input: 0, cacheRead: 0, output: 0, cost: 0, unpriced: 0, firstSum: 0, firstN: 0, speedTokens: 0, speedSeconds: 0 });
function add(into: Sum, row: UsageRow) {
  const u = row.usage;
  into.requests += row.requests;
  into.errors += row.errors;
  into.probes += row.probes;
  into.input += u.input + u.cache_read + u.cache_write;
  into.cacheRead += u.cache_read;
  into.output += u.output;
  into.cost += row.cost_usd ?? 0;
  into.unpriced += row.unpriced ?? 0;
  if (row.ttft_ms != null) { const n = Math.max(1, row.requests - row.errors); into.firstSum += row.ttft_ms * n; into.firstN += n; }
  if (row.tokens_per_s) { into.speedTokens += u.output; into.speedSeconds += u.output / row.tokens_per_s; }
}
/** 成功率。网关自己的探测成败都不算。 */
export const okRate = (s: Sum) => (s.requests > s.probes ? 1 - s.errors / (s.requests - s.probes) : null);
/** 跳到请求页看没成功的，条数要和 `errors` 一致。 */
export const FAILURES = { result: "error", origin: "external" };
export const firstOf = (s: Sum) => (s.firstN > 0 ? s.firstSum / s.firstN : null);
export const speedOf = (s: Sum) => (s.speedSeconds > 0 ? s.speedTokens / s.speedSeconds : null);
export const valueOf = (s: Sum, m: Metric) => (m === "cost" ? s.cost : m === "count" ? s.requests : s.input + s.output);
export const show = (value: number, m: Metric) => (m === "cost" ? T.money(value) : m === "count" ? T.count(value) : T.tokens(value));

/** parts 是趋势柱按模型分的层。 */
export interface Bucket extends Sum { at: number; label: string; parts?: Map<string, Sum> }
export interface Group extends Sum { id: string; name: string; before: Sum | null; rank: number; move: number | null; ttft: number | null; speed: number | null }

const midnight = (at = Date.now()) => new Date(at).setHours(0, 0, 0, 0);
/** 用日历加减，夏令时那天也落在零点。 */
const shift = (at: number, days: number) => { const d = new Date(at); d.setDate(d.getDate() + days); return d.getTime(); };
function span() {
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

async function between(by: UsageBy, from: number, to: number) {
  const out = new Map<string, Sum & { name: string; ttft: number | null; speed: number | null }>();
  for (const row of (await getUsage(by, from, to)).items) { const one = { ...zero(), name: row.name, ttft: row.ttft_ms, speed: row.tokens_per_s }; add(one, row); out.set(row.key, one); }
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
  const order = `${range()}|${dim()}`;
  if (phase() === "failed") phase.set("loading");
  try {
    const year = shift(midnight(), -370);
    const [all, models, now, before, stats, state] = await Promise.all([
      getUsage("hour", year),
      getUsage("hour_model", from, to),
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
    const hourly = to - from <= 25 * HOUR;
    if (hourly) {
      bars = [];
      for (let at = from; at < Math.min(to, Date.now()); at += HOUR) bars.push({ ...zero(), at, label: T.clock(at).slice(0, 5) });
      for (const row of all.items) { const i = Math.floor((Number(row.key) - from) / HOUR); if (bars[i]) add(bars[i], row); }
    } else {
      const start = from || midnight(first);
      bars = [];
      for (let at = start; at < Math.min(to, Date.now()); at = shift(at, 1)) bars.push(byDay.get(at) ?? { ...zero(), at, label: T.date(at) });
    }
    const bar = new Map(bars.map((one) => [one.at, one]));
    for (const row of models.items) {
      const at = Number(row.key);
      const one = bar.get(hourly ? from + Math.floor((at - from) / HOUR) * HOUR : midnight(at));
      if (!one) continue;
      const parts = (one.parts ??= new Map());
      const part = parts.get(row.name) ?? zero();
      add(part, row);
      parts.set(row.name, part);
    }
    const places = new Map(ranked(before ?? new Map()).map(([id], i) => [id, i + 1]));
    batch(() => {
      hours.set(all.items); days.set(list); buckets.set(bars); totals.set(total); previous.set(last?.requests ? last : null);
      timing.set(stats.stats ?? null);
      // 账号默认都叫“账号 1”，带上渠道名才分得清。
      const owner = new Map(by === "account" ? state.channels.flatMap((c) => c.accounts.map((a) => [String(a.id), c.name] as const)) : []);
      const found = new Map(state.channels.flatMap((c) => c.accounts.map((a) => [String(a.id), a] as const)));
      groups.set(steady(order, now).map(([id, sum], i) => {
        const old = places.get(id);
        return { ...sum, id, name: [by === "account" ? T.accountName(found.get(id) ?? { id: Number(id), label: sum.name }) : sum.name || id || t("board.unnamed"), owner.get(id)].filter(Boolean).join(" · "), before: before?.get(id) ?? null, rank: i + 1, move: old ? old - i - 1 : null };
      }));
      accounts.set(state.channels.flatMap((c) => c.accounts.map((account) => ({ channel: c.id, channelName: c.name, account }))));
      phase.set("ready");
    });
  } catch (error) {
    if (mine !== turn) return;
    if (phase() === "ready") { toast({ text: t("board.stale", { why: why(error) }), tone: "red" }); return; }
    batch(() => { phase.set("failed"); problem.set(why(error)); });
  }
}

/** 去请求页并筛好，时间范围跟着带过去。 */
export function toRequests(query: Record<string, string> = {}) {
  go("requests");
  setQuery({ range: range() === "today" ? "" : range(), ...query }, "replace");
}
/** 去请求页看那一天（给当天零点）。 */
export const openDay = (at: number) => toRequests({ range: "", since: String(at), until: String(shift(at, 1) - 1) });
