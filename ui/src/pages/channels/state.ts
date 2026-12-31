import { t } from "nsh/i18n";
import { batch, computed, signal } from "nsh";
import { type Account, call, type Channel, configureServer, type Check, guard, Failure, getState, listRequests, pointer, type PluginList, type PluginTable, type Preset, type Said, type Site, type UsageRow, usageSince, type Verdict, why } from "../../api";
import { paced } from "../../pace";
import { read as readAddress, stack } from "../../shell/routes";
import { midnight } from "../../span";
import { list } from "../../text";
import { complain, toast } from "../../ui";

/** 服务器给的全部渠道，先后就是选路的先后。 */
const all = signal<Channel[]>([]);
const allSites = signal<Site[]>([]);
/** 删了还能撤销的：渠道是 c3，账号是 a5，站点是 s7。 */
const leaving = signal<ReadonlySet<string>>(new Set());
/** 页面看到的渠道，不含正要删的。 */
export const channels = computed(() => {
  const gone = leaving();
  if (!gone.size) return all();
  return all().filter((one) => !gone.has(`c${one.id}`)).map((one) => (one.accounts.some((account) => gone.has(`a${account.id}`)) ? { ...one, accounts: one.accounts.filter((account) => !gone.has(`a${account.id}`)) } : one));
});
/** 按编号取。每行只看自己那一个，别的渠道变了不用重画。 */
export const byId = computed(() => new Map(channels().map((one) => [one.id, one])));
export const accountById = computed(() => new Map(channels().flatMap((channel) => channel.accounts.map((account) => [account.id, { channel, account }]))));

/** 上游不认这把 API 密钥的原因：已经停用，或最近一次查额度、检测时回了 401，或 400、403 写明密钥无效。查额度以后又成功过的不算。 */
export function refusedKey(one: Account): Said | null {
  if (one.kind !== "api_key") return null;
  if (one.status.state === "needs_login" && one.status.cause === "refused") return one.status.reason;
  if (one.usage_error?.key === "login.key_invalid" && !(one.last_used_ms > one.usage_checked_ms && one.recent.at(-1))) return one.usage_error;
  const check = accountById().get(one.id)?.channel.check;
  return check?.state === "failed" && check.account === one.id && (check.reason?.key === "detect.key_invalid" || check.reason?.key === "login.key_invalid") ? check.reason : null;
}

// ---- 站点是页面上的一个渠道，它的分组在选路里各是一个渠道
export const sites = computed(() => allSites().filter((one) => !leaving().has(`s${one.id}`)));
export interface Group { site: Site; name: string; ratio: number | null }
/** 渠道编号对它是哪个站点的哪个分组。不是从站点导入的没有。O(分组数)。 */
export const groupOf = computed(() => new Map(sites().flatMap((site) => Object.entries(site.groups).map(([name, id]): [number, Group] => [id, { site, name, ratio: site.ratios[name] ?? null }]))));
const bySite = computed(() => groupBy(channels().filter((one) => groupOf().has(one.id)), (one) => groupOf().get(one.id)!.site.id));
/** 一个站点的全部分组，照使用的先后。 */
export const groupsIn = (site: number) => bySite().get(site) ?? [];
/** 分组只叫分组名，站点名另外写。 */
export const nameOf = (one: Channel) => groupOf().get(one.id)?.name ?? one.name;
/** 总顺序里挨着、属于同一个站点的一段；不是站点的渠道自己一段。from 从 0 数，main 是这个站点分组最多的那段。 */
export interface Seg { site?: Site; from: number; list: Channel[]; main: boolean }
/** 把总顺序收成一段一段，列表和详情都用它。还没有分组的站点放在最后。O(渠道数)。 */
export const segs = computed(() => {
  const out: Seg[] = [];
  const most = new Map<number, Seg>();
  channels().forEach((channel, from) => {
    const site = groupOf().get(channel.id)?.site;
    const last = out.at(-1);
    if (site && last?.site?.id === site.id) last.list.push(channel);
    else out.push({ site, from, list: [channel], main: !site });
  });
  for (const one of out) if (one.site && one.list.length > (most.get(one.site.id)?.list.length ?? 0)) most.set(one.site.id, one);
  for (const one of most.values()) one.main = true;
  for (const site of sites()) if (!most.has(site.id)) out.push({ site, from: channels().length, list: [], main: true });
  return out;
});
/** 这些里有几个渠道、几个分组。sites 是另外算上的整个站点。 */
export function tally(ids: readonly number[], sites = 0) {
  const groups = ids.filter((id) => groupOf().has(id)).length;
  const others = ids.length - groups + sites;
  return list([others ? t("channels.channels_n", { n: others }) : "", groups ? t("channels.site_groups_n", { n: groups }) : ""].filter(Boolean));
}

