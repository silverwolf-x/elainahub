import { t } from "nsh/i18n";
import { batch, computed, signal, Storage } from "nsh";
import { getTotals, listen, listRequests, online, type RequestQuery, type RequestSort, type Row, type Totals, why } from "../../api";
import { paced } from "../../pace";
import { route, setQuery } from "../../shell/routes";
import { type Range, span } from "../../span";
import { complain, type Sort, type Stretch } from "../../ui";

/** 能点来筛的类别，名字就是接口的参数名。 */
export const KINDS = ["model", "channel", "account", "client", "effort", "protocol", "transport", "status", "result", "class", "key", "unpriced"] as const;
export type Kind = (typeof KINDS)[number];

/** 筛选条件只有一份，就在地址里。 */
export const query = computed(() => (route().page === "requests" ? route().query : {}), { equals: (a, b) => JSON.stringify(a) === JSON.stringify(b) });
export const session = () => query().session;
export const active = () => KINDS.filter((kind) => query()[kind]);
/** 改条件、排序或时间范围，都从第 1 页看起。 */
export const change = (patch: Record<string, string>, history: "push" | "replace" = "push") => setQuery({ ...query(), page: "", upto: "", ...patch }, history);
/** 结果和状态码是“状态”这一个下拉里的两组，选一个就换掉另一个。 */
export const pick = (kind: Kind, value: string) => change({ ...(kind === "result" ? { status: "" } : kind === "status" ? { result: "" } : {}), [kind]: value });
export const toggle = (kind: Kind, value: string) => pick(kind, query()[kind] === value ? "" : value);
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
export const showOwn = (on: boolean) => change({ own: on ? "1" : "" });

/** 按哪列排，也在地址里。默认新的在前。 */
export const sort = computed<Sort>(() => ({ key: query().sort || "time", asc: !!query().asc }));
export const sortBy = (next: Sort | null) => change({ sort: next?.key ?? "", asc: next?.asc ? "1" : "" });
/** 新的在前时，刚来的和进行中的才接在最上面。 */
export const newest = () => sort().key === "time" && !sort().asc;

/** 地址里写了从哪一刻起（自定义，或看板、托盘点了一天、一小时），就按它，不看 range。 */
export const custom = computed<Stretch | null>(() => { const { since, until } = query(); return since ? { since: Number(since), until: until ? Number(until) : undefined } : null; });
export const range = () => (custom() ? "custom" : query().range || "today");
export const pickRange = (value: Range) => change({ range: value, since: "", until: "" });
export const pickCustom = (value: Required<Stretch>) => change({ range: "", since: String(value.since), until: String(value.until) });

/** 每页条数，记在这台设备上。 */
export const SIZES = [20, 50, 100];
const SIZE_KEY = "requests:size";
export const size = signal(50);
Storage.getItem(SIZE_KEY).then((text) => { if (SIZES.includes(Number(text))) size.set(Number(text)); }).catch(complain);
export function resize(next: number) {
  batch(() => { size.set(next); change({}, "replace"); });
  void Storage.setItem(SIZE_KEY, String(next)).catch(complain);
}
/** 第几页。只有第 1 页实时进新请求。 */
export const at = () => Math.max(1, Math.floor(Number(query().page)) || 1);
/** 翻到后面时只看编号不大于它的，新请求不会把行往后挤。 */
const pin = () => (at() > 1 ? Number(query().upto) || undefined : undefined);
export const pages = () => Math.max(1, Math.ceil((totals()?.count ?? 0) / size()));

export const all = signal<Row[]>([]);
export const totals = signal<Totals | null>(null);
export const phase = signal<"loading" | "ready" | "failed">("loading");
export const problem = signal("");
export const busy = signal(false);
export const auto = signal(true);
/** 鼠标在表格上，或键盘焦点在表格里。 */
export const inside = signal(false);
/** 有人指着表格、在看下面的行或开着抽屉时，新来的先不插，免得行跳走。mark 是停住时最上面那条。 */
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
const BLANK = { key: "", client: "", upstream_model: "", reported_model: "", model_mismatch: false, upstream_ws: false, effort: null, effort_sent: null, tier: null, tier_used: null, session: null, result: "ok", status: 0, aborted: false, error: "", gw_us: 0, usage: NO_USAGE, origin: "client", plugin: "", cost_usd: null, cost_state: "unknown", flying: true } as const;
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
/** 进行中的行只认这几种筛选；带着别的条件时不知道它算不算，就不显示。翻到后面也不显示。 */
function matches(row: Row) {
  const { range, sort, asc, own, channel, account, model, protocol, since, page, upto, ...rest } = query();
  if (since || at() > 1 || !newest() || Object.values(rest).some(Boolean) || (!own && row.origin !== "client")) return false;
  return (!channel || channel === String(row.channel_id)) && (!account || account === String(row.account_id)) && (!model || model === row.model) && (!protocol || protocol === row.protocol);
}
const saved = computed(() => new Set(all().map((row) => row.id)));
/** 同一编号只有一行：数据库里有了就用数据库的。停住时多出来的新行也在里面，放开就只剩一页。O(行数)。 */
export const merged = computed(() => {
  const list = mark() === null ? all().slice(0, size()) : all();
  const live = [...flying().values()].filter((one) => !saved().has(one.row.id) && matches(one.row)).sort((a, b) => a.row.id - b.row.id);
  if (!live.length) return list;
  const out: Row[] = [];
  const next = () => { const one = live.pop()!; out.push({ ...one.row, duration_ms: (one.ended || now()) - one.since }); };
  for (const row of list) { while (live.length && live.at(-1)!.row.id > row.id) next(); out.push(row); }
  while (live.length) next();
  return out;
});
export const rows = computed(() => { const top = mark(); return top === null ? merged() : merged().filter((row) => row.id <= top); });
/** 翻到后面时，钉住以后又来了几条。key 是哪组条件下数的。 */
const fresh = signal({ key: "", n: 0 });
export const waiting = () => (at() > 1 ? (fresh().key === filtered() ? fresh().n : 0) : merged().length - rows().length);
export const top = signal(0);
/** 放开停住的行，回到最上面。暂停了自动刷新的，换成新的以后接着停。 */
function release() {
  mark.set(null);
  if ((!auto() || inside()) && newest() && at() === 1) mark.set(merged()[0]?.id ?? null);
  top.update((n) => n + 1);
}
/** 看新来的：在后面就回第 1 页，在第 1 页就放开停住的行。 */
export const showNew = () => (at() > 1 ? change({}) : release());

