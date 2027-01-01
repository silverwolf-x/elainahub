import { t } from "nsh/i18n";
import { batch, computed, signal } from "nsh";
import { type CostCounts, type CostState, firstOf, getUsage, inputOf, type UsageBy, type UsageRow, why } from "../../api";
import { toRequests } from "../../shell/routes";
import { HOUR, midnight, type Range, shift, span } from "../../span";
import * as T from "../../text";
import type { Tone } from "../../ui";

export type Metric = "cost" | "count" | "tokens";
export type Dim = "model" | "channel" | "account" | "key" | "protocol";
export const METRICS = [{ value: "cost" as const, get text() { return t("common.cost"); } }, { value: "count" as const, get text() { return t("nav.requests"); } }, { value: "tokens" as const, get text() { return t("common.tokens"); } }];
export const DIMS = [{ value: "model" as const, get text() { return t("common.model"); } }, { value: "channel" as const, get text() { return t("common.channel"); } }, { value: "account" as const, get text() { return t("common.account"); } }, { value: "key" as const, get text() { return t("common.key"); } }, { value: "protocol" as const, get text() { return t("common.api"); } }];
const BY: Record<Dim, UsageBy> = { model: "model", channel: "upstream", account: "account", key: "key", protocol: "protocol" };

export const range = signal<Range>("month");
export const metric = signal<Metric>("cost");
export const dim = signal<Dim>("model");

/** 都是总和，几段加起来还是准的；首字和速度由 api 的 firstOf、paceOf 去除。 */
export interface Sum { requests: number; errors: number; rated: number; unknown: number; input: number; cacheRead: number; cacheWrite: number; output: number; cost: number; cost_known: boolean; cost_counts: CostCounts; cost_listed: CostCounts; ttft_sum_ms: number; ttft_n: number; gen_ms: number; gen_tokens: number }
export const zero = (): Sum => ({ requests: 0, errors: 0, rated: 0, unknown: 0, input: 0, cacheRead: 0, cacheWrite: 0, output: 0, cost: 0, cost_known: false, cost_counts: {}, cost_listed: {}, ttft_sum_ms: 0, ttft_n: 0, gen_ms: 0, gen_tokens: 0 });
function addCosts(into: CostCounts, from: CostCounts) {
  for (const state of Object.keys(from) as CostState[]) into[state] = (into[state] ?? 0) + (from[state] ?? 0);
}
function add(into: Sum, row: UsageRow) {
  into.requests += row.requests;
  into.errors += row.errors;
  into.rated += row.rated;
  into.unknown += row.unknown;
  into.input += inputOf(row.usage);
  into.cacheRead += row.usage.cache_read;
  into.cacheWrite += row.usage.cache_write;
  into.output += row.usage.output;
  into.cost += row.cost_usd ?? 0;
  into.cost_known ||= row.cost_usd !== null;
  addCosts(into.cost_counts, row.cost_counts);
  addCosts(into.cost_listed, row.cost_listed);
  into.ttft_sum_ms += row.ttft_sum_ms;
  into.ttft_n += row.ttft_n;
  into.gen_ms += row.gen_ms;
  into.gen_tokens += row.gen_tokens;
}
export const tokensOf = (sum: Sum) => sum.input + sum.output;
export const cacheOf = (sum: Sum) => (sum.input ? sum.cacheRead / sum.input : null);
/** 分母由后端按“成功率不计取消”给出，全是取消时没有样本。 */
export const okRate = (sum: Sum) => (sum.rated ? 1 - sum.errors / sum.rated : null);
export { firstOf };
/** 仪表盘上红黄只说有问题，好的几档不上色。 */
export const calm = (tone: Tone): Tone => (tone === "red" || tone === "yellow" ? tone : "default");
export const valueOf = (sum: Sum, by: Metric) => (by === "cost" ? sum.cost : by === "count" ? sum.requests : tokensOf(sum));
export const show = (value: number, by: Metric) => (by === "cost" ? T.money(value) : by === "count" ? T.count(value) : T.tokens(value));

/** parts 是趋势柱按模型分的层。 */
export interface Bucket extends Sum { at: number; label: string; parts: Map<string, Sum> }
export interface Group extends Sum { id: string; name: string; before: number | null }

export const phase = signal<"loading" | "ready" | "failed">("loading");
export const problem = signal("");
/** 之后某次没取到：手上的数是几点的，为什么。取到了就是空的。 */
export const stale = signal<{ at: number; why: string } | null>(null);
let loadedAt = 0;
export const buckets = signal<Bucket[]>([]);
export const days = signal<Bucket[]>([]);
export const totals = signal<Sum>(zero());
export const totalRange = signal({ from: 0, to: 0 });
export const previous = signal<Sum | null>(null);
export const groups = signal<Group[]>([]);
/** 最近一小时每分钟完成的请求用了多少 Token，键是那一分钟的起点。 */
export const minutes = signal<ReadonlyMap<number, number>>(new Map());
/** 近一年：有请求的天数，到今天连着几天（今天还没有就从昨天数），用得最多的一天。O(371)。 */
export const year = computed(() => {
  const list = days().slice(-371);
  let at = list.length - 1;
  if (at >= 0 && !list[at].requests) at--;
  let streak = 0;
  while (at >= 0 && list[at].requests) { streak++; at--; }
  const peak = list.reduce<Bucket | undefined>((top, one) => (valueOf(one, metric()) > (top ? valueOf(top, metric()) : 0) ? one : top), undefined);
  return { active: list.filter((one) => one.requests).length, streak, peak };
});

