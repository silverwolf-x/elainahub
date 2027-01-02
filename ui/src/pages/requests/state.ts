import { t } from "nsh/i18n";
import { batch, computed, signal, Storage } from "nsh";
import { call, Failure, getTotals, listen, listRequests, online, learn, nameRow, type PluginList, type PluginTable, readRequestLog, type RequestQuery, type RequestSort, type Row, type Totals, why } from "../../api";
import { paced } from "../../pace";
import { route, setQuery } from "../../shell/routes";
import { type Range, span } from "../../span";
import { complain, type Sort, type Stretch } from "../../ui";

/** 能点来筛的类别，名字就是接口的参数名。 */
export const KINDS = ["model", "channel", "account", "client", "effort", "protocol", "transport", "status", "result", "class", "key", "cost_state", "session"] as const;
export type Kind = (typeof KINDS)[number];

/** 筛选条件只有一份，就在地址里。 */
export const query = computed(() => (route().page === "requests" ? route().query : {}), { equals: (a, b) => JSON.stringify(a) === JSON.stringify(b) });
export const active = () => KINDS.filter((kind) => query()[kind]);
/** 改条件、排序或时间范围，都从第 1 页看起。 */
export const change = (patch: Record<string, string>, history: "push" | "replace" = "push") => setQuery({ ...query(), page: "", upto: "", ...patch }, history);
/** 结果和状态码是“状态”这一个下拉里的两组，选一个就换掉另一个。 */
export const pick = (kind: Kind, value: string) => change({ ...(kind === "result" ? { status: "" } : kind === "status" ? { result: "" } : {}), [kind]: value });
export const toggle = (kind: Kind, value: string) => pick(kind, query()[kind] === value ? "" : value);
/** 清掉筛选时留下的：时间范围、排序、要不要看检测和测试。 */
const kept = () => { const { range = "", since = "", until = "", own = "", sort = "", asc = "" } = query(); return { range, since, until, own, sort, asc }; };
export const clear = () => setQuery(kept());

/** 网关自己发的检测和测试默认不看，和看板的数字一致。 */
export const own = () => !!query().own;
export const showOwn = (on: boolean) => change({ own: on ? "1" : "" });

/** 按哪列排，也在地址里。默认新的在前。 */
export const sort = computed<Sort>(() => ({ key: query().sort || "time", asc: !!query().asc }));
export const sortBy = (next: Sort | null) => change({ sort: next?.key ?? "", asc: next?.asc ? "1" : "" });
/** 只有按时间倒序看第一页时，才把实时行混进列表。 */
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
export const pages = () => Math.max(1, Math.ceil((totals()?.rows ?? 0) / size()));

export const all = signal<Row[]>([]);
export const guardSignals = signal<ReadonlyMap<number, string>>(new Map());
let guardTurn = 0;
let guardView: Promise<number> | undefined;

function locateGuard() {
  return call<PluginList>("GET", "plugins").then(({ items }) => {
    const plugin = items.find((one) => one.id === "codex-guard" && one.enabled && !one.stopped);
    return plugin?.manifest.view?.findIndex((one) => one.slot === "overview") ?? -1;
  });
}
async function loadGuard(items: Row[]) {
  const mine = ++guardTurn;
  if (!items.length) { guardSignals.set(new Map()); return; }
  const ids = new Set(items.map((row) => row.id));
  try {
    const lookup = guardView ??= locateGuard();
    const at = await lookup.catch((error) => {
      if (guardView === lookup) guardView = undefined;
      throw error;
    });
    if (mine !== guardTurn) return;
    const next = new Map<number, string>();
    if (at >= 0) {
      const first = items.reduce((min, row) => Math.min(min, row.id), Infinity);
      const table = await call<PluginTable>("GET", `plugins/codex-guard/view/${at}?subject=${first}`);
      for (const [id, signals] of table.rows) {
        if (typeof id === "number" && ids.has(id) && typeof signals === "string") next.set(id, signals);
      }
    }
    if (mine === guardTurn) guardSignals.set(next);
  } catch (error) {
    if (mine !== guardTurn) return;
    guardSignals.set(new Map());
    console.warn("codex-guard request signals", error);
  }
}
export const totals = signal<Totals | null>(null);
export const totalsProblem = signal("");
export const phase = signal<"loading" | "ready" | "failed">("loading");
export const problem = signal("");
export const busy = signal(false);
export const auto = signal(true);
/** 鼠标在表格上，或键盘焦点在表格里。 */
export const inside = signal(false);
/** 有人指着表格、在看下面的行或开着抽屉时，新来的先不插，免得行跳走。mark 是停住时最上面那条。 */
export const mark = signal<number | null>(null);

