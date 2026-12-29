import { t } from "nsh/i18n";
import { cleanup, computed, effect, signal, untracked, View, windowSize } from "nsh";
import { firstOf, getState, getValues, listen, online, rateOf } from "../api";
import * as T from "../text";
import { route, setQuery } from "../shell/routes";
import { RANGES } from "../span";
import { Bar, Button, Client, ColumnPicker, complain, createLayout, DataTable, Empty, FilterChip, FilterTag, Icon, IconButton, Label, Mini, type Option, Pager, Popup, RangePicker, SearchField, Segmented, Select, StateMark, statColumns, type StatItem, Stats, Switch, Tap, transportPill } from "../ui";
import { Cached, card, columns, protocolName, RESULT, short } from "./requests/cells";
import { Detail } from "./requests/Detail";
import { active, all, at, auto, busy, change, clear, custom, filtered, type Kind, leaveSession, mark, merged, newest, open, opened, own, phase, pickCustom, pickRange, problem, query, range, refresh, reload, resize, rows, session, showNew, showOwn, size, SIZES, sort, sortBy, sum, toggle, top, totals, turnTo, waiting } from "./requests/state";

const narrow = () => windowSize().width < 760;
const layout = createLayout("requests");
/** 看一场对话时才有第几轮，那一列默认打开。 */
const table = computed(() => (session() ? columns.map((one) => (one.key === "session" ? Object.create(one, { hidden: { value: false } }) : one)) : columns));
const NAMES: Record<Kind, string> = { get model() { return t("common.model"); }, get channel() { return t("common.channel"); }, get account() { return t("common.account"); }, get client() { return t("requests.client"); }, get effort() { return t("requests.effort"); }, get protocol() { return t("common.api"); }, get transport() { return t("requests.transport"); }, get status() { return t("requests.status"); }, get result() { return t("requests.result"); }, get class() { return t("requests.class"); }, get key() { return t("common.key"); }, get unpriced() { return t("common.price"); } };
/** 选项多的用下拉框，选项少的收进“更多”里。 */
const PICKS = ["model", "channel", "account"] as const;
const MORE = ["result", "status", "transport", "protocol", "effort", "class", "unpriced", "client", "key"] as const;
const FIXED: Partial<Record<Kind, Option[]>> = {
  effort: [...["none", "minimal", "low", "medium", "high", "xhigh", "max"].map((value) => ({ value, text: value })), { value: "unset", get text() { return t("requests.unset"); } }],
  protocol: (["chat", "responses", "messages", "gemini"] as const).map((value) => ({ value, text: protocolName(value) })),
  class: [{ value: "compaction", get text() { return t("requests.compaction"); } }],
  unpriced: [{ value: "1", get text() { return t("common.unpriced"); } }],
  transport: (["ws", "stream", "sync"] as const).map((value) => ({ value, get text() { return transportPill(value).text; } })),
  status: ["200", "400", "401", "402", "403", "404", "408", "429", "500", "502", "503", "504", "529"].map((value) => ({ value, text: value })),
  result: [{ value: "ok", get text() { return t("requests.ok"); } }, { value: "error", get text() { return t("requests.not_ok"); } }, ...(["empty", "canceled", "incomplete"] as const).map((value) => ({ value, get text() { return RESULT[value].text; } }))],
};
/** 能选的模型、渠道、账号、客户端和密钥。进页面时取一次。 */
const known = signal<Partial<Record<Kind, Option[]>>>({});
async function learnOptions() {
  try {
    const [models, clients, state] = await Promise.all([getValues("model"), getValues("client"), getState()]);
    const plain = (list: string[]) => list.map((value) => ({ value, text: value }));
    known.set({
      model: plain(models), client: plain(clients), key: plain(state.clients.map((one) => one.id)),
      channel: state.channels.map((one) => ({ value: String(one.id), text: one.name })),
      account: state.channels.flatMap((channel) => channel.accounts.map((one) => ({ value: String(one.id), text: T.accountName(one), group: channel.name }))),
    });
  } catch (error) {
    complain(error);
  }
}
/** 正在筛的那个可能已经删了，名字从手上的请求里找。 */
function gone(kind: Kind, value: string) {
  const row = all()[0];
  return (kind === "channel" ? row?.channel : kind === "account" ? row?.account : "") || value;
}
const options = (kind: Kind): Option[] => {
  const list = FIXED[kind] ?? known()[kind] ?? [];
  const now = query()[kind];
  return now && !list.some((one) => one.value === now) ? [...list, { value: now, text: gone(kind, now) }] : list;
};
const nameOf = (kind: Kind) => options(kind).find((one) => one.value === query()[kind])?.text ?? query()[kind];
const pick = (kind: Kind, value: string | null) => change({ [kind]: value ?? "" });

