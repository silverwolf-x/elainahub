import { cleanup, effect, signal, untracked, View, windowSize } from "nsh";
import { listen, online } from "../api";
import * as T from "../text";
import { setQuery } from "../shell/routes";
import { Button, Client, DataTable, Empty, FilterChip, Icon, Label, Pill, REQUEST_SIZE, SearchField, Segmented, Select, StateMark, type StatItem, Stats, Switch, Tap, type Option } from "../ui";
import { card, columns, protocolName, RESULT, short } from "./requests/cells";
import { Detail } from "./requests/Detail";
import { active, all, auto, clear, type Kind, leaveSession, mark, more, older, opened, paging, phase, pickRange, problem, query, range, ranges, refresh, reload, rows, session, stats, toggle, top, waiting } from "./requests/state";

const narrow = () => windowSize().width < 760;
const table = columns(() => stats()?.count ?? 0);
const NAMES: Record<Kind, string> = { model: "模型", channel: "渠道", account: "账号", client: "客户端", effort: "思考", protocol: "接口", stream: "流式", result: "结果", class: "类别", key: "密钥", unpriced: "价格" };
// 类别和无价格只从药丸点进来，不占下拉框。
const PICKS = (Object.keys(NAMES) as Kind[]).filter((kind) => kind !== "class" && kind !== "unpriced");
const FIXED: Partial<Record<Kind, Option[]>> = {
  effort: [...["none", "minimal", "low", "medium", "high", "xhigh", "max"].map((value) => ({ value, text: value })), { value: "unset", text: "没有写" }],
  protocol: (["chat", "responses", "messages", "gemini"] as const).map((value) => ({ value, text: protocolName(value) })),
  class: [{ value: "compaction", text: "压缩" }],
  unpriced: [{ value: "1", text: "无价格" }],
  stream: [{ value: "1", text: "流式" }, { value: "0", text: "非流式" }],
  result: [{ value: "ok", text: "成功" }, { value: "error", text: "没成功的" }, ...(["empty", "canceled", "incomplete"] as const).map((value) => ({ value, text: RESULT[value].text }))],
};
/** 见过的模型、渠道、账号、客户端和密钥，只增不减：筛掉以后选项还在。 */
const seen = signal<Record<string, Map<string, string>>>({ model: new Map(), channel: new Map(), account: new Map(), client: new Map(), key: new Map() });
const options = (kind: Kind): Option[] => FIXED[kind] ?? [...(seen()[kind] ?? [])].map(([value, text]) => ({ value, text })).concat(query()[kind] && !seen()[kind]?.has(query()[kind]) ? [{ value: query()[kind], text: query()[kind] }] : []);
const nameOf = (kind: Kind) => options(kind).find((one) => one.value === query()[kind])?.text ?? query()[kind];

/** 顶栏右边：连接状态、新请求、时间范围、自动刷新。 */
export function RequestsHead() {
  return (
    <>
      <If when={!online()}><StateMark icon="warn" tone="red" text={narrow() ? "断开了" : "断开了，正在重连"} /></If>
      <If when={waiting() > 0}><Button size="sm" variant="primary" icon="up" text={`${waiting()} 条新请求`} onPress={() => { mark.set(null); top.update((n) => n + 1); }} /></If>
      <If when={!narrow()}><View><Segmented label="时间范围" value={range()} options={ranges()} onChange={pickRange} /></View><Switch label="自动刷新" text="自动刷新" on={auto()} onChange={auto.set} /></If>
    </>
  );
}

