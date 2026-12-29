import { t } from "nsh/i18n";
import { Canvas, computed, Text, token, View } from "nsh";
import { FAILURES } from "../../shell/routes";
import { Jump } from "../../shell/Jump";
import { type Account, type Balance, type Channel, type Endpoint, type HiddenCheck, type Protocol, type QuotaWindow, say, type Site } from "../../api";
import * as T from "../../text";
import { brandTitle, Dots, type Face, Icon, type IconName, isBrand, Label, Mini, modelBrands, PROTOCOLS, tip, type Tone } from "../../ui";
import { channels, groupOf, groupsIn, type Print, prints, refusedKey, sites } from "./state";
import { GROW } from "../../ui/tokens";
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
export const usable = (accounts: Account[]) => accounts.filter((one) => one.enabled && !["needs_login", "restricted", "cooling", "disabled"].includes(one.status.state) && !refusedKey(one));
/** 一个分组现在怎么样：能用的账号说了算，都不能用时看第一个。 */
export function groupLook(channel: Channel, on = channel.enabled): Look {
  const check = channel.check;
  if (!on) return { get text() { return t("models.off"); }, tone: "faint", icon: "pause", note: "" };
  if (check) return check.state === "failed" ? { get text() { return t("channels.check_failed"); }, tone: "red", icon: "bad", note: say(check.reason) } : { get text() { return t("channels.checking"); }, tone: "blue", icon: "spin", note: "" };
  const one = usable(channel.accounts)[0] ?? channel.accounts.find((one) => one.enabled);
  return one ? stateOf(one) : { get text() { return t(channel.accounts.length ? "channels.all_off" : "channels.no_account"); }, tone: "yellow", icon: "warn", note: "" };
}
/** 渠道名下面的小标记：先是坏的，再是要留意的。没有问题就是空的。 */
export interface Mark { key: string; icon: IconName; tone: Tone; text: string; tip: string; bad?: boolean }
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
    if (!mark) return [];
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
export function Left(props: { accounts: Holder[] }) {
  const purses = () => pursesOf(props.accounts);
  const known = () => props.accounts.map((one) => one.balance).find((one): one is Balance => !!one);
  const note = () => (known()?.checked_ms ? t("channels.checked_at", { ago: T.ago(known()!.checked_ms) }) : undefined);
  return (
    <If when={purses().length} else={<Label tone="faint" text={props.accounts.some((one) => one.balance?.unlimited) ? t("channels.unlimited") : "–"} tip={say(known()?.error) || note()} />}>
      <Each of={purses().slice(0, 2)} key={(one) => one.currency}>{(one) => <Money sign={SIGN[one().currency] ?? `${one().currency} `} value={one().left} tone={one().low ? "yellow" : undefined} tip={note()} />}</Each>
    </If>
  );
}

export const windowTone = (used: number) => (used >= 950 ? "red" : used >= 800 ? "yellow" : "default") as "red" | "yellow" | "default";
/** 重置时间已过、还没再查的窗口按没用过算。 */
const usedOf = (one: QuotaWindow) => (one.reset_at_ms > 0 && one.reset_at_ms <= Date.now() ? 0 : one.used_permille);
/** 用完了、还没到重置时间的窗口，几个都用完时取最晚恢复的。 */
const spentOf = (account: Account) => account.windows.filter((one) => usedOf(one) >= 1000 && one.reset_at_ms > Date.now()).sort((a, b) => b.reset_at_ms - a.reset_at_ms)[0];
/** 列头用的短名：单个模型的窗口只写型号。 */
export const windowName = (label: string) => (label === "7d fable" ? fullName(label) : label.replace(/^\d+[hd] (?=\S)/, ""));
/** 提示里写全名。`7d fable` 是网关给 Fable 周限额定的键，换成人看得懂的叫法。 */
const fullName = (label: string) => (label === "7d fable" ? t("channels.fable_week") : label);
const ORDER = ["5h", "7d"];
/** 这些账号里出现过的额度窗口，5h、7d 在前。 */
export const windowsOf = (accounts: Account[]) => [...new Set(accounts.flatMap((one) => one.windows.map((window) => window.label)))].sort((a, b) => (ORDER.indexOf(a) + 1 || 9) - (ORDER.indexOf(b) + 1 || 9) || a.localeCompare(b));
const UNIT: Record<string, number> = { h: 3600000, d: 86400000 };
/** 窗口多长，写在名字开头（5h、7d）。认不出的是 null。 */
const lengthOf = (label: string) => { const [, n, unit] = /^(\d+)([hd])\b/.exec(label) ?? []; return n ? Number(n) * UNIT[unit] : null; };
/** 一个渠道的一种窗口：各账号已用的平均，就是这一池子还剩多少。登录失效的不算。even 是匀速用的话现在该用到多少，窗口多长或几时重置有一样不知道就没有。 */
export function gaugeOf(accounts: Account[], label: string) {
  const live = accounts.filter((one) => one.enabled && !["needs_login", "restricted", "disabled"].includes(one.status.state));
  const list = live.flatMap((one) => one.windows.filter((window) => window.label === label).map((window) => ({ one, used: usedOf(window), reset: window.reset_at_ms }))).sort((a, b) => b.used - a.used);
  if (!list.length) return null;
  const used = list.reduce((sum, one) => sum + one.used, 0) / list.length;
  const most = list[0];
  const reset = most.reset > Date.now() ? t("channels.resets", { when: T.until(most.reset) }) : t("channels.reset_unknown");
  const length = lengthOf(label);
  const even = length && list.every((one) => one.reset > Date.now()) ? list.reduce((sum, one) => sum + Math.max(0, Math.min(1, 1 - (one.reset - Date.now()) / length)) * 1000, 0) / list.length : null;
  return { used, even, reset: most.reset, tip: list.length > 1 ? t("channels.gauge_many", { n: list.length, used: T.percent(used / 1000), name: T.accountName(most.one), most: T.percent(most.used / 1000), reset }) : `${fullName(label)} · ${reset}` };
}
/** 快用完：最紧的窗口用了八成，或者余额低。 */
export const lowOf = (channel: Channel) => pursesOf(balanceOf(channel)).some((one) => one.low) || windowsOf(channel.accounts).some((label) => (gaugeOf(channel.accounts, label)?.used ?? 0) >= 800);

