import { t } from "nsh/i18n";
import { signal } from "nsh";
import { acceptPrices, configureServer, Failure, getModels, getPrices, type ModelsState, type Official, pointer, type Prices, refreshPrices } from "../../api";
import { toast } from "../../ui";

export const data = signal<ModelsState | null>(null);
export const prices = signal<Prices | null>(null);
export const problem = signal("");
/** 价格单独失败不挡住列表：价格插件可能关着。 */
export const priceProblem = signal("");
export const pulling = signal(false);
export const picked = signal<string[]>([]);
export const opened = signal<string | null>(null);

export const why = (error: unknown) => (error instanceof Error ? error.message : String(error));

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

/** 一处名字改动。null 是删掉，回到默认。 */
export interface Edit { name: string; field: "enabled" | "pattern"; value: boolean | string | null }

/** 界面先变，服务器不认再改回去。 */
function show(edits: Edit[]) {
  const now = data();
  if (!now) return;
  const on = new Map(edits.filter((one) => one.field === "enabled").map((one) => [one.name, one.value !== false]));
  data.set({
    ...now,
    names: now.names.map((one) => (on.has(one.official) ? { ...one, enabled: on.get(one.official)! } : one)),
    unnamed: now.unnamed.map((one) => (on.has(one.model) ? { ...one, enabled: on.get(one.model)! } : one)),
  });
}
async function patch(edits: Edit[]) {
  const set = Object.fromEntries(edits.map((one) => [pointer("name", one.name, one.field), one.value]));
  try {
    await configureServer(data()!.revision, set);
  } catch (error) {
    // 别处刚改过配置：读一次新版本号再写。
    if (!(error instanceof Failure && error.code === "conflict")) throw error;
    await reload();
    await configureServer(data()!.revision, set);
  }
}
// 一次只写一个，版本号才接得上。
let queue: Promise<unknown> = Promise.resolve();
function write(edits: Edit[]) {
  const done = queue.then(async () => {
    const before = data();
    show(edits);
    try {
      await patch(edits);
    } catch (error) {
      data.set(before);
      toast({ text: t("models.change_failed", { why: why(error) }), tone: "red" });
      return false;
    }
    await reload();
    return true;
  });
  queue = done;
  return done;
}
/** 改完给撤销。back 是改之前的样子。 */
export async function change(edits: Edit[], back: Edit[], text: string) {
  if (edits.length && (await write(edits))) toast({ text, undo: () => void write(back) });
}

/** 默认就是启用，所以打开写 null。 */
const flag = (name: string, on: boolean): Edit => ({ name, field: "enabled", value: on ? null : false });
export function turn(list: { name: string; enabled: boolean }[], on: boolean) {
  const moved = list.filter((one) => one.enabled !== on);
  return change(moved.map((one) => flag(one.name, on)), moved.map((one) => flag(one.name, !on)), t(on ? "models.enabled_n" : "models.disabled_n", { n: moved.length }));
}
export const setPattern = (one: Official, pattern: string | null, text: string) =>
  change([{ name: one.official, field: "pattern", value: pattern }], [{ name: one.official, field: "pattern", value: one.changed ? one.pattern : null }], text);
