import { t } from "nsh/i18n";
import { batch, computed, signal } from "nsh";
import { listen, listRequests, type RequestQuery, type Row, type Stats, why } from "../../api";
import { route, setQuery } from "../../shell/routes";
import * as T from "../../text";
import { toast } from "../../ui";

const SPANS = [{ value: "today", get text() { return t("common.today"); } }, { value: "week", get text() { return t("common.week"); } }, { value: "month", get text() { return t("common.month"); } }, { value: "all", get text() { return t("common.all"); } }];
/** 能点来筛的类别，名字就是接口的参数名。 */
export const KINDS = ["model", "channel", "account", "client", "effort", "protocol", "stream", "result", "class", "key", "unpriced", "origin"] as const;
export type Kind = (typeof KINDS)[number];
const PAGE = 100;

/** 筛选条件只有一份，就在地址里。 */
export const query = computed(() => (route().page === "requests" ? route().query : {}));
export const session = () => query().session;
export const active = () => KINDS.filter((kind) => query()[kind]);
export function toggle(kind: Kind, value: string) {
  setQuery({ ...query(), [kind]: query()[kind] === value ? "" : value });
}
let before: Record<string, string> = {};
/** 只看一场对话；再点一次回到原来的筛选。 */
export function openSession(id: string) {
  if (session() === id) return leaveSession();
  if (!session()) before = query();
  // 时间范围跟着走，不然顶上会跳回“今天”。
  setQuery({ range: query().range ?? "", since: query().since ?? "", until: query().until ?? "", session: id });
}
export const leaveSession = () => setQuery(before);
export const clear = () => setQuery({ range: query().range ?? "", since: query().since ?? "", until: query().until ?? "", session: session() ?? "" });

/** 地址里带 since（看板点某一天）时多出一档，写那天的日期。 */
export const ranges = () => (query().since ? [...SPANS, { value: "day", text: T.date(Number(query().since)) }] : SPANS);
export const range = () => (query().since ? "day" : query().range || "today");
export function pickRange(value: string) {
  if (value !== "day") setQuery({ ...query(), range: value, since: "", until: "" });
}

export const all = signal<Row[]>([]);
export const stats = signal<Stats | null>(null);
export const phase = signal<"loading" | "ready" | "failed">("loading");
export const problem = signal("");
export const more = signal(false);
export const paging = signal(false);
export const auto = signal(true);
/** 有人在看下面的行或开着抽屉时，新来的先不插，免得行跳走。mark 是停住时最上面那条。 */
export const mark = signal<number | null>(null);

/** 进行中的请求。结束了的留几秒，等数据库里同一编号的行换掉它。 */
type Flight = { row: Row; since: number; ended: number };
const flying = signal(new Map<number, Flight>());
const now = signal(Date.now());
let ticking: ReturnType<typeof setInterval> | undefined;
function tick() {
  const at = Date.now();
  const left = [...flying()].filter(([, one]) => !one.ended || at - one.ended < 5000);
  batch(() => { now.set(at); if (left.length < flying().size) flying.set(new Map(left)); });
  if (!left.length) { clearInterval(ticking); ticking = undefined; }
}
const NO_USAGE = { input: 0, output: 0, cache_read: 0, cache_write: 0, cache_write_1h: 0, reasoning: 0 } as Row["usage"];
const BLANK = { key: "", client: "", upstream_model: "", reported_model: "", model_mismatch: false, transport: null, effort: null, effort_sent: null, tier: null, tier_used: null, session: null, result: "ok", status: 0, aborted: false, error: "", gw_us: 0, usage: NO_USAGE, origin: "client", plugin: "", cost_usd: null, cost_state: "unknown", cost_pending: false, flying: true } as const;
// 连接本来就一直开着（横幅要用），在途表在这里记，切到请求页时马上就有。
listen((event, data) => {
  if (event !== "flight") return;
  const { rows, ids } = data as { rows: Row[]; ids: number[] };
  const at = Date.now();
  const next = new Map(flying());
  for (const row of rows) next.set(row.id, { row: { ...BLANK, ...row }, since: at - row.duration_ms, ended: 0 });
  const alive = new Set(ids);
  for (const [id, one] of next) if (!one.ended && !alive.has(id)) next.set(id, { ...one, ended: at });
  batch(() => { now.set(at); flying.set(next); });
  if (next.size) ticking ??= setInterval(tick, 250);
});
/** 进行中的行只认这几种筛选；带着别的条件时不知道它算不算，就不显示。 */
function matches(row: Row) {
  const { range, channel, account, model, protocol, stream, since, ...rest } = query();
  if (since || Object.values(rest).some(Boolean)) return false;
  return (!channel || channel === String(row.channel_id)) && (!account || account === String(row.account_id)) && (!model || model === row.model) && (!protocol || protocol === row.protocol) && (!stream || stream === (row.stream ? "1" : "0"));
}
/** 同一编号只有一行：数据库里有了就用数据库的。 */
export const merged = computed(() => {
  const list = all();
  if (!flying().size) return list;
  const saved = new Set(list.map((row) => row.id));
  const live = [...flying().values()]
    .filter((one) => !saved.has(one.row.id) && matches(one.row))
    .map((one) => ({ ...one.row, duration_ms: (one.ended || now()) - one.since }));
  return live.length ? live.concat(list).sort((a, b) => b.id - a.id) : list;
});
export const rows = computed(() => { const top = mark(); return top === null ? merged() : merged().filter((row) => row.id <= top); });
export const waiting = () => merged().length - rows().length;
export const top = signal(0);

