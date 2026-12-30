// 数字、金额、时间怎么写成文字。页面不自己拼数字。
import { locale } from "nsh";
import { t } from "nsh/i18n";
import type { AccountKind } from "./api";

const group = (n: number, digits: number) => n.toLocaleString(locale(), { minimumFractionDigits: digits, maximumFractionDigits: digits });
const two = (n: number) => String(n).padStart(2, "0");

export const KIND: Record<AccountKind, string> = { get api_key() { return t("channels.kind_key"); }, get codex() { return t("channels.kind_codex"); }, get claude() { return t("channels.kind_claude"); }, get client_login() { return t("channels.kind_client"); } };
/** 账号叫什么：名字、邮箱、密钥或长期令牌的尾号；都没有时只写账号类型。类型也不知道的是已删掉的账号。不显示编号。 */
export const accountName = (one: { id: number; label?: string; email?: string; key_tail?: string; kind?: AccountKind }) =>
  one.label || one.email || (one.key_tail ? t(one.kind === "claude" ? "common.token_tail" : "common.key_tail", { tail: one.key_tail }) : one.kind ? KIND[one.kind] : t("common.deleted_account"));
/** 中英文字长不同，列宽各给各的。 */
export const wide = (zh: number, en: number) => (locale().startsWith("zh") ? zh : en);
/** 几个名字连成一串。 */
// 中文的 unit 样式不加分隔，会连成“3 个渠道3 个账号”。
export const list = (names: string[]) => (locale().startsWith("zh") ? names.join("、") : new Intl.ListFormat(locale(), { type: "unit" }).format(names));
export const count = (n: number) => group(Math.round(n), 0);

/** 金额：越小留的位数越多，最多四位。 */
export function money(n: number) {
  if (n === 0) return "$0";
  const size = Math.abs(n);
  if (size < 0.0001) return "<$0.0001";
  return (n < 0 ? "-$" : "$") + group(size, size >= 1 ? 2 : size >= 0.1 ? 3 : 4);
}

/** 窄列里的钱，不带符号：固定两位小数，上千不写小数，上万用 K。 */
export function cash(n: number) {
  const size = Math.abs(n);
  if (size > 0 && size < 0.005) return "<0.01";
  return size >= 1e6 ? tokens(n) : size >= 1e4 ? `${(n / 1e3).toFixed(1)}K` : group(n, size >= 1000 ? 0 : 2);
}

const joined = (one: AmountParts) => one.sign + one.int + one.frac + one.unit;
/** token 数：K、M、B，和表格里的数字同一种写法。 */
export const tokens = (n: number, digits?: number) => joined(parts("tokens", n, digits));
export const contextK = (n: number) => `${Math.round(n / 1000)}K`;

export function price(perMillion: number) {
  const size = Math.abs(perMillion);
  if (size > 0 && size < 0.0001) return perMillion < 0 ? ">-$0.0001/M" : "<$0.0001/M";
  const amount = size > 0 && size < 0.01 ? perMillion.toFixed(4).replace(/0+$/, "") : perMillion.toFixed(2);
  return `$${amount}/M`;
}
export const percent = (ratio: number, digits = 0) => `${(ratio * 100).toFixed(digits)}%`;
/** 过千写成 3.6K，窄列里才放得下。 */
export const speed = (n: number) => `${n >= 1e5 ? `${Math.round(n / 1e3)}K` : n >= 999.5 ? `${(n / 1e3).toFixed(1)}K` : n.toFixed(n >= 100 ? 0 : 1)} t/s`;

export function duration(ms: number) {
  if (ms < 1000) return `${Math.round(ms)}ms`;
  if (ms < 60000) return `${(ms / 1000).toFixed(ms < 10000 ? 2 : 1)}s`;
  const seconds = Math.round(ms / 1000);
  return `${Math.floor(seconds / 60)}m${two(seconds % 60)}s`;
}

