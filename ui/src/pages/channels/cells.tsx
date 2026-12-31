import { t } from "nsh/i18n";
import { Canvas, computed, signal, Text, token, View } from "nsh";
import { FAILURES } from "../../shell/routes";
import { Jump } from "../../shell/Jump";
import { type Account, type Balance, type Channel, type Endpoint, type HiddenCheck, type Protocol, type QuotaWindow, say, type Site } from "../../api";
import * as T from "../../text";
import { brandTitle, Dots, type Face, Icon, type IconName, isBrand, Label, Mini, modelBrands, Pill, PROTOCOLS, tip, type Tone } from "../../ui";
import { channels, groupOf, groupsIn, guardStatuses, type Print, prints, refusedKey, sites } from "./state";
import { GROW, TEXT } from "../../ui/tokens";
import { runOf, testing, VERDICT } from "./test";

export const STRATEGY = [
  { value: "round_robin" as const, get text() { return t("common.round_robin"); }, get help() { return t("channels.rr_help"); } },
  { value: "random" as const, get text() { return t("common.random"); }, get help() { return t("channels.random_help"); } },
  { value: "most_left" as const, get text() { return t("common.most_left"); }, get help() { return t("channels.most_left_help"); } },
  { value: "least_busy" as const, get text() { return t("common.least_busy"); }, get help() { return t("channels.idle_help"); } },
];
const BRAND: Record<string, string> = { codex: "openai", moonshot: "kimi" };
/** 预设的图标。 */
export const presetBrand = (id: string) => BRAND[id] ?? id;
/** 渠道的图标：先看选的预设，没有预设看模型是哪几家的，再看检测出的厂商，都认不出就是站点。 */
export const brandsOf = (channel: Channel) => {
  const found = channel.preset ? [presetBrand(channel.preset)] : modelBrands(channel.discovery.models);
  const vendor = presetBrand(channel.discovery.vendor);
  return found.length ? found : [isBrand(vendor) ? vendor : "site"];
};
export const host = (url: string) => url.replace(/^https?:\/\//, "").replace(/\/+$/, "");
export const protocolsOf = (channel: Channel) => channel.discovery.endpoints.filter((one) => one.status === "yes").map((one) => one.protocol);
/** 几个渠道合起来有哪几种接口。 */
export const facesOf = (list: Channel[]): Protocol[] => [...new Set(list.flatMap(protocolsOf))];
/** 一种接口检测下来怎么样。 */
export const faceLook = (one?: Endpoint) => (one?.status === "yes" ? { text: t("channels.usable"), icon: "ok" as const, tone: "green" as const }
  : one?.status === "no" ? { text: t(one.manual ? "channels.face_off" : "channels.none"), icon: "cancel" as const, tone: "faint" as const }
  : { text: t("channels.undetected"), icon: "info" as const, tone: "muted" as const });
/** 四种接口各怎么样，给 Protocols 画。几个分组合起来时，有一个能用就算能用。O(渠道数)。 */
export const facesIn = (list: { endpoints: Endpoint[]; ws: boolean }[]): Face[] => PROTOCOLS.map((id) => {
  const all = list.map((one) => ({ ws: one.ws, at: one.endpoints.find((at) => at.protocol === id) }));
  const good = all.filter((one) => one.at?.status === "yes");
  const main = (good[0] ?? all.find((one) => one.at?.status !== "no") ?? all[0])?.at;
  const ws = id === "responses" && good.some((one) => one.ws);
  return { id, on: good.length > 0, ws, note: [faceLook(main).text, ws && t("ui.ws_on"), all.length > 1 ? t("channels.groups_usable", { usable: good.length, total: all.length }) : say(main?.reason)].filter(Boolean).join("\n") };
});
export const channelFaces = (list: Channel[]) => facesIn(list.map((one) => ({ endpoints: one.discovery.endpoints, ws: one.websocket })));

export const siteBrand = (kind: Site["kind"]) => (kind === "new_api" ? "newapi" : kind ?? "site");
/** 哪种站点；粘贴密钥来的不知道是哪种。 */
export const siteKind = (kind: Site["kind"]) => (kind ? brandTitle(siteBrand(kind)) : t("channels.site_paste"));
const times = (ratio: number) => String(Number(ratio.toFixed(3)));
export const ratioText = (ratio: number | null) => (ratio === null ? "–" : `×${times(ratio)}`);
/** 这些倍率从多少到多少。 */
export function ratioRange(list: (number | null)[]) {
  const known = list.filter((one) => one !== null);
  if (!known.length) return "–";
  const low = Math.min(...known), high = Math.max(...known);
  return low === high ? ratioText(low) : `${ratioText(low)}–${times(high)}`;
}
/** 带余额的东西：账号，或查过整站余额的站点。 */
type Holder = Pick<Account, "balance">;
/** 站点的余额是所有分组共用的。网关按站点查的直接用；贴密钥来的逐个查，只取最近的一个，各把查到的不一样就不算共用。O(账号数·log)。 */
const shared = computed(() => new Map(sites().flatMap((site): [number, Holder[]][] => {
  if (site.balance) return [[site.id, [site]]];
  const known = groupsIn(site.id).flatMap((one) => one.accounts).filter((one) => one.balance).sort((a, b) => b.balance!.checked_ms - a.balance!.checked_ms);
  const good = known.filter((one) => !one.balance!.error);
  if (!site.can_sync && new Set(good.map(({ balance }) => `${balance!.unlimited} ${balance!.currency} ${balance!.left}`)).size > 1) return [];
  return [[site.id, (good.length ? good : known).slice(0, 1)]];
})));
export const sharedBalance = (site: number) => shared().get(site);
export const sharedQuota = (site?: number) => site === undefined ? [] : sharedBalance(site) ?? [];
/** 这个渠道是站点的分组、余额已经在站点上写了的，给出站点编号。 */
export const sharingSite = (channel: number) => { const id = groupOf().get(channel)?.site.id; return id !== undefined && shared().has(id) ? id : undefined; };
/** 按哪些账号算这个渠道的余额：共用的看站点那一个。 */
const balanceOf = (channel: Channel) => { const site = sharingSite(channel.id); return site === undefined ? channel.accounts : shared().get(site)!; };

export interface Look { text: string; tone: Tone; icon: IconName; note: string }
/** 账号现在怎么样，第一个对得上的算。 */
export function stateOf(account: Account): Look {
  const now = account.status;
  if (!account.enabled || now.state === "disabled") return { get text() { return t("models.off"); }, tone: "faint", icon: "pause", note: "" };
  const refused = refusedKey(account);
  if (refused) return { get text() { return t("channels.st_key"); }, tone: "red", icon: "bad", note: refused.key === "login.key_invalid" ? "" : say(refused) };
  if (now.state === "needs_login") return { get text() { return t("common.sign_in_again"); }, tone: "red", icon: "bad", note: say(now.reason) };
  if (now.state === "restricted") return { get text() { return t("channels.st_restricted"); }, tone: "red", icon: "bad", note: say(now.reason) };
  if (now.state === "cooling") return { get text() { return t("channels.st_cooling"); }, tone: "yellow", icon: "time", note: [t("channels.back", { when: T.until(now.until_ms) }), say(now.reason)].filter(Boolean).join(" · ") };
  if (now.state === "refreshing") return { get text() { return t("channels.st_refreshing"); }, tone: "blue", icon: "spin", note: "" };
  if (now.state === "full") return { get text() { return t("channels.st_full"); }, tone: "yellow", icon: "warn", get note() { return t("channels.st_full_note"); } };
  const spent = spentOf(account);
  if (spent) return { get text() { return t("channels.st_spent"); }, tone: "yellow", icon: "quota", note: t("channels.part_back", { what: fullName(spent.label), when: T.until(spent.reset_at_ms) }) };
  const left = account.balance;
  if (left && !left.error && !left.unlimited && left.left != null && left.left <= 0) return { get text() { return t("channels.st_empty"); }, tone: "yellow", icon: "warn", note: "" };
  if (account.limited[0]) {
    // 快速档有自己的限额：只有它受限时，标准请求照常能发，结论直接写明。
    const fast = account.limited.every((one) => one.what.key.startsWith("login.limit_fast"));
    return { get text() { return fast ? t("channels.st_fast") : t("channels.st_partial"); }, tone: "yellow", icon: "warn", note: account.limited.map((one) => t("channels.part_back", { what: say(one.what), when: T.until(one.until_ms) })).join("\n") };
  }
  return { get text() { return t("channels.st_ok"); }, tone: "green", icon: "ok", note: account.notice.map(say).join(" · ") };
}
const quotaAvailable = (one: Account) => one.enabled && !["needs_login", "restricted", "cooling", "disabled"].includes(one.status.state) && !refusedKey(one);
export const usable = (accounts: Account[]) => accounts.filter(quotaAvailable);
/** 一个分组现在怎么样：能用的账号说了算，都不能用时看第一个。 */
export function groupLook(channel: Channel, on = channel.enabled): Look {
  const check = channel.check;
  if (!on) return { get text() { return t("models.off"); }, tone: "faint", icon: "pause", note: "" };
  if (check) return check.state === "failed" ? { get text() { return t("channels.check_failed"); }, tone: "red", icon: "bad", note: say(check.reason) } : { get text() { return t("channels.checking"); }, tone: "blue", icon: "spin", note: "" };
  const one = usable(channel.accounts)[0] ?? channel.accounts.find((one) => one.enabled);
  return one ? stateOf(one) : { get text() { return t(channel.accounts.length ? "channels.all_off" : "channels.no_account"); }, tone: "yellow", icon: "warn", note: "" };
}
/** 渠道名下面的小标记：先是坏的，再是要留意的。没有问题就是空的。 */
type Mark = { key: string; text: string; tip: string } & (
  { icon: IconName; tone: Tone; bad?: boolean } | { icon?: undefined; tone: "yellow"; bad?: false }
);
const guardStatus = (state: "degraded" | "suspect") => t(state === "degraded" ? "channels.guard_degraded" : "channels.guard_suspect");
export function guardMark(accounts: Account[]): Mark | undefined {
  const degraded: string[] = [], suspect: string[] = [];
  const statuses = guardStatuses();
  for (const one of accounts) {
    const state = statuses.get(one.id)?.state;
    if (state === "degraded") degraded.push(`${T.accountName(one)} · ${guardStatus(state)}`);
    if (state === "suspect") suspect.push(`${T.accountName(one)} · ${guardStatus(state)}`);
  }
  const count = degraded.length + suspect.length;
  if (!count) return;
  const label = t("channels.guard_badge");
  const text = accounts.length > 1 ? `${count} ${label}` : label;
  return { key: "guard", tone: "yellow", text, tip: degraded.concat(suspect).join("\n") };
}
export function marksOf(channel: Channel): Mark[] {
  const out: Mark[] = [];
  const add = (key: string, icon: IconName, tone: Tone, text: string, tip: string, bad = false) => out.push({ key, icon, tone, text, tip, bad });
  const on = channel.accounts.filter((one) => one.enabled);
  const counted = (list: Account[], text: string) => (channel.accounts.length > 1 ? `${list.length} ${text}` : text);
  const names = (list: Account[]) => list.slice(0, 8).map((one) => [T.accountName(one), "reason" in one.status && say(one.status.reason)].filter(Boolean).join(" · ")).join("\n");
  const refused = on.filter(refusedKey);
  const of = (state: string) => on.filter((one) => one.status.state === state && !refusedKey(one));
  if (channel.check?.state === "failed") add("check", "bad", "red", t("channels.check_failed"), say(channel.check.reason), true);
  else if (channel.check) add("check", "spin", "blue", channel.check.state === "running" ? t("channels.checking") : t("channels.check_queued"), t("channels.checking"));
  if (!channel.accounts.length) add("none", "account", "red", t("channels.no_account"), t("channels.add_one"), true);
  else if (!on.length) add("off", "pause", "yellow", t("channels.all_off"), t("channels.all_off"), true);
  const login = of("needs_login"), banned = of("restricted"), cooling = of("cooling");
  // 检测失败的标记已经写了原因。
  if (refused.length && channel.check?.state !== "failed") add("key", "key", "red", counted(refused, t("channels.st_key")), `${t("channels.st_key")}\n${names(refused)}`, true);
  if (login.length) add("login", "login", "red", counted(login, t("channels.mark_expired")), `${t("channels.mark_expired")}\n${names(login)}`, true);
  if (banned.length) add("banned", "bad", "red", counted(banned, t("channels.st_restricted")), `${t("channels.st_restricted")}\n${names(banned)}`, true);
  if (cooling.length) add("cooling", "time", "yellow", t("channels.cooling_for", { time: T.brief(Math.min(...cooling.map((one) => (one.status as { until_ms: number }).until_ms)) - Date.now()) }), `${t("channels.st_cooling")}\n${names(cooling)}`);
  const purses = pursesOf(balanceOf(channel));
  if (purses.some((one) => one.low)) add("low", "balance", "yellow", t("channels.mark_low"), t("channels.mark_low"), purses.every((one) => one.left <= 0));
  const print = printOf(channel);
  if (print?.verdict === "mismatch") add("print", "fingerprint", "red", t("channels.mark_mismatch"), VERDICT.mismatch.text(print.model, print.first), true);
  const guard = guardMark(channel.accounts);
  if (guard) out.splice(out.findIndex((mark) => mark.bad) + 1, 0, guard);
  const rate = channel.accounts.find((one) => one.balance?.rate != null)?.balance?.rate;
  if (rate != null && rate !== 1) add("rate", "ratio", "muted", `${t("channels.multiplier")} ×${rate}`, t("channels.multiplier"));
  const extra = extraOf(channel);
  if (extra) add("hidden", "hidden", "yellow", `${t("channels.hidden_prompt")} +${T.count(extra)}`, t("channels.hidden_found", { n: T.count(extra) }));
  return out;
}
/** 要人处理的渠道和最要紧的那条原因。共用的余额快用完，一个站点只提一次。 */
export function troubled(list: Channel[]) {
  const told = new Set<number>();
  return list.flatMap((channel) => {
    const site = sharingSite(channel.id);
    const mark = channel.enabled && marksOf(channel).find((one) => one.bad && !(one.key === "low" && site !== undefined && told.has(site)));
    if (!mark || !mark.bad) return [];
    if (mark.key === "low" && site !== undefined) told.add(site);
    return [{ id: channel.id, channel, mark }];
  });
}
/** 隐藏提示词最多的那次测量多计了多少 token，没有就是 0。 */
export const extraOf = (channel: Channel) => Math.max(0, ...channel.hidden.filter((one) => one.verdict === "signal").map((one) => one.tokens ?? 0));

/** 渠道的指纹结论：有不像的就是它，否则是最近测的那次。 */
export function printOf(channel: Channel): Print | undefined {
  const all = channel.accounts.map((one) => prints().get(one.id)).filter((one): one is Print => !!one?.verdict);
  return all.find((one) => one.verdict === "mismatch") ?? all.sort((a, b) => b.time - a.time)[0];
}
/** 结论的全部说明：像谁、前三名、多久前。 */
const printTip = (one: Print) => [VERDICT[one.verdict].text(one.model, one.first), one.ranking, t("channels.tested_at", { ago: T.ago(one.time) })].filter(Boolean).join("\n");
/** 指纹图标：颜色是结论，悬停说清。正在测时转圈，刚才没测成是红的，没测过不画。bad 是 false 时不一致的不画，旁边已经写了字。 */
export function PrintIcon(props: { print: Print | undefined; run: string; bad?: boolean }) {
  return (
    <If when={testing(props.run)} else={
      <If when={runOf(props.run)?.error} else={<If when={props.bad === false && props.print?.verdict === "mismatch" ? undefined : props.print}>{(one) => <Mini icon="fingerprint" tone={VERDICT[one().verdict].tone} tip={printTip(one())} />}</If>}>
        {(why) => <Mini icon="test" tone="red" tip={t("channels.test_error", { why: why() })} />}
      </If>
    }>
      <Icon name="spin" size="sm" tone="blue" label={t("channels.testing")} />
    </If>
  );
}
const SIGNAL = {
  model: "channels.guard_model",
  top_p: "channels.guard_top_p",
  safety: "channels.guard_safety",
} as const;

export function AccountGuard(props: { account: Account; detail?: boolean }) {
  const one = () => guardStatuses().get(props.account.id);
  const visible = () => one()?.state === "suspect" || one()?.state === "degraded";
  const status = () => guardStatus(one()?.state === "degraded" ? "degraded" : "suspect");
  const tone = () => one()?.state === "degraded" ? "red" : "yellow";
  const timestamp = (at: number | null | undefined) => at ? [T.date(at), T.clock(at)].join(" ") : "";
  const signal = () => {
    const key = one()?.signals;
    const time = timestamp(one()?.signal_time);
    return t("channels.guard_signal", { signal: key && SIGNAL[key] ? t(SIGNAL[key]) : t("channels.guard_no_signal") }) + (time ? " · " + time : "");
  };
  const checked = () => t("channels.guard_checked", { time: timestamp(one()?.checked) || t("channels.never_checked") });
  const pause = () => {
    const guard = one();
    if (!guard?.avoided) return "";
    if (guard.still_used) return t("channels.guard_still_used");
    return guard.next_ms ? t("channels.guard_paused_until", { time: timestamp(guard.next_ms) }) : t("channels.guard_paused");
  };
  const hint = () => `${T.accountName(props.account)} · ${status()}`;
  return (
    <If when={visible()}>
      <If when={props.detail} else={<Pill text={t("channels.guard_badge")} tone="yellow" tip={hint()} />}>
        <View class="min-h-6 min-w-0 flex-row items-start gap-2">
          <Pill text={t("channels.guard_badge")} tone="yellow" tip={hint()} />
          <View class="min-w-0 flex-1 gap-0.5">
            <Label size="xs" tone={tone()} wrap text={[status(), signal(), checked()].join(" · ")} />
            <If when={pause()}>{(text) => <Label size="xs" tone="muted" wrap text={text()} />}</If>
          </View>
        </View>
      </If>
    </If>
  );
}

/** 最近一次测试写成一行：结论、模型、像谁，后面是隐藏提示词和多久前。 */
export function PrintLine(props: { print: Print | undefined; run: string; hidden: HiddenCheck[] }) {
  const hidden = () => props.hidden.reduce<HiddenCheck | undefined>((last, one) => (last && last.checked_at_ms >= one.checked_at_ms ? last : one), undefined);
  const error = () => runOf(props.run)?.error;
  return (
    <View class="min-h-6 min-w-0 flex-1 flex-row items-center gap-2">
      <Icon name="fingerprint" size="sm" tone="muted" /><Text class="shrink-0 text-xs text-muted-foreground">{t("channels.fingerprint")}</Text>
      <If when={testing(props.run)} else={
        <If when={error()} else={
          <If when={props.print} else={<Label tone="faint" text={t("channels.never_tested")} />}>
            {(one) => (
              <>
                <Mini icon={VERDICT[one().verdict].icon} tone={VERDICT[one().verdict].tone} text={VERDICT[one().verdict].word} tip={printTip(one())} />
                <Label strong text={one().model} tip={printTip(one())} />
                <If when={one().verdict !== "match" && one().first}><Icon name="to" size="xs" tone="muted" /><Label tone={VERDICT[one().verdict].tone} text={one().first} tip={printTip(one())} /></If>
                <View class="flex-1" />
                <If when={hidden()}>{(check) => <Mini icon="hidden" tone={check().verdict === "signal" ? "yellow" : "muted"} text={`${t("channels.hidden_prompt")} ${check().verdict === "signal" ? `+${T.count(check().tokens ?? 0)}` : check().verdict === "no_evidence" ? "0" : "–"}`} tip={check().error ? say(check().error) : say(check().say)} />}</If>
                <Mini icon="time" text={T.ago(one().time)} tip={t("channels.tested_at", { ago: T.ago(one().time) })} />
              </>
            )}
          </If>
        }>
          {(why) => <><Icon name="bad" size="sm" tone="red" /><Label grow tone="red" text={why()} tip={why()} /></>}
        </If>
      }>
        <Icon name="spin" size="sm" tone="blue" /><Label tone="muted" text={t("channels.testing")} />
      </If>
    </View>
  );
}
/** 什么时候恢复：冷却、额度用尽或部分模型受限时才有。 */
const backAt = (account: Account) => (refusedKey(account) ? undefined : account.status.state === "cooling" ? account.status.until_ms : account.status.state === "ready" ? (spentOf(account)?.reset_at_ms ?? account.limited[0]?.until_ms) : undefined);
/** 账号表里的状态：第一行结论，第二行几时恢复和原因。 */
export function State(props: { account: Account }) {
  const look = () => stateOf(props.account);
  const back = () => { const at = backAt(props.account); return at && at > Date.now() ? t("channels.back_in", { time: T.brief(at - Date.now()) }) : ""; };
  const reason = () => { const now = props.account.status; return refusedKey(props.account) ? look().note : "reason" in now ? say(now.reason) : now.state === "ready" ? (fullName(spentOf(props.account)?.label ?? "") || say(props.account.limited[0]?.what)) : ""; };
  return (
    <View tooltip={tip([look().text, look().note].filter(Boolean).join("\n"))} class="w-full min-w-0">
      <View class="h-5 flex-row items-center gap-1"><Icon name={look().icon} size="sm" tone={look().tone} /><Label tone={look().tone} text={look().text} /></View>
      <If when={back() || reason()}>{(text) => <View class="h-5 flex-row items-center"><Label size="xs" tone="muted" text={text()} /></View>}</If>
    </View>
  );
}
function stateText(account: Account) {
  const now = account.status, look = stateOf(account);
  return now.state === "cooling" ? t("channels.cooling_for", { time: T.brief(now.until_ms - Date.now()) }) : look.tone === "green" || look.tone === "faint" ? undefined : look.text;
}
/** 账号状态：正常只有图标，冷却写还要多久，其余写原因。 */
export function StateMini(props: { account: Account }) {
  const look = () => stateOf(props.account);
  return <Mini icon={look().icon} tone={look().tone} text={stateText(props.account)} tip={[look().text, look().note].filter(Boolean).join("\n")} />;
}

export const SIGN: Record<string, string> = { USD: "$", CNY: "¥" };
/** 一种钱还剩多少。不同的钱不折算，也不加在一起。 */
export interface Purse { currency: string; left: number; low: boolean }
export function pursesOf(accounts: Holder[]): Purse[] {
  const out = new Map<string, Purse>();
  for (const { balance: one } of accounts) {
    if (!one || one.error || one.unlimited || one.left == null) continue;
    const old = out.get(one.currency);
    if (old) { old.left += one.left; old.low &&= one.low || one.left <= 0; } else out.set(one.currency, { currency: one.currency, left: one.left, low: one.low || one.left <= 0 });
  }
  return [...out.values()];
}
/** 每种余额一行，快没钱的在前，然后剩得少的在前。站点共用的余额一个站点只有一行。O(n log n)，n 是账号数。 */
export const balances = computed(() => {
  const told = new Set<number>();
  return channels().filter((one) => one.enabled).flatMap((channel) => {
    const id = sharingSite(channel.id);
    if (id === undefined) return pursesOf(channel.accounts).map((purse) => ({ id: channel.id, name: channel.name, brands: brandsOf(channel), purse }));
    if (told.has(id)) return [];
    told.add(id);
    const site = groupOf().get(channel.id)!.site;
    return pursesOf(sharedBalance(id)!).map((purse) => ({ id, name: site.name, brands: [siteBrand(site.kind)], purse }));
  }).sort((a, b) => Number(b.purse.low) - Number(a.purse.low) || a.purse.left - b.purse.left);
});
/** 钱：符号淡一点，跟着数字走。没有值画一条短线。 */
export function Money(props: { value: number | null | undefined; sign?: string; tone?: Tone; strong?: boolean; tip?: string }) {
  return (
    <Text tooltip={tip(props.tip)} class={`truncate text-right text-sm tabular-nums ${props.strong ? "font-semibold" : ""} ${props.value == null ? "text-faint" : props.tone === "yellow" ? "text-warning" : "text-foreground"}`}>
      <If when={props.value != null}><Text class="font-normal text-muted-foreground">{props.sign ?? "$"}</Text></If>{props.value == null ? "–" : T.cash(props.value)}
    </Text>
  );
}
/** 今天花了多少、几次，点了看今天的这些请求。几个渠道的合计没有 query，不能点。 */
export function Today(props: { usd: number | null | undefined; n: number | undefined; query?: Record<string, string> }) {
  return (
    <If when={props.query && props.n} else={<View class="items-end"><Money strong value={props.usd} /><If when={props.n}>{(n) => <Mini icon="requests" text={T.count(n())} tip={t("channels.times_n", { n: T.count(n()) })} />}</If></View>}>
      {(n) => { const hint = () => `${t("common.see_today")}\n${t("channels.times_n", { n: T.count(n()) })}`; return <Jump label={hint()} query={{ ...props.query, range: "today" }} class="items-end"><Money strong value={props.usd} tip={hint()} /><Mini icon="requests" text={T.count(n())} tip={hint()} /></Jump>; }}
    </If>
  );
}
/** 最近十二次成了几次，一次都没成是红的。点了看这些请求；有失败的只看失败的。没有 query 的不能点。bars 是画成小竖条。 */
export function Recent(props: { list: boolean[]; query?: Record<string, string>; bars?: boolean }) {
  const last = computed(() => props.list.slice(-12));
  const ok = () => last().filter(Boolean).length;
  const failed = () => last().length - ok();
  const note = () => t("ui.recent", { n: last().length, failed: failed() });
  const look = () => (
    <If when={!props.bars} else={<Dots recent={last()} />}>
      <Label size="xs" tone={!last().length ? "faint" : ok() ? undefined : "red"} text={last().length ? t("channels.recent_ok", { ok: ok(), n: last().length }) : "–"} tip={props.query || !last().length ? undefined : note()} />
    </If>
  );
  return <If when={props.query && last().length} else={look()}><Jump label={`${t(failed() ? "board.see_failed" : "common.see_requests")}\n${note()}`} query={{ ...props.query, ...(failed() ? FAILURES : {}) }} class="self-end">{look()}</Jump></If>;
}
/** 余额，几种钱就几行，最多两行。查不到的说原因。 */
export function Left(props: { accounts: Holder[]; shared?: boolean; hasWindows?: boolean }) {
  const purses = () => pursesOf(props.accounts);
  const known = () => props.accounts.map((one) => one.balance).find((one): one is Balance => !!one);
  const note = () => (known()?.checked_ms ? t("channels.checked_at", { ago: T.ago(known()!.checked_ms) }) : undefined);
  const hint = (detail?: string) => [detail, props.shared && t("channels.shared_balance")].filter(Boolean).join("\n") || undefined;
  const unlimited = () => props.accounts.some((one) => one.balance?.unlimited);
  return (
    <If when={purses().length} else={<If when={!props.hasWindows || unlimited() || known()}><Label tone="faint" text={unlimited() ? t("channels.unlimited") : "–"} tip={hint(say(known()?.error) || note())} /></If>}>
      <Each of={purses().slice(0, 2)} key={(one) => one.currency}>{(one) => <Money sign={SIGN[one().currency] ?? `${one().currency} `} value={one().left} tone={one().low ? "yellow" : undefined} tip={hint(note())} />}</Each>
    </If>
  );
}

const WARNING = 800;
export const windowTone = (used: number, redAt = 950): "red" | "yellow" | "default" => used >= redAt ? "red" : used >= WARNING ? "yellow" : "default";

const quotaClock = signal(Date.now());
setInterval(() => quotaClock.set(Date.now()), 30_000);

const usedOf = (one: QuotaWindow, now = Date.now()) => one.reset_at_ms > 0 && one.reset_at_ms <= now ? 0 : one.used_permille;
const spentOf = (account: Account) => account.windows.filter((one) => usedOf(one) >= 1000 && one.reset_at_ms > Date.now()).sort((a, b) => b.reset_at_ms - a.reset_at_ms)[0];
export const windowName = (label: string) => label === "7d fable" ? fullName(label) : label.replace(/^\d+[hd] (?=\S)/, "");
const fullName = (label: string) => label === "7d fable" ? t("channels.fable_week") : label;
export const usedWindowName = (label: string) => t("channels.window_used", { name: windowName(label) });
const ORDER = ["5h", "7d"];
const windowOrder = (a: string, b: string) => (ORDER.indexOf(a) + 1 || 9) - (ORDER.indexOf(b) + 1 || 9) || a.localeCompare(b);
export const windowsOf = (accounts: Account[]) => [...new Set(accounts.flatMap((one) => one.windows.map((window) => window.label)))].sort(windowOrder);
const UNIT: Record<string, number> = { h: 3600000, d: 86400000 };
const lengthOf = (label: string) => { const [, n, unit] = /^(\d+)([hd])\b/.exec(label) ?? []; return n ? Number(n) * UNIT[unit] : 0; };

type QuotaTone = ReturnType<typeof windowTone> | "muted";
function quotaWindow(account: Account, window: QuotaWindow, available: boolean, now: number) {
  const used = usedOf(window, now);
  const left = Math.max(0, window.reset_at_ms - now);
  const length = lengthOf(window.label);
  const even = left && length ? Math.max(0, 1 - left / length) * 1000 : null;
  const tone: QuotaTone = available ? windowTone(used, 900) : "muted";
  const ahead = even === null ? 0 : used - even;
  const total = window.total_usd;
  const source = window.quota_source;
  const digits = total != null && total < 10 ? 1 : 0;
  const scale = digits ? 10 : 1;
  const amount = !source ? "" : total == null ? t("channels.quota_pending")
    : source === "lower" ? `≥ $${(Math.floor(total * scale) / scale).toFixed(digits)}`
    : t("channels.quota_estimate", { total: total.toFixed(digits) });
  return { account, amount, source, label: window.label, used, even, ahead, left, reset: window.reset_at_ms, tone,
    fast: available && even !== null && ahead >= 100 && used >= even * 1.25 } as const;
}
type QuotaReading = ReturnType<typeof quotaWindow>;
export function accountQuota(account: Account) {
  const available = quotaAvailable(account);
  const now = quotaClock();
  return account.windows.map((window) => quotaWindow(account, window, available, now)).sort((a, b) => windowOrder(a.label, b.label));
}
export function quotaTip(one: QuotaReading) {
  const used = quotaPercent(one.used);
  const reset = one.left ? t("channels.resets_at", { when: resetTime(one.reset) })
    : t(one.reset > 0 ? "channels.quota_reset_passed" : "channels.reset_unknown");
  const title = `${T.accountName(one.account)} · ${fullName(one.label)} · ${t("channels.quota_value", { used })} · ${reset}`;
  const estimate = !one.amount ? "" : [one.amount, one.source === "borrowed" ? t("channels.quota_borrowed") : "", t("channels.quota_elsewhere")].filter(Boolean).join(" ");
  const state = one.tone === "muted" ? stateOf(one.account).text : "";
  if (one.even === null) return [title, estimate, state].filter(Boolean).join("\n");
  const gap = (Math.round(one.used) - Math.round(one.even)) / 10;
  const pace = t("channels.quota_pace", { even: quotaPercent(one.even), used });
  const speed = t(gap > 0 ? "channels.quota_ahead" : gap < 0 ? "channels.quota_behind" : "channels.quota_even", { gap: Math.abs(gap) });
  return [title, estimate, state, `${pace} · ${speed}`].filter(Boolean).join("\n");
}
const resetTime = (at: number) => `${T.date(at)} ${T.clock(at).slice(0, 5)}`;
const quotaPercent = (used: number) => {
  const rounded = Math.round(used);
  return T.percent(rounded / 1000, rounded % 10 ? 1 : 0);
};

export const lowOf = (channel: Channel) => {
  const now = quotaClock();
  return pursesOf(balanceOf(channel)).some((one) => one.low)
    || channel.accounts.some((account) => quotaAvailable(account) && account.windows.some((window) => usedOf(window, now) >= WARNING));
};

export function Gauge(props: { accounts: Account[]; label: string; named?: boolean }) {
  const readings = computed(() => {
    const now = quotaClock();
    return props.accounts.flatMap((account) => {
      const window = account.windows.find((one) => one.label === props.label);
      return window ? [quotaWindow(account, window, quotaAvailable(account), now)] : [];
    });
  });
  const top = computed(() => {
    const visible: QuotaReading[] = [];
    for (const one of readings()) {
      const at = visible.findIndex((other) => other.used < one.used);
      if (at >= 0) visible.splice(at, 0, one);
      else if (visible.length < 4) visible.push(one);
      if (visible.length > 4) visible.pop();
    }
    return visible;
  });
  const hint = computed(() => {
    const known = new Set(readings().map((one) => one.account.id));
    const missing = props.accounts.filter((one) => !known.has(one.id));
    return [...readings().map(quotaTip), ...missing.map((one) => `${T.accountName(one)} · ${fullName(props.label)} · ${t("channels.no_limits")}`)].join("\n\n");
  });
  return (
    <If when={readings().length}>
      <View class={props.named || readings()[0]?.amount ? "min-h-7.5 justify-center" : "h-7.5 justify-center"} tooltip={tip(hint())} accessibilityLabel={hint()}>
        <If when={props.named}><Label size="xs" tone="muted" text={windowName(props.label)} /></If>
        <If when={props.accounts.length === 1} else={
          <View class="flex-row items-center gap-1">
            <View class="min-w-0 flex-1 gap-0.5">
              <Each of={top()} key={(one) => one.account.id}>{(one) => <Level value={one().used / 1000} tone={one().tone} even={one().even} dense />}</Each>
            </View>
            <If when={readings().length > 4}><Label size="xs" tone="muted" text={`+${readings().length - 4}`} /></If>
          </View>
        }>
          <Text class={`h-5 text-right text-sm tabular-nums ${TEXT[readings()[0]?.tone ?? "default"]}`}>{quotaPercent(readings()[0]?.used ?? 0)}</Text>
          <If when={readings()[0]}>{(one) => <>
            <Level value={one().used / 1000} tone={one().tone} even={one().even} />
            <If when={one().amount}><Text class="text-right text-xs tabular-nums text-muted-foreground">{one().amount}</Text></If>
          </>}</If>
        </If>
      </View>
    </If>
  );
}

/** narrow：一行放不下金额的窄格子，有数时金额另占一行，待估只写在悬停里。compact 是不写重置时间的窄格子。 */
export function Windows(props: { account: Account; compact?: boolean; narrow?: boolean; resetTime?: boolean; stacked?: boolean }) {
  const list = computed(() => accountQuota(props.account));
  const narrow = () => props.compact || props.narrow;
  return (
    <View class="w-full">
      <Each of={list()} key={(one) => one.label}>
        {(one) => (
          <View tooltip={tip(quotaTip(one()))} accessibilityLabel={quotaTip(one())}>
            <View class={props.stacked ? "gap-0.5 py-0.5" : "h-4.5 flex-row items-center gap-1.5"}>
              <View class={props.stacked ? "flex-row justify-between gap-1.5" : props.compact ? "w-7 shrink-0" : "w-14 shrink-0"}><Label size="xs" tone={one().tone === "muted" ? "faint" : "muted"} text={windowName(one().label)} />
                <If when={props.stacked}><Label size="xs" tone="muted" text={one().left ? resetTime(one().reset) : "–"} /></If>
              </View>
              <View class="min-w-0 flex-1 flex-row items-center gap-1.5">
                <View class="min-w-0 flex-1"><Level value={one().used / 1000} tone={one().tone} even={one().even} /></View>
                <Text class={`min-w-9 shrink-0 text-right text-xs font-semibold tabular-nums ${TEXT[one().tone]}`}>{quotaPercent(one().used)}</Text>
                <If when={!narrow() && one().amount}><Text class="min-w-13 shrink-0 text-right text-xs tabular-nums text-muted-foreground">{one().amount}</Text></If>
              </View>
              <If when={!props.stacked && !props.compact}><Text class={`${props.resetTime ? "min-w-21" : "w-8"} shrink-0 text-right text-xs tabular-nums text-muted-foreground`}>{one().left ? (props.resetTime ? resetTime(one().reset) : T.brief(one().left)) : "–"}</Text></If>
            </View>
            <If when={narrow() && one().source !== "pending" && one().amount}><Text class="h-4.5 text-right text-xs tabular-nums text-muted-foreground">{one().amount}</Text></If>
          </View>
        )}
      </Each>
    </View>
  );
}

export const Level = (props: { value: number; tone: QuotaTone; even?: number | null; dense?: boolean }) => (
  <View class={`relative justify-center ${props.dense || props.even === undefined ? "h-1" : "h-2"}`}>
    <View class={`overflow-hidden rounded-full bg-track ${props.dense ? "h-0.5" : "h-1"}`}><View class={`h-full rounded-full ${GROW} ${{ red: "bg-destructive", yellow: "bg-warning", default: "bg-dot-ok", muted: "bg-muted-foreground" }[props.tone]}`} style={{ translate: [`${Math.min(100, Math.max(0, props.value * 100)) - 100}%`, 0] }} /></View>
    <If when={props.even != null}><View class={`absolute inset-y-0 w-px rounded-full ${props.tone === "muted" ? "bg-muted-foreground" : "bg-foreground"}`} style={{ left: `${(props.even ?? 0) / 10}%` }} /></If>
  </View>
);
const FLEET = { ok: "edge", wait: "warning", bad: "destructive", off: "track" } as const;
export const kindOf = (one: Account): keyof typeof FLEET => { const look = stateOf(one); return look.tone === "red" ? "bad" : look.tone === "yellow" ? "wait" : look.tone === "faint" ? "off" : "ok"; };
/** 一池账号一条：每个账号一段，多了按比例合成四段。一张 Canvas 一个节点。 */
export function Fleet(props: { accounts: Account[] }) {
  const parts = () => {
    const kinds = props.accounts.map(kindOf).sort((a, b) => Object.keys(FLEET).indexOf(a) - Object.keys(FLEET).indexOf(b));
    return kinds.length <= 12 ? kinds.map((kind) => ({ kind, n: 1 })) : (Object.keys(FLEET) as (keyof typeof FLEET)[]).map((kind) => ({ kind, n: kinds.filter((one) => one === kind).length })).filter((one) => one.n);
  };
  return (
    <Canvas class="h-1 w-full" role="image" accessibilityLabel={t("channels.accounts_of", { usable: usable(props.accounts).length, total: props.accounts.length })} draw={(cx, { width, height }) => {
      const list = parts();
      const all = list.reduce((sum, one) => sum + one.n, 0);
      const room = width - (list.length - 1) * 2;
      let x = 0;
      for (const { kind, n } of list) {
        const wide = (room * n) / all;
        cx.fillStyle = token(FLEET[kind]);
        cx.fillRect(x, 0, wide, height);
        x += wide + 2;
      }
    }} />
  );
}