export const presets = signal<Preset[]>([]);
export const phase = signal<"loading" | "ready" | "failed">("loading");
export const problem = signal("");
let revision = 0;

/** 地址里的第几个渠道：#/channels/3、#/channels/new/openai、#/channels/3/add。 */
export function placeOf([first = "", second = ""]: string[]) {
  return first === "new" ? { at: "new" as const, preset: second } : first ? { at: second === "add" ? "add" as const : "one" as const, id: Number(first) } : { at: "list" as const };
}
/** 渠道的几页里最上面那一页。 */
export const place = computed(() => placeOf(stack.routes().map((spot) => readAddress(spot())).filter((one) => one.page === "channels").at(-1)?.args ?? []));
export const find = (id: number | undefined) => (id === undefined ? undefined : byId().get(id));

const same = (a: unknown, b: unknown): boolean => {
  if (a === b) return true;
  if (typeof a !== "object" || typeof b !== "object" || !a || !b) return false;
  const keys = Object.keys(a);
  return keys.length === Object.keys(b).length && keys.every((key) => same(a[key as never], b[key as never]));
};
/** 整份读回来时，没变的渠道和账号留用原来的，对应的行就不重画。O(字段数)。 */
function settle(next: Channel[], sites: Site[]) {
  if (!same(allSites(), sites)) allSites.set(sites);
  const old = new Map(all().map((one) => [one.id, one]));
  all.set(next.map((one) => {
    const before = old.get(one.id);
    if (!before) return one;
    if (same(before, one)) return before;
    const accounts = new Map(before.accounts.map((account) => [account.id, account]));
    return { ...one, accounts: one.accounts.map((account) => { const was = accounts.get(account.id); return was && same(was, account) ? was : account; }) };
  }));
}

/** 正在存的改动有几件。眼前的比服务器新，这时读到的列表不能盖上去，存完再读。 */
let saving = 0;
let stale = false;
async function read() {
  try {
    const got = await getState();
    revision = got.revision;
    if (saving) { stale = true; return; }
    batch(() => { settle(got.channels, got.sites); presets.set(got.presets); phase.set("ready"); });
  } catch (error) {
    if (phase() === "ready") return console.warn("channels", error); // 手上的还能看，断线另有提示
    batch(() => { phase.set("failed"); problem.set(why(error)); });
  }
}
let reading: Promise<void> | undefined;
let next: Promise<void> | undefined;
/** 同时只读一份。读的途中再来的要看到之后的样子，合成一次，等这份读完再读。 */
export function load(): Promise<void> {
  if (reading) return next ??= reading.then(() => { next = undefined; return load(); });
  return reading = read().finally(() => { reading = undefined; });
}

