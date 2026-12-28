import { signal, Scroll, View, windowSize } from "nsh";
import { type Account, accountAction, type Channel, deleteChannel, type Protocol, rediscover, type Strategy } from "../../api";
import { go, setQuery } from "../../shell/routes";
import * as T from "../../text";
import { Amount, Brand, Button, Card, type Column, Confirm, DataTable, Dots, EditField, Empty, Field, IconButton, Label, Pill, ProtocolPill, SearchField, Segmented, StateMark, Stats, type StatItem, Switch, Tap, TextField, toast } from "../../ui";
import { AccountDrawer, opened } from "./Account";
import { brandOf, host, KIND, Left, leftOf, nameOf, Outcome, stateOf, STRATEGY, troubleOf, usable, Window } from "./cells";
import { busy, channels, load, move, run, save, test, testable, tests, today } from "./state";

const narrow = () => windowSize().width < 760;
const FACES: Protocol[] = ["chat", "responses", "messages", "gemini"];
const LIMIT = 60;
const costOf = (account: Account) => today().account.get(String(account.id));

const table = (channel: () => Channel): Column<Account>[] => [
  { key: "name", title: "名称", width: 180, grow: 3, text: nameOf, cell: (row) => <Label strong tone={row().enabled ? "default" : "muted"} text={nameOf(row())} />,
    second: (row) => <Label size="xs" tone="muted" text={[KIND[row().kind], row().plan, row().key_tail && `…${row().key_tail}`, row().note].filter(Boolean).join(" · ")} /> },
  { key: "state", title: "状态", width: 132, grow: 1, text: (row) => stateOf(row).text, cell: (row) => <StateMark icon={stateOf(row()).icon} tone={stateOf(row()).tone} text={stateOf(row()).text} tip={stateOf(row()).note || undefined} />,
    second: (row) => <Label size="xs" tone="muted" text={stateOf(row()).note} /> },
  { key: "priority", title: "优先级", width: 64, align: "end", text: (row) => String(row.priority), cell: (row) => <Label tone={channel().strategy === "priority" ? "default" : "faint"} text={String(row().priority)} tip={channel().strategy === "priority" ? "数字小的先用" : "选“按优先级”时才看它"} /> },
  { key: "quota", title: "额度和余额", width: 196, grow: 1, text: () => "",
    cell: (row) => <If when={row().windows[0]} else={<Left balance={row().balance} int={1} />}>{(one) => <Window one={one()} />}</If>,
    second: (row) => <If when={row().windows[1]} else={<Label size="xs" tone="muted" text={row().usage_error || (row().balance?.checked_ms ? `${T.ago(row().balance!.checked_ms)}查的` : "")} />}>{(one) => <Window one={one()} />}</If> },
  { key: "recent", title: "最近", width: 88, text: () => "", cell: (row) => <Dots recent={row().recent} />, second: (row) => <Label size="xs" tone="muted" text={row().inflight ? `${row().inflight} 个进行中` : ""} /> },
  { key: "cost", title: "今天花费", width: 92, align: "end", text: (row) => String(costOf(row)?.cost_usd ?? ""), press: (row) => { go("requests"); setQuery({ account: String(row.id) }); }, hint: () => "看这个账号的请求",
    cell: (row) => <Amount kind="money" digits={4} int={3} value={costOf(row())?.cost_usd} />, second: (row) => <Label size="xs" tone="muted" text={costOf(row()) ? `${T.count(costOf(row())!.requests)} 次` : "没有请求"} /> },
  { key: "do", title: "", width: 88, align: "end", text: () => "", cell: (row) => <Doing channel={channel()} account={row()} /> },
];
function Doing(props: { channel: Channel; account: Account }) {
  const key = () => `a${props.account.id}`;
  return (
    <View class="flex-row items-center gap-2">
      <If when={props.account.kind !== "client_login"}><IconButton icon="test" busy={tests()[key()] === null} label={`测试 ${nameOf(props.account)}`} onPress={() => test(key(), props.channel, props.account)} /></If>
      <Switch label={`启用 ${nameOf(props.account)}`} on={props.account.enabled} onChange={(on) => void save([{ channel: props.channel.id, account: props.account.id, name: "enabled", value: on }], `${on ? "已启用" : "已停用"} ${nameOf(props.account)}`)} />
    </View>
  );
}
const card = (channel: () => Channel) => (row: () => Account) => (
  <View class="gap-1.5">
    <View class="h-6.5 flex-row items-center gap-2"><Label strong grow text={nameOf(row())} /><Doing channel={channel()} account={row()} /></View>
    <View class="h-5 flex-row items-center gap-2"><StateMark icon={stateOf(row()).icon} tone={stateOf(row()).tone} text={stateOf(row()).text} /><Label size="xs" tone="muted" grow text={[KIND[row().kind], row().plan].filter(Boolean).join(" · ")} /><Dots recent={row().recent} /></View>
    <If when={row().windows.length} else={<View class="h-5 flex-row items-center gap-1.5"><Label size="xs" tone="muted" text="余额" /><Left balance={row().balance} int={1} /></View>}><Each of={row().windows.slice(0, 2)} key={(one) => one.label}>{(one) => <Window one={one()} />}</Each></If>
  </View>
);