/** 第 1 页取回来时最新的编号，离开第 1 页就钉在这。不按时间排时，它不一定在这一页里。 */
let edge = 0;
export function turnTo(page: number, history: "push" | "replace" = "push") {
  if (page <= 1) return change({}, history);
  const held = mark();
  const last = pin() ?? (newest() ? all().find((row) => held === null || row.id <= held)?.id : edge);
  if (last) setQuery({ ...query(), page: String(page), upto: String(last) }, history);
}

/** 筛选条件，合计和列表用同一份。 */
function filter(): RequestQuery {
  const { range, since: _since, until: _until, own, sort, asc, page, upto, ...rest } = query();
  if (rest.session) return rest; // 看一场对话时，时间不挡它的早先几轮，检测的也不藏
  const { since, until } = custom() ?? { since: span((range || "today") as Range).from };
  return { ...rest, origin: own ? undefined : "external", since: since || undefined, until };
}
const fetchPage = () => listRequests({ ...filter(), limit: size(), offset: (at() - 1) * size(), upto: pin(), sort: query().sort as RequestSort || undefined, asc: query().asc ? "1" : undefined });
/** 筛选或钉住的编号变了合计才要重算，换排序、在后面几页里翻不用。 */
export const filtered = computed(() => JSON.stringify({ ...query(), sort: "", asc: "", page: "", upto: pin() }));
/** 手上的合计是哪组条件的。 */
let counted = "";
/** 地址里的页超过最后一页：落到最后一页。 */
function clamp() {
  if (counted === filtered() && at() > pages()) turnTo(pages(), "replace");
}

let turn = 0;
/** 条件或页变了：重新取这一页。旧的行留着，取到了再换。 */
export async function reload() {
  const mine = ++turn;
  if (phase() === "failed") phase.set("loading");
  busy.set(true);
  try {
    // 地址里只写了页没写钉在哪：钉在现在最新的那条，地址变了会再取。
    const lost = at() > 1 && !pin();
    const [items, latest] = await Promise.all([lost ? [] : fetchPage(), lost || (at() === 1 && !newest()) ? listRequests({ limit: 1 }) : []]);
    if (mine !== turn) return;
    if (latest.length) edge = latest[0].id;
    if (lost) return latest.length ? setQuery({ ...query(), upto: String(edge) }, "replace") : change({}, "replace");
    batch(() => { all.set(items); phase.set("ready"); busy.set(false); });
    release();
    clamp();
  } catch (error) {
    if (mine !== turn) return;
    batch(() => { phase.set("failed"); busy.set(false); problem.set(why(error)); });
  }
}
/** 合计单独取：上百万条时它比列表慢，不拖着列表等。 */
export async function sum() {
  const mine = filtered();
  try {
    const got = await getTotals({ ...filter(), upto: pin() });
    if (mine !== filtered()) return;
    counted = mine;
    totals.set(got);
    clamp();
    if (pin()) news.later();
  } catch (error) {
    if (mine !== filtered()) return;
    // 旧的合计对不上新的条件，宁可空着。
    totals.set(null);
    if (phase() === "ready") complain(error);
  }
}
/** 断线另有提示，连上会再取；连着还出错就说出来。 */
const missed = (error: unknown) => { if (online()) complain(error); else console.warn("refresh", error); };
/** 有新请求，由服务器筛和算。断线重连也走这里，漏掉的一起补上。 */
const list = paced(async () => {
  if (phase() !== "ready" || !newest() || at() > 1) return;
  const mine = turn;
  try {
    const items = await fetchPage();
    if (mine !== turn) return;
    if (mark() === null) return all.set(items);
    // 停住时正在看的行不能少，新的接在前面。
    const got = new Set(items.map((row) => row.id));
    all.update((old) => items.concat(old.filter((row) => !got.has(row.id))));
  } catch (error) {
    missed(error);
  }
}, 500);
const count = paced(sum, 500);
/** 后面几页的列表和合计都钉着，只数多了几条。 */
const news = paced(async () => {
  const key = filtered();
  if (!pin() || counted !== key) return;
  try {
    const got = await getTotals(filter());
    if (key === filtered()) fresh.set({ key, n: Math.max(0, got.count - (totals()?.count ?? got.count)) });
  } catch (error) {
    missed(error);
  }
}, 500);
export function refresh() {
  if (at() > 1) return news.later();
  list.later();
  count.later();
}

export type Part = "top" | "tries" | "cost" | "head";
export const opened = signal<{ id: number; part: Part } | null>(null);
/** 进行中的还没有详情可看。 */
export const open = (id: number, part: Part = "top") => { if (!merged().some((row) => row.id === id && row.flying)) opened.set({ id, part }); };
