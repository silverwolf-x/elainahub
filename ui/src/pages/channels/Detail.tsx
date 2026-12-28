import { t } from "nsh/i18n";
import { signal, Scroll, View, windowSize } from "nsh";
import { type Account, accountAction, type Channel, deleteChannel, type Protocol, rediscover, say } from "../../api";
import { go, setQuery } from "../../shell/routes";
import * as T from "../../text";
import { KIND } from "../../text";
import { Amount, Brand, Button, Card, type Column, Confirm, DataTable, Dots, EditField, Empty, Field, IconButton, Label, Pill, ProtocolPill, SearchField, StateMark, statColumns, Stats, type StatItem, Switch, Tap, TextField, toast } from "../../ui";
import { AccountDrawer, opened } from "./Account";
import { PluginViews } from "../plugins/Views";
import { brandOf, host, Left, leftOf, Multiplier, nameOf, Outcome, protocolsOf, stateOf, troubleOf, usable, Window } from "./cells";
import { busy, channels, load, move, run, save, test, tests, today, loginOnly } from "./state";
import { Overrides } from "./Overrides";
import { FullTest, fullTest, tested, testing, TestResult } from "./Test";

const narrow = () => windowSize().width < 760;
const FACES: Protocol[] = ["chat", "responses", "messages", "gemini"];
const LIMIT = 60;
const costOf = (account: Account) => today().account.get(String(account.id));

const table = (channel: () => Channel): Column<Account>[] => [
  { key: "name", get title() { return t("common.name"); }, width: 180, grow: 3, text: nameOf, cell: (row) => <Label strong tone={row().enabled ? "default" : "muted"} text={nameOf(row())} />,
    second: (row) => <Label size="xs" tone="muted" text={[KIND[row().kind], row().plan, row().key_tail && `…${row().key_tail}`, row().note].filter(Boolean).join(" · ")} /> },
  { key: "state", get title() { return t("common.status"); }, width: 132, grow: 1, text: (row) => stateOf(row).text, cell: (row) => <StateMark icon={stateOf(row()).icon} tone={stateOf(row()).tone} text={stateOf(row()).text} tip={stateOf(row()).note || undefined} />,
    second: (row) => <Label size="xs" tone="muted" text={stateOf(row()).note} /> },
  { key: "priority", get title() { return t("common.priority"); }, width: 64, align: "end", text: (row) => String(row.priority), cell: (row) => <Label text={String(row().priority)} tip={t("channels.priority_help")} /> },
  { key: "quota", get title() { return t("channels.quota_balance"); }, width: 196, grow: 1, text: () => "",
    cell: (row) => <If when={row().windows[0]} else={<Left balance={row().balance} int={1} />}>{(one) => <Window one={one()} />}</If>,
    second: (row) => <If when={row().windows[1]} else={<Label size="xs" tone="muted" text={say(row().usage_error) || (row().balance?.checked_ms ? t("channels.checked_at", { ago: T.ago(row().balance!.checked_ms) }) : "")} />}>{(one) => <Window one={one()} />}</If> },
  { key: "rate", get title() { return t("channels.multiplier"); }, width: 96, text: (row) => String(row.balance?.rate ?? ""), cell: (row) => <Multiplier balance={row().balance} />,
    second: (row) => <Label size="xs" tone="muted" text={say(row().balance?.rate_why)} tip={say(row().balance?.rate_why) || undefined} /> },
  { key: "recent", get title() { return t("channels.recent"); }, width: 88, text: () => "", cell: (row) => <Dots recent={row().recent} />, second: (row) => <Label size="xs" tone="muted" text={row().inflight ? t("channels.inflight", { n: row().inflight }) : ""} /> },
  { key: "cost", get title() { return t("channels.cost_today"); }, width: 92, align: "end", text: (row) => String(costOf(row)?.cost_usd ?? ""), press: (row) => { go("requests"); setQuery({ account: String(row.id) }); }, hint: () => t("channels.see_account_requests"),
    cell: (row) => <Amount kind="money" digits={4} int={3} value={costOf(row())?.cost_usd} />, second: (row) => <Label size="xs" tone="muted" text={costOf(row()) ? t("channels.times_n", { n: T.count(costOf(row())!.requests) }) : t("channels.no_requests")} /> },
  { key: "do", title: "", width: 88, align: "end", text: () => "", cell: (row) => <Doing channel={channel()} account={row()} /> },
];
function Doing(props: { channel: Channel; account: Account }) {
  const key = () => `a${props.account.id}`;
  return (
    <View class="flex-row items-center gap-2">
      <If when={props.account.kind !== "client_login"}><IconButton icon="test" busy={testing(key())} label={`${t("channels.test_name", { name: nameOf(props.account) })} · ${t("channels.fp_tip")}`} onPress={() => void fullTest(props.channel, props.account)} /></If>
      <Switch label={t("common.enable_name", { name: nameOf(props.account) })} on={props.account.enabled} onChange={(on) => void save([{ channel: props.channel.id, account: props.account.id, name: "enabled", value: on }], t(on ? "channels.enabled_name" : "channels.disabled_name", { name: nameOf(props.account) }))} />
    </View>
  );
}
const card = (channel: () => Channel) => (row: () => Account) => (
  <View class="gap-1.5">
    <View class="h-6.5 flex-row items-center gap-2"><Label strong grow text={nameOf(row())} /><Doing channel={channel()} account={row()} /></View>
    <View class="h-5 flex-row items-center gap-2"><StateMark icon={stateOf(row()).icon} tone={stateOf(row()).tone} text={stateOf(row()).text} /><Label size="xs" tone="muted" grow text={[KIND[row().kind], row().plan].filter(Boolean).join(" · ")} /><Dots recent={row().recent} /></View>
    <If when={row().windows.length} else={<View class="h-5 flex-row items-center gap-1.5"><Label size="xs" tone="muted" text={t("common.balance")} /><Left balance={row().balance} int={1} /><Label size="xs" tone="muted" text={t("channels.multiplier")} /><Multiplier balance={row().balance} /></View>}><Each of={row().windows.slice(0, 2)} key={(one) => one.label}>{(one) => <Window one={one()} />}</Each></If>
  </View>
);