function numbers(channel: Channel): StatItem[] {
  const now = today().channel.get(String(channel.id));
  const input = now ? now.usage.input + now.usage.cache_read + now.usage.cache_write : 0;
  const rate = now && input ? now.usage.cache_read / input : null;
  const left = leftOf(channel);
  return [
    { key: "count", label: "今天请求", icon: "requests", value: now ? T.count(now.requests) : "0", note: <Label size="xs" tone={now?.errors ? "red" : "muted"} text={now?.errors ? `${now.errors} 没成功` : "没有失败"} /> },
    { key: "cost", label: "今天花费", icon: "cost", value: now?.cost_usd == null ? "–" : T.money(now.cost_usd), note: now?.unpriced ? <Tap label="看无价格的请求" onPress={() => { go("requests"); setQuery({ channel: String(channel.id), unpriced: "1" }); }}><Pill text={`${now.unpriced} 无价格`} tone="yellow" /></Tap> : <Label size="xs" tone="muted" text="官方价" /> },
    { key: "rate", label: "缓存率", icon: "cache", value: rate == null ? "–" : T.percent(rate, 1), tone: rate == null ? "faint" : T.level.cache(rate) },
    { key: "first", label: "平均首字", icon: "firstToken", value: now?.ttft_ms == null ? "–" : T.duration(now.ttft_ms), tone: now?.ttft_ms == null ? "faint" : T.level.first(now.ttft_ms) },
    { key: "left", label: "余额", icon: "balance", value: left?.unlimited ? "不限" : left?.left == null ? "–" : left.currency === "USD" ? T.money(left.left) : `${left.currency === "CNY" ? "¥" : left.currency + " "}${left.left.toFixed(2)}`, tone: left?.low ? "yellow" : undefined, note: <Label size="xs" tone="muted" text={left?.error ? "查不到" : left?.checked_ms ? `${T.ago(left.checked_ms)}查的` : "上游没有给"} /> },
    { key: "ok", label: "能用的账号", icon: "account", value: `${usable(channel).length} / ${channel.accounts.length}`, tone: usable(channel).length ? undefined : "red" },
  ];
}