function numbers(): StatItem[] {
  const now = stats();
  const usage = now?.usage;
  const n = (value: number | undefined) => (value === undefined ? "–" : T.tokens(value));
  const ms = (value: number | null | undefined) => (value == null ? "–" : T.duration(value));
  return [
    { key: "count", label: session() ? "轮数" : "请求", icon: "requests", value: now ? T.count(now.count) : "–", note: now?.failed ? <Tap label="只看没成功的" onPress={() => toggle("result", "error")}><StateMark icon="bad" tone="red" text={`${now.failed} 没成功`} /></Tap> : <Label size="xs" tone="muted" text="没有失败" /> },
    { key: "cost", label: "花费", icon: "cost", value: now?.cost_usd == null ? "–" : T.money(now.cost_usd), note: now?.cost_unknown ? <Tap label="只看无价格" onPress={() => toggle("unpriced", "1")}><Pill text={`${now.cost_unknown} 无价格`} tone="yellow" /></Tap> : <Label size="xs" tone="muted" text={now?.compactions ? `压缩 ${now.compactions} 次${now.compaction_cost_usd == null ? "" : ` ${T.money(now.compaction_cost_usd)}`}` : "官方价"} /> },
    { key: "input", label: "输入", icon: "input", value: n(usage && usage.input + usage.cache_read + usage.cache_write), note: <Label size="xs" tone="muted" text={narrow() ? `读 ${n(usage?.cache_read)} 写 ${n(usage?.cache_write)}` : `缓存读 ${n(usage?.cache_read)}，写 ${n(usage?.cache_write)}`} /> },
    { key: "output", label: "输出", icon: "output", value: n(usage?.output), note: <Label size="xs" tone="muted" text={`思考 ${n(usage?.reasoning)}`} /> },
    { key: "rate", label: "缓存率", icon: "cache", value: now?.cache_rate == null ? "–" : T.percent(now.cache_rate, 1), tone: now?.cache_rate == null ? "faint" : T.level.cache(now.cache_rate) },
    { key: "first", label: "平均首字", icon: "firstToken", value: ms(now?.ttft_ms), tone: now?.ttft_ms == null ? "faint" : T.level.first(now.ttft_ms), note: <Label size="xs" tone="muted" text={`平均用时 ${ms(now?.duration_ms)}`} /> },
  ];
}
function Talk() {
  const lasting = () => { const now = stats(); return now?.first_ms && now.last_ms ? T.lasted(now.last_ms - now.first_ms) : "–"; };
  return (
    <View class="min-h-8 flex-row flex-wrap items-center gap-x-4 gap-y-1">
      <View class="flex-row items-center gap-1.5"><Icon name="sessions" tone="muted" /><Label strong text={`会话 ${short(session() ?? "")}`} /></View>
      <If when={all()[0]?.client}>{(name) => <Client name={name()} />}</If>
      <Label tone="muted" text={`开始 ${stats()?.first_ms ? T.clock(stats()!.first_ms!) : "–"}`} /><Label tone="muted" text={`历时 ${lasting()}`} />
      <If when={stats()?.account_changes} else={<Label tone="muted" text="没换过账号" />}>{(times) => <StateMark icon="warn" tone="yellow" text={`换过 ${times()} 次账号`} />}</If>
      <Each of={active()} key={(kind) => kind}>{(kind) => <FilterChip on text={`${NAMES[kind()]}：${nameOf(kind())}`} onChange={() => toggle(kind(), query()[kind()])} />}</Each>
      <View class="flex-1" /><Button size="sm" icon="close" text="看全部" onPress={leaveSession} />
    </View>
  );
}
function Filters() {
  return (
    <View class="flex-row flex-wrap items-center gap-2">
      <SearchField class={narrow() ? REQUEST_SIZE.searchNarrow : REQUEST_SIZE.search} value={query().q ?? ""} placeholder="搜模型或错误" onChange={(q) => setQuery({ ...query(), q }, "replace")} />
      <Each of={PICKS} key={(kind) => kind}>{(kind) => <Select class={narrow() ? REQUEST_SIZE.filterNarrow : REQUEST_SIZE.filter} filter clearable searchable={options(kind()).length > 10} label={NAMES[kind()]} value={query()[kind()] || null} options={options(kind())} onChange={(value) => setQuery({ ...query(), [kind()]: value ?? "" })} />}</Each>
      <If when={query().class}><FilterChip on text="只看压缩" onChange={() => toggle("class", "compaction")} /></If>
      <If when={query().unpriced}><FilterChip on text="只看无价格" onChange={() => toggle("unpriced", "1")} /></If>
      <View class={active().length || query().q ? "" : "opacity-0"}><Button size="sm" variant="ghost" text="清除" disabled={!active().length && !query().q} onPress={clear} /></View>
    </View>
  );
}
function Blank() {
  return (
    <If when={phase() === "ready"} else={<Empty icon="spin" title="正在读取请求" />}>
      <If when={active().length || query().q} else={<Empty icon="requests" title={session() ? "这个会话没有请求" : "这段时间没有请求"} text="客户端发来的请求会出现在这里。" />}><Empty title="没有符合条件的请求" text="换个条件，或把时间放宽。"><Button text="清除筛选" onPress={clear} /></Empty></If>
    </If>
  );
}

export function Requests() {
  const offset = signal(0);
  effect(() => { JSON.stringify(query()); untracked(() => void reload()); });
  effect(() => {
    const hold = !auto() || offset() > 8 || !!opened();
    untracked(() => mark.set(hold ? mark() ?? all()[0]?.id ?? null : null));
  });
  effect(() => {
    const next = { ...untracked(seen) };
    let grown = false;
    const add = (kind: string, value: string, text: string) => { if (value && text && next[kind].get(value) !== text) { next[kind] = new Map(next[kind]).set(value, text); grown = true; } };
    for (const row of all()) { add("model", row.model, row.model); add("channel", String(row.channel_id), row.channel); add("account", String(row.account_id), row.account); add("client", row.client, row.client); add("key", row.key, row.key); }
    if (grown) seen.set(next);
  });
  cleanup(listen((event) => {
    if (event === "open" && phase() === "failed") void reload();
    else if (event === "open" || event === "request" || event === "costs" || event === "totals") refresh();
  }));
  return (
    <If when={phase() !== "failed"} else={<Empty icon="warn" title="读不到请求记录" text={problem()}><Button text="重试" icon="refresh" variant="primary" onPress={reload} /></Empty>}>
      <If when={narrow()}><Segmented label="时间范围" value={range()} options={ranges()} onChange={pickRange} /></If>
      <Stats columns={narrow() ? 3 : 6} items={numbers()} />
      <If when={session()} else={<Filters />}><Talk /></If>
      <View class="min-h-0 flex-1 overflow-hidden rounded-lg border border-border bg-card">
        <DataTable label="请求" twoLines rows={rows()} columns={table} card={card} onRow={(row) => opened.set({ id: row.id, part: "top" })} hasMore={more()} loading={paging()} onLoadMore={older} onOffset={offset.set} topKey={top()} ruled={(row) => !!session() && !!row.compact} empty={<Blank />} />
      </View>
      <Detail />
    </If>
  );
}