function numbers(channel: Channel): StatItem[] {
  const now = today().channel.get(String(channel.id));
  const input = now ? now.usage.input + now.usage.cache_read + now.usage.cache_write : 0;
  const rate = now && input ? now.usage.cache_read / input : null;
  const left = leftOf(channel);
  return [
    { key: "count", get label() { return t("channels.requests_today"); }, icon: "requests", value: now ? T.count(now.requests) : "0", note: <Label size="xs" tone={now?.errors ? "red" : "muted"} text={now?.errors ? t("common.failed_n", { n: now.errors }) : t("common.no_failures")} /> },
    { key: "cost", get label() { return t("channels.cost_today"); }, icon: "cost", value: now?.cost_usd == null ? "–" : T.money(now.cost_usd), note: now?.unpriced ? <Tap label={t("common.see_unpriced")} onPress={() => { go("requests"); setQuery({ channel: String(channel.id), unpriced: "1" }); }}><Pill text={t("common.unpriced_n", { n: now.unpriced })} tone="yellow" /></Tap> : <Label size="xs" tone="muted" text={t("common.list_price")} /> },
    { key: "rate", get label() { return t("common.cache_rate"); }, icon: "cache", value: rate == null ? "–" : T.percent(rate, 1), tone: rate == null ? "faint" : T.level.cache(rate) },
    { key: "first", get label() { return t("common.ttft"); }, icon: "firstToken", value: now?.ttft_ms == null ? "–" : T.duration(now.ttft_ms), tone: now?.ttft_ms == null ? "faint" : T.level.first(now.ttft_ms) },
    { key: "left", get label() { return t("common.balance"); }, icon: "balance", value: left?.unlimited ? t("channels.unlimited") : left?.left == null ? "–" : left.currency === "USD" ? T.money(left.left) : `${left.currency === "CNY" ? "¥" : left.currency + " "}${left.left.toFixed(2)}`, tone: left?.low ? "yellow" : undefined, note: <Label size="xs" tone="muted" text={left?.error ? t("channels.unknown") : left?.checked_ms ? t("channels.checked_at", { ago: T.ago(left.checked_ms) }) : t("channels.not_given")} /> },
    { key: "ok", get label() { return t("channels.usable_accounts"); }, icon: "account", value: `${usable(channel).length} / ${channel.accounts.length}`, tone: usable(channel).length ? undefined : "red" },
  ];
}

