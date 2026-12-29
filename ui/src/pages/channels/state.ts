import { t } from "nsh/i18n";
import { batch, computed, signal } from "nsh";
import { type Account, call, type Channel, configureServer, Failure, getState, listRequests, pointer, type PluginList, type PluginTable, type Preset, type UsageRow, usageSince, type Verdict, why } from "../../api";
import { paced } from "../../pace";
import { route } from "../../shell/routes";
import { midnight } from "../../span";
import { complain, toast } from "../../ui";

/** 服务器给的全部渠道，先后就是选路的先后。 */
const all = signal<Channel[]>([]);
/** 删了还能撤销的：渠道是 c3，账号是 a5。 */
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
export const presets = signal<Preset[]>([]);
export const phase = signal<"loading" | "ready" | "failed">("loading");
export const problem = signal("");
let revision = 0;

/** 地址里的第几个渠道：#/channels/3、#/channels/new/openai、#/channels/3/add。 */
export const place = computed(() => {
  const [first = "", second = ""] = route().page === "channels" ? route().args : [];
  return first === "new" ? { at: "new" as const, preset: second } : first ? { at: second === "add" ? "add" as const : "one" as const, id: Number(first) } : { at: "list" as const };
});
export const find = (id: number | undefined) => (id === undefined ? undefined : byId().get(id));

const same = (a: unknown, b: unknown): boolean => {
  if (a === b) return true;
  if (typeof a !== "object" || typeof b !== "object" || !a || !b) return false;
  const keys = Object.keys(a);
  return keys.length === Object.keys(b).length && keys.every((key) => same(a[key as never], b[key as never]));
};
/** 整份读回来时，没变的渠道和账号留用原来的，对应的行就不重画。O(字段数)。 */
function settle(next: Channel[]) {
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
    batch(() => { settle(got.channels); presets.set(got.presets); phase.set("ready"); });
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
const recents = signal<Map<number, boolean[]>>(new Map());
const index = (rows: UsageRow[]) => new Map(rows.map((row) => [row.key, row]));
/** 一个账号时网关记得最近几次；多个账号的先后只有请求记录里有。 */
export const recentOf = (channel: Channel) => (channel.accounts.length === 1 ? channel.accounts[0].recent : recents().get(channel.id) ?? []);
export async function loadToday() {
  const from = midnight();
  try {
    const [channel, account, rows] = await Promise.all([usageSince("upstream", from), usageSince("account", from), listRequests({ limit: 300 })]);
    const seen = new Map<number, boolean[]>();
    for (const row of rows) {
      const list = seen.get(row.channel_id) ?? [];
      if (list.length < 12 && row.result !== "canceled") seen.set(row.channel_id, [row.result === "ok", ...list]);
    }
    batch(() => { today.set({ channel: index(channel), account: index(account) }); recents.set(seen); });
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
function commit(set: Record<string, unknown>, text: string, revert: () => void, undo?: () => void) {
  saving++;
  const work = async () => {
    try {
      const done = await configureServer(revision, set).catch(async (error) => {
        if (!(error instanceof Failure) || error.code !== "conflict") throw error;
        await load(); // 别处改过设置，拿到新版本号再存一次
        return configureServer(revision, set);
      });
      revision = done.revision;
      if (text) toast({ text, undo });
      return true;
    } catch (error) {
      revert();
      toast({ text: t("channels.save_failed", { why: why(error) }), tone: "red" });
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
/** 存几项设置，一次请求，有一项不行就都不存。 */
export async function save(edits: Edit[], text: string, undoable = true) {
  const old = edits.map(before);
  show(edits);
  // 旧代理的账号密码是网关遮住的。写回去会配上新代理的密码，所以不给撤销。
  const masked = undoable && old.some((one) => String(one.value).includes("://***@"));
  const undo = () => {
    const left = old.filter(rowOf);
    const said = left.length < old.length ? t("channels.undone_part") : t("common.undone");
    if (left.length) void save(left, said, false);
    else toast(said);
  };
  const done = await commit(Object.fromEntries(edits.map((one) => [at(one), one.value])), masked ? t("channels.no_undo", { text }) : text, () => { show(old); void load(); }, undoable && !masked ? undo : undefined);
  // 改回跟全局以后，生效值只有服务器知道。
  if (done && edits.some(follows)) await load();
  return done;
}
/** 渠道的先后就是配置里的先后，上面的先用。O(n log n)。 */
export function arrange(ids: readonly number[], text: string, undoable = true) {
  const old = all().map((one) => one.id);
  if (ids.length === old.length && ids.every((id, i) => id === old[i])) return;
  const sort = (order: readonly number[]) => { const at = new Map(order.map((id, i) => [id, i])); all.update((list) => list.slice().sort((a, b) => (at.get(a.id) ?? 1e9) - (at.get(b.id) ?? 1e9))); };
  sort(ids);
  void commit({ upstream: all().map((one) => one.id) }, text, () => sort(old), undoable ? () => arrange(old, t("common.undone"), false) : undefined);
}

// ---- 删除：马上真删，撤销时网关从备份里原样放回，先后、密钥和探测结果都还在
function remove(channel: number | undefined, ids: number[], text: string) {
  const set = Object.fromEntries(ids.map((id) => [channel === undefined ? pointer("upstream", String(id)) : pointer("upstream", String(channel), "account", String(id)), null]));
  const keys = ids.map((id) => `${channel === undefined ? "c" : "a"}${id}`);
  const back = () => leaving.update((old) => { const next = new Set(old); keys.forEach((key) => next.delete(key)); return next; });
  leaving.update((old) => new Set([...old, ...keys]));
  const undo = async () => {
    try {
      await call("POST", "config/undelete", { channel, ids });
      await load();
      toast(t("common.undone"));
    } catch (error) {
      complain(error);
    }
  };
  // 有一个删不掉就都不删，原因由 commit 说。
  void commit(set, text, back, () => void undo()).then(async (ok) => { if (ok) { await load(); back(); } });
}
/** 刚建好又不要的渠道，马上删。 */
export const discard = (id: number) => commit({ [pointer("upstream", String(id))]: null }, "", () => {});
export const removeChannels = (list: Channel[]) => remove(undefined, list.map((one) => one.id), list.length === 1 ? t("channels.deleted", { name: list[0].name }) : t("channels.deleted_n", { n: list.length }));
export const removeAccounts = (channel: number, list: { id: number; name: string }[]) => remove(channel, list.map((one) => one.id), list.length === 1 ? t("channels.deleted", { name: list[0].name }) : t("channels.deleted_accounts", { n: list.length }));

// ---- 每个账号最近一次指纹测试的结论，存在 model-fingerprint 插件里
export interface Print { time: number; channel: number; account: number; model: string; verdict: Verdict; first: string; ranking: string }
export const prints = signal<ReadonlyMap<number, Print>>(new Map());
export async function loadPrints() {
  try {
    const plugin = (await call<PluginList>("GET", "plugins")).items.find((one) => one.id === "model-fingerprint" && one.enabled && !one.stopped);
    const at = plugin?.manifest.view?.findIndex((one) => one.slot === "page") ?? -1;
    if (at < 0) return prints.set(new Map()); // 插件关着，没有结论可看
    const table = await call<PluginTable>("GET", `plugins/model-fingerprint/view/${at}`);
    const rows = table.rows.map((row) => Object.fromEntries(table.columns.map((column, i) => [column.key, row[i]])) as unknown as Print);
    prints.set(new Map(rows.map((row) => [row.account, row])));
  } catch (error) {
    console.warn("prints", error); // 只少一个图标，下次测试完会再取
  }
}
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