/** 实时行结束后冻结耗时，等数据库记录或等待期结束。详情抽屉等记录也用它。 */
export const RECORD_GRACE_MS = 5000;
type Flight = { row: Row; since: number; ended: number };
export const flying = signal(new Map<number, Flight>());
export const now = signal(Date.now());
let ticking: ReturnType<typeof setInterval> | undefined;
const tick = () => now.set(Date.now());
const NO_USAGE = { input: 0, output: 0, cache_read: 0, cache_write: 0, cache_write_1h: 0, reasoning: 0 } as Row["usage"];
/** 结束后才知道的字段。别的都由实时推送给，写法和记录一样。 */
const BLANK = { reported_model: "", model_mismatch: false, tier_used: null, compact: null, search: null, result: "ok", aborted: false, error: "", gw_us: 0, gen_ms: 0, gen_tokens: 0, usage: NO_USAGE, cost_usd: null, cost_state: "unknown", cost_pending: false, flying: true } as const;
// 连接本来就一直开着（横幅要用），在途表在这里记，切到请求页时马上就有。
listen((event, data) => {
  if (event === "plugin") {
    const { plugin } = data as { plugin: string };
    if (!plugin || plugin === "codex-guard") {
      guardView = undefined;
      guardSignals.set(new Map());
      if (route().page === "requests") void loadGuard(all());
      else ++guardTurn;
    }
  }
  if (event !== "flight") return;
  const { rows, ids } = data as { rows: Row[]; ids: number[] };
  const at = Date.now();
  const next = new Map(flying());
  const unnamed: number[] = [];
  for (const sent of rows) {
    const row = nameRow({ ...BLANK, ...sent });
    if (!row.account && row.account_id) unnamed.push(row.account_id);
    next.set(row.id, { row, since: at - row.duration_ms, ended: 0 });
  }
  // 没起名又还没见过的账号：查到以后补上。
  if (unnamed.length) void learn(unnamed).then(() => flying.set(new Map([...flying()].map(([id, one]) => [id, { ...one, row: nameRow(one.row) }])))).catch(missed);
  const alive = new Set(ids);
  let finished = false;
  for (const [id, one] of next) {
    if (alive.has(id)) continue;
    if (saved().has(id) || route().page !== "requests" || !matches(one.row)) {
      next.delete(id);
    } else if (!one.ended) {
      next.set(id, { ...one, row: { ...one.row, awaiting_record: true }, ended: at });
      finished = true;
    }
  }
  batch(() => { now.set(at); flying.set(next); });
  if (ids.length) ticking ??= setInterval(tick, 500);
  else { clearInterval(ticking); ticking = undefined; }
  if (finished) list.later();
});
/** 进行中就知道答案的筛选，口径同 src/store/query.rs。不在这里的（状态、结果、费用、搜索词）要等结束。 */
const KNOWN: Partial<Record<string, (row: Row, value: string) => boolean>> = {
  channel: (row, value) => value === String(row.channel_id),
  account: (row, value) => value === String(row.account_id),
  // 归一规则在后端：`model_names` 是这一行归到的官方名。
  model: (row, value) => value === row.model || value === row.upstream_model || !!row.model_names?.includes(value),
  protocol: (row, value) => value === (row.search_api ? "search" : row.protocol),
  client: (row, value) => value === row.client,
  key: (row, value) => value === row.key,
  effort: (row, value) => row.effort === (value === "unset" ? "" : value),
  session: (row, value) => row.session === value.toLowerCase().padStart(16, "0"),
  class: (row, value) => (value === "search" ? !!row.search : value === row.class),
  transport: (row, value) => value === (row.upstream_ws ? "ws" : row.stream ? "stream" : "sync"),
};
/** 翻到后面、或看一段已经截止的时间时，不混进进行中的行。 */
function matches(row: Row) {
  const { range, sort, asc, own, page, upto, since, until, ...filters } = query();
  if (at() > 1 || !newest() || until || (since && row.time_ms < Number(since))) return false;
  // 和接口的 `origin=external` 一样：只藏网关自己发的，插件发的照常显示。
  if (!own && (row.origin === "probe" || row.origin === "hidden" || row.origin === "test")) return false;
  return Object.entries(filters).every(([name, value]) => !value || !!KNOWN[name]?.(row, value));
}
const saved = computed(() => new Set(all().map((row) => row.id)));

