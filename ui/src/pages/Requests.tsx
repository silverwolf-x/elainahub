import { t } from "nsh/i18n";
import { cleanup, effect, signal, untracked, View, windowSize } from "nsh";
import { listen, online } from "../api";
import * as T from "../text";
import { setQuery } from "../shell/routes";
import { Button, Client, DataTable, Empty, FilterChip, Icon, Label, Pill, REQUEST_SIZE, SearchField, Segmented, Select, StateMark, statColumns, type StatItem, Stats, Switch, Tap, type Option } from "../ui";
import { card, columns, protocolName, RESULT, short } from "./requests/cells";
import { Detail } from "./requests/Detail";
import { active, all, auto, clear, type Kind, leaveSession, mark, merged, more, older, open, opened, paging, phase, pickRange, problem, query, range, ranges, refresh, reload, rows, session, stats, toggle, top, waiting } from "./requests/state";

const narrow = () => windowSize().width < 760;
const table = columns(() => stats()?.count ?? 0);
const NAMES: Record<Kind, string> = { get model() { return t("common.model"); }, get channel() { return t("common.channel"); }, get account() { return t("common.account"); }, get client() { return t("requests.client"); }, get effort() { return t("requests.effort"); }, get protocol() { return t("common.api"); }, get stream() { return t("requests.stream"); }, get result() { return t("requests.result"); }, get class() { return t("requests.class"); }, get key() { return t("common.key"); }, get unpriced() { return t("common.price"); }, get origin() { return t("requests.origin"); } };
// 类别、无价格和来源只从药丸点进来，不占下拉框。
const PICKS = (Object.keys(NAMES) as Kind[]).filter((kind) => kind !== "class" && kind !== "unpriced" && kind !== "origin");
const FIXED: Partial<Record<Kind, Option[]>> = {
  effort: [...["none", "minimal", "low", "medium", "high", "xhigh", "max"].map((value) => ({ value, text: value })), { value: "unset", get text() { return t("requests.unset"); } }],
  protocol: (["chat", "responses", "messages", "gemini"] as const).map((value) => ({ value, text: protocolName(value) })),
  class: [{ value: "compaction", get text() { return t("requests.compaction"); } }],
  unpriced: [{ value: "1", get text() { return t("common.unpriced"); } }],
  origin: [{ value: "external", get text() { return t("requests.no_own"); } }],
  stream: [{ value: "1", get text() { return t("requests.stream"); } }, { value: "0", get text() { return t("requests.non_stream"); } }],
  result: [{ value: "ok", get text() { return t("requests.ok"); } }, { value: "error", get text() { return t("requests.not_ok"); } }, ...(["empty", "canceled", "incomplete"] as const).map((value) => ({ value, get text() { return RESULT[value].text; } }))],
};
/** 见过的模型、渠道、账号、客户端和密钥，只增不减：筛掉以后选项还在。 */
const seen = signal<Record<string, Map<string, string>>>({ model: new Map(), channel: new Map(), account: new Map(), client: new Map(), key: new Map() });
const options = (kind: Kind): Option[] => FIXED[kind] ?? [...(seen()[kind] ?? [])].map(([value, text]) => ({ value, text })).concat(query()[kind] && !seen()[kind]?.has(query()[kind]) ? [{ value: query()[kind], text: query()[kind] }] : []);
const nameOf = (kind: Kind) => options(kind).find((one) => one.value === query()[kind])?.text ?? query()[kind];

/** 顶栏右边：连接状态、新请求、时间范围、自动刷新。 */
export function RequestsHead() {
  return (
    <>
      <If when={!online()}><StateMark icon="warn" tone="red" text={narrow() ? t("requests.offline_short") : t("requests.offline")} /></If>
      <If when={waiting() > 0}><Button size="sm" variant="primary" icon="up" text={t("requests.new_n", { n: waiting() })} onPress={() => { mark.set(null); top.update((n) => n + 1); }} /></If>
      <If when={!narrow()}><View><Segmented label={t("common.range")} value={range()} options={ranges()} onChange={pickRange} /></View><Switch label={t("requests.auto")} text={t("requests.auto")} on={auto()} onChange={auto.set} /></If>
    </>
  );
}

