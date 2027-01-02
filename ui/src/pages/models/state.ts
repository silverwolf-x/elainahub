import { t } from "nsh/i18n";
import { signal } from "nsh";
import { type Ability, acceptPrices, configureServer, type Check, guard, Failure, getModels, getPrices, type ModelsState, type Official, type OwnPrice, pointer, type PriceEntry, type Prices, refreshPrices, type SearchPrices, type Target, why } from "../../api";
import { toast } from "../../ui";

export const data = signal<ModelsState | null>(null);
export const prices = signal<Prices | null>(null);
export const problem = signal("");
/** 价格单独失败不挡住列表：价格插件可能关着。 */
export const priceProblem = signal("");
export const pulling = signal(false);
/** 只看有这个能力的模型。 */
export const canFilter = signal<Ability | "think" | null>(null);
export const opened = signal<string | null>(null);
/** 抽屉里直接展开填价表单的模型，从账单点“填价”进来时用。 */
export const pricingFor = signal<string | null>(null);


export async function reload() {
  try {
    data.set(await getModels());
    problem.set("");
  } catch (error) {
    if (data()) toast({ text: why(error), tone: "red" });
    else problem.set(why(error));
  }
}
export async function loadPrices(pull = false) {
  pulling.set(pull);
  try {
    prices.set(await (pull ? refreshPrices() : getPrices()));
    priceProblem.set("");
    if (pull) {
      await reload();
      const failed = prices()?.error;
      toast(failed ? { get text() { return t("models.update_failed"); }, tone: "red" } : t("models.up_to_date"));
    }
  } catch (error) {
    priceProblem.set(why(error));
  } finally {
    pulling.set(false);
  }
}
export async function accept(models: string[]) {
  try {
    prices.set(await acceptPrices(models));
    toast(t("models.switched"));
  } catch (error) {
    toast({ text: why(error), tone: "red" });
  }
}

/** 手填的 token 价，写回表单的样子。 */
export function ownPrice(name: string): string {
  const own = prices()?.own?.[name];
  if (own === undefined || typeof own !== "object") return String(own ?? "");
  if (own.in === undefined || own.out === undefined) return "";
  const parts = [own.in, own.out, own.read, own.write, own.write_1h];
  while (parts.at(-1) === undefined) parts.pop();
  return parts.join("/");
}
export function ownSearch(name: string): SearchPrices {
  const own = prices()?.own?.[name];
  return typeof own === "object" ? { search: own.search, alpha_search: own.alpha_search } : {};
}
/** 这个模型的价，自己定的优先。token 价的写法是“输入/输出/缓存读/缓存写/1 小时缓存写”，后三个可以没有。 */
export function priceOf(name: string): PriceEntry | undefined {
  const listed = prices()?.models[name];
  const tokens = ownPrice(name);
  let base = listed;
  if (tokens) {
    const [input, output = input, read, write, write_1h] = tokens.split("/").map(Number);
    base = { in: input, out: output, read, write, write_1h };
  }
  if (!base) return undefined;
  const own = ownSearch(name);
  return { ...base, search: own.search ?? listed?.search, alpha_search: own.alpha_search ?? listed?.alpha_search };
}
/** 空的是删掉，用回价表的。搜索单价填了才写成对象。 */
export async function setPrice(name: string, tokens: string, search: SearchPrices) {
  const old = prices()?.own?.[name] ?? null;
  let value: OwnPrice | null = tokens || null;
  if (search.search !== undefined || search.alpha_search !== undefined) {
    const [input, output, read, cacheWrite, write_1h] = tokens ? tokens.split("/").map(Number) : [];
    value = { in: input, out: output, read, write: cacheWrite, write_1h, ...search };
  }
  const send = async (next: OwnPrice | null, check?: Check) => { const done = await write({ [pointer("feature", "cost", "prices", name)]: next }, undefined, check); if (done) await loadPrices(); return done; };
  const done = await send(value);
  if (!done) return;
  const mine = guard(async () => JSON.stringify((await getPrices()).own?.[name] ?? null));
  toast({ text: t(value === null ? "models.price_reset" : "models.price_saved", { name }), undo: () => void send(old, mine) });
}

/** 一处名字改动。null 是删掉，回到默认。 */
export interface Edit { name: string; field: "enabled" | "pattern" | "split"; value: boolean | string | null }