// ---- 今天的用量和最近的成败
export const today = signal<{ channel: Map<string, UsageRow>; account: Map<string, UsageRow> }>({ channel: new Map(), account: new Map() });
/** 最近的请求是哪个渠道的、成没成，新的在前。 */
const trail = signal<{ id: number; ok: boolean }[]>([]);
const index = (rows: UsageRow[]) => new Map(rows.map((row) => [row.key, row]));
/** 一个账号时网关记得最近几次；多个账号的先后只有请求记录里有。 */
export const recentOf = (channel: Channel) => (channel.accounts.length === 1 ? channel.accounts[0].recent : recentIn(new Set([channel.id])));
/** 几个渠道合起来最近十二次，旧的在前。O(300)。 */
export const recentIn = (ids: ReadonlySet<number>) => trail().filter((one) => ids.has(one.id)).slice(0, 12).map((one) => one.ok).reverse();
export async function loadToday() {
  const from = midnight();
  try {
    const [channel, account, rows] = await Promise.all([usageSince("upstream", from), usageSince("account", from), listRequests({ limit: 300 })]);
    batch(() => { today.set({ channel: index(channel), account: index(account) }); trail.set(rows.filter((row) => row.result !== "canceled").map((row) => ({ id: row.channel_id, ok: row.result === "ok" }))); });
  } catch (error) {
    toast({ text: t("channels.today_failed", { why: why(error) }), tone: "red" });
  }
}
let later: ReturnType<typeof setTimeout> | undefined;
/** 别处改了配置：半秒内只重读一次。检测一批新渠道时每秒会来好几条。 */
function reload() {
  later ??= setTimeout(() => { later = undefined; void load(); }, 500);
}
const numbers = paced(loadToday, 1000);
/** 渠道和账号自己的变化，看板也听。 */
export function follow(event: string, data: unknown) {
  if (event === "open") void load();
  else if (event === "config") reload();
  else if (event === "account") {
    const now = data as Account & { channel_id: number };
    all.update((list) => list.map((one) => (one.id === now.channel_id ? { ...one, accounts: one.accounts.map((account) => (account.id === now.id ? now : account)) } : one)));
  }
}
/** 渠道页听的，多了今天的用量。 */
export function hear(event: string, data: unknown) {
  follow(event, data);
  if (["open", "request", "totals", "costs"].includes(event)) numbers.later();
  if (["open", "config", "totals", "banners"].includes(event) || (event === "plugin" && (data as { plugin: string }).plugin === "codex-guard")) accountSigns.later();
}

/** 按 key 分组，组内先后不变。O(n)。 */
export function groupBy<R, K>(rows: readonly R[], key: (row: R) => K): Map<K, R[]> {
  const out = new Map<K, R[]>();
  for (const row of rows) { const list = out.get(key(row)); if (list) list.push(row); else out.set(key(row), [row]); }
  return out;
}

