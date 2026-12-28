import { Failure } from "../../api";

type Text = { zh?: string } | string | undefined;
export const said = (text: Text) => (typeof text === "string" ? text : text?.zh ?? "");
export const why = (error: unknown) => (error instanceof Failure ? error.message : String(error));

export interface Spec { key: string; type: string; default: unknown; choices?: string[]; label?: Text }
export interface Action { id: string; slot?: string; label: Text; confirm?: Text }
export interface Plugin {
  id: string; version: string; form: "builtin" | "dll" | "missing"; enabled: boolean; stopped: string; warning: string; sha256: string; last_error: string;
  settings: Record<string, unknown> | null;
  manifest: { name?: Text; about?: Text; group?: string; setting?: Spec[]; action?: Action[]; view?: { slot: string; label: Text }[] };
}
export interface Table { columns: { key: string; kind: string; label: Text; values?: Record<string, Text> }[]; rows: unknown[][]; more?: boolean; needs?: string[] }
export interface Note { time_ms: number; plugin: string; kind: string; title: string; text: string }
export interface Account { value: string; text: string }

export const GROUPS = [
  { id: "route", title: "选路" }, { id: "detect", title: "检测" }, { id: "convert", title: "转换" }, { id: "cost", title: "计费" },
  { id: "record", title: "记录" }, { id: "notify", title: "通知" }, { id: "client", title: "客户端" }, { id: "other", title: "其他" },
];

/** 后端清单没有“关掉会怎样、改不改请求、花不花钱”，先在这里按插件写。 */
const INFO: Record<string, { off: string; edits?: boolean; spends?: boolean }> = {
  "agent-claude-code": { off: "认不出 Claude Code，它拿不到模型列表" },
  "agent-codex": { off: "认不出 Codex，它拿不到模型列表" },
  "bill-check": { off: "不再查余额核对扣费" },
  "codex-guard": { off: "不再发现降级的账号，也不自动避开", edits: true, spends: true },
  "ft-affinity": { off: "同一会话可能换账号，缓存命中变低", edits: true },
  "ft-bodies": { off: "失败请求的全文不再保存" },
  "ft-cost": { off: "看不到花费" },
  "ft-empty-guard": { off: "空回复直接交给客户端", edits: true, spends: true },
  "ft-facts": { off: "不再记每次尝试的事实" },
  "ft-headers": { off: "看不到请求头和响应头" },
  "ft-loss-report": { off: "转换丢掉的字段不再记录" },
  "ft-model-check": { off: "模型被换不再提醒" },
  "ft-quota-window": { off: "额度快用完的账号照常使用", edits: true },
  "ft-scene": { off: "小请求也用原来的模型", edits: true },
  "ft-turnstate": { off: "换账号时带着上一家的会话状态，可能报错", edits: true },
  notify: { off: "出问题不弹系统通知" },
  sample: { off: "没有影响" },
  translate: { off: "渠道只能服务同一种接口的客户端", edits: true },
};
export const groupOf = (id: string) => INFO[id] ?? { off: "" };

/** 按钮的回答是插件自己的 JSON，摊成一句话。 */
export function facts(value: unknown): string {
  if (value == null) return "完成";
  if (typeof value !== "object") return String(value);
  if (Array.isArray(value)) return value.length ? value.map(facts).join("；") : "没有内容";
  const note = (value as { note?: unknown }).note;
  if (typeof note === "string") return note;
  return Object.entries(value).map(([k, v]) => k + " " + facts(v)).join("，") || "完成";
}
