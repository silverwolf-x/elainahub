import { t } from "nsh/i18n";
import { cleanup, effect, Scroll, signal, View, windowSize } from "nsh";
import { type Channel, listen, type Strategy } from "../api";
import { go } from "../shell/routes";
import * as T from "../text";
import { complain, Amount, Brand, Button, type Column, Confirm, DataTable, Dialog, Dots, Empty, Field, IconButton, Label, Pill, Protocols, SearchField, Select, SelectBar, StateMark, Switch, Tap, TextField } from "../ui";
import { brandOf, host, Left, leftOf, protocolsOf, troubleOf, STRATEGY, usable } from "./channels/cells";
import { Add, AddOverlays } from "./channels/Add";
import { Detail } from "./channels/Detail";
import { busy, channels, type Edit, find, hear, load, loadToday, place, phase, problem, recentOf, removeAll, run, save, test, testable, testAll, tests, today } from "./channels/state";
import { setQuery } from "../shell/routes";

const narrow = () => windowSize().width < 760;
const query = signal("");
const face = signal<string | null>(null);
const state = signal<string | null>(null);
const FACES = [{ value: "chat", text: "Chat Completions" }, { value: "responses", text: "Responses" }, { value: "messages", text: "Messages" }, { value: "gemini", text: "Gemini" }];
const STATES = [{ value: "on", get text() { return t("common.enabled"); } }, { value: "off", get text() { return t("common.disabled"); } }, { value: "bad", get text() { return t("channels.trouble"); } }];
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
  return <If when={troubleOf(props.channel)} else={<Label size="xs" tone="muted" text={host(props.channel.base_url) || t("channels.official_url")} tip={host(props.channel.base_url) || t("channels.official_url")} />}>{(one) => <StateMark icon={one().icon} tone={one().tone} text={one().text} tip={one().note || undefined} />}</If>;
}
/** 列表里的测试：图标就是结果，悬停看原话。 */
function Try(props: { channel: Channel }) {
  const got = () => tests()[`c${props.channel.id}`];
  return <IconButton icon={got() ? (got()!.ok ? "ok" : "bad") : "test"} tone={got() ? (got()!.ok ? "green" : "red") : undefined} busy={got() === null} label={got() ? t(got()!.ok ? "channels.works_again" : "channels.broken_again", { text: got()!.text }) : t("channels.test_name", { name: props.channel.name })} onPress={() => test(`c${props.channel.id}`, props.channel, testable(props.channel))} />;
}
const table: Column<Channel>[] = [
  { key: "name", get title() { return t("common.channel"); }, width: 180, grow: 4, text: (row) => row.name,
    cell: (row) => <View class={`max-w-full min-w-0 flex-row items-center gap-2 ${row().enabled ? "" : "opacity-50"}`}><Brand name={brandOf(row())} /><Label strong text={row().name} tip={row().name} /></View>,
    second: (row) => <View class={`w-full min-w-0 flex-row items-center pl-6.5 ${row().enabled ? "" : "opacity-50"}`}><Trouble channel={row()} /></View> },
  { key: "face", get title() { return t("common.api"); }, width: 280, text: (row) => protocolsOf(row).join(", "), cell: (row) => <View class="-ml-1.75"><Protocols list={protocolsOf(row())} /></View>,
    second: (row) => <Label size="xs" tone="muted" text={row().discovery.models.length ? t("channels.models_n", { n: row().discovery.models.length }) : t("channels.no_models")} /> },
  { key: "accounts", get title() { return t("channels.accounts"); }, width: 72, align: "end", text: (row) => `${usable(row).length} / ${row.accounts.length}`,
    cell: (row) => <Label tone={!usable(row()).length ? "red" : usable(row()).length < row().accounts.length ? "yellow" : "default"} text={`${usable(row()).length} / ${row().accounts.length}`} tip={t("channels.usable_all")} /> },
  { key: "left", get title() { return t("common.balance"); }, width: 96, align: "end", text: (row) => String(leftOf(row)?.left ?? ""), cell: (row) => <Left balance={leftOf(row())} />,
    second: (row) => <Label size="xs" tone="muted" text={row().accounts.some((one) => one.windows.length) ? t("channels.see_quota") : ""} /> },
  { key: "cost", get title() { return t("channels.cost_today"); }, width: 92, align: "end", text: (row) => String(usageOf(row)?.cost_usd ?? ""), press: seeRequests, hint: () => t("channels.see_requests"),
    cell: (row) => <Amount kind="money" digits={4} int={3} value={usageOf(row())?.cost_usd} />, second: (row) => <Label size="xs" tone="muted" text={usageOf(row()) ? t("channels.times_n", { n: T.count(usageOf(row())!.requests) }) : t("channels.no_requests")} /> },
  { key: "rate", get title() { return t("common.cache_rate"); }, width: 96, align: "end", text: (row) => String(rate(row) ?? ""), press: seeRequests, hint: () => t("channels.see_requests"),
    cell: (row) => <Amount kind="percent" digits={0} int={3} value={rate(row())} tone={rate(row()) == null ? "faint" : T.level.cache(rate(row())!)} /> },
  { key: "recent", get title() { return t("channels.recent"); }, width: 88, text: () => "", press: seeRequests, hint: () => t("channels.recent_hint"), cell: (row) => <Dots recent={recentOf(row())} />,
    second: (row) => <Label size="xs" tone="muted" text={usageOf(row())?.errors ? t("channels.failed_today", { n: usageOf(row())!.errors }) : ""} /> },
  { key: "do", title: "", width: 88, align: "end", text: () => "", cell: (row) => <View class="flex-row items-center gap-2"><Try channel={row()} /><Switch label={t("common.enable_name", { name: row().name })} on={row().enabled} onChange={(on) => flip(row(), on)} /></View> },
];
function card(row: () => Channel) {
  return (
    <View class="gap-1.5">
      <View class="h-6.5 flex-row items-center gap-2"><Brand name={brandOf(row())} /><Label strong grow text={row().name} /><Try channel={row()} /><Switch label={t("common.enable_name", { name: row().name })} on={row().enabled} onChange={(on) => flip(row(), on)} /></View>
      <View class="h-5 flex-row items-center gap-2"><View class="min-w-0 flex-1"><Trouble channel={row()} /></View><Label size="xs" tone="muted" text={t("channels.accounts_of", { usable: usable(row()).length, total: row().accounts.length })} /></View>
      <View class="h-5 flex-row items-center gap-2"><View class="-ml-1.75 min-w-0 flex-1"><Protocols compact list={protocolsOf(row())} /></View><Dots recent={recentOf(row())} /></View>
      <View class="h-5 flex-row items-center gap-1.5"><Label size="xs" tone="muted" text={t("common.balance")} /><Left balance={leftOf(row())} int={1} /><View class="flex-1" /><Label size="xs" tone="muted" text={t("common.today")} /><Amount kind="money" digits={4} value={usageOf(row())?.cost_usd} /></View>
    </View>
  );
}
const picked = signal<number[]>([]);
const chosen = () => { const ids = new Set(picked()); return channels().filter((one) => ids.has(one.id)); };
/** 所有选中的渠道一次 PATCH，只写这一项。 */
const setAll = (name: string, value: unknown, text: string) => void save(chosen().map((one) => ({ channel: one.id, name, value })), text);