function Head(props: { channel: Channel; onDelete: () => void }) {
  const place = () => channels().findIndex((one) => one.id === props.channel.id);
  const key = () => `c${props.channel.id}`;
  return (
    <View class="flex-row flex-wrap items-center gap-2">
      <IconButton icon="back" size="md" label="回到渠道列表" onPress={() => go("channels")} />
      <Brand name={brandOf(props.channel)} size="lg" />
      <View class="min-w-40 flex-1"><Label size="base" strong text={props.channel.name} tip={props.channel.name} />
        <If when={troubleOf(props.channel)} else={<Label size="xs" tone="muted" text={host(props.channel.base_url) || "官方地址"} />}>{(one) => <View class="flex-row items-center gap-2"><StateMark icon={one().icon} tone={one().tone} text={one().text} /><Label size="xs" tone="muted" text={one().note} /></View>}</If></View>
      <Label size="xs" tone="muted" text={`第 ${place() + 1} 个，共 ${channels().length} 个`} tip="几个渠道有同一个模型时，先用排在前面的" />
      <View class="flex-row"><IconButton icon="up" size="md" label="往前挪一位" disabled={place() === 0} onPress={() => move(props.channel.id, -1)} /><IconButton icon="down" size="md" label="往后挪一位" disabled={place() === channels().length - 1} onPress={() => move(props.channel.id, 1)} /></View>
      <Button text="测试" icon="test" variant="primary" busy={tests()[key()] === null} tip="发一句真的话，会计费，也会记进请求" onPress={() => test(key(), props.channel, testable(props.channel))} />
      <Button text="删除" icon="trash" variant="danger" onPress={props.onDelete} />
      <Switch label={`启用 ${props.channel.name}`} on={props.channel.enabled} onChange={(on) => void save([{ channel: props.channel.id, name: "enabled", value: on }], `${on ? "已启用" : "已停用"} ${props.channel.name}`)} />
    </View>
  );
}
function Accounts(props: { channel: Channel }) {
  const refresh = () => run("quota", async () => {
    const got = await Promise.allSettled(props.channel.accounts.filter((one) => one.enabled && one.kind !== "client_login").map((one) => accountAction(one.id, one.kind === "api_key" ? "balance" : "usage")));
    await load();
    const bad = got.filter((one) => one.status === "rejected");
    toast(bad.length ? { text: `${bad.length} 个没查到：${(bad[0] as PromiseRejectedResult).reason?.message}`, tone: "red" } : "额度和余额已更新");
  });
  const columns = table(() => props.channel);
  return (
    <Card flush title={`账号 ${props.channel.accounts.length}`} icon="account" actions={<><Button size="sm" variant="ghost" icon="refresh" text="查额度" busy={busy().quota} disabled={!props.channel.accounts.length} onPress={refresh} /><Button size="sm" icon="plus" text="添加账号" onPress={() => go("channels", String(props.channel.id), "add")} /></>}>
      <If when={props.channel.accounts.length} else={<Empty icon="key" title="还没有账号" text="加一个才能用这个渠道。" />}>
        <DataTable fit={8} label="账号" twoLines rows={props.channel.accounts} columns={columns} card={card(() => props.channel)} onRow={(row) => opened.set(row.id)} />
      </If>
      <Each of={props.channel.accounts.filter((one) => tests()[`a${one.id}`] !== undefined)} key={(one) => one.id}>{(one) => <View class="gap-1 border-t border-line px-4 py-2.5"><Label size="xs" tone="muted" text={nameOf(one())} /><Outcome result={tests()[`a${one().id}`]} /></View>}</Each>
    </Card>
  );
}
function Faces(props: { channel: Channel; class: string }) {
  const at = (id: Protocol) => props.channel.discovery.endpoints.find((one) => one.protocol === id);
  const set = async (id: Protocol, prefix: string) => { if (await save([{ channel: props.channel.id, name: `endpoints/${id}`, value: prefix || null }], prefix ? "地址已改" : "已改回自动检测的", false)) await load(); };
  const look = (id: Protocol) => { const one = at(id); return one?.manual ? { text: "手写", icon: "edit" as const, tone: "blue" as const } : one?.status === "yes" ? { text: "能用", icon: "ok" as const, tone: "green" as const } : one?.status === "no" ? { text: "没有", icon: "cancel" as const, tone: "faint" as const } : { text: "没测出", icon: "info" as const, tone: "muted" as const }; };
  return (
    <Card title="接口" icon="login" class={props.class} actions={<Button size="sm" variant="ghost" icon="refresh" text="重新检测" busy={busy().rediscover} tip="重新读接口和模型，会发几个小请求" onPress={() => run("rediscover", async () => { await rediscover(props.channel.id); await load(); toast("检测完了"); })} />}>
      <Each of={FACES} key={(id) => id}>{(id) => (
        <View class={narrow() ? "gap-1" : "flex-row items-center gap-2"}>
          <View class="flex-row items-center gap-2"><View class="w-32"><ProtocolPill protocol={id()} /></View>
          <View class="w-16"><StateMark icon={look(id()).icon} tone={look(id()).tone} text={look(id()).text} tip={at(id())?.reason || undefined} /></View></View>
          <View class={narrow() ? "flex-row items-center gap-2" : "min-w-0 flex-1 flex-row items-center gap-2"}>
            <EditField mono class="flex-1" label={`${id()} 的地址`} value={at(id())?.manual || at(id())?.status === "yes" ? at(id())!.prefix : ""} placeholder="自己写一个地址" onSave={(value) => set(id(), value)} />
            <View class={at(id())?.manual ? "" : "opacity-0"}><IconButton icon="undo" label="改回自动检测的" disabled={!at(id())?.manual} onPress={() => set(id(), "")} /></View>
          </View>
        </View>
      )}</Each>
      <Label size="xs" tone="muted" wrap text={[props.channel.discovery.latency_ms != null && `连过去要 ${T.duration(props.channel.discovery.latency_ms)}`, props.channel.discovery.checked_at_ms > 0 && `${T.ago(props.channel.discovery.checked_at_ms)}检测的`].filter(Boolean).join("，") || "还没检测过"} />
    </Card>
  );
}
function Models(props: { channel: Channel; class: string }) {
  const word = signal("");
  const all = signal(false);
  const list = () => props.channel.discovery.models.filter((one) => one.toLowerCase().includes(word().toLowerCase()));
  const key = (model: string) => `m${props.channel.id}/${model}`;
  const keyed = () => props.channel.accounts.find((one) => one.enabled && one.kind === "api_key");
  return (
    <Card title={`模型 ${props.channel.discovery.models.length}`} icon="models" class={props.class} actions={<SearchField class="w-40" label="找模型" placeholder="找模型" value={word()} onChange={word.set} />}>
      <If when={list().length} else={<Label tone="muted" text={props.channel.discovery.models.length ? "没有匹配的" : "还没读到模型，先点“重新检测”。"} />}>
        <Label size="xs" tone="muted" text={keyed() ? "点一个就测一个，会计费，也会记进请求。" : "登录账号只服务官方客户端，不能在这里测单个模型。"} />
        <View class="flex-row flex-wrap gap-1.5"><Each of={all() ? list() : list().slice(0, LIMIT)} key={(one) => one}>{(one) => <Button size="sm" text={one()} disabled={!keyed()} busy={tests()[key(one())] === null} icon={tests()[key(one())] ? (tests()[key(one())]!.ok ? "ok" : "bad") : undefined} onPress={() => test(key(one()), props.channel, keyed(), one())} />}</Each>
          <If when={!all() && list().length > LIMIT}><Button size="sm" variant="ghost" text={`还有 ${list().length - LIMIT} 个`} onPress={() => all.set(true)} /></If></View>
        <Each of={list().filter((one) => tests()[key(one)])} key={(one) => one}>{(one) => <View class="gap-1"><Label size="xs" tone="muted" text={one()} /><Outcome result={tests()[key(one())]} /></View>}</Each>
      </If>
    </Card>
  );
}
function Settings(props: { channel: Channel; class: string }) {
  const set = (name: string, value: unknown, text: string) => save([{ channel: props.channel.id, name, value }], text);
  const wide = () => (narrow() ? "w-44" : "w-72");
  return (
    <Card title="怎么用" icon="settings" class={props.class}>
      <Field label="挑哪个账号" help={STRATEGY.find((one) => one.value === props.channel.strategy)?.help}><Segmented label="挑哪个账号" value={props.channel.strategy} options={STRATEGY} onChange={(value: Strategy) => void set("strategy", value, `改成${STRATEGY.find((one) => one.value === value)!.text}`)} /></Field>
      <Field row label="同一会话用同一个账号" help="缓存不浪费，账号出问题时才换。"><Switch label="同一会话用同一个账号" on={props.channel.sticky} onChange={(on) => void set("sticky", on, on ? "会固定用同一个账号" : "不再固定账号")} /></Field>
      <Field row label="名称"><EditField required class={wide()} label="名称" value={props.channel.name} onSave={(value) => void set("name", value, "名称已改")} /></Field>
      <Field row label="地址" help="改了会重新检测。"><EditField mono class={wide()} label="地址" value={props.channel.base_url} onSave={(value) => void set("base_url", value, "地址已改，正在重新检测")} /></Field>
      <Field row label="代理" help="空着用全局的，direct 是不走代理。"><EditField mono class={wide()} label="代理" placeholder="用全局的" value={props.channel.proxy} onSave={(value) => void set("proxy", value, "代理已改")} /></Field>
      <Field row label="允许内网地址" help="地址在本机或局域网时打开。"><Switch label="允许内网地址" on={props.channel.allow_private} onChange={(on) => void set("allow_private", on, on ? "允许内网地址" : "不允许内网地址")} /></Field>
    </Card>
  );
}
/** 别名：客户端用左边的名字请求，发给上游的是右边的。整张表一起存，名字里可以有斜杠。 */
function Aliases(props: { channel: Channel }) {
  const from = signal("");
  const to = signal("");
  const put = (next: Record<string, string>, text: string) => save([{ channel: props.channel.id, name: "aliases", value: next }], text);
  const add = async () => { if (await put({ ...props.channel.aliases, [from().trim()]: to().trim() }, "别名已加")) { from.set(""); to.set(""); } };
  return (
    <Card title={`模型别名 ${Object.keys(props.channel.aliases).length}`} icon="models">
      <Each of={Object.entries(props.channel.aliases)} key={(one) => one[0]}>{(one) => (
        <View class="flex-row items-center gap-2"><Label grow text={one()[0]} tip={one()[0]} /><Label tone="muted" text="→" /><Label grow text={one()[1]} tip={one()[1]} />
          <IconButton icon="trash" label={`去掉别名 ${one()[0]}`} onPress={() => void put(Object.fromEntries(Object.entries(props.channel.aliases).filter(([name]) => name !== one()[0])), "别名已去掉")} /></View>
      )}</Each>
      <View class="flex-row items-center gap-2"><TextField mono class="min-w-0 flex-1" label="请求的模型" placeholder="请求的模型" value={from()} onChange={from.set} /><TextField mono class="min-w-0 flex-1" label="上游的模型" placeholder="上游的模型" value={to()} onChange={to.set} /><Button text="加" icon="plus" disabled={!from().trim() || !to().trim()} onPress={add} /></View>
    </Card>
  );
}
function Hidden(props: { channel: Channel; class: string }) {
  return (
    <Card title="默认测试" icon="hidden" class={props.class} actions={<Button size="sm" variant="ghost" icon="test" text="测一次" busy={busy().hidden} tip="发一句 hi，会计费" onPress={() => run("hidden", async () => { await rediscover(props.channel.id, true); await load(); })} />}>
      <If when={props.channel.hidden.length} else={<Label tone="muted" wrap text="隐藏提示词还没测过。有的上游会偷偷塞一段提示词，让你多付输入的钱。发一句 hi，看它计了多少就知道。" />}>
        <Each of={props.channel.hidden} key={(one) => `${one.account}/${one.model}`}>{(one) => (
          <View class="gap-0.5"><View class="flex-row items-center gap-2"><StateMark icon={one().verdict === "signal" ? "warn" : one().verdict === "no_evidence" ? "ok" : "info"} tone={one().verdict === "signal" ? "yellow" : one().verdict === "no_evidence" ? "green" : "muted"} text={one().tokens == null ? "看不出" : `一句 hi 计了 ${T.count(one().tokens!)}`} /><Label size="xs" tone="muted" grow text={one().model} /></View>
            <Label size="xs" tone="muted" wrap text={[one().message_zh, one().checked_at_ms > 0 && `${T.ago(one().checked_at_ms)}测的`, one().error && `上次没测成：${one().error}`].filter(Boolean).join("。")} /></View>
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
    if (await run("delete", () => deleteChannel(id))) { asking.set(false); go("channels"); await load(); toast(`已删除 ${name}`); }
  };
  return (
    <>
      <Head channel={props.channel} onDelete={() => asking.set(true)} />
      <Outcome result={tests()[`c${props.channel.id}`]} />
      <Scroll class="min-h-0 flex-1" contentClass="gap-3 pb-6">
        <Stats columns={narrow() ? 3 : 6} items={numbers(props.channel)} />
        <If when={leftOf(props.channel)?.error}>{(why) => <Label size="xs" tone="muted" wrap text={`余额查不到：${why()}`} />}</If>
        <Accounts channel={props.channel} />
        <View class={row()}><Faces class={half()} channel={props.channel} /><Models class={half()} channel={props.channel} /></View>
        <Aliases channel={props.channel} />
        <View class={row()}><Settings class={half()} channel={props.channel} /><Hidden class={half()} channel={props.channel} /></View>
      </Scroll>
      <AccountDrawer channel={props.channel} />
      <Confirm open={asking()} onClose={() => asking.set(false)} danger busy={busy().delete} title={`删除 ${props.channel.name}`} action="删除" text={`${props.channel.accounts.length} 个账号和它们的密钥一起删，找不回来。以前的请求记录会留着。`} onConfirm={remove} />
    </>
  );
}