// ---- 改设置：先改眼前的，不成再改回来
export interface Edit { channel: number; account?: number; name: string; value: unknown }
const at = (one: Edit) => (one.account === undefined ? pointer("upstream", String(one.channel), ...one.name.split("/")) : pointer("upstream", String(one.channel), "account", String(one.account), one.name));
/** 可以跟全局的几项，自己写的值在 own_ 开头的字段里，没写是 null。 */
const own = (row: object, name: string) => (`own_${name}` in row ? `own_${name}` : name);
function show(edits: Edit[]) {
  // 跟全局的项写回空值时，生效值等重读。
  const fields = (row: object, { name, value }: Edit): [string, unknown][] => (value === null ? [[own(row, name), null]] : [[own(row, name), value], [name, value]]);
  const patch = <R extends object>(row: R, mine: Edit[]) => (mine.length ? Object.assign({ ...row }, Object.fromEntries(mine.flatMap((one) => fields(row, one)))) : row);
  const byChannel = groupBy(edits, (one) => one.channel);
  all.update((list) => list.map((channel) => {
    const mine = byChannel.get(channel.id);
    if (!mine) return channel;
    return patch({ ...channel, accounts: channel.accounts.map((account) => patch(account, mine.filter((one) => one.account === account.id))) }, mine.filter((one) => one.account === undefined));
  }));
}
/** 改的是哪一行，已经删了就没有。 */
const rowOf = (one: Edit) => (one.account === undefined ? find(one.channel) : find(one.channel)?.accounts.find((account) => account.id === one.account)) as Record<string, unknown> | undefined;
const before = (one: Edit): Edit => { const row = rowOf(one)!; return { ...one, value: row[own(row, one.name)] }; };
/** 改回跟全局。 */
const follows = (one: Edit) => { const row = rowOf(one); return one.value === null && !!row && own(row, one.name) !== one.name; };
let queue: Promise<unknown> = Promise.resolve();
/** 存进配置，text 是成了以后说的话。不成就用 revert 把眼前的改回来。 */
/** 能撤销时：look 读改过的值，run 做撤销。 */
interface Back { look: () => Promise<unknown>; run: (check: Check) => void }
function commit(set: Record<string, unknown>, text: string, revert: () => void, undo?: Back, check?: Check) {
  saving++;
  const work = async () => {
    try {
      await check?.();
      const done = await configureServer(revision, set).catch(async (error) => {
        if (!(error instanceof Failure) || error.code !== "conflict") throw error;
        await load(); // 别处改过设置，拿到新版本号再存一次
        return configureServer(revision, set);
      });
      revision = done.revision;
      const mine = undo && guard(undo.look);
      if (text) toast({ text, undo: mine && (() => undo!.run(mine)) });
      return true;
    } catch (error) {
      revert();
      toast({ text: error instanceof Failure && error.code === "stale" ? why(error) : t("channels.save_failed", { why: why(error) }), tone: "red" });
      return false;
    } finally {
      if (!--saving && stale) { stale = false; void load(); }
    }
  };
  // 排队存：连着点两下时，第二次要用第一次给的版本号。
  const mine = queue.then(work);
  queue = mine;
  return mine;
}
/** 改配置里的几项，不先改眼前的：值要网关遮住或整理过才能给人看，成了以后重读。 */
export async function write(set: Record<string, unknown>, text: string) {
  const done = await commit(set, text, () => void load());
  if (done) await load();
  return done;
}
/** 网关上这几项现在的值。删掉的行是 undefined。O(改的项数 × 账号数)。 */
async function values(edits: Edit[]) {
  const got = await getState();
  return edits.map((one) => {
    const channel = got.channels.find((c) => c.id === one.channel);
    const row = (one.account === undefined ? channel : channel?.accounts.find((a) => a.id === one.account)) as Record<string, unknown> | undefined;
    return row?.[own(row, one.name)];
  });
}
/** 网关上现在的先后和各站点的排法。 */
async function order() {
  const got = await getState();
  return [got.channels.map((one) => one.id), got.sites.map((one) => one.order)];
}
/** 存几项设置，一次请求，有一项不行就都不存。 */
export async function save(edits: Edit[], text: string, undoable = true, check?: Check) {
  const old = edits.map(before);
  show(edits);
  // 旧代理的账号密码是网关遮住的。写回去会配上新代理的密码，所以不给撤销。
  const masked = undoable && old.some((one) => String(one.value).includes("://***@"));
  const undo = (check: Check) => {
    const left = old.filter(rowOf);
    const said = left.length < old.length ? t("channels.undone_part") : t("common.undone");
    if (left.length) void save(left, said, false, check);
    else toast(said);
  };
  const done = await commit(Object.fromEntries(edits.map((one) => [at(one), one.value])), masked ? t("channels.no_undo", { text }) : text, () => { show(old); void load(); }, undoable && !masked ? { look: () => values(edits), run: undo } : undefined, check);
  // 改回跟全局以后，生效值只有服务器知道。
  if (done && edits.some(follows)) await load();
  return done;
}
/** 改站点自己的字段，只改眼前的。 */
const patchSite = (id: number, fields: Partial<Site>) => allSites.update((list) => list.map((one) => (one.id === id ? { ...one, ...fields } : one)));
type Orders = ReadonlyMap<number, Site["order"]>;
/** 渠道的先后就是配置里的先后，上面的先用。orders 是同一次里要改排法的站点。O(n log n)。 */
export function arrange(ids: readonly number[], text: string, orders: Orders = new Map(), undoable = true, check?: Check) {
  const old = all().map((one) => one.id);
  const had = allSites().filter((one) => orders.has(one.id));
  const before: Orders = new Map(had.map((one) => [one.id, one.order]));
  const show = (order: readonly number[], how: Orders) => batch(() => {
    const at = new Map(order.map((id, i) => [id, i]));
    all.update((list) => list.slice().sort((a, b) => (at.get(a.id) ?? 1e9) - (at.get(b.id) ?? 1e9)));
    for (const one of had) patchSite(one.id, { order: how.get(one.id)! });
  });
  show(ids, orders);
  const set = { upstream: all().map((one) => one.id), ...Object.fromEntries(had.map((one) => [pointer("site", String(one.id), "order"), orders.get(one.id)])) };
  void commit(set, text, () => show(old, before), undoable ? { look: order, run: (mine) => arrange(old, t("common.undone"), before, false, mine) } : undefined, check);
}
/** 改成倍率低的先用，新的先后由网关排。撤销时旧的先后和排法一起写回。 */
export async function byRatio(site: Site) {
  const old = all().map((one) => one.id);
  const back: Orders = new Map([[site.id, site.order]]);
  patchSite(site.id, { order: "ratio" });
  const done = await commit({ [pointer("site", String(site.id), "order")]: "ratio" }, t("channels.order_ratio_done"), () => patchSite(site.id, { order: back.get(site.id)! }), { look: order, run: (mine) => arrange(old, t("common.undone"), back, false, mine) });
  if (done) await load();
}
/** 改站点的名字或开关。名字写 null 是恢复成主机名。 */
export async function saveSite<K extends "name" | "enabled">(site: Site, name: K, value: Site[K] | null, text: string, undoable = true, check?: Check) {
  const old = (allSites().find((one) => one.id === site.id) ?? site)[name];
  if (value !== null) patchSite(site.id, { [name]: value });
  const done = await commit({ [pointer("site", String(site.id), name)]: value }, text, () => patchSite(site.id, { [name]: old }), undoable ? { look: async () => (await getState()).sites.find((one) => one.id === site.id)?.[name], run: (mine) => void saveSite(site, name, old, t("common.undone"), false, mine) } : undefined, check);
  if (done && value === null) await load();
}