/** 今天以前的小时不再变，取一次就留着；实时更新只取今天的。 */
const kept = new Map<string, Promise<UsageRow[]>>();
/** 过了零点，昨天的还不全，重来。 */
let day = 0;
function past(by: UsageBy, from: number, to: number) {
  const key = `${by} ${from} ${to}`;
  const old = kept.get(key);
  if (old) return old;
  const mine = getUsage(by, from, to).then((got) => got.items);
  kept.set(key, mine);
  mine.catch(() => kept.delete(key)); // 没取到的下次再取，报错由等它的人说
  return mine;
}
async function pull(by: UsageBy, from: number, to: number) {
  const [old, now] = await Promise.all([from < day ? past(by, from, Math.min(to, day)) : Promise.resolve<UsageRow[]>([]), to > day ? getUsage(by, day, to).then((got) => got.items) : Promise.resolve<UsageRow[]>([])]);
  return old.concat(now);
}
/** 价格重算过，或者点了刷新：以前的也重取。 */
export function forget() { kept.clear(); }

const bucket = (at: number, label: string): Bucket => ({ ...zero(), at, label, parts: new Map() });
export function sumOf(rows: UsageRow[], from: number, to: number) {
  const out = zero();
  for (const row of rows) { const at = Number(row.key); if (at >= from && at < to) add(out, row); }
  return out;
}
let turn = 0;
/** 时间 O(小时行数 + 组数)，空间 O(天数 + 组数)。 */
export async function load() {
  const mine = ++turn;
  const today = midnight();
  if (today !== day) { day = today; forget(); }
  const { from, to, prev } = span(range());
  const by = BY[dim()];
  if (phase() === "failed") phase.set("loading");
  try {
    const year = shift(today, -370);
    // 这一段还没过完，前一段也只算到同一时刻，不然每天早上都像在跌。
    const cut = prev === null ? 0 : prev + Math.floor((Date.now() - from) / HOUR) * HOUR;
    const [hours, models, rows, before, recent] = await Promise.all([pull("hour", from ? year : 0, to), pull("hour_model", from, to), pull(by, from, to), prev !== null && cut > prev ? past(by, prev, cut) : null, getUsage("minute", Date.now() - HOUR)]);
    if (mine !== turn) return;
    const byDay = new Map<number, Bucket>();
    let first = today;
    for (const row of hours) first = Math.min(first, midnight(Number(row.key)));
    // 热力图总是铺满一年，没有请求的天画淡格。
    for (let at = Math.min(first, year); at <= today; at = shift(at, 1)) byDay.set(at, bucket(at, T.date(at)));
    for (const row of hours) { const one = byDay.get(midnight(Number(row.key))); if (one) add(one, row); }
    const hourly = range() === "today";
    let bars: Bucket[] = [];
    if (hourly) {
      for (let at = from; at < Date.now(); at += HOUR) bars.push(bucket(at, T.clock(at).slice(0, 5)));
      for (const row of hours) { const one = bars[Math.floor((Number(row.key) - from) / HOUR)]; if (one) add(one, row); }
    } else {
      // 从第一天有请求的日子画起。
      bars = [...byDay.values()].filter((one) => one.at >= Math.max(from, first));
    }
    const bar = new Map(bars.map((one) => [one.at, one]));
    for (const row of models) {
      const at = Number(row.key);
      const one = bar.get(hourly ? from + Math.floor((at - from) / HOUR) * HOUR : midnight(at));
      if (!one) continue;
      const part = one.parts.get(row.name) ?? zero();
      add(part, row);
      one.parts.set(row.name, part);
    }
    const found = new Map<string, Group>();
    const old = new Map(before?.map((row) => [row.key, row.cost_usd]));
    for (const row of rows) {
      const one = found.get(row.key) ?? { ...zero(), id: row.key, name: row.name, before: old.get(row.key) ?? null };
      add(one, row);
      found.set(row.key, one);
    }
    const last = prev === null ? null : sumOf(hours, prev, cut);
    batch(() => {
      days.set([...byDay.values()]);
      buckets.set(bars);
      totals.set(sumOf(hours, from, to));
      totalRange.set({ from: Math.ceil(from / HOUR) * HOUR, to: Math.ceil(to / HOUR) * HOUR });
      previous.set(last?.requests ? last : null);
      groups.set([...found.values()]);
      minutes.set(new Map(recent.items.map((row) => [Number(row.key), inputOf(row.usage) + row.usage.output])));
      loadedAt = Date.now();
      stale.set(null);
      phase.set("ready");
    });
  } catch (error) {
    if (mine !== turn) return;
    if (phase() === "ready") return stale.set({ at: loadedAt, why: why(error) });
    batch(() => { phase.set("failed"); problem.set(why(error)); });
  }
}

/** 去请求页看那一天（给当天零点）。 */
export const openDay = (at: number) => toRequests({ range: "", since: String(at), until: String(shift(at, 1)) });