const unit = (name: "second" | "minute" | "hour" | "day", n: number) => t(`time.${name}`, { n });
/** 一段经过的时间，取最大的两级：6 天、3 小时 20 分。 */
export function lasted(ms: number) {
  const seconds = Math.floor(ms / 1000);
  if (seconds < 60) return unit("second", seconds);
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return pair(unit("minute", minutes), seconds % 60 && unit("second", seconds % 60));
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return pair(unit("hour", hours), minutes % 60 && unit("minute", minutes % 60));
  return pair(unit("day", Math.floor(hours / 24)), hours % 24 && unit("hour", hours % 24));
}
const pair = (big: string, small: string | 0) => (small ? `${big} ${small}` : big);
function relative(ms: number, sign: 1 | -1) {
  const minutes = Math.floor(ms / 60000);
  const [n, name] = minutes < 1 ? [Math.max(1, Math.floor(ms / 1000)), "second" as const]
    : minutes < 60 ? [minutes, "minute" as const]
      : minutes < 2880 ? [Math.floor(minutes / 60), "hour" as const] : [Math.floor(minutes / 1440), "day" as const];
  return new Intl.RelativeTimeFormat(locale()).format(sign * n, name);
}
export const ago = (at: number, now = Date.now()) => (now - at < 5000 ? t("time.now") : relative(now - at, -1));
export const until = (at: number, now = Date.now()) => (at <= now ? t("time.due") : relative(at - now, 1));
/** 一眼看的时长，取最大的一级：37m、4h、3d。 */
export const brief = (ms: number) => (ms < 3600000 ? `${Math.max(1, Math.round(ms / 60000))}m` : ms < 172800000 ? `${Math.round(ms / 3600000)}h` : `${Math.round(ms / 86400000)}d`);
export function clock(at: number) {
  const day = new Date(at);
  return `${two(day.getHours())}:${two(day.getMinutes())}:${two(day.getSeconds())}`;
}
export function date(at: number) {
  const day = new Date(at);
  return `${two(day.getMonth() + 1)}-${two(day.getDate())}`;
}
/** 一段时间，until 不含，写成算在内的最后一分钟：12-28 02:00 – 03:00，跨天才写两个日期。 */
export function stretch(since: number, until?: number) {
  const point = (at: number) => `${date(at)} ${clock(at).slice(0, 5)}`;
  if (until === undefined) return `${point(since)} –`;
  const last = point(until - 1);
  return `${point(since)} – ${new Date(since).toDateString() === new Date(until - 1).toDateString() ? last.slice(6) : last}`;
}

// 三个指标各分五档，界限和 AxonHub 的默认值一样，从差到好写。正好在界限上算好的那一档，没有数据不上色。
const TIERS = ["red", "yellow", "default", "blue", "green"] as const;
const CUTS = { cache: [0.5, 0.8, 0.9, 0.95], speed: [10, 20, 60, 100], first: [20000, 10000, 5000, 3000] };
type Maybe = number | null | undefined;
const tier = (value: Maybe, reached: (value: number) => number) => (value == null ? "default" : TIERS[reached(value)]);
export const level = {
  cache: (ratio: Maybe) => tier(ratio, (n) => CUTS.cache.filter((cut) => n >= cut).length),
  /** 超过 500 是算出来的假快，不上色。 */
  speed: (value: Maybe) => (value != null && value > 500 ? "default" : tier(value, (n) => CUTS.speed.filter((cut) => n >= cut).length)),
  first: (ms: Maybe) => tier(ms, (n) => CUTS.first.filter((cut) => n <= cut).length),
  /** 出错的状态码：4xx 黄，5xx 红。 */
  status: (code: number) => (code >= 500 ? "red" : "yellow"),
};
/** 五档的界限写成一句话，放在表头的提示里。 */
export function bands(kind: keyof typeof CUTS) {
  const show = (cut: number) => (kind === "cache" ? percent(cut) : kind === "speed" ? `${cut} t/s` : `${cut / 1000} s`);
  const [worse, better] = kind === "first" ? [">", "≤"] : ["<", "≥"];
  const ranges = TIERS.map((tone, i) => `${t(`ui.tone_${tone}`)} ${i ? better : worse} ${show(CUTS[kind][Math.max(0, i - 1)])}`).join(" · ");
  return kind === "first" ? `${t("common.ttft_note")}\n${ranges}` : ranges;
}

export type AmountKind = "money" | "price" | "tokens" | "count" | "time" | "percent" | "ratio" | "speed";
const DIGITS: Record<AmountKind, number> = { money: 2, price: 4, tokens: 1, count: 0, time: 2, percent: 1, ratio: 2, speed: 0 };
/** 数字拆成四段，竖着排时每段各占固定宽度。 */
export interface AmountParts { sign: string; int: string; frac: string; unit: string }

/** 同一列的小数位数固定，小数点和单位才在一条竖线上。time 收毫秒、写秒；percent 收 0 到 1。 */
export function parts(kind: AmountKind, value: number, digits = DIGITS[kind]): AmountParts {
  let n = Math.abs(value);
  let unit = "";
  if (kind === "time") { n /= 1000; unit = "s"; }
  if (kind === "speed") unit = "t/s";
  if (kind === "percent") { n *= 100; unit = "%"; }
  if (kind === "tokens") {
    for (const [size, name] of [[1e9, "B"], [1e6, "M"], [1e3, "K"]] as const) if (n >= size * 0.9995) { n /= size; unit = name; break; }
    if (!unit) digits = 0;
  }
  // 速度过千写成 78K，字数不超过三位，这一列才不撑开。
  if (kind === "speed" && n >= 999.5) return { sign: "", int: `${Math.round(n / 1000)}K`, frac: "", unit };
  const least = 10 ** -digits;
  const tiny = n > 0 && n < least && digits > 0;
  const [int, frac] = group(tiny ? least : n, digits).split(".");
  const mark = kind === "money" || kind === "price" ? "$" : kind === "ratio" ? "×" : "";
  return { sign: (tiny ? "<" : value < 0 ? "-" : "") + mark, int, frac: frac ? `.${frac}` : "", unit };
}