function showPage(items: Row[], keep: boolean, started: number) {
  const got = new Set(items.map((row) => row.id));
  const oldest = items.length >= size() ? items.reduce((min, row) => Math.min(min, row.id), Infinity) : 0;
  const next = new Map(flying());
  let awaiting = false;
  for (const [id, one] of next) {
    if (!one.ended) continue;
    if (got.has(id) || (id < oldest && matches(one.row)) || started - one.ended >= RECORD_GRACE_MS) next.delete(id);
    else if (matches(one.row)) awaiting = true;
  }
  batch(() => {
    all.set(keep ? items.concat(all().filter((row) => !got.has(row.id))) : items);
    if (next.size !== flying().size) flying.set(next);
  });
  void loadGuard(all());
  if (awaiting) list.later();
}
/** 同一编号只有一行：数据库里有了就用数据库的。实时行按编号混排。 */
export const merged = computed(() => {
  const list = mark() === null ? all().slice(0, size()) : all();
  const live = [...flying().values()].filter((one) => !saved().has(one.row.id) && matches(one.row)).sort((a, b) => a.row.id - b.row.id);
  if (!live.length) return list;
  const out: Row[] = [];
  const next = () => { const one = live.pop()!; out.push({ ...one.row, duration_ms: one.row.handed_ms ?? (one.ended || now()) - one.since }); };
  for (const row of list) { while (live.length && live.at(-1)!.row.id > row.id) next(); out.push(row); }
  while (live.length) next();
  return out;
});
export const rows = computed(() => { const top = mark(); return top === null ? merged() : merged().filter((row) => row.id <= top); });
/** 翻到后面时，钉住以后又来了几条。key 是哪组条件下数的。 */
const fresh = signal({ key: "", n: 0 });
export const waiting = () => (at() > 1 ? (fresh().key === filtered() ? fresh().n : 0) : merged().length - rows().length);
/** 每按一次“看新请求”，表格回到最上面。 */
export const topRevision = signal(0);
/** 放开停住的行。暂停了自动刷新的，换成新的以后接着停。 */
function release() {
  mark.set(null);
  if ((!auto() || inside()) && newest() && at() === 1) mark.set(merged()[0]?.id ?? null);
}
/** 看新来的：在后面就回第 1 页，在第 1 页就放开停住的行。 */
export function showNew() {
  if (at() > 1) return change({});
  batch(() => { release(); topRevision.update((n) => n + 1); });
}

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
  const { since, until } = custom() ?? { since: span((range || "today") as Range).from };
  return { ...rest, origin: own ? undefined : "external", since: since || undefined, until };
}
const fetchPage = () => readRequestLog((signal) => listRequests({ ...filter(), limit: size(), offset: (at() - 1) * size(), upto: pin(), sort: query().sort as RequestSort || undefined, asc: query().asc ? "1" : undefined }, signal));
/** 筛选或钉住的编号变了合计才要重算，换排序、在后面几页里翻不用。 */
export const filtered = computed(() => JSON.stringify({ ...query(), sort: "", asc: "", page: "", upto: pin() }));
/** 手上的合计是哪组条件的。 */
let counted = "";
let sumTurn = 0;
/** 地址里的页超过最后一页：落到最后一页。 */
function clamp() {
  if (counted === filtered() && at() > pages()) turnTo(pages(), "replace");
}