/** 顶栏右边：断线提示、新请求、时间范围。 */
export function RequestsHead() {
  return (
    <>
      <If when={!online()}><StateMark icon="warn" tone="red" text={narrow() ? t("requests.offline_short") : t("requests.offline")} /></If>
      <If when={waiting() > 0}><Button size="sm" variant="primary" icon="up" text={t("requests.new_n", { n: waiting() })} onPress={showNew} /></If>
      <If when={!narrow()}><View><Range /></View></If>
    </>
  );
}
/** 选中的那段时间写全要 160 宽，顶栏放不下时写在页面最上面。 */
const tight = () => windowSize().width < 1100;
const stretch = () => { const one = custom(); return one ? T.stretch(one.since, one.until) : ""; };
const Range = () => <Segmented label={t("common.range")} value={range()} options={RANGES} onChange={pickRange}><RangePicker value={custom()} text={(!tight() && stretch()) || t("ui.custom")} onChange={pickCustom} /></Segmented>;

function numbers(): StatItem[] {
  const now = totals();
  const none = { value: "–", tone: "faint" as const };
  const tokens = (n: number) => { const got = T.parts("tokens", n); return { value: got.int + got.frac, unit: got.unit }; };
  const seconds = (ms: number | null) => (ms === null ? none : { value: (ms / 1000).toFixed(1), unit: " s" });
  const usage = now?.usage;
  const rate = usage ? rateOf(usage) : null;
  const first = now && firstOf(now);
  return [
    { key: "count", label: session() ? t("requests.turns") : t("nav.requests"), icon: "requests", ...(now ? { value: T.count(now.count) } : none), note: now?.failed ? <Tap label={t("requests.only_failed")} onPress={() => toggle("result", "error")}><Mini icon="bad" tone="red" text={T.count(now.failed)} tip={t("common.failed_n", { n: now.failed })} /></Tap> : undefined },
    { key: "cost", label: t("common.cost"), icon: "cost", tip: t("common.list_price"), ...(now?.cost_usd == null ? none : { sign: "$", value: T.cash(now.cost_usd) }),
      note: (
        <>
          <If when={now?.cost_unknown}>{(n) => <Tap label={t("requests.only_unpriced")} onPress={() => toggle("unpriced", "1")}><Mini icon="warn" tone="yellow" text={T.count(n())} tip={t("common.unpriced_n", { n: n() })} /></Tap>}</If>
          <If when={now?.compactions}>{(n) => <Tap label={t("requests.only_compaction")} onPress={() => toggle("class", "compaction")}><Label size="xs" tone="muted" text={[t("requests.compactions", { n: n() }), now?.compaction_cost_usd == null ? "" : T.money(now.compaction_cost_usd)].join(" ").trim()} /></Tap>}</If>
        </>
      ) },
    { key: "input", label: t("common.input"), icon: "input", ...(usage ? tokens(usage.input + usage.cache_read + usage.cache_write) : none), note: <><If when={usage?.cache_read}>{(n) => <Cached kind="read" text={T.tokens(n())} />}</If><If when={usage?.cache_write}>{(n) => <Cached kind="write" text={T.tokens(n())} />}</If></> },
    { key: "output", label: t("common.output"), icon: "output", ...(usage ? tokens(usage.output) : none), note: <If when={usage?.reasoning}>{(n) => <Mini icon="reasoning" text={T.tokens(n())} tip={t("requests.reasoning_tokens")} />}</If> },
    { key: "rate", label: t("common.cache_rate"), icon: "cache", tip: T.bands("cache"), ...(rate === null ? none : { value: (rate * 100).toFixed(1), unit: "%", tone: T.level.cache(rate) }), note: rate === null ? undefined : <Bar label={t("common.cache_rate")} value={rate} tone={T.level.cache(rate)} /> },
    { key: "first", label: t("common.ttft"), icon: "firstToken", tip: T.bands("first"), ...seconds(first ?? null), ...(first ? { tone: T.level.first(first) } : {}), note: now?.count ? <Mini icon="duration" text={T.duration(now.duration_sum_ms / now.count)} tip={t("requests.avg_time")} /> : undefined },
  ];
}
function Talk() {
  const lasting = () => { const now = totals(); return now?.first_ms && now.last_ms ? T.lasted(now.last_ms - now.first_ms) : "–"; };
  return (
    <View class="min-h-8 flex-row flex-wrap items-center gap-x-4 gap-y-1">
      <View class="flex-row items-center gap-1.5"><Icon name="sessions" tone="muted" /><Label strong text={t("requests.session_n", { id: short(session() ?? "") })} /></View>
      <If when={all()[0]?.client}>{(name) => <Client name={name()} />}</If>
      <Label tone="muted" text={t("requests.started", { time: totals()?.first_ms ? T.clock(totals()!.first_ms!) : "–" })} /><Label tone="muted" text={t("requests.lasted", { time: lasting() })} />
      <If when={totals()?.account_changes} else={<Label tone="muted" text={t("requests.same_account")} />}>{(times) => <StateMark icon="warn" tone="yellow" text={t("requests.switched", { n: times() })} />}</If>
      <View class="flex-1" /><Button size="sm" icon="close" text={t("requests.see_all")} onPress={leaveSession} /><If when={!narrow()}><ColumnPicker layout={layout} columns={table()} /></If>
    </View>
  );
}
/** 正在用的条件，一个一个标签。没有就不占地方。 */
function Tags() {
  return (
    <If when={active().length || query().q}>
      <View class="flex-row flex-wrap items-center gap-1.5">
        <If when={query().q}>{(q) => <FilterTag name={t("common.search")} value={q()} onRemove={() => change({ q: "" })} />}</If>
        <Each of={active()} key={(kind) => kind}>{(kind) => <FilterTag name={NAMES[kind()]} value={nameOf(kind())} onRemove={() => pick(kind(), null)} />}</Each>
        <Button size="sm" variant="ghost" text={t("common.clear_filters")} onPress={clear} />
      </View>
    </If>
  );
}
function More() {
  return (
    <Popup label={t("common.more")} text={t("common.more")} n={MORE.filter((kind) => query()[kind]).length}>
      <View class="w-92 max-w-full gap-2.5">
        <Each of={MORE.filter((kind) => options(kind).length)} key={(kind) => kind}>
          {(kind) => (
            <View class="flex-row items-start gap-3">
              <View class="h-8 w-20 shrink-0 justify-center"><Label size="xs" tone="muted" text={NAMES[kind()]} /></View>
              <If when={options(kind()).length > 8} else={
                <View class="min-w-0 flex-1 flex-row flex-wrap gap-1.5"><Each of={options(kind())} key={(one) => one.value}>{(one) => <FilterChip text={one().text} on={query()[kind()] === one().value} onChange={() => toggle(kind(), one().value)} />}</Each></View>
              }>
                <View class="min-w-0 flex-1"><Select filter clearable searchable label={NAMES[kind()]} value={query()[kind()] || null} options={options(kind())} onChange={(value) => pick(kind(), value)} /></View>
              </If>
            </View>
          )}
        </Each>
      </View>
    </Popup>
  );
}
function Filters() {
  return (
    <View class="flex-row flex-wrap items-center gap-2">
      <SearchField class={narrow() ? "min-w-0 flex-1" : "min-w-44 max-w-70 flex-1"} value={query().q ?? ""} placeholder={t("requests.search")} onChange={(q) => change({ q }, "replace")} />
      <If when={!narrow()}><Each of={[...PICKS]} key={(kind) => kind}>{(kind) => <Select class="w-34" filter clearable searchable={options(kind()).length > 8} label={NAMES[kind()]} value={query()[kind()] || null} options={options(kind())} onChange={(value) => pick(kind(), value)} />}</Each></If>
      <More />
      <If when={!narrow()}><View class="flex-1" /></If>
      <Switch label={t("requests.own")} text={t("requests.own")} on={own()} onChange={showOwn} />
      <If when={!narrow()}><ColumnPicker layout={layout} columns={table()} /></If>
    </View>
  );
}
function Blank() {
  const wider = () => <If when={!session() && range() !== "all"}><Button variant="primary" text={t("requests.all_time")} onPress={() => pickRange("all")} /></If>;
  return (
    <If when={phase() === "ready"} else={<Empty icon="spin" title={t("requests.loading")} />}>
      <If when={active().length || query().q} else={<Empty icon="requests" title={session() ? t("requests.empty_session") : t("common.no_requests_in_range")}>{wider()}</Empty>}><Empty title={t("requests.no_match")}><View class="flex-row items-center gap-2">{wider()}<Button text={t("common.clear_filters")} onPress={clear} /></View></Empty></If>
    </If>
  );
}
/** 表格底下：翻页，第 1 页还有要不要自动刷新。 */
const Foot = () => (
  <Pager page={at()} size={size()} sizes={SIZES} total={totals()?.count ?? null} busy={busy()} onPage={turnTo} onSize={resize}>
    <If when={newest() && at() === 1}><IconButton icon={auto() ? "pause" : "play"} label={auto() ? t("requests.auto_off") : t("requests.auto_on")} onPress={() => auto.update((on) => !on)} /></If>
  </Pager>
);