function params(): RequestQuery {
  const { range, since, until, ...rest } = query();
  if (rest.session) return rest; // 看一场对话时，时间不挡它的早先几轮
  if (since) return { ...rest, since: Number(since), until: until ? Number(until) : undefined };
  if (range === "all") return rest;
  const days = { week: 7, month: 30 }[range as string];
  return { ...rest, since: days ? Date.now() - days * 864e5 : new Date().setHours(0, 0, 0, 0) };
}
let turn = 0;
/** 条件变了：重新取第一页和合计。 */
export async function reload() {
  const mine = ++turn;
  if (phase() === "failed") phase.set("loading");
  try {
    const page = await listRequests({ ...params(), limit: PAGE, stats: "1" });
    if (mine !== turn) return;
    batch(() => { all.set(page.items); stats.set(page.stats ?? null); more.set(page.items.length === PAGE); mark.set(null); phase.set("ready"); top.update((n) => n + 1); });
  } catch (error) {
    if (mine !== turn) return;
    batch(() => { phase.set("failed"); problem.set(why(error)); });
  }
}
let due: ReturnType<typeof setTimeout> | undefined;
let last = 0;
/** 有新请求：半秒内只取一次，由服务器筛和算。断线重连也走这里，漏掉的一起补上。 */
export function refresh() {
  if (due !== undefined || phase() !== "ready") return;
  due = setTimeout(async () => {
    due = undefined;
    last = Date.now();
    const mine = turn;
    try {
      const page = await listRequests({ ...params(), limit: PAGE, stats: "1" });
      if (mine !== turn) return;
      const end = page.items.at(-1)?.id ?? 0;
      const full = page.items.length === PAGE;
      // 和手上的接不上，说明漏了不止一页：从头来，往下翻再取。
      const joins = all().some((row) => row.id >= end);
      batch(() => {
        all.set(full && joins ? page.items.concat(all().filter((row) => row.id < end)) : page.items);
        if (!full || !joins) more.set(full);
        stats.set(page.stats ?? null);
      });
    } catch (error) {
      console.warn("refresh", error); // 断线另有提示，连上会再取
    }
  }, Math.max(50, last + 500 - Date.now()));
}
export async function older() {
  const end = all().at(-1)?.id;
  if (paging() || !more() || end === undefined) return;
  const mine = turn;
  paging.set(true);
  try {
    const page = await listRequests({ ...params(), limit: PAGE, before: end });
    if (mine === turn) batch(() => { all.update((list) => list.concat(page.items)); more.set(page.items.length === PAGE); });
  } catch (error) {
    toast({ text: t("requests.older_failed", { why: why(error) }), tone: "red", action: { get text() { return t("common.retry"); }, onPress: older } });
  }
  paging.set(false);
}

export type Part = "top" | "tries" | "cost" | "head";
export const opened = signal<{ id: number; part: Part } | null>(null);
/** 进行中的还没有详情可看。 */
export const open = (id: number, part: Part = "top") => { if (!merged().some((row) => row.id === id && row.flying)) opened.set({ id, part }); };