let turn = 0;
/** 表里现在这些行是按哪组条件取的。和行一起换，列宽按它重新定。 */
export const loadedPage = signal("");
let refreshAfterReload = false;
/** 条件或页变了：重新取这一页。旧的行留着，取到了再换。 */
export async function reload() {
  const mine = ++turn;
  const page = JSON.stringify([query(), size()]);
  if (phase() === "failed") phase.set("loading");
  busy.set(true);
  try {
    // 地址里只写了页没写钉在哪：钉在现在最新的那条，地址变了会再取。
    const lost = at() > 1 && !pin();
    const started = Date.now();
    const [items, latest] = await Promise.all([lost ? [] : fetchPage(), lost || (at() === 1 && !newest()) ? readRequestLog((signal) => listRequests({ limit: 1 }, signal)) : []]);
    if (mine !== turn) return;
    if (latest.length) edge = latest[0].id;
    if (lost) return latest.length ? setQuery({ ...query(), upto: String(edge) }, "replace") : change({}, "replace");
    const keep = loadedPage() === page && mark() !== null;
    // 停住的位置一起放开：分两步的话，中间会按旧位置滤掉新行，列宽就照残缺的一页定了。
    batch(() => { loadedPage.set(page); showPage(items, keep, started); if (!keep) release(); phase.set("ready"); problem.set(""); });
    clamp();
  } catch (error) {
    if (mine !== turn) return;
    batch(() => {
      if (page !== loadedPage()) phase.set("failed");
      problem.set(why(error));
    });
    if (timedOut(error)) list.retry();
  } finally {
    if (mine === turn) {
      busy.set(false);
      if (refreshAfterReload) {
        refreshAfterReload = false;
        list.later();
      }
    }
  }
}
/** 合计单独取：上百万条时它比列表慢，不拖着列表等。 */
export async function sum() {
  const mine = filtered();
  const revision = ++sumTurn;
  if (mine !== counted) {
    counted = "";
    batch(() => { totals.set(null); totalsProblem.set(""); });
  }
  try {
    const got = await getTotals({ ...filter(), upto: pin() });
    if (revision !== sumTurn || mine !== filtered()) return;
    counted = mine;
    batch(() => { totals.set(got); totalsProblem.set(""); });
    clamp();
    if (pin()) news.later();
  } catch (error) {
    if (revision !== sumTurn || mine !== filtered()) return;
    totalsProblem.set(why(error));
    if (timedOut(error)) count.retry();
  }
}
const timedOut = (error: unknown) => error instanceof Failure && error.code === "timeout";
/** 断线另有提示，连上会再取；连着还出错就说出来。 */
const missed = (error: unknown) => { if (online()) complain(error); else console.warn("refresh", error); };
/** 有新请求，由服务器筛和算。断线重连也走这里，漏掉的一起补上。 */
const list = paced(async () => {
  if (route().page !== "requests") return;
  if (busy()) {
    refreshAfterReload = true;
    return;
  }
  if (phase() === "failed" || problem()) return reload();
  if (phase() !== "ready" || !newest() || at() > 1) return;
  const mine = turn;
  try {
    const started = Date.now();
    const items = await fetchPage();
    if (mine !== turn) return;
    showPage(items, mark() !== null, started);
  } catch (error) {
    if (mine !== turn) return;
    missed(error);
    if (timedOut(error)) list.retry();
  }
}, 500, 5000);
const count = paced(async () => { if (route().page === "requests") await sum(); }, 500, 5000);
/** 后面几页的列表和合计都钉着，只数多了几条。 */
const news = paced(async () => {
  const key = filtered();
  if (route().page !== "requests" || !pin() || counted !== key) return;
  try {
    const got = await getTotals(filter());
    if (key === filtered()) fresh.set({ key, n: Math.max(0, got.count - (totals()?.count ?? got.count)) });
  } catch (error) {
    if (key !== filtered()) return;
    missed(error);
    if (timedOut(error)) news.later();
  }
}, 500, 5000);
export function refresh() {
  if (at() > 1) return news.later();
  list.later();
  count.later();
}
export function refreshCosts() {
  void reload();
  count.later();
}

export type Part = "top" | "tries" | "cost" | "head";
export const opened = signal<{ id: number; part: Part } | null>(null);
export const open = (id: number, part: Part = "top") => opened.set({ id, part });
