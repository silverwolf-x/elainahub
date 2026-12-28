import { t } from "nsh/i18n";
import { batch, computed, signal } from "nsh";
import { Failure, getTotals, listen, listRequests, type RequestQuery, type RequestSort, type Row, type Totals, why } from "../../api";
import { paced } from "../../pace";
import { route, setQuery } from "../../shell/routes";
import { type Range, RANGES, span } from "../../span";
import * as T from "../../text";
import { complain, type Sort, toast } from "../../ui";

/** 能点来筛的类别，名字就是接口的参数名。 */
export const KINDS = ["model", "channel", "account", "client", "effort", "protocol", "stream", "result", "class", "key", "unpriced"] as const;
export type Kind = (typeof KINDS)[number];
const PAGE = 100;

/** 筛选条件只有一份，就在地址里。 */
export const query = computed(() => (route().page === "requests" ? route().query : {}), { equals: (a, b) => JSON.stringify(a) === JSON.stringify(b) });
export const session = () => query().session;
export const active = () => KINDS.filter((kind) => query()[kind]);
export function toggle(kind: Kind, value: string) {
  setQuery({ ...query(), [kind]: query()[kind] === value ? "" : value });
}
let before: Record<string, string> = {};
/** 清掉筛选时留下的：时间范围、排序、要不要看检测和测试。 */
const kept = () => { const { range = "", since = "", until = "", own = "", sort = "", asc = "" } = query(); return { range, since, until, own, sort, asc }; };
/** 只看一场对话；再点一次回到原来的筛选。 */
export function openSession(id: string) {
  if (session() === id) return leaveSession();
  if (!session()) before = query();
  // 时间范围跟着走，不然顶上会跳回“今天”。
  setQuery({ ...kept(), sort: "", asc: "", session: id });
}
export const leaveSession = () => setQuery(before);
export const clear = () => setQuery({ ...kept(), session: session() ?? "" });

/** 网关自己发的检测和测试默认不看，和看板的数字一致。 */
export const own = () => !!query().own;
export const showOwn = (on: boolean) => setQuery({ ...query(), own: on ? "1" : "" });

/** 按哪列排，也在地址里。默认新的在前。 */
export const sort = computed<Sort>(() => ({ key: query().sort || "time", asc: !!query().asc }));
export const sortBy = (next: Sort | null) => setQuery({ ...query(), sort: next?.key ?? "", asc: next?.asc ? "1" : "" });
/** 新的在前时，刚来的和进行中的才接在最上面。 */
export const newest = () => sort().key === "time" && !sort().asc;

/** 地址里带 since（看板点某一天）时多出一档，写那天的日期。 */
export const ranges = () => (query().since ? [...RANGES, { value: "day", text: T.date(Number(query().since)) }] : RANGES);
export const range = () => (query().since ? "day" : query().range || "today");
export function pickRange(value: string) {
  if (value !== "day") setQuery({ ...query(), range: value, since: "", until: "" });
}

export const all = signal<Row[]>([]);
export const totals = signal<Totals | null>(null);
export const phase = signal<"loading" | "ready" | "failed">("loading");
export const problem = signal("");
export const more = signal(false);
export const paging = signal(false);
export const auto = signal(true);
/** 有人在看下面的行或开着抽屉时，新来的先不插，免得行跳走。mark 是停住时最上面那条。 */
export const mark = signal<number | null>(null);

/** 进行中的请求。结束了的留几秒，等数据库里同一编号的行换掉它。 */
type Flight = { row: Row; since: number; ended: number };
export const flying = signal(new Map<number, Flight>());
export const now = signal(Date.now());
let ticking: ReturnType<typeof setInterval> | undefined;
function tick() {
  const at = Date.now();
  const left = [...flying()].filter(([, one]) => !one.ended || at - one.ended < 5000);
  batch(() => { now.set(at); if (left.length < flying().size) flying.set(new Map(left)); });
  if (!left.length) { clearInterval(ticking); ticking = undefined; }
}
const NO_USAGE = { input: 0, output: 0, cache_read: 0, cache_write: 0, cache_write_1h: 0, reasoning: 0 } as Row["usage"];
const BLANK = { key: "", client: "", upstream_model: "", reported_model: "", model_mismatch: false, transport: null, effort: null, effort_sent: null, tier: null, tier_used: null, session: null, result: "ok", status: 0, aborted: false, error: "", gw_us: 0, usage: NO_USAGE, origin: "client", plugin: "", cost_usd: null, cost_state: "unknown", flying: true } as const;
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
  if (next.size) ticking ??= setInterval(tick, 500);
});
/** 进行中的行只认这几种筛选；带着别的条件时不知道它算不算，就不显示。 */
function matches(row: Row) {
  const { range, sort, asc, own, channel, account, model, protocol, stream, since, ...rest } = query();
  if (since || !newest() || Object.values(rest).some(Boolean) || (!own && row.origin !== "client")) return false;
  return (!channel || channel === String(row.channel_id)) && (!account || account === String(row.account_id)) && (!model || model === row.model) && (!protocol || protocol === row.protocol) && (!stream || stream === (row.stream ? "1" : "0"));
}
const saved = computed(() => new Set(all().map((row) => row.id)));
/** 同一编号只有一行：数据库里有了就用数据库的。O(行数)，只有手上有进行中的才算。 */
export const merged = computed(() => {
  const list = all();
  const live = [...flying().values()].filter((one) => !saved().has(one.row.id) && matches(one.row)).sort((a, b) => a.row.id - b.row.id);
  if (!live.length) return list;
  const out: Row[] = [];
  const next = () => { const one = live.pop()!; out.push({ ...one.row, duration_ms: (one.ended || now()) - one.since }); };
  for (const row of list) { while (live.length && live.at(-1)!.row.id > row.id) next(); out.push(row); }
  while (live.length) next();
  return out;
});
export const rows = computed(() => { const top = mark(); return top === null ? merged() : merged().filter((row) => row.id <= top); });
export const waiting = () => merged().length - rows().length;
export const top = signal(0);

