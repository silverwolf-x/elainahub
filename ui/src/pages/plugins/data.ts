import { addTranslations, t, type TranslationKey } from "nsh/i18n";
import { Failure, type Plugin, type PluginTable, type Words } from "../../api";
import * as T from "../../text";

export const why = (error: unknown) => (error instanceof Failure ? error.message : String(error));
/** 账号下拉的一项。 */
export interface AccountOption { value: string; text: string }

export const GROUPS = ["route", "detect", "convert", "cost", "record", "notify", "client", "other"] as const;
export const groupName = (id: (typeof GROUPS)[number]) => t(`plugins.group_${id}`);

/** 清单里的文字登记到 plugin.<id>.…，之后和别的文字一样用 t() 取。内置插件的新语言写在 app.*.toml 里。 */
export function register(plugins: Plugin[], tables: [id: string, table: PluginTable][] = []) {
  const found: Record<string, Record<string, string>> = {};
  const add = (id: string, key: string, words: Words) => {
    if (typeof words !== "object") return;
    // 清单没写英文时用中文顶上，免得退回时只剩键名。
    for (const [lang, text] of Object.entries({ en: words.zh, ...words })) if (text) (found[lang] ??= {})[`plugin.${id}.${key}`] = text;
  };
  for (const { id, manifest } of plugins) {
    for (const key of ["name", "about", "off"] as const) add(id, key, manifest[key]);
    for (const one of manifest.setting ?? []) add(id, `setting_${one.key}`, one.label);
    for (const one of manifest.action ?? []) { add(id, `action_${one.id}`, one.label); add(id, `confirm_${one.id}`, one.confirm); }
    manifest.view?.forEach((one, at) => add(id, `view_${at}`, one.label));
  }
  for (const [id, table] of tables) for (const column of table.columns) {
    add(id, `column_${column.key}`, column.label);
    for (const [value, words] of Object.entries(column.values ?? {})) add(id, `value_${column.key}_${value}`, words);
  }
  addTranslations(found);
}
/** 插件的一句话。直接给字符串的原样显示，没给的是空串。 */
export function word(id: string, key: string, words: Words) {
  if (typeof words !== "object") return words ?? "";
  return t(`plugin.${id}.${key}` as TranslationKey);
}

/** 按钮的回答是插件自己的 JSON，摊成一句话。 */
export function facts(value: unknown): string {
  if (value == null) return t("plugins.done");
  if (typeof value !== "object") return String(value);
  if (Array.isArray(value)) return value.length ? T.list(value.map(facts)) : t("plugins.nothing");
  const note = (value as { note?: unknown }).note;
  if (typeof note === "string") return note;
  return T.list(Object.entries(value).map(([k, v]) => k + " " + facts(v))) || t("plugins.done");
}