function Batch() {
  const asking = signal(false);
  const editing = signal<"proxy" | "priority" | null>(null);
  const draft = signal("");
  const n = () => picked().length;
  const changed = () => t("channels.batch_saved", { n: n() });
  const ask = (what: "proxy" | "priority") => { draft.set(""); editing.set(what); };
  const valid = () => editing() === "proxy" || /^\d+$/.test(draft().trim());
  const apply = () => {
    if (!valid()) return;
    if (editing() === "proxy") setAll("proxy", draft().trim(), changed());
    else {
      const edits: Edit[] = chosen().flatMap((one) => one.accounts.map((account) => ({ channel: one.id, account: account.id, name: "priority", value: Number(draft().trim()) })));
      if (edits.length) void save(edits, changed());
    }
    editing.set(null);
  };
  const remove = async () => { if (await run("delete", () => removeAll(chosen()))) asking.set(false); };
  const title = () => (editing() === "priority" ? t("common.priority") : t("channels.proxy"));
  return (
    <>
      <Scroll horizontal class="absolute inset-0 bg-background" contentClass="min-h-full flex-row items-center gap-2">
        <SelectBar n={n()} onClear={() => picked.set([])}>
          <Button size="sm" icon="check" text={t("common.enable")} onPress={() => setAll("enabled", true, changed())} />
          <Button size="sm" icon="pause" text={t("common.disable")} onPress={() => setAll("enabled", false, changed())} />
          <Select class="w-44" label={t("channels.pick")} value={null} options={STRATEGY.map((one) => ({ value: one.value, text: one.text }))} onChange={(value) => { if (value) setAll("strategy", value as Strategy, changed()); }} />
          <Select class="w-44" label={t("channels.sticky")} value={null} options={[{ value: "on", text: t("common.enable") }, { value: "off", text: t("common.disable") }]} onChange={(value) => { if (value) setAll("sticky", value === "on", changed()); }} />
          <Button size="sm" icon="proxy" text={t("channels.proxy")} onPress={() => ask("proxy")} />
          <Button size="sm" icon="priority" text={t("common.priority")} onPress={() => ask("priority")} />
          <Button size="sm" icon="test" text={t("common.test")} busy={busy().test_many} onPress={() => void run("test_many", () => testAll(chosen()))} />
          <Button size="sm" icon="trash" text={t("common.delete")} onPress={() => asking.set(true)} />
        </SelectBar>
      </Scroll>
      <Dialog open={!!editing()} onClose={() => editing.set(null)} title={title()} footer={<><Button text={t("common.cancel")} onPress={() => editing.set(null)} /><Button text={t("channels.apply")} variant="primary" disabled={!valid()} onPress={apply} /></>}>
        <Field label={title()} help={editing() === "priority" ? t("channels.priority_help") : t("channels.proxy_help_global")}><TextField mono label={title()} number={editing() === "priority"} value={draft()} onChange={draft.set} onSubmit={apply} /></Field>
      </Dialog>
      <Confirm open={asking()} onClose={() => asking.set(false)} danger busy={busy().delete} title={t("channels.delete_n", { n: n() })} action={t("common.delete")} text={t("channels.delete_n_text", { n: chosen().reduce((sum, one) => sum + one.accounts.length, 0) })} onConfirm={remove} />
    </>
  );
}