/** 筛选条件，合计和列表用同一份。 */
function filter(): RequestQuery {
  const { range, since, until, own, sort, asc, ...rest } = query();
  if (rest.session) return rest; // 看一场对话时，时间不挡它的早先几轮，检测的也不藏
  const from = since ? Number(since) : span((range || "today") as Range).from;
  return { ...rest, origin: own ? undefined : "external", since: from || undefined, until: until ? Number(until) : undefined };
}
const page = (after?: number) => listRequests({ ...filter(), limit: PAGE, after, sort: query().sort as RequestSort || undefined, asc: query().asc ? "1" : undefined });
/** 筛选变了合计才要重算，换排序不用。 */
export const filtered = computed(() => JSON.stringify({ ...query(), sort: "", asc: "" }));

let turn = 0;
/** 条件变了：重新取第一页。 */
export async function reload() {
  const mine = ++turn;
  if (phase() === "failed") phase.set("loading");
  try {
    const items = await page();
    if (mine !== turn) return;
    batch(() => { all.set(items); more.set(items.length === PAGE); mark.set(null); phase.set("ready"); top.update((n) => n + 1); });
  } catch (error) {
    if (mine !== turn) return;
    batch(() => { phase.set("failed"); problem.set(why(error)); });
  }
}
/** 合计单独取：上百万条时它比列表慢，不拖着列表等。 */
export async function sum() {
  const mine = filtered();
  try {
    const got = await getTotals(filter());
    if (mine === filtered()) totals.set(got);
  } catch (error) {
    if (mine !== filtered()) return;
    // 旧的合计对不上新的条件，宁可空着。
    totals.set(null);
    if (phase() === "ready") complain(error);
  }
}
/** 有新请求，由服务器筛和算。断线重连也走这里，漏掉的一起补上。 */
const list = paced(async () => {
  if (phase() !== "ready" || !newest()) return;
  const mine = turn;
  try {
    const items = await page();
    if (mine !== turn) return;
    const end = items.at(-1)?.id ?? 0;
    const full = items.length === PAGE;
    // 和手上的接不上，说明漏了不止一页：从头来，往下翻再取。
    const joins = all().some((row) => row.id >= end);
    batch(() => {
      all.set(full && joins ? items.concat(all().filter((row) => row.id < end)) : items);
      if (!full || !joins) more.set(full);
    });
  } catch (error) {
    console.warn("refresh", error); // 断线另有提示，连上会再取
  }
}, 500);
const count = paced(sum, 500);
export function refresh() { list.later(); count.later(); }
export async function older() {
  const after = all().at(-1)?.id;
  if (paging() || !more() || after === undefined) return;
  const mine = turn;
  paging.set(true);
  try {
    const items = await page(after);
    if (mine === turn) batch(() => { all.update((old) => old.concat(items)); more.set(items.length === PAGE); });
  } catch (error) {
    // 翻到一半，最后那条刚好过期清掉了：不知道该从哪接，从头取。
    if (error instanceof Failure && error.code === "cursor_gone") void reload();
    else toast({ text: t("requests.older_failed", { why: why(error) }), tone: "red", action: { get text() { return t("common.retry"); }, onPress: older } });
  }
  paging.set(false);
}

export type Part = "top" | "tries" | "cost" | "head";
export const opened = signal<{ id: number; part: Part } | null>(null);
/** 进行中的还没有详情可看。 */
export const open = (id: number, part: Part = "top") => { if (!merged().some((row) => row.id === id && row.flying)) opened.set({ id, part }); };
