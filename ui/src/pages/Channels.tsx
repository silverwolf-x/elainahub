import { t } from "nsh/i18n";
import { cleanup, signal, View, windowSize } from "nsh";
import { type Channel, listen } from "../api";
import { go } from "../shell/routes";
import * as T from "../text";
import { Amount, Brand, Button, type Column, DataTable, Dots, Empty, IconButton, Label, Pill, Protocols, SearchField, Select, StateMark, Switch, Tap } from "../ui";
import { brandOf, host, Left, leftOf, protocolsOf, troubleOf, usable } from "./channels/cells";
import { Add, AddOverlays } from "./channels/Add";
import { Detail } from "./channels/Detail";
import { channels, complain, find, hear, load, place, phase, problem, recentOf, save, test, testable, tests, today } from "./channels/state";
import { setQuery } from "../shell/routes";

const narrow = () => windowSize().width < 760;
const query = signal("");
const face = signal<string | null>(null);
const state = signal<string | null>(null);
const FACES = [{ value: "chat", text: "Chat Completions" }, { value: "responses", text: "Responses" }, { value: "messages", text: "Messages" }, { value: "gemini", text: "Gemini" }];
const STATES = [{ value: "on", get text() { return t("channels.on"); } }, { value: "off", get text() { return t("channels.off"); } }, { value: "bad", get text() { return t("channels.trouble"); } }];
const shown = () => channels().filter((one) => {
  const word = query().trim().toLowerCase();
  if (word && ![one.name, one.base_url, ...one.discovery.models, ...one.accounts.map((account) => account.label)].some((text) => text.toLowerCase().includes(word))) return false;
  if (face() && !protocolsOf(one).some((id) => id === face())) return false;
  return !state() || (state() === "bad" ? !!troubleOf(one) : one.enabled === (state() === "on"));
});
const usageOf = (channel: Channel) => today().channel.get(String(channel.id));
const rate = (channel: Channel) => { const now = usageOf(channel)?.usage; const all = now ? now.input + now.cache_read + now.cache_write : 0; return now && all ? now.cache_read / all : null; };
const seeRequests = (channel: Channel) => { go("requests"); setQuery({ channel: String(channel.id) }); };
const flip = (channel: Channel, on: boolean) => void save([{ channel: channel.id, name: "enabled", value: on }], t(on ? "channels.enabled_name" : "channels.disabled_name", { name: channel.name }));