function List() {
  // 筛掉了、删掉了的不再算选中。
  effect(() => {
    const seen = new Set(shown().map((one) => one.id));
    if (picked().some((id) => !seen.has(id))) picked.set(picked().filter((id) => seen.has(id)));
  });
  const filtered = () => !!(query() || face() || state());
  const clear = () => { query.set(""); face.set(null); state.set(null); };
  return (
    <>
      <View>
      <View class={`min-h-8 flex-row flex-wrap items-center gap-2 ${picked().length ? "invisible" : ""}`}>
        <SearchField class={narrow() ? "w-full" : "w-60"} value={query()} placeholder={t("channels.search")} onChange={query.set} />
        <Select class={narrow() ? "w-[31%]" : "w-40"} filter clearable label={t("common.api")} value={face()} options={FACES} onChange={face.set} />
        <Select class={narrow() ? "w-[31%]" : "w-32"} filter clearable label={t("common.status")} value={state()} options={STATES} onChange={state.set} />
        <If when={!narrow()}><View class="min-w-72 flex-1"><Label wrap size="xs" tone="muted" text={filtered() ? t("channels.showing", { shown: shown().length, total: channels().length }) : t("channels.order_hint")} /></View></If>
      </View>
      <If when={picked().length}><Batch /></If>
      </View>
      <View class="min-h-0 flex-1 overflow-hidden rounded-lg border border-border bg-card">
        <DataTable label={t("common.channel")} select={{ picked: picked(), onChange: picked.set, name: (row) => row.name }} twoLines rows={shown()} columns={table} card={card} onRow={(row) => go("channels", String(row.id))}
          empty={<If when={filtered()} else={<Empty icon="channels" title={t("channels.empty")} text={t("channels.empty_hint")}><Button text={t("channels.add")} icon="plus" variant="primary" onPress={() => go("channels", "new")} /></Empty>}><Empty title={t("channels.no_match")}><Button text={t("common.clear_filters")} onPress={clear} /></Empty></If>} />
      </View>
    </>
  );
}

export function ChannelsHead() {
  return <If when={place().at === "list"}><Button text={t("channels.add")} icon="plus" variant="primary" onPress={() => go("channels", "new")} /></If>;
}

export function Channels() {
  // 事件流早就开着时收不到 open，进页要自己取。
  void load();
  void loadToday();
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
