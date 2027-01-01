import { t } from "nsh/i18n";
import type { Account, Channel } from "../../api";
import { accountName } from "../../text";
import { protocolsOf, STRATEGY } from "./cells";
import type { Edit } from "./state";

/** 要改的一个渠道或账号。 */
export interface Target<T> { row: T; channel: number; account?: number }
export const channelTarget = (row: Channel): Target<Channel> => ({ row, channel: row.id });
export const accountTarget = (channel: number, row: Account): Target<Account> => ({ row, channel, account: row.id });

export interface Choice { value: unknown; text: string }
export type Control<T> =
  | { kind: "switch" }
  /** now 是各个目标现在的值，列表里没有的也要能显示。 */
  | { kind: "select"; choices: (now: unknown[]) => Choice[] }
  | { kind: "timeout"; key: "first_timeout" | "stream_timeout" }
  | { kind: "text"; mono?: boolean; required?: boolean; placeholder?: (row: T) => string }
  | { kind: "number"; max: number; unit?: () => string };
/** 一项设置：叫什么、怎么读、写到配置的哪一项、哪些目标适用。 */
export interface Setting<T> {
  name: string;
  label: () => string;
  help?: () => string;
  control: Control<T>;
  read: (row: T) => unknown;
  /** 不写就是都适用。 */
  fits?: (row: T) => boolean;
  /** 每个目标都不一样，只有一个目标时才出现。 */
  own?: true;
}

export const fitting = <T>(setting: Setting<T>, targets: Target<T>[]) => (setting.fits ? targets.filter((one) => setting.fits!(one.row)) : targets);
/** 适用的目标共同的值，不一致是 undefined。O(目标数)。 */
export function common<T>(setting: Setting<T>, targets: Target<T>[]) {
  const [first, ...rest] = fitting(setting, targets).map((one) => setting.read(one.row));
  return rest.every((one) => one === first) ? first : undefined;
}
/** 填的值哪里不对。 */
export const problem = <T>({ control }: Setting<T>, value: unknown) => (control.kind !== "number" || (Number.isInteger(value) && (value as number) <= control.max) ? null : t("channels.need_number", { max: control.max }));
/** 写到适用的目标，值本来就一样的不写。 */
export const editsOf = <T>(setting: Setting<T>, targets: Target<T>[], value: unknown): Edit[] =>
  fitting(setting, targets).filter((one) => setting.read(one.row) !== value).map(({ channel, account }) => ({ channel, account, name: setting.name, value }));

// ---- 渠道
const follow = (): Choice => ({ value: null, text: t("channels.follow_global") });
export const CHANNEL: Setting<Channel>[] = [
  { name: "name", own: true, label: () => t("common.name"), control: { kind: "text", required: true }, read: (one) => one.name },
  { name: "base_url", own: true, label: () => t("channels.url"), help: () => t("channels.url_help_edit"), control: { kind: "text", mono: true }, read: (one) => one.base_url },
  { name: "enabled", label: () => t("common.enable"), control: { kind: "switch" }, read: (one) => one.enabled },
  { name: "proxy", label: () => t("channels.proxy"), help: () => t("channels.proxy_help_global"), control: { kind: "text", mono: true, placeholder: () => t("channels.proxy_global") }, read: (one) => one.proxy },
  // 登录账号只连官方地址，这一项对它们没有作用。
  { name: "allow_private", label: () => t("channels.private"), help: () => t("channels.private_help"), control: { kind: "switch" }, read: (one) => one.allow_private, fits: (one) => !one.accounts.length || one.accounts.some((account) => account.kind === "api_key") },
  { name: "websocket", label: () => "WebSocket", help: () => t("channels.ws_help"), control: { kind: "switch" }, read: (one) => one.websocket, fits: (one) => protocolsOf(one).includes("responses") },
  { name: "strategy", label: () => t("channels.pick"), help: () => t("channels.pick_help"), control: { kind: "select", choices: () => [follow(), ...STRATEGY] }, read: (one) => one.own_strategy },
  { name: "sticky", label: () => t("channels.sticky"), help: () => t("channels.sticky_help"), control: { kind: "select", choices: () => [follow(), { value: true, text: t("common.enable") }, { value: false, text: t("common.disable") }] }, read: (one) => one.own_sticky },
  { name: "first_timeout", label: () => t("settings.first_timeout"), help: () => t("settings.first_timeout_note"), control: { kind: "timeout", key: "first_timeout" }, read: (one) => one.own_first_timeout },
  { name: "stream_timeout", label: () => t("settings.stream_timeout"), help: () => t("settings.stream_timeout_note"), control: { kind: "timeout", key: "stream_timeout" }, read: (one) => one.own_stream_timeout },
  { name: "retry_codes", label: () => t("channels.retry_codes"), help: () => t("channels.retry_codes_help"), control: { kind: "text", mono: true, placeholder: () => t("channels.builtin_rules") }, read: (one) => one.retry_codes },
  { name: "pass_codes", label: () => t("channels.pass_codes"), help: () => t("channels.pass_codes_help"), control: { kind: "text", mono: true, placeholder: () => t("channels.builtin_rules") }, read: (one) => one.pass_codes },
];

// ---- 账号
export const ACCOUNT: Setting<Account>[] = [
  { name: "label", own: true, label: () => t("common.name"), control: { kind: "text", placeholder: accountName }, read: (one) => one.label },
  { name: "enabled", label: () => t("common.enable"), control: { kind: "switch" }, read: (one) => one.enabled },
  // 客户端自带的登录总是先用，不看优先级。
  { name: "priority", label: () => t("common.priority"), help: () => t("channels.priority_help"), control: { kind: "number", max: 65535 }, read: (one) => one.priority, fits: (one) => one.kind !== "client_login" },
  { name: "concurrency", label: () => t("channels.concurrency"), help: () => t("channels.zero_unlimited"), control: { kind: "number", max: 99999, unit: () => t("channels.concurrency_unit") }, read: (one) => one.concurrency },
  { name: "rpm", label: () => t("channels.rpm"), help: () => t("channels.zero_unlimited"), control: { kind: "number", max: 99999, unit: () => t("channels.rpm_unit") }, read: (one) => one.rpm },
  { name: "proxy", label: () => t("channels.proxy"), help: () => t("channels.proxy_help"), control: { kind: "text", mono: true, placeholder: () => t("channels.proxy_channel") }, read: (one) => one.proxy },
  { name: "note", label: () => t("channels.note"), control: { kind: "text" }, read: (one) => one.note },
];