// ---- 删除：马上真删，撤销时网关从备份里原样放回，先后、密钥和探测结果都还在
function remove(channel: number | undefined, ids: number[], text: string, gone: Site[] = [], done?: () => void) {
  // 删站点时网关连它的分组一起删。
  const under = new Set(gone.flatMap((one) => Object.values(one.groups)));
  const paths = [...gone.map((one) => pointer("site", String(one.id))), ...ids.filter((id) => !under.has(id)).map((id) => (channel === undefined ? pointer("upstream", String(id)) : pointer("upstream", String(channel), "account", String(id))))];
  const set = Object.fromEntries(paths.map((path) => [path, null]));
  const keys = [...ids.map((id) => `${channel === undefined ? "c" : "a"}${id}`), ...gone.map((one) => `s${one.id}`)];
  const back = () => leaving.update((old) => { const next = new Set(old); keys.forEach((key) => next.delete(key)); return next; });
  const hide = () => leaving.update((old) => new Set([...old, ...keys]));
  // 正看着的那个等真删掉了才走，删不掉就还在原页。
  if (!done) hide();
  // 放回只加回删掉的这几个，不会盖掉后面的改动，不用核对。
  const undo = async () => {
    try {
      await call("POST", "config/undelete", { channel, ids, site: gone[0]?.id });
      await load();
      toast(t("common.undone"));
    } catch (error) {
      complain(error);
    }
  };
  // 有一个删不掉就都不删，原因由 commit 说。
  void commit(set, text, back, { look: async () => null, run: () => void undo() }).then(async (ok) => {
    if (!ok) return;
    if (done) batch(() => { done(); hide(); });
    await load();
    back();
  });
}
/** 刚建好又不要的渠道，马上删。 */
export const discard = (id: number) => commit({ [pointer("upstream", String(id))]: null }, "", () => {});
/** gone 是整个删掉的站点，它们的分组也在 list 里。done 是删成以后做的事。 */
export function removeChannels(list: Channel[], gone: Site[] = [], done?: () => void) {
  const under = new Set(gone.flatMap((one) => Object.values(one.groups)));
  const rest = list.filter((one) => !under.has(one.id));
  const text = rest.length + gone.length > 1 ? t("channels.deleted", { name: tally(rest.map((one) => one.id), gone.length) })
    : rest.length ? t("channels.deleted", { name: nameOf(rest[0]) }) : t("channels.site_deleted", { name: gone[0].name, n: list.length });
  remove(undefined, list.map((one) => one.id), text, gone, done);
}
export const removeAccounts = (channel: number, list: { id: number; name: string }[]) => remove(channel, list.map((one) => one.id), list.length === 1 ? t("channels.deleted", { name: list[0].name }) : t("channels.deleted_accounts", { n: list.length }));