function Head(props: { channel: Channel; onDelete: () => void }) {
  const place = () => channels().findIndex((one) => one.id === props.channel.id);
  return (
    <View class="flex-row flex-wrap items-center gap-2">
      <IconButton icon="back" size="md" label={t("channels.back_list")} onPress={() => go("channels")} />
      <Brand name={brandOf(props.channel)} size="lg" />
      <View class="min-w-40 flex-1"><Label size="base" strong text={props.channel.name} tip={props.channel.name} />
        <If when={troubleOf(props.channel)} else={<Label size="xs" tone="muted" text={host(props.channel.base_url) || t("channels.official_url")} />}>{(one) => <View class="flex-row items-center gap-2"><StateMark icon={one().icon} tone={one().tone} text={one().text} /><Label size="xs" tone="muted" text={one().note} /></View>}</If></View>
      <Label size="xs" tone="muted" text={t("channels.position", { n: place() + 1, total: channels().length })} tip={t("channels.position_hint")} />
      <View class="flex-row"><IconButton icon="up" size="md" label={t("channels.move_up")} disabled={place() === 0} onPress={() => move(props.channel.id, -1)} /><IconButton icon="down" size="md" label={t("channels.move_down")} disabled={place() === channels().length - 1} onPress={() => move(props.channel.id, 1)} /></View>
      <FullTest channel={props.channel} />
      <Button text={t("common.delete")} icon="trash" variant="danger" onPress={props.onDelete} />
      <Switch label={t("common.enable_name", { name: props.channel.name })} on={props.channel.enabled} onChange={(on) => void save([{ channel: props.channel.id, name: "enabled", value: on }], t(on ? "channels.enabled_name" : "channels.disabled_name", { name: props.channel.name }))} />
    </View>
  );
}
function Accounts(props: { channel: Channel }) {
  const refresh = () => run("quota", async () => {
    const got = await Promise.allSettled(props.channel.accounts.filter((one) => one.enabled && one.kind !== "client_login").map((one) => accountAction(one.id, one.kind === "api_key" ? "balance" : "usage")));
    await load();
    const bad = got.filter((one) => one.status === "rejected");
    toast(bad.length ? { text: t("channels.refresh_failed", { n: bad.length, why: (bad[0] as PromiseRejectedResult).reason?.message }), tone: "red" } : t("channels.refreshed"));
  });
  const columns = table(() => props.channel);
  return (
    <Card flush title={t("channels.accounts_title", { n: props.channel.accounts.length })} icon="account" actions={<><Button size="sm" variant="ghost" icon="refresh" text={t("channels.check_quota")} busy={busy().quota} disabled={!props.channel.accounts.length} onPress={refresh} /><Button size="sm" icon="plus" text={t("channels.add_account")} onPress={() => go("channels", String(props.channel.id), "add")} /></>}>
      <If when={props.channel.accounts.length} else={<Empty icon="key" title={t("common.no_accounts")} text={t("channels.add_one")} />}>
        <DataTable fit={8} label={t("common.account")} twoLines rows={props.channel.accounts} columns={columns} card={card(() => props.channel)} onRow={(row) => opened.set(row.id)} />
      </If>
      <Each of={props.channel.accounts.filter((one) => testing(`a${one.id}`) || tested(`a${one.id}`))} key={(one) => one.id}>{(one) => <View class="gap-1 border-t border-line px-4 py-2.5"><Label size="xs" tone="muted" text={nameOf(one())} /><TestResult id={`a${one().id}`} /></View>}</Each>
    </Card>
  );
}
function Faces(props: { channel: Channel; class: string }) {
  const at = (id: Protocol) => props.channel.discovery.endpoints.find((one) => one.protocol === id);
  const set = async (id: Protocol, prefix: string) => { if (await save([{ channel: props.channel.id, name: `endpoints/${id}`, value: prefix || null }], prefix ? t("channels.url_saved") : t("channels.url_auto"), false)) await load(); };
  const look = (id: Protocol) => { const one = at(id); return one?.manual ? { get text() { return t("channels.manual"); }, icon: "edit" as const, tone: "blue" as const } : one?.status === "yes" ? { get text() { return t("channels.usable"); }, icon: "ok" as const, tone: "green" as const } : one?.status === "no" ? { get text() { return t("channels.none"); }, icon: "cancel" as const, tone: "faint" as const } : login() ? { get text() { return t("channels.none"); }, icon: "cancel" as const, tone: "faint" as const } : { get text() { return t("channels.undetected"); }, icon: "info" as const, tone: "muted" as const }; };
  const login = () => loginOnly(props.channel);
  // 卡片并排后不到一半宽，地址要单独占一行；只读的长地址什么宽度都单独占一行。
  const stacked = () => login() || windowSize().width < 1100;
  // 客户端登录只在客户端请求时能用，网关自己发不了检测请求。
  const can = () => props.channel.accounts.some((one) => one.enabled && one.kind !== "client_login");
  const detect = () => run("rediscover", async () => {
    const hidden = login();
    const after = await rediscover(props.channel.id);
    await load();
    if (!hidden) return void toast(t("channels.detected"));
    const check = [...after.hidden].sort((a, b) => b.checked_at_ms - a.checked_at_ms)[0];
    toast(!check || check.error ? { text: t("channels.hidden_failed", { why: say(check?.error) }), tone: "red" } : t("channels.hidden_done"));
  });
  return (
    <Card title={t("common.api")} icon="login" class={props.class} actions={<If when={can()}><Button size="sm" variant="ghost" icon="refresh" text={login() ? t("channels.hidden_only_run") : t("channels.rediscover")} busy={busy().rediscover} tip={login() ? t("channels.hidden_only_tip") : t("channels.rediscover_tip")} onPress={detect} /></If>}>
      <Each of={FACES} key={(id) => id}>{(id) => (
        <View class={stacked() ? "gap-1" : "flex-row items-center gap-2"}>
          <View class="flex-row items-center gap-2"><View class="w-32"><ProtocolPill protocol={id()} /></View>
          <View class="w-20"><StateMark icon={look(id()).icon} tone={look(id()).tone} text={look(id()).text} tip={say(at(id())?.reason) || undefined} /></View></View>
          <If when={!login()} else={<If when={at(id())?.status === "yes"}><Label mono wrap text={at(id())?.prefix ?? ""} /></If>}><View class={stacked() ? "flex-row items-center gap-2" : "min-w-0 flex-1 flex-row items-center gap-2"}>
            <EditField mono class="flex-1" label={t("channels.url_of", { protocol: id() })} value={at(id())?.manual || at(id())?.status === "yes" ? at(id())!.prefix : ""} placeholder={t("channels.write_url")} onSave={(value) => set(id(), value)} />
            <View class={at(id())?.manual ? "" : "opacity-0"}><IconButton icon="undo" label={t("channels.revert_auto")} disabled={!at(id())?.manual} onPress={() => set(id(), "")} /></View>
          </View></If>
        </View>
      )}</Each>
      <Label size="xs" tone="muted" wrap text={[props.channel.discovery.latency_ms != null && t("channels.latency_full", { time: T.duration(props.channel.discovery.latency_ms) }), props.channel.discovery.checked_at_ms > 0 && t("channels.detected_at", { ago: T.ago(props.channel.discovery.checked_at_ms) })].filter(Boolean).join(" · ") || (login() ? t("channels.login_face") : t("channels.never_detected"))} />
    </Card>
  );
}
function Models(props: { channel: Channel; class: string }) {
  const word = signal("");
  const all = signal(false);
  const list = () => props.channel.discovery.models.filter((one) => one.toLowerCase().includes(word().toLowerCase()));
  const key = (model: string) => `m${props.channel.id}/${model}`;
  const keyed = () => props.channel.accounts.find((one) => one.enabled && one.kind !== "client_login");
  return (
    <Card title={t("channels.models_title", { n: props.channel.discovery.models.length })} icon="models" class={props.class} actions={<SearchField class={windowSize().width < 1100 ? "w-32" : "w-40"} label={t("channels.find_model")} placeholder={t("channels.find_model")} value={word()} onChange={word.set} />}>
      <If when={list().length} else={<Label tone="muted" text={props.channel.discovery.models.length ? t("common.no_match") : t("channels.not_read")} />}>
        <If when={keyed()}><Label size="xs" tone="muted" wrap text={keyed()!.kind === "api_key" ? t("channels.click_test") : t("channels.click_test_login")} /></If>
        <View class="flex-row flex-wrap gap-1.5"><Each of={all() ? list() : list().slice(0, LIMIT)} key={(one) => one}>{(one) => <Button size="sm" text={one()} disabled={!keyed()} busy={tests()[key(one())] === null} icon={tests()[key(one())] ? (tests()[key(one())]!.ok ? "ok" : "bad") : undefined} onPress={() => test(key(one()), props.channel, keyed(), one())} />}</Each>
          <If when={!all() && list().length > LIMIT}><Button size="sm" variant="ghost" text={t("channels.more_n", { n: list().length - LIMIT })} onPress={() => all.set(true)} /></If></View>
        <Each of={list().filter((one) => tests()[key(one)])} key={(one) => one}>{(one) => <View class="gap-1"><Label size="xs" tone="muted" text={one()} /><Outcome result={tests()[key(one())]} /></View>}</Each>
      </If>
    </Card>
  );
}
function Settings(props: { channel: Channel; class: string }) {
  const set = (name: string, value: unknown, text: string) => save([{ channel: props.channel.id, name, value }], text);
  const wide = () => (narrow() ? "w-44" : "w-72");
  return (
    <Card title={t("channels.how")} icon="settings" class={props.class}>
      <Overrides channel={props.channel} />
      <If when={protocolsOf(props.channel).includes("responses")}><Field row label={t("channels.websocket")} help={t("channels.websocket_help")}><Switch label={t("channels.websocket")} on={props.channel.websocket} onChange={(on) => void set("websocket", on, t("common.saved"))} /></Field></If>
      <Field row label={t("common.name")}><EditField required class={wide()} label={t("common.name")} value={props.channel.name} onSave={(value) => void set("name", value, t("channels.name_saved"))} /></Field>
      <Field row label={t("channels.url")} help={t("channels.url_help_edit")}><EditField mono class={wide()} label={t("channels.url")} value={props.channel.base_url} onSave={(value) => void set("base_url", value, t("channels.url_redetect"))} /></Field>
      <Field row label={t("channels.proxy")} help={t("channels.proxy_help_global")}><EditField mono class={wide()} label={t("channels.proxy")} placeholder={t("channels.proxy_global")} value={props.channel.proxy} onSave={(value) => void set("proxy", value, t("channels.proxy_saved"))} /></Field>
      <Field row label={t("channels.private")} help={t("channels.private_help")}><Switch label={t("channels.private")} on={props.channel.allow_private} onChange={(on) => void set("allow_private", on, on ? t("channels.private_on") : t("channels.private_off"))} /></Field>
    </Card>
  );
}
/** 别名：客户端用左边的名字请求，发给上游的是右边的。整张表一起存，名字里可以有斜杠。 */
function Aliases(props: { channel: Channel }) {
  const from = signal("");
  const to = signal("");
  const put = (next: Record<string, string>, text: string) => save([{ channel: props.channel.id, name: "aliases", value: next }], text);
  const add = async () => { if (await put({ ...props.channel.aliases, [from().trim()]: to().trim() }, t("channels.alias_added"))) { from.set(""); to.set(""); } };
  return (
    <Card title={t("channels.aliases", { n: Object.keys(props.channel.aliases).length })} icon="models">
      <Each of={Object.entries(props.channel.aliases)} key={(one) => one[0]}>{(one) => (
        <View class="flex-row items-center gap-2"><Label grow text={one()[0]} tip={one()[0]} /><Label tone="muted" text="→" /><Label grow text={one()[1]} tip={one()[1]} />
          <IconButton icon="trash" label={t("channels.alias_remove", { name: one()[0] })} onPress={() => void put(Object.fromEntries(Object.entries(props.channel.aliases).filter(([name]) => name !== one()[0])), t("channels.alias_removed"))} /></View>
      )}</Each>
      <View class="flex-row items-center gap-2"><TextField mono class="min-w-0 flex-1" label={t("channels.alias_from")} placeholder={t("channels.alias_from")} value={from()} onChange={from.set} /><TextField mono class="min-w-0 flex-1" label={t("channels.alias_to")} placeholder={t("channels.alias_to")} value={to()} onChange={to.set} /><Button text={t("channels.alias_add")} icon="plus" disabled={!from().trim() || !to().trim()} onPress={add} /></View>
    </Card>
  );
}
function Hidden(props: { channel: Channel; class: string }) {
  return (
    <Card title={t("channels.hidden_title")} icon="hidden" class={props.class} actions={<If when={props.channel.accounts.some((one) => one.enabled && one.kind !== "client_login")}><Button size="sm" variant="ghost" icon="test" text={t("channels.hidden_run")} busy={busy().hidden} tip={t("channels.hidden_tip")} onPress={() => run("hidden", async () => { await rediscover(props.channel.id, true); await load(); })} /></If>}>
      <If when={props.channel.hidden.length} else={<Label tone="muted" wrap text={t("channels.hidden_empty")} />}>
        <Each of={props.channel.hidden} key={(one) => `${one.account}/${one.model}`}>{(one) => (
          <View class="gap-0.5"><View class="flex-row items-center gap-2"><StateMark icon={one().verdict === "signal" ? "warn" : one().verdict === "no_evidence" ? "ok" : "info"} tone={one().verdict === "signal" ? "yellow" : one().verdict === "no_evidence" ? "green" : "muted"} text={one().tokens == null ? t("channels.cant_tell") : t("channels.hi_counted", { n: T.count(one().tokens!) })} /><Label size="xs" tone="muted" grow text={one().model} /></View>
            <Label size="xs" tone="muted" wrap text={[say(one().say), one().checked_at_ms > 0 && t("channels.tested_at", { ago: T.ago(one().checked_at_ms) }), one().error && t("channels.test_failed", { why: say(one().error) })].filter(Boolean).join(" · ")} /></View>
        )}</Each>
      </If>
    </Card>
  );
}

