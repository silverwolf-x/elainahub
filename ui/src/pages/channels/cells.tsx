import { t } from "nsh/i18n";
import { View } from "nsh";
import { type Account, type AccountKind, type Balance, type Channel, type QuotaWindow, say } from "../../api";
import * as T from "../../text";
import { Amount, Bar, type IconName, Label, StateMark, Tap, type Tone } from "../../ui";
import { seeRequest, type Tested } from "./state";

export const STRATEGY = [
  { value: "round_robin" as const, get text() { return t("common.round_robin"); }, get help() { return t("channels.rr_help"); } },
  { value: "random" as const, get text() { return t("common.random"); }, get help() { return t("channels.random_help"); } },
  { value: "most_left" as const, get text() { return t("common.most_left"); }, get help() { return t("channels.most_left_help"); } },
  { value: "least_busy" as const, get text() { return t("common.least_busy"); }, get help() { return t("channels.idle_help"); } },
];
const BRAND: Record<string, string> = { codex: "openai", moonshot: "kimi", other: "" };
export const brandOf = (channel: Channel) => {
  const id = channel.preset || channel.discovery.vendor;
  return (BRAND[id] ?? id) || channel.name;
};
export const host = (url: string) => url.replace(/^https?:\/\//, "").replace(/\/+$/, "");
export const protocolsOf = (channel: Channel) => channel.discovery.endpoints.filter((one) => one.status === "yes" || one.manual).map((one) => one.protocol);
export const nameOf = T.accountName;

export interface Look { text: string; tone: Tone; icon: IconName; note: string }
/** 账号现在怎么样，第一个对得上的算。 */
export function stateOf(account: Account): Look {
  const now = account.status;
  if (!account.enabled || now.state === "disabled") return { get text() { return t("models.off"); }, tone: "faint", icon: "pause", note: "" };
  if (now.state === "needs_login") return { get text() { return t("common.sign_in_again"); }, tone: "red", icon: "bad", note: say(now.reason) };
  if (now.state === "restricted") return { get text() { return t("channels.st_restricted"); }, tone: "red", icon: "bad", note: say(now.reason) };
  if (now.state === "cooling") return { get text() { return t("channels.st_cooling"); }, tone: "yellow", icon: "time", note: [t("channels.back", { when: T.until(now.until_ms) }), say(now.reason)].filter(Boolean).join(" · ") };
  if (now.state === "refreshing") return { get text() { return t("channels.st_refreshing"); }, tone: "blue", icon: "spin", note: "" };
  if (now.state === "full") return { get text() { return t("channels.st_full"); }, tone: "yellow", icon: "warn", get note() { return t("channels.st_full_note"); } };
  const left = account.balance;
  if (left && !left.error && !left.unlimited && left.left != null && left.left <= 0) return { get text() { return t("channels.st_empty"); }, tone: "yellow", icon: "warn", note: "" };
  if (account.limited[0]) return { get text() { return t("channels.st_partial"); }, tone: "yellow", icon: "warn", note: t("channels.part_back", { what: say(account.limited[0].what), when: T.until(account.limited[0].until_ms) }) };
  return { get text() { return t("channels.st_ok"); }, tone: "green", icon: "ok", note: account.notice.map(say).join(" · ") };
}
export const usable = (channel: Channel) => channel.accounts.filter((one) => one.enabled && !["needs_login", "restricted", "cooling", "disabled"].includes(one.status.state));
/** 渠道最要紧的一个问题，没有就是空。 */
export function troubleOf(channel: Channel): Look | null {
  if (channel.check?.state === "failed") return { get text() { return t("channels.check_failed"); }, tone: "red", icon: "bad", note: say(channel.check.reason) };
  if (!channel.accounts.length) return { get text() { return t("channels.no_account"); }, tone: "red", icon: "warn", note: "" };
  if (channel.accounts.every((one) => !one.enabled)) return { get text() { return t("channels.all_off"); }, tone: "yellow", icon: "pause", note: "" };
  const bad = channel.accounts.filter((one) => one.enabled).map(stateOf).filter((one) => one.tone === "red" || one.tone === "yellow").sort((a, b) => Number(b.tone === "red") - Number(a.tone === "red"));
  if (bad[0]) return { ...bad[0], text: channel.accounts.length > 1 ? t("channels.bad_accounts", { state: bad[0].text, n: bad.length }) : bad[0].text };
  if (channel.check) return { text: channel.check.state === "running" ? t("channels.checking") : t("channels.check_queued"), tone: "blue", icon: "spin", note: "" };
  return null;
}

const SIGN: Record<string, string> = { USD: "$", CNY: "¥" };
/** 余额。不是美元的写自己的符号，不折算。 */
export function Left(props: { balance: Balance | null; int?: number }) {
  const now = () => props.balance;
  return (
    <If when={now() && !now()!.error && !now()!.unlimited && now()!.left != null} else={<Label tone={now()?.error ? "muted" : "faint"} text={now()?.unlimited ? t("channels.unlimited") : now()?.error ? t("channels.unknown") : "–"} tip={say(now()?.error) || undefined} />}>
      <View class="flex-row items-center"><View class="w-4 items-end"><Label tone="muted" text={SIGN[now()!.currency] ?? ""} tip={now()!.currency} /></View><Amount kind="count" digits={2} int={props.int ?? 5} value={now()!.left} tone={now()!.low ? "yellow" : "default"} /></View>
    </If>
  );
}
/** 上游倍率，只展示。读不到写原因；还没查过的是一个横线。 */
export function Multiplier(props: { balance: Balance | null }) {
  const text = () => props.balance?.rate != null ? `×${props.balance.rate}` : props.balance?.checked_ms ? t("channels.multiplier_unknown") : "–";
  return <Label tone={props.balance?.rate != null ? "default" : "muted"} text={text()} tip={say(props.balance?.rate_why) || undefined} />;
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
      <View class="w-8"><Label size="xs" tone="muted" text={props.one.label} tip={props.one.reset_at_ms ? t("channels.resets", { when: T.until(props.one.reset_at_ms) }) : t("channels.reset_unknown")} /></View>
      <Bar label={t("channels.quota_used", { name: props.one.label })} value={props.one.used_permille / 1000} tone={windowTone(props.one.used_permille)} />
      <Amount kind="percent" digits={0} int={3} value={props.one.used_permille / 1000} />
      <If when={props.reset}><View class="w-24 items-end"><Label size="xs" tone="muted" text={props.one.reset_at_ms ? t("channels.resets", { when: T.until(props.one.reset_at_ms) }) : ""} /></View></If>
    </View>
  );
}
/** 测试的结果，写在按钮旁边。能点过去看那条请求。 */
export function Outcome(props: { result: Tested | null | undefined }) {
  return (
    <If when={props.result !== undefined}>
      <View class="flex-row items-center gap-2 rounded-(--radius) bg-muted px-3 py-2">
        <If when={props.result} else={<StateMark icon="spin" tone="blue" text={t("channels.testing")} />}>
          {(got) => (
            <>
              <StateMark icon={got().ok ? "ok" : "bad"} tone={got().ok ? "green" : "red"} text={got().ok ? t("channels.works") : t("channels.broken")} />
              <View class="min-w-0 flex-1"><Label wrap text={got().text} /><If when={got().facts}><Label size="xs" tone="muted" wrap text={got().facts} /></If></View>
              <If when={got().request}>{(id) => <Tap label={t("channels.see_this")} onPress={() => seeRequest(id())}><Label size="xs" tone="brand" text={t("channels.see_this")} /></Tap>}</If>
            </>
          )}
        </If>
      </View>
    </If>
  );
}