function numbers(): StatItem[] {
  const now = stats();
  const usage = now?.usage;
  const n = (value: number | undefined) => (value === undefined ? "–" : T.tokens(value));
  const ms = (value: number | null | undefined) => (value == null ? "–" : T.duration(value));
  return [
    { key: "count", label: session() ? t("requests.turns") : t("nav.requests"), icon: "requests", value: now ? T.count(now.count) : "–", note: now?.failed ? <Tap label={t("requests.only_failed")} onPress={() => toggle("result", "error")}><StateMark icon="bad" tone="red" text={t("common.failed_n", { n: now.failed })} /></Tap> : <Label size="xs" tone="muted" text={t("common.no_failures")} /> },
    { key: "cost", get label() { return t("common.cost"); }, icon: "cost", value: now?.cost_usd == null ? "–" : T.money(now.cost_usd), note: now?.cost_unknown ? <Tap label={t("requests.only_unpriced")} onPress={() => toggle("unpriced", "1")}><Pill text={t("common.unpriced_n", { n: now.cost_unknown })} tone="yellow" /></Tap> : <Label size="xs" tone="muted" text={now?.compactions ? [t("requests.compactions", { n: now.compactions }), now.compaction_cost_usd == null ? "" : T.money(now.compaction_cost_usd)].join(" ").trim() : t("common.list_price")} /> },
    { key: "input", get label() { return t("common.input"); }, icon: "input", value: n(usage && usage.input + usage.cache_read + usage.cache_write), note: <Label size="xs" tone="muted" text={narrow() ? t("requests.cache_short", { read: n(usage?.cache_read), write: n(usage?.cache_write) }) : t("requests.cache_long", { read: n(usage?.cache_read), write: n(usage?.cache_write) })} /> },
    { key: "output", get label() { return t("common.output"); }, icon: "output", value: n(usage?.output), note: <Label size="xs" tone="muted" text={t("requests.reasoning_n", { n: n(usage?.reasoning) })} /> },
    { key: "rate", get label() { return t("common.cache_rate"); }, icon: "cache", value: now?.cache_rate == null ? "–" : T.percent(now.cache_rate, 1), tone: now?.cache_rate == null ? "faint" : T.level.cache(now.cache_rate) },
    { key: "first", get label() { return t("common.ttft"); }, icon: "firstToken", value: ms(now?.ttft_ms), tone: now?.ttft_ms == null ? "faint" : T.level.first(now.ttft_ms), note: <Label size="xs" tone="muted" text={t("requests.avg_time", { time: ms(now?.duration_ms) })} /> },
  ];
}
function Talk() {
  const lasting = () => { const now = stats(); return now?.first_ms && now.last_ms ? T.lasted(now.last_ms - now.first_ms) : "–"; };
  return (
    <View class="min-h-8 flex-row flex-wrap items-center gap-x-4 gap-y-1">
      <View class="flex-row items-center gap-1.5"><Icon name="sessions" tone="muted" /><Label strong text={t("requests.session_n", { id: short(session() ?? "") })} /></View>
      <If when={all()[0]?.client}>{(name) => <Client name={name()} />}</If>
      <Label tone="muted" text={t("requests.started", { time: stats()?.first_ms ? T.clock(stats()!.first_ms!) : "–" })} /><Label tone="muted" text={t("requests.lasted", { time: lasting() })} />
      <If when={stats()?.account_changes} else={<Label tone="muted" text={t("requests.same_account")} />}>{(times) => <StateMark icon="warn" tone="yellow" text={t("requests.switched", { n: times() })} />}</If>
      <Each of={active()} key={(kind) => kind}>{(kind) => <FilterChip on text={t("common.pair", { name: NAMES[kind()], value: nameOf(kind()) })} onChange={() => toggle(kind(), query()[kind()])} />}</Each>
      <View class="flex-1" /><Button size="sm" icon="close" text={t("requests.see_all")} onPress={leaveSession} />
    </View>
  );
}
function Filters() {
  return (
    <View class="flex-row flex-wrap items-center gap-2">
      <SearchField class={narrow() ? REQUEST_SIZE.searchNarrow : REQUEST_SIZE.search} value={query().q ?? ""} placeholder={t("requests.search")} onChange={(q) => setQuery({ ...query(), q }, "replace")} />
      <Each of={PICKS} key={(kind) => kind}>{(kind) => <Select class={narrow() ? REQUEST_SIZE.filterNarrow : REQUEST_SIZE.filter} filter clearable searchable={options(kind()).length > 10} label={NAMES[kind()]} value={query()[kind()] || null} options={options(kind())} onChange={(value) => setQuery({ ...query(), [kind()]: value ?? "" })} />}</Each>
      <If when={query().class}><FilterChip on text={t("requests.only_compaction")} onChange={() => toggle("class", "compaction")} /></If>
      <If when={query().unpriced}><FilterChip on text={t("requests.only_unpriced")} onChange={() => toggle("unpriced", "1")} /></If>
      <If when={query().origin}><FilterChip on text={t("requests.no_own")} onChange={() => toggle("origin", query().origin)} /></If>
      <View class={active().length || query().q ? "" : "opacity-0"}><Button size="sm" variant="ghost" text={t("requests.clear")} disabled={!active().length && !query().q} onPress={clear} /></View>
    </View>
  );
}
function Blank() {
  return (
    <If when={phase() === "ready"} else={<Empty icon="spin" title={t("requests.loading")} />}>
      <If when={active().length || query().q} else={<Empty icon="requests" title={session() ? t("requests.empty_session") : t("common.no_requests_in_range")} text={t("requests.empty_hint")} />}><Empty title={t("requests.no_match")} text={t("requests.widen")}><Button text={t("common.clear_filters")} onPress={clear} /></Empty></If>
    </If>
  );
}

export function Requests() {
  const offset = signal(0);
  effect(() => { JSON.stringify(query()); untracked(() => void reload()); });
  effect(() => {
    const hold = !auto() || offset() > 8 || !!opened();
    untracked(() => mark.set(hold ? mark() ?? merged()[0]?.id ?? null : null));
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
    <If when={phase() !== "failed"} else={<Empty icon="warn" title={t("requests.load_failed")} text={problem()}><Button text={t("common.retry")} icon="refresh" variant="primary" onPress={reload} /></Empty>}>
      <If when={narrow()}><Segmented label={t("common.range")} value={range()} options={ranges()} onChange={pickRange} /></If>
      <Stats columns={statColumns()} items={numbers()} />
      <If when={session()} else={<Filters />}><Talk /></If>
      <View class="min-h-0 flex-1 overflow-hidden rounded-lg border border-border bg-card">
        <DataTable label={t("nav.requests")} twoLines rows={rows()} columns={table} card={card} onRow={(row) => open(row.id)} hasMore={more()} loading={paging()} onLoadMore={older} onOffset={offset.set} topKey={top()} ruled={(row) => !!session() && !!row.compact} empty={<Blank />} />
      </View>
      <Detail />
    </If>
  );
}
