import { View } from "nsh";
import type { Account, AccountKind, Balance, Channel, QuotaWindow } from "../../api";
import * as T from "../../text";
import { Amount, Bar, type IconName, Label, StateMark, Tap, type Tone } from "../../ui";
import { seeRequest, type Tested } from "./state";

export const KIND: Record<AccountKind, string> = { api_key: "密钥", codex: "ChatGPT 登录", claude: "Claude 登录", client_login: "客户端自己的登录" };
export const STRATEGY = [
  { value: "weighted" as const, text: "轮流", help: "启用的账号一个接一个地用。" },
  { value: "priority" as const, text: "按优先级", help: "数字小的先用，用不了才换下一个。" },
  { value: "least_used" as const, text: "余量最多", help: "剩余额度最多的先用，查不到额度的按一半算。" },
  { value: "least_inflight" as const, text: "最空闲", help: "正在处理的请求最少的先用。" },
];
const BRAND: Record<string, string> = { codex: "openai", moonshot: "kimi", other: "" };
export const brandOf = (channel: Channel) => {
  const id = channel.preset || channel.discovery.vendor;
  return (BRAND[id] ?? id) || channel.name;
};
export const host = (url: string) => url.replace(/^https?:\/\//, "").replace(/\/+$/, "");
export const protocolsOf = (channel: Channel) => channel.discovery.endpoints.filter((one) => one.status === "yes" || one.manual).map((one) => one.protocol);
export const nameOf = (account: Account) => account.label || account.email || (account.key_tail ? `密钥 …${account.key_tail}` : KIND[account.kind]);

export interface Look { text: string; tone: Tone; icon: IconName; note: string }
/** 账号现在怎么样，第一个对得上的算。 */
export function stateOf(account: Account): Look {
  const now = account.status;
  if (!account.enabled || now.state === "disabled") return { text: "停用", tone: "faint", icon: "pause", note: "" };
  if (now.state === "needs_login") return { text: "要重新登录", tone: "red", icon: "bad", note: now.reason };
  if (now.state === "restricted") return { text: "被上游停用", tone: "red", icon: "bad", note: now.reason };
  if (now.state === "cooling") return { text: "冷却中", tone: "yellow", icon: "time", note: `${T.until(now.until_ms)}恢复${now.reason ? "，" + now.reason : ""}` };
  if (now.state === "refreshing") return { text: "刷新登录", tone: "blue", icon: "spin", note: "" };
  if (now.state === "full") return { text: "满了", tone: "yellow", icon: "warn", note: "到了并发或每分钟上限" };
  const left = account.balance;
  if (left && !left.error && !left.unlimited && left.left != null && left.left <= 0) return { text: "余额用完", tone: "yellow", icon: "warn", note: "" };
  if (account.limited[0]) return { text: "部分可用", tone: "yellow", icon: "warn", note: `${account.limited[0].what} ${T.until(account.limited[0].until_ms)}恢复` };
  return { text: "可用", tone: "green", icon: "ok", note: account.notice };
}
export const usable = (channel: Channel) => channel.accounts.filter((one) => one.enabled && !["needs_login", "restricted", "cooling", "disabled"].includes(one.status.state));
/** 渠道最要紧的一个问题，没有就是空。 */
export function troubleOf(channel: Channel): Look | null {
  if (channel.check?.state === "failed") return { text: "检测没成功", tone: "red", icon: "bad", note: channel.check.reason };
  if (!channel.accounts.length) return { text: "没有账号", tone: "red", icon: "warn", note: "" };
  if (channel.accounts.every((one) => !one.enabled)) return { text: "账号都停用了", tone: "yellow", icon: "pause", note: "" };
  const bad = channel.accounts.filter((one) => one.enabled).map(stateOf).filter((one) => one.tone === "red" || one.tone === "yellow").sort((a, b) => Number(b.tone === "red") - Number(a.tone === "red"));
  if (bad[0]) return { ...bad[0], text: channel.accounts.length > 1 ? `${bad.length} 个账号${bad[0].text}` : bad[0].text };
  if (channel.check) return { text: channel.check.state === "running" ? "正在检测" : "等着检测", tone: "blue", icon: "spin", note: "" };
  return null;
}

const SIGN: Record<string, string> = { USD: "$", CNY: "¥" };
/** 余额。不是美元的写自己的符号，不折算。 */
export function Left(props: { balance: Balance | null; int?: number }) {
  const now = () => props.balance;
  return (
    <If when={now() && !now()!.error && !now()!.unlimited && now()!.left != null} else={<Label tone={now()?.error ? "muted" : "faint"} text={now()?.unlimited ? "不限" : now()?.error ? "查不到" : "–"} tip={now()?.error ?? undefined} />}>
      <View class="flex-row items-center"><View class="w-4 items-end"><Label tone="muted" text={SIGN[now()!.currency] ?? ""} tip={now()!.currency} /></View><Amount kind="count" digits={2} int={props.int ?? 5} value={now()!.left} tone={now()!.low ? "yellow" : "default"} /></View>
    </If>
  );
}
/** 渠道的余额：几个账号同一种钱才加起来。 */
export function leftOf(channel: Channel): Balance | null {
  const all = channel.accounts.map((one) => one.balance).filter((one): one is Balance => !!one);
  const good = all.filter((one) => !one.error && one.left != null && !one.unlimited);
  if (!good.length || good.some((one) => one.currency !== good[0].currency)) return all[0] ?? null;
  return { ...good[0], left: good.reduce((sum, one) => sum + one.left!, 0), low: good.every((one) => one.low) };
}
export const windowTone = (used: number) => (used >= 950 ? "red" : used >= 800 ? "yellow" : "default") as "red" | "yellow" | "default";
/** 一个额度窗口：名字、横条、用了百分之几。 */
export function Window(props: { one: QuotaWindow; reset?: boolean }) {
  return (
    <View class="h-5 w-full flex-row items-center gap-2">
      <View class="w-8"><Label size="xs" tone="muted" text={props.one.label} tip={props.one.reset_at_ms ? `${T.until(props.one.reset_at_ms)}重置` : "不知道什么时候重置"} /></View>
      <Bar label={`${props.one.label} 额度已用`} value={props.one.used_permille / 1000} tone={windowTone(props.one.used_permille)} />
      <Amount kind="percent" digits={0} int={3} value={props.one.used_permille / 1000} />
      <If when={props.reset}><View class="w-24 items-end"><Label size="xs" tone="muted" text={props.one.reset_at_ms ? `${T.until(props.one.reset_at_ms)}重置` : ""} /></View></If>
    </View>
  );
}
/** 测试的结果，写在按钮旁边。能点过去看那条请求。 */
export function Outcome(props: { result: Tested | null | undefined }) {
  return (
    <If when={props.result !== undefined}>
      <View class="flex-row items-center gap-2 rounded-(--radius) bg-muted px-3 py-2">
        <If when={props.result} else={<StateMark icon="spin" tone="blue" text="正在测试" />}>
          {(got) => (
            <>
              <StateMark icon={got().ok ? "ok" : "bad"} tone={got().ok ? "green" : "red"} text={got().ok ? "通了" : "没通"} />
              <View class="min-w-0 flex-1"><Label wrap text={got().text} /><If when={got().facts}><Label size="xs" tone="muted" wrap text={got().facts} /></If></View>
              <If when={got().request}>{(id) => <Tap label="看这次请求" onPress={() => seeRequest(id())}><Label size="xs" tone="brand" text="看这次请求" /></Tap>}</If>
            </>
          )}
        </If>
      </View>
    </If>
  );
}