// ---- 每个账号最近一次指纹测试的结论，存在 model-fingerprint 插件里
export interface Print { time: number; channel: number; account: number; model: string; verdict: Verdict; first: string; ranking: string }
export const prints = signal<ReadonlyMap<number, Print>>(new Map());
export type GuardStatus = {
  state: "unknown" | "clear" | "suspect" | "degraded";
  signals: "model" | "top_p" | "safety" | null;
  signal_time: number | null;
  checked: number | null;
  next_ms: number;
  avoided: boolean;
  still_used: boolean;
};
export const guardStatuses = signal<ReadonlyMap<number, GuardStatus>>(new Map());

async function accountView<T>(plugins: PluginList["items"], id: string, key: keyof T): Promise<Map<number, T>> {
  const plugin = plugins.find((one) => one.id === id && one.enabled && !one.stopped);
  const at = plugin?.manifest.view?.findIndex((one) => one.slot === "page") ?? -1;
  if (at < 0) return new Map();
  const table = await call<PluginTable>("GET", `plugins/${id}/view/${at}`);
  const keys = table.columns.map((one) => one.key);
  const idAt = keys.indexOf(String(key));
  const byAccount = new Map<number, T>();
  for (const row of table.rows) {
    const account = row[idAt];
    if (typeof account === "number") byAccount.set(account, Object.fromEntries(keys.map((key, i) => [key, row[i]])) as T);
  }
  return byAccount;
}

type GuardItem = Pick<GuardStatus, "state" | "next_ms" | "avoided" | "still_used"> & {
  account_id: number;
  checked_ms: number;
  signals: Partial<Record<NonNullable<GuardStatus["signals"]>, { time_ms: number }>> | null;
};
async function guardView(plugins: PluginList["items"]): Promise<Map<number, GuardStatus>> {
  if (!plugins.some((one) => one.id === "codex-guard" && one.enabled && !one.stopped)) return new Map();
  const { items } = await call<{ items: GuardItem[] }>("GET", "guard");
  return new Map(items.map((one) => {
    let signals: GuardStatus["signals"] = null;
    let signal_time = 0;
    for (const key of ["model", "top_p", "safety"] as const) {
      const time = one.signals?.[key]?.time_ms ?? 0;
      if (time > signal_time) {
        signals = key;
        signal_time = time;
      }
    }
    return [one.account_id, {
      state: one.state, checked: one.checked_ms, signals, signal_time,
      next_ms: one.next_ms, avoided: one.avoided, still_used: one.still_used,
    }];
  }));
}

let signTurn = 0;
export async function loadPrints() {
  const mine = ++signTurn;
  try {
    const { items } = await call<PluginList>("GET", "plugins");
    await Promise.all([
      accountView<Print>(items, "model-fingerprint", "account").then((got) => {
        if (mine === signTurn) prints.set(got);
      }).catch((error) => console.warn("model-fingerprint", error)),
      guardView(items).then((got) => {
        if (mine === signTurn) guardStatuses.set(got);
      }).catch((error) => {
        if (mine === signTurn) guardStatuses.set(new Map());
        console.warn("codex-guard", error);
      }),
    ]);
  } catch (error) {
    console.warn("account plugin views", error);
  }
}
const accountSigns = paced(loadPrints, 1000, 5000);
/** 正在做的事，按钮照它转圈。 */
export const busy = signal<Record<string, boolean>>({});
export async function run(key: string, work: () => Promise<unknown>) {
  if (busy()[key]) return false;
  busy.update((all) => ({ ...all, [key]: true }));
  try {
    await work();
    return true;
  } catch (error) {
    complain(error);
    return false;
  } finally {
    busy.update((all) => ({ ...all, [key]: false }));
  }
}