/** 额度：数字和下面一条细条。row 是把重置时间也写出来。 */
export function Gauge(props: { accounts: Account[]; label: string; reset?: boolean }) {
  const now = () => gaugeOf(props.accounts, props.label);
  return (
    <If when={now()} else={<Text class="text-right text-sm text-faint">{props.reset ? "–" : ""}</Text>}>
      {(one) => (
        <View tooltip={tip(one().tip)} accessibilityLabel={`${fullName(props.label)} ${T.percent(one().used / 1000)}`} class="gap-1.5">
          <View class="h-5 flex-row items-center justify-end">
            <If when={props.reset && one().reset > Date.now()}><Mini icon="refresh" text={T.brief(one().reset - Date.now())} tip={t("channels.resets", { when: T.until(one().reset) })} /></If>
            <Text class={`flex-1 text-right text-sm tabular-nums ${{ red: "text-destructive", yellow: "text-warning", default: "text-foreground" }[windowTone(one().used)]}`}>{T.percent(one().used / 1000)}</Text>
          </View>
          <Level value={one().used / 1000} tone={windowTone(one().used)} />
        </View>
      )}
    </If>
  );
}
/** 一个账号的额度：每个窗口一行，名字、用了多少、几时重置，顺序和 windowsOf 一样。O(窗口数)。 */
export function Windows(props: { account: Account; most?: number }) {
  const list = () => windowsOf([props.account]).slice(0, props.most).map((label) => { const window = props.account.windows.find((one) => one.label === label)!; return { label, used: usedOf(window), reset: window.reset_at_ms }; });
  return (
    <View class="w-full">
      <Each of={list()} key={(one) => one.label}>
        {(one) => (
          <View tooltip={tip(`${fullName(one().label)} · ${one().reset > Date.now() ? t("channels.resets", { when: T.until(one().reset) }) : t("channels.reset_unknown")}`)} accessibilityLabel={`${fullName(one().label)} ${T.percent(one().used / 1000)}`} class="h-4.5 flex-row items-center gap-1.5">
            <View class="w-14"><Label size="xs" tone="muted" text={windowName(one().label)} /></View>
            {/* 条短于 40 就换到第二行，被这一行的高度盖住，只留数字。 */}
            <View class="h-full min-w-0 flex-1 flex-row flex-wrap overflow-hidden"><View class="h-full w-0" /><View class="h-full min-w-10 flex-1 justify-center"><Level value={one().used / 1000} tone={windowTone(one().used)} /></View></View>
            <Text class={`w-8 text-right text-xs font-semibold tabular-nums ${{ red: "text-destructive", yellow: "text-warning", default: "text-foreground" }[windowTone(one().used)]}`}>{T.percent(one().used / 1000)}</Text>
            <Text class="w-6.5 text-right text-xs tabular-nums text-muted-foreground">{one().reset > Date.now() ? T.brief(one().reset - Date.now()) : "–"}</Text>
          </View>
        )}
      </Each>
    </View>
  );
}
/** 细条，两个节点。绿是还多，黄是用了八成，红是快没了。 */
export const Level = (props: { value: number; tone: "red" | "yellow" | "default" }) => (
  <View class="h-1 overflow-hidden rounded-full bg-track"><View class={`h-full rounded-full ${GROW} ${{ red: "bg-destructive", yellow: "bg-warning", default: "bg-dot-ok" }[props.tone]}`} style={{ translate: [`${Math.min(100, Math.max(0, props.value * 100)) - 100}%`, 0] }} /></View>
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