function Trouble(props: { channel: Channel }) {
  return <If when={troubleOf(props.channel)} else={<Label size="xs" tone="muted" text={host(props.channel.base_url) || t("channels.official_url")} />}>{(one) => <StateMark icon={one().icon} tone={one().tone} text={one().text} tip={one().note || undefined} />}</If>;
}
/** 列表里的测试：图标就是结果，悬停看原话。 */
function Try(props: { channel: Channel }) {
  const got = () => tests()[`c${props.channel.id}`];
  return <IconButton icon={got() ? (got()!.ok ? "ok" : "bad") : "test"} tone={got() ? (got()!.ok ? "green" : "red") : undefined} busy={got() === null} label={got() ? t(got()!.ok ? "channels.works_again" : "channels.broken_again", { text: got()!.text }) : t("channels.test_name", { name: props.channel.name })} onPress={() => test(`c${props.channel.id}`, props.channel, testable(props.channel))} />;
}
const table: Column<Channel>[] = [
  { key: "name", get title() { return t("channels.channel"); }, width: 200, grow: 4, text: (row) => row.name,
    cell: (row) => <View class={`max-w-full min-w-0 flex-row items-center gap-2 ${row().enabled ? "" : "opacity-50"}`}><Brand name={brandOf(row())} /><Label strong text={row().name} tip={row().name} /></View>,
    second: (row) => <View class={`w-full min-w-0 flex-row items-center pl-6.5 ${row().enabled ? "" : "opacity-50"}`}><Trouble channel={row()} /></View> },
  { key: "face", get title() { return t("channels.api"); }, width: 288, text: (row) => protocolsOf(row).join(", "), cell: (row) => <View class="-ml-1.75"><Protocols list={protocolsOf(row())} /></View>,
    second: (row) => <Label size="xs" tone="muted" text={row().discovery.models.length ? t("channels.models_n", { n: row().discovery.models.length }) : t("channels.no_models")} /> },
  { key: "accounts", get title() { return t("channels.accounts"); }, width: 72, align: "end", text: (row) => `${usable(row).length} / ${row.accounts.length}`,
    cell: (row) => <Label tone={!usable(row()).length ? "red" : usable(row()).length < row().accounts.length ? "yellow" : "default"} text={`${usable(row()).length} / ${row().accounts.length}`} tip={t("channels.usable_all")} /> },
  { key: "left", get title() { return t("channels.balance"); }, width: 96, align: "end", text: (row) => String(leftOf(row)?.left ?? ""), cell: (row) => <Left balance={leftOf(row())} />,
    second: (row) => <Label size="xs" tone="muted" text={row().accounts.some((one) => one.windows.length) ? t("channels.see_quota") : ""} /> },
  { key: "cost", get title() { return t("channels.cost_today"); }, width: 92, align: "end", text: (row) => String(usageOf(row)?.cost_usd ?? ""), press: seeRequests, hint: () => t("channels.see_requests"),
    cell: (row) => <Amount kind="money" digits={4} int={3} value={usageOf(row())?.cost_usd} />, second: (row) => <Label size="xs" tone="muted" text={usageOf(row()) ? t("channels.times_n", { n: T.count(usageOf(row())!.requests) }) : t("channels.no_requests")} /> },
  { key: "rate", get title() { return t("channels.cache_rate"); }, width: 64, align: "end", text: (row) => String(rate(row) ?? ""), press: seeRequests, hint: () => t("channels.see_requests"),
    cell: (row) => <Amount kind="percent" digits={0} int={3} value={rate(row())} tone={rate(row()) == null ? "faint" : T.level.cache(rate(row())!)} /> },
  { key: "recent", get title() { return t("channels.recent"); }, width: 88, text: () => "", press: seeRequests, hint: () => t("channels.recent_hint"), cell: (row) => <Dots recent={recentOf(row())} />,
    second: (row) => <Label size="xs" tone="muted" text={usageOf(row())?.errors ? t("channels.failed_today", { n: usageOf(row())!.errors }) : ""} /> },
  { key: "do", title: "", width: 88, align: "end", text: () => "", cell: (row) => <View class="flex-row items-center gap-2"><Try channel={row()} /><Switch label={t("channels.enable_name", { name: row().name })} on={row().enabled} onChange={(on) => flip(row(), on)} /></View> },
];
function card(row: () => Channel) {
  return (
    <View class="gap-1.5">
      <View class="h-6.5 flex-row items-center gap-2"><Brand name={brandOf(row())} /><Label strong grow text={row().name} /><Try channel={row()} /><Switch label={t("channels.enable_name", { name: row().name })} on={row().enabled} onChange={(on) => flip(row(), on)} /></View>
      <View class="h-5 flex-row items-center gap-2"><View class="min-w-0 flex-1"><Trouble channel={row()} /></View><Label size="xs" tone="muted" text={t("channels.accounts_of", { usable: usable(row()).length, total: row().accounts.length })} /></View>
      <View class="h-5 flex-row items-center gap-2"><View class="-ml-1.75 min-w-0 flex-1"><Protocols compact list={protocolsOf(row())} /></View><Dots recent={recentOf(row())} /></View>
      <View class="h-5 flex-row items-center gap-1.5"><Label size="xs" tone="muted" text={t("channels.balance")} /><Left balance={leftOf(row())} int={1} /><View class="flex-1" /><Label size="xs" tone="muted" text={t("channels.today")} /><Amount kind="money" digits={4} value={usageOf(row())?.cost_usd} /></View>
    </View>
  );
}
function List() {
  const filtered = () => !!(query() || face() || state());
  const clear = () => { query.set(""); face.set(null); state.set(null); };
  return (
    <>
      <View class="flex-row flex-wrap items-center gap-2">
        <SearchField class={narrow() ? "w-full" : "w-60"} value={query()} placeholder={t("channels.search")} onChange={query.set} />
        <Select class={narrow() ? "w-[31%]" : "w-40"} filter clearable label={t("channels.api")} value={face()} options={FACES} onChange={face.set} />
        <Select class={narrow() ? "w-[31%]" : "w-32"} filter clearable label={t("channels.state")} value={state()} options={STATES} onChange={state.set} />
        <If when={!narrow()}><Label grow size="xs" tone="muted" text={filtered() ? t("channels.showing", { shown: shown().length, total: channels().length }) : t("channels.order_hint")} /></If>
      </View>
      <View class="min-h-0 flex-1 overflow-hidden rounded-lg border border-border bg-card">
        <DataTable label={t("channels.channel")} twoLines rows={shown()} columns={table} card={card} onRow={(row) => go("channels", String(row.id))}
          empty={<If when={filtered()} else={<Empty icon="channels" title={t("channels.empty")} text={t("channels.empty_hint")}><Button text={t("channels.add")} icon="plus" variant="primary" onPress={() => go("channels", "new")} /></Empty>}><Empty title={t("channels.no_match")}><Button text={t("channels.clear")} onPress={clear} /></Empty></If>} />
      </View>
    </>
  );
}

export function ChannelsHead() {
  return <If when={place().at === "list"}><Button text={t("channels.add")} icon="plus" variant="primary" onPress={() => go("channels", "new")} /></If>;
}

export function Channels() {
  void load();
  cleanup(listen(hear));
  const one = () => { const now = place(); return "id" in now ? find(now.id) : undefined; };
  return (
    <If when={phase() === "ready"} else={<If when={phase() === "failed"} else={<Empty icon="spin" title={t("channels.loading")} />}><Empty icon="warn" title={t("channels.load_failed")} text={problem()}><Button text={t("common.retry")} icon="refresh" variant="primary" onPress={() => { phase.set("loading"); load().catch(complain); }} /></Empty></If>}>
      <If when={place().at === "list"}><List /></If>
      <If when={place().at === "new"}><Add /></If>
      <If when={place().at === "one" || place().at === "add"}>
        <If when={one()} else={<Empty icon="channels" title={t("channels.missing")} text={t("channels.maybe_deleted")}><Button text={t("channels.see_all")} onPress={() => go("channels")} /></Empty>}>
          {(channel) => <If when={place().at === "add"} else={<Detail channel={channel()} />}><Add target={channel()} /></If>}
        </If>
      </If>
      <AddOverlays />
    </If>
  );
}
