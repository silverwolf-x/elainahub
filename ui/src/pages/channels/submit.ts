import { t } from "nsh/i18n";
import { signal } from "nsh";
import { list } from "../../text";
import { toast } from "../../ui";
import { common, editsOf, problem, type Setting, type Target } from "./settings";
import { type Edit, save, tally } from "./state";

/** 表单把改动交到这里，怎么存由它定。 */
export interface Changes {
  /** 改了还没存。 */
  has: (name: string) => boolean;
  get: (name: string) => unknown;
  /** done 是输完了；正在打字时是 false。 */
  set: (name: string, value: unknown, done: boolean) => void;
  drop: (name: string) => void;
}

/** 这些改动动到几个渠道、几个分组、几个账号。O(改动数)。 */
export function counted(edits: Edit[]) {
  const channels = new Set(edits.filter((one) => one.account === undefined).map((one) => one.channel));
  const accounts = new Set(edits.flatMap((one) => one.account ?? [])).size;
  return list([tally([...channels]), accounts ? t("channels.accounts_n", { n: accounts }) : ""].filter(Boolean));
}

/** 改完就存。 */
export function live<T>(settings: Setting<T>[], targets: () => Target<T>[]): Changes {
  return {
    has: () => false,
    get: () => undefined,
    drop: () => {},
    set: (name, value, done) => {
      if (!done) return;
      const setting = settings.find((one) => one.name === name)!;
      const bad = problem(setting, value);
      if (bad) return toast({ text: bad, tone: "red" });
      const edits = editsOf(setting, targets(), value);
      if (edits.length) void save(edits, t(typeof value === "boolean" ? (value ? "channels.enabled_name" : "channels.disabled_name") : "channels.setting_saved", { name: setting.label() }));
    },
  };
}

export interface Staged extends Changes {
  size: () => number;
  wrong: () => boolean;
  /** 要写的全部改动，交给 save 一次存完。O(改过的项 × 目标数)。 */
  edits: () => Edit[];
  clear: () => void;
}
/** 先攒着。改回原样的不算改过。 */
export function staged<T>(settings: Setting<T>[], targets: () => Target<T>[]): Staged {
  const draft = signal<ReadonlyMap<string, unknown>>(new Map());
  const changed = () => settings.filter((one) => draft().has(one.name));
  const drop = (name: string) => draft.update((old) => new Map([...old].filter(([one]) => one !== name)));
  return {
    has: (name) => draft().has(name),
    get: (name) => draft().get(name),
    drop,
    set: (name, value) => {
      if (common(settings.find((one) => one.name === name)!, targets()) === value) drop(name);
      else draft.update((old) => new Map(old).set(name, value));
    },
    size: () => draft().size,
    wrong: () => changed().some((one) => problem(one, draft().get(one.name)) !== null),
    edits: () => changed().flatMap((one) => editsOf(one, targets(), draft().get(one.name))),
    clear: () => draft.set(new Map()),
  };
}