export function Detail(props: { channel: Channel }) {
  const asking = signal(false);
  const half = () => (narrow() ? "w-full" : "min-w-0 flex-1");
  const row = () => (narrow() ? "gap-3" : "flex-row gap-3");
  const remove = async () => {
    const { id, name } = props.channel;
    if (await run("delete", () => deleteChannel(id))) { asking.set(false); go("channels"); await load(); toast(t("channels.deleted", { name: name })); }
  };
  return (
    <>
      <Head channel={props.channel} onDelete={() => asking.set(true)} />
      <TestResult id={`c${props.channel.id}`} />
      <Scroll class="min-h-0 flex-1" contentClass="gap-3 pb-6">
        <Stats columns={statColumns()} items={numbers(props.channel)} />
        <If when={leftOf(props.channel)?.error}>{(why) => <Label size="xs" tone="muted" wrap text={t("channels.balance_failed", { why: say(why()) })} />}</If>
        <Accounts channel={props.channel} />
        <View class={row()}><Faces class={half()} channel={props.channel} /><Models class={half()} channel={props.channel} /></View>
        <Aliases channel={props.channel} />
        <PluginViews slot="channel" subject={props.channel.id} card />
        {/* 设置项左右排，半张卡在 1100 以下会把说明挤成一窄条。 */}
        <View class={windowSize().width < 1100 ? "gap-3" : "flex-row gap-3"}><Settings class={windowSize().width < 1100 ? "w-full" : "min-w-0 flex-1"} channel={props.channel} /><Hidden class={windowSize().width < 1100 ? "w-full" : "min-w-0 flex-1"} channel={props.channel} /></View>
      </Scroll>
      <AccountDrawer channel={props.channel} />
      <Confirm open={asking()} onClose={() => asking.set(false)} danger busy={busy().delete} title={t("channels.delete_name", { name: props.channel.name })} action={t("common.delete")} text={t("channels.delete_text", { n: props.channel.accounts.length })} onConfirm={remove} />
    </>
  );
}
