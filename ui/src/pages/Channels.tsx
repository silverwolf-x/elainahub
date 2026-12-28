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
const STATES = [{ value: "on", text: "已启用" }, { value: "off", text: "已停用" }, { value: "bad", text: "有问题" }];
const shown = () => channels().filter((one) => {
  const word = query().trim().toLowerCase();
  if (word && ![one.name, one.base_url, ...one.discovery.models, ...one.accounts.map((account) => account.label)].some((text) => text.toLowerCase().includes(word))) return false;
  if (face() && !protocolsOf(one).some((id) => id === face())) return false;
  return !state() || (state() === "bad" ? !!troubleOf(one) : one.enabled === (state() === "on"));
});
const usageOf = (channel: Channel) => today().channel.get(String(channel.id));
const rate = (channel: Channel) => { const now = usageOf(channel)?.usage; const all = now ? now.input + now.cache_read + now.cache_write : 0; return now && all ? now.cache_read / all : null; };
const seeRequests = (channel: Channel) => { go("requests"); setQuery({ channel: String(channel.id) }); };
const flip = (channel: Channel, on: boolean) => void save([{ channel: channel.id, name: "enabled", value: on }], `${on ? "已启用" : "已停用"} ${channel.name}`);

function Trouble(props: { channel: Channel }) {
  return <If when={troubleOf(props.channel)} else={<Label size="xs" tone="muted" text={host(props.channel.base_url) || "官方地址"} />}>{(one) => <StateMark icon={one().icon} tone={one().tone} text={one().text} tip={one().note || undefined} />}</If>;
}
/** 列表里的测试：图标就是结果，悬停看原话。 */
function Try(props: { channel: Channel }) {
  const got = () => tests()[`c${props.channel.id}`];
  return <IconButton icon={got() ? (got()!.ok ? "ok" : "bad") : "test"} tone={got() ? (got()!.ok ? "green" : "red") : undefined} busy={got() === null} label={got() ? `${got()!.ok ? "通了" : "没通"}：${got()!.text}。再测一次` : `测试 ${props.channel.name}`} onPress={() => test(`c${props.channel.id}`, props.channel, testable(props.channel))} />;
}
const table: Column<Channel>[] = [
  { key: "name", title: "渠道", width: 200, grow: 4, text: (row) => row.name,
    cell: (row) => <View class={`max-w-full min-w-0 flex-row items-center gap-2 ${row().enabled ? "" : "opacity-50"}`}><Brand name={brandOf(row())} /><Label strong text={row().name} tip={row().name} /></View>,
    second: (row) => <View class={`w-full min-w-0 flex-row items-center pl-6.5 ${row().enabled ? "" : "opacity-50"}`}><Trouble channel={row()} /></View> },
  { key: "face", title: "接口", width: 288, text: (row) => protocolsOf(row).join("、"), cell: (row) => <View class="-ml-1.75"><Protocols list={protocolsOf(row())} /></View>,
    second: (row) => <Label size="xs" tone="muted" text={row().discovery.models.length ? `${row().discovery.models.length} 个模型` : "还没读到模型"} /> },
  { key: "accounts", title: "账号", width: 72, align: "end", text: (row) => `${usable(row).length} / ${row.accounts.length}`,
    cell: (row) => <Label tone={!usable(row()).length ? "red" : usable(row()).length < row().accounts.length ? "yellow" : "default"} text={`${usable(row()).length} / ${row().accounts.length}`} tip="能用的 / 全部" /> },
  { key: "left", title: "余额", width: 96, align: "end", text: (row) => String(leftOf(row)?.left ?? ""), cell: (row) => <Left balance={leftOf(row())} />,
    second: (row) => <Label size="xs" tone="muted" text={row().accounts.some((one) => one.windows.length) ? "看额度" : ""} /> },
  { key: "cost", title: "今天花费", width: 92, align: "end", text: (row) => String(usageOf(row)?.cost_usd ?? ""), press: seeRequests, hint: () => "看这个渠道的请求",
    cell: (row) => <Amount kind="money" digits={4} int={3} value={usageOf(row())?.cost_usd} />, second: (row) => <Label size="xs" tone="muted" text={usageOf(row()) ? `${T.count(usageOf(row())!.requests)} 次` : "没有请求"} /> },
  { key: "rate", title: "缓存率", width: 64, align: "end", text: (row) => String(rate(row) ?? ""), press: seeRequests, hint: () => "看这个渠道的请求",
    cell: (row) => <Amount kind="percent" digits={0} int={3} value={rate(row())} tone={rate(row()) == null ? "faint" : T.level.cache(rate(row())!)} /> },
  { key: "recent", title: "最近", width: 88, text: () => "", press: seeRequests, hint: () => "最近 12 次请求，右边最新", cell: (row) => <Dots recent={recentOf(row())} />,
    second: (row) => <Label size="xs" tone="muted" text={usageOf(row())?.errors ? `今天失败 ${usageOf(row())!.errors}` : ""} /> },
  { key: "do", title: "", width: 88, align: "end", text: () => "", cell: (row) => <View class="flex-row items-center gap-2"><Try channel={row()} /><Switch label={`启用 ${row().name}`} on={row().enabled} onChange={(on) => flip(row(), on)} /></View> },
];
function card(row: () => Channel) {
  return (
    <View class="gap-1.5">
      <View class="h-6.5 flex-row items-center gap-2"><Brand name={brandOf(row())} /><Label strong grow text={row().name} /><Try channel={row()} /><Switch label={`启用 ${row().name}`} on={row().enabled} onChange={(on) => flip(row(), on)} /></View>
      <View class="h-5 flex-row items-center gap-2"><View class="min-w-0 flex-1"><Trouble channel={row()} /></View><Label size="xs" tone="muted" text={`账号 ${usable(row()).length} / ${row().accounts.length}`} /></View>
      <View class="h-5 flex-row items-center gap-2"><View class="-ml-1.75 min-w-0 flex-1"><Protocols compact list={protocolsOf(row())} /></View><Dots recent={recentOf(row())} /></View>
      <View class="h-5 flex-row items-center gap-1.5"><Label size="xs" tone="muted" text="余额" /><Left balance={leftOf(row())} int={1} /><View class="flex-1" /><Label size="xs" tone="muted" text="今天" /><Amount kind="money" digits={4} value={usageOf(row())?.cost_usd} /></View>
    </View>
  );
}
function List() {
  const filtered = () => !!(query() || face() || state());
  const clear = () => { query.set(""); face.set(null); state.set(null); };
  return (
    <>
      <View class="flex-row flex-wrap items-center gap-2">
        <SearchField class={narrow() ? "w-full" : "w-60"} value={query()} placeholder="搜名称、地址、模型或账号" onChange={query.set} />
        <Select class={narrow() ? "w-[31%]" : "w-40"} filter clearable label="接口" value={face()} options={FACES} onChange={face.set} />
        <Select class={narrow() ? "w-[31%]" : "w-32"} filter clearable label="状态" value={state()} options={STATES} onChange={state.set} />
        <If when={!narrow()}><Label grow size="xs" tone="muted" text={filtered() ? `显示 ${shown().length} / ${channels().length}` : "几个渠道有同一个模型时，先用排在上面的。"} /></If>
      </View>
      <View class="min-h-0 flex-1 overflow-hidden rounded-lg border border-border bg-card">
        <DataTable label="渠道" twoLines rows={shown()} columns={table} card={card} onRow={(row) => go("channels", String(row.id))}
          empty={<If when={filtered()} else={<Empty icon="channels" title="还没有渠道" text="登录官方账号，或者填一个地址和密钥。"><Button text="添加渠道" icon="plus" variant="primary" onPress={() => go("channels", "new")} /></Empty>}><Empty title="没有符合条件的渠道"><Button text="清除筛选" onPress={clear} /></Empty></If>} />
      </View>
    </>
  );
}

export function ChannelsHead() {
  return <If when={place().at === "list"}><Button text="添加渠道" icon="plus" variant="primary" onPress={() => go("channels", "new")} /></If>;
}

export function Channels() {
  void load();
  cleanup(listen(hear));
  const one = () => { const now = place(); return "id" in now ? find(now.id) : undefined; };
  return (
    <If when={phase() === "ready"} else={<If when={phase() === "failed"} else={<Empty icon="spin" title="正在读取渠道" />}><Empty icon="warn" title="读不到渠道" text={problem()}><Button text="重试" icon="refresh" variant="primary" onPress={() => { phase.set("loading"); load().catch(complain); }} /></Empty></If>}>
      <If when={place().at === "list"}><List /></If>
      <If when={place().at === "new"}><Add /></If>
      <If when={place().at === "one" || place().at === "add"}>
        <If when={one()} else={<Empty icon="channels" title="没有这个渠道" text="可能已经删掉了。"><Button text="看全部渠道" onPress={() => go("channels")} /></Empty>}>
          {(channel) => <If when={place().at === "add"} else={<Detail channel={channel()} />}><Add target={channel()} /></If>}
        </If>
      </If>
      <AddOverlays />
    </If>
  );
}