export function Requests() {
  const offset = signal(0);
  void learnOptions();
  // 地址里带编号（托盘面板点过来的）就打开那一条；关掉或换了一条，编号也从地址里去掉。
  const linked = computed(() => Number(route().args[0]) || 0);
  effect(() => { const id = linked(); if (id) untracked(() => open(id)); });
  effect(() => { const id = opened()?.id; untracked(() => { if (linked() && linked() !== id) setQuery(query(), "replace", []); }); });
  effect(() => { void query(); size(); untracked(() => void reload()); });
  effect(() => { filtered(); untracked(() => void sum()); });
  effect(() => {
    const hold = newest() && at() === 1 && (!auto() || offset() > 8 || !!opened());
    untracked(() => mark.set(hold ? mark() ?? merged()[0]?.id ?? null : null));
  });
  cleanup(listen((event) => {
    if (event === "open" && phase() === "failed") { void reload(); void sum(); }
    else if (event === "open" || event === "request" || event === "costs" || event === "totals") refresh();
  }));
  return (
    <If when={phase() !== "failed"} else={<Empty icon="warn" title={t("requests.load_failed")} text={problem()}><Button text={t("common.retry")} icon="refresh" variant="primary" onPress={() => { void reload(); void sum(); }} /></Empty>}>
      <If when={narrow()}><Range /></If>
      <If when={tight() ? stretch() : ""}>{(text) => <Label size="xs" tone="muted" text={text()} />}</If>
      <Stats columns={statColumns()} items={numbers()} />
      <If when={session()} else={<Filters />}><Talk /></If>
      <Tags />
      <View class="min-h-0 flex-1 overflow-hidden rounded-lg border border-border bg-card">
        <DataTable label={t("nav.requests")} twoLines rows={rows()} columns={table()} layout={layout} sort={sort()} onSort={sortBy} card={card} onRow={(row) => open(row.id)} onOffset={offset.set} topKey={top()} ruled={(row) => !!session() && !!row.compact} empty={<Blank />} />
        <Foot />
      </View>
      <Detail />
    </If>
  );
}