/** 界面先变，服务器不认再改回去。 */
function show(edits: Edit[]) {
  const now = data();
  if (!now) return;
  const on = new Map(edits.filter((one) => one.field === "enabled").map((one) => [one.name, Boolean(one.value ?? !now.restrict_models)]));
  data.set({
    ...now,
    names: now.names.map((one) => (on.has(one.official) ? { ...one, enabled: on.get(one.official)! } : one)),
    unnamed: now.unnamed.map((one) => (on.has(one.model) ? { ...one, enabled: on.get(one.model)! } : one)),
  });
}
async function patch(set: Record<string, unknown>) {
  try {
    return (await configureServer(data()!.revision, set)).revision;
  } catch (error) {
    // 别处刚改过配置：读一次新版本号再写。
    if (!(error instanceof Failure && error.code === "conflict")) throw error;
    await reload();
    return (await configureServer(data()!.revision, set)).revision;
  }
}
// 一次只写一个，版本号才接得上。
let queue: Promise<unknown> = Promise.resolve();
/** 网关上现在的开关、规则和路由。 */
async function rules() {
  const got = await getModels();
  return [got.restrict_models, got.names.map((one) => [one.official, one.enabled, one.pattern]), got.unnamed.map((one) => [one.model, one.enabled]), got.models];
}
/** 写成了给新版本号，没写成给 0。check 是撤销前的核对。 */
function write(set: Record<string, unknown>, first?: () => void, check?: Check) {
  const done = queue.then(async () => {
    const before = data();
    first?.();
    let revision: number;
    try {
      await check?.();
      revision = await patch(set);
    } catch (error) {
      data.set(before);
      toast({ text: error instanceof Failure && error.code === "stale" ? why(error) : t("models.change_failed", { why: why(error) }), tone: "red" });
      return 0;
    }
    await reload();
    return revision;
  });
  queue = done;
  return done;
}
/** 改完给撤销。back 是改之前的样子。 */
export async function change(edits: Edit[], back: Edit[], text: string) {
  const named = (list: Edit[]) => Object.fromEntries(list.map((one) => [pointer("name", one.name, one.field), one.value]));
  const send = (list: Edit[], check?: Check) => write(named(list), () => show(list), check);
  const done = edits.length ? await send(edits) : 0;
  if (!done) return;
  const mine = guard(rules);
  toast({ text, undo: () => void send(back, mine) });
}

export const custom = (name: string | null) => data()?.models.find((one) => one.name === name);
/** 改一个自定义名字换到哪里。一个目标都不剩就是删掉它。 */
export async function reroute(name: string, targets: Target[], text: string) {
  const old = custom(name)?.targets;
  const entry = (list: Target[] | undefined) => ({ [pointer("model", name)]: list?.length ? { targets: list } : null });
  if (!old && !targets.length) return;
  const done = await write(entry(targets));
  if (!done) return;
  const mine = guard(rules);
  toast({ text, undo: () => void write(entry(old), undefined, mine) });
}

/** 和默认一样的写 null。开了“限制模型”默认就是关。 */
const flag = (name: string, on: boolean): Edit => ({ name, field: "enabled", value: on === data()!.restrict_models ? on : null });
export function turn(list: { name: string; enabled: boolean }[], on: boolean) {
  const moved = list.filter((one) => one.enabled !== on);
  return change(moved.map((one) => flag(one.name, on)), moved.map((one) => flag(one.name, !on)), t(on ? "models.enabled_n" : "models.disabled_n", { n: moved.length }));
}
/** 默认就是拆，所以打开写 null。 */
export const split = (name: string, on: boolean, text: string) =>
  change([{ name, field: "split", value: on ? null : false }], [{ name, field: "split", value: on ? false : null }], text);
export const setPattern = (one: Official, pattern: string | null, text: string) =>
  change([{ name: one.official, field: "pattern", value: pattern }], [{ name: one.official, field: "pattern", value: one.changed ? one.pattern : null }], text);

/** 打开时，同一次保存把开着的官方名和自定义模型写成明确启用；没关联的名字不写，也就是停用。撤销一次全回去。 */
export async function setRestrict(on: boolean) {
  const now = data()!;
  const keep = !on ? [] : [...new Set([...now.names.filter((one) => one.enabled).map((one) => one.official), ...now.models.map((one) => one.name)])];
  const set = (restrict: boolean, value: true | null) => ({ [pointer("server", "restrict_models")]: restrict, ...Object.fromEntries(keep.map((name) => [pointer("name", name, "enabled"), value])) });
  const done = await write(set(on, on ? true : null));
  if (!done) return;
  const mine = guard(rules);
  toast({ text: t(on ? "models.restrict_on" : "models.restrict_off"), undo: () => void write(set(!on, null), undefined, mine) });
}
