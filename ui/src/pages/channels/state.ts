import { t } from "nsh/i18n";
import { batch, computed, signal } from "nsh";
import { type Account, type Channel, configureServer, Failure, getState, listRequests, pointer, type Preset, tryChannel, accountAction, type UsageRow, usageSince, say, why } from "../../api";
import { go, route } from "../../shell/routes";
import * as T from "../../text";
import { complain, toast } from "../../ui";
import { open as openRequest } from "../requests/state";

export const channels = signal<Channel[]>([]);
export const presets = signal<Preset[]>([]);
export const phase = signal<"loading" | "ready" | "failed">("loading");
export const problem = signal("");
let revision = 0;


/** 地址里的第几个渠道：#/channels/3、#/channels/new/openai、#/channels/3/add。 */
export const place = computed(() => {
  const [first = "", second = ""] = route().page === "channels" ? route().args : [];
  return first === "new" ? { at: "new" as const, preset: second } : first ? { at: second === "add" ? "add" as const : "one" as const, id: Number(first) } : { at: "list" as const };
});
export const find = (id: number | undefined) => channels().find((one) => one.id === id);

/** 正在存的改动有几件。眼前的比服务器新，这时读到的列表不能盖上去，存完再读。 */
let saving = 0;
let stale = false;
async function read() {
  try {
    const got = await getState();
    revision = got.revision;
    if (saving) { stale = true; return; }
    batch(() => { channels.set(got.channels); presets.set(got.presets); phase.set("ready"); });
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
  const from = new Date().setHours(0, 0, 0, 0);
  try {
    const [channel, account, page] = await Promise.all([usageSince("upstream", from), usageSince("account", from), listRequests({ limit: 300 })]);
    const seen = new Map<number, boolean[]>();
    for (const row of page.items) {
      const list = seen.get(row.channel_id) ?? [];
      if (list.length < 12 && row.result !== "canceled") seen.set(row.channel_id, [row.result === "ok", ...list]);
    }
    batch(() => { today.set({ channel: index(channel), account: index(account) }); recents.set(seen); });
  } catch (error) {
    console.warn("today", error); // 数字旧一会儿不要紧，下一条请求会再取
  }
}
let later: ReturnType<typeof setTimeout> | undefined;
/** 别处改了配置：半秒内只重读一次。检测一批新渠道时每秒会来好几条。 */
function reload() {
  later ??= setTimeout(() => { later = undefined; void load(); }, 500);
}
let due: ReturnType<typeof setTimeout> | undefined;
/** 一秒内只取一次。 */
function soon() {
  due ??= setTimeout(() => { due = undefined; void loadToday(); }, 1000);
}
export function hear(event: string, data: unknown) {
  if (event === "open") { void load(); void loadToday(); }
  else if (event === "config") reload();
  else if (event === "account") {
    const now = data as Account & { channel_id: number };
    channels.update((all) => all.map((one) => (one.id === now.channel_id ? { ...one, accounts: one.accounts.map((account) => (account.id === now.id ? now : account)) } : one)));
  } else if (event === "request" || event === "totals" || event === "costs") soon();
}

// ---- 改设置：先改眼前的，不成再改回来
export interface Edit { channel: number; account?: number; name: string; value: unknown }
const at = (one: Edit) => (one.account === undefined ? pointer("upstream", String(one.channel), ...one.name.split("/")) : pointer("upstream", String(one.channel), "account", String(one.account), one.name));
/** 渠道可以跟全局的几项：own_ 开头的是自己写的值，没写是 null。 */
const follows = (one: Edit) => one.account === undefined && ["strategy", "sticky", "first_timeout", "stream_timeout"].includes(one.name);
/** 写 null 是从配置里删掉。眼前的值里，转换表删掉就是空表。 */
const shownAs = (one: Edit) => (one.name === "convert" && one.value === null ? {} : one.value);
function show(edits: Edit[]) {
  // 跟全局的项写回空值时，生效值等重读。
  const fields = (one: Edit): [string, unknown][] => (!follows(one) ? [[one.name, shownAs(one)]] : one.value === null ? [[`own_${one.name}`, null]] : [[`own_${one.name}`, one.value], [one.name, one.value]]);
  const patch = <R extends object>(row: R, mine: Edit[]) => (mine.length ? Object.assign({ ...row }, Object.fromEntries(mine.flatMap(fields))) : row);
  channels.update((all) => all.map((channel) => {
    const mine = edits.filter((one) => one.channel === channel.id);
    if (!mine.length) return channel;
    return patch({ ...channel, accounts: channel.accounts.map((account) => patch(account, mine.filter((one) => one.account === account.id))) }, mine.filter((one) => one.account === undefined));
  }));
}
const before = (one: Edit): Edit => {
  const channel = find(one.channel)!;
  const row = one.account === undefined ? channel : channel.accounts.find((account) => account.id === one.account)!;
  return { ...one, value: (row as unknown as Record<string, unknown>)[follows(one) ? `own_${one.name}` : one.name] };
};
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
      toast({ text, undo });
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
/** 存几项设置。遮住密码的旧值写不回去，这时不给撤销。 */
export function save(edits: Edit[], text: string, undoable = true) {
  const old = edits.map(before);
  show(edits);
  const back = undoable && !old.some((one) => String(one.value).includes("•"));
  // 改回跟全局以后，生效值只有服务器知道。
  const undo = async () => { if (await save(old, t("common.undone"), false) && old.some((one) => follows(one) && one.value === null)) await load(); };
  return commit(Object.fromEntries(edits.map((one) => [at(one), one.value])), text, () => { show(old); void load(); }, back ? () => void undo() : undefined);
}
/** 渠道的先后就是配置里的先后，上面的先用。 */
function arrange(ids: number[], text: string, undoable = true) {
  const old = channels().map((one) => one.id);
  const sort = (order: number[]) => channels.update((all) => all.slice().sort((a, b) => order.indexOf(a.id) - order.indexOf(b.id)));
  sort(ids);
  void commit({ upstream: ids }, text, () => sort(old), undoable ? () => arrange(old, t("common.undone"), false) : undefined);
}
/** 把渠道往前或往后挪一位。 */
export function move(id: number, by: -1 | 1) {
  const order = channels().map((one) => one.id);
  const from = order.indexOf(id);
  if (from < 0 || order[from + by] === undefined) return;
  [order[from], order[from + by]] = [order[from + by], order[from]];
  arrange(order, t("channels.reordered"));
}

// ---- 测试
export interface Tested { ok: boolean; text: string; facts: string; request: number | null }
/** 结果按渠道、账号或模型放：c3、a5、m3/gpt-5。null 是正在测。 */
export const tests = signal<Record<string, Tested | null>>({});
const put = (key: string, value: Tested | null) => tests.update((all) => ({ ...all, [key]: value }));
export const testable = (channel: Channel) => channel.accounts.find((one) => one.enabled && one.kind === "api_key") ?? channel.accounts.find((one) => one.enabled && one.kind !== "client_login");
/** 只有登录账号：接口固定，没有模型列表可读。 */
export const loginOnly = (channel: Channel) => channel.accounts.length > 0 && channel.accounts.every((one) => one.kind !== "api_key");
/** 点了型号就发一句真的话，走网关并记账；没点型号时，密钥账号同样发一句，登录账号只查一次额度看登录还在不在，不花钱。 */
export async function test(key: string, channel: Channel, account: Account | undefined, model = "") {
  if (tests()[key] === null) return;
  if (!account) return void put(key, { ok: false, get text() { return t("channels.no_enabled"); }, facts: "", request: null });
  put(key, null);
  try {
    if (account.kind !== "api_key" && !model) {
      const { message } = await accountAction(account.id, "test");
      put(key, { ok: true, get text() { return say(message) || t("channels.fine"); }, facts: "", request: null });
    } else {
      const got = await tryChannel(channel.id, account.id, model);
      const ok = !got.error && got.status >= 200 && got.status < 300;
      // 文字在显示时才翻译，切换语言后旧结果跟着变。
      put(key, { ok, request: got.request_id,
        get text() { return ok ? got.text || t("channels.no_text") : say(got.error) || t("channels.upstream_status", { status: got.status }); },
        get facts() { return [got.model_reported, got.ttft_ms != null && t("channels.ttft_n", { time: T.duration(got.ttft_ms) }), t("channels.took", { time: T.duration(got.duration_ms) }), got.cost_usd != null && T.money(got.cost_usd)].filter(Boolean).join(" · "); } });
    }
  } catch (error) {
    put(key, { ok: false, get text() { return why(error); }, facts: "", request: null });
  }
}
/** 一起测，成败写在各行的测试图标上，没成的点名。 */
export async function testAll(list: Channel[]) {
  await Promise.all(list.map((one) => test(`c${one.id}`, one, testable(one))));
  const bad = list.filter((one) => tests()[`c${one.id}`]?.ok === false).map((one) => one.name);
  toast(bad.length ? { text: t("channels.tests_failed", { names: bad.join(", ") }), tone: "red" } : t("channels.tests_ok", { n: list.length }));
}
/** 一次删掉一批：先从眼前拿掉，有一个删不掉就都不删，放回原位并说原因。 */
export function removeAll(list: Channel[]) {
  const old = channels();
  const gone = new Set(list.map((one) => one.id));
  channels.set(old.filter((one) => !gone.has(one.id)));
  const set = Object.fromEntries(list.map((one) => [pointer("upstream", String(one.id)), null]));
  return commit(set, t("channels.deleted_n", { n: list.length }), () => { channels.set(old); void load(); });
}
export function seeRequest(id: number) {
  go("requests");
  openRequest(id);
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
