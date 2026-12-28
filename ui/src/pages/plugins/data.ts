import { Failure, type Said } from "../../api";

export const said = (text: Said) => (typeof text === "string" ? text : text?.zh ?? "");
export const why = (error: unknown) => (error instanceof Failure ? error.message : String(error));
/** 账号下拉的一项。 */
export interface AccountOption { value: string; text: string }

export const GROUPS = [
  { id: "route", title: "选路" }, { id: "detect", title: "检测" }, { id: "convert", title: "转换" }, { id: "cost", title: "计费" },
  { id: "record", title: "记录" }, { id: "notify", title: "通知" }, { id: "client", title: "客户端" }, { id: "other", title: "其他" },
];

/** 按钮的回答是插件自己的 JSON，摊成一句话。 */
export function facts(value: unknown): string {
  if (value == null) return "完成";
  if (typeof value !== "object") return String(value);
  if (Array.isArray(value)) return value.length ? value.map(facts).join("；") : "没有内容";
  const note = (value as { note?: unknown }).note;
  if (typeof note === "string") return note;
  return Object.entries(value).map(([k, v]) => k + " " + facts(v)).join("，") || "完成";
}
