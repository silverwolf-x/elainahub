import { t } from "nsh/i18n";
import { computed, View } from "nsh";
import { inputOf, paceOf, rateOf, type Row, type Said, say } from "../../api";
import type { TableColumn as Column } from "../../ui/DataTable";
import * as T from "../../text";
import { Amount, Brand, Client, createLayout, effortPill, Icon, type IconName, Label, Mini, modelBrand, pageWidth, Pill, type PillSpec, protocolPill, protocolTone, Tap, textWidth, tip, type Tone, type Transport, transportPill } from "../../ui";
import { guardSignals, type Kind, open, opened, query, toggle } from "./state";
import { CostValue, costName, filterOf } from "./Cost";

export const speedOf = (row: Row) => paceOf(row);
/** 单条请求的颜色。输出不到 100 Token 时等首字占了大头，不分快慢。 */
export const speedTone = (row: Row, speed: number) => (row.gen_tokens < 100 ? "default" : T.level.speed(speed));
export const used = (row: Row) => inputOf(row.usage) + row.usage.output > 0;
export const short = (id: string) => id.slice(-4);
export const converted = (row: Row) => !!row.upstream_protocol && row.upstream_protocol !== row.protocol;
/** 三选一，和接口的 transport 一个意思：最后一次往上游发时走的什么。 */
export const transportOf = (row: Row): Transport => (row.upstream_ws ? "ws" : row.stream ? "stream" : "sync");
/** 客户端没要流式，整段一次回来，所以没有首字。没成功的不算，它有别的原因。 */
export const whole = (row: Row) => !row.flying && row.result === "ok" && row.ttft_ms === null && !row.stream;
export const RESULT: Record<Row["result"], { text: string; icon: IconName; tone: Tone }> = {
  ok: { get text() { return t("requests.ok"); }, icon: "ok", tone: "green" }, error: { get text() { return t("requests.failed"); }, icon: "bad", tone: "red" }, canceled: { get text() { return t("requests.canceled"); }, icon: "cancel", tone: "yellow" },
  empty: { get text() { return t("requests.empty_reply"); }, icon: "warn", tone: "yellow" }, incomplete: { get text() { return t("requests.incomplete"); }, icon: "warn", tone: "yellow" },
};
export const when = (at: number) => (at >= new Date().setHours(0, 0, 0, 0) ? T.clock(at) : `${T.date(at)} ${T.clock(at).slice(0, 5)}`);
export const only = (kind: Kind, value: string, name: string) => t(query()[kind] === value ? "requests.unfilter" : "requests.filter", { name });

export const compactSize = (row: Row) => (!row.compact ? "" : row.compact.failed ? t("requests.compaction_failed") : `${T.tokens(row.compact.before)} → ${t("requests.summary", { n: T.tokens(row.compact.out) })}`);
export const searchText = (row: Row) => (!row.search ? "" : row.search.failed ? t("requests.search_failed") : row.search.count > 1 ? `${t("requests.web_search")} ×${row.search.count}` : t("requests.web_search"));

export const compactLine = (row: Row) => (row.compact?.failed ? compactSize(row) : t("requests.compacted_here", { size: compactSize(row).replace(" → ", "→") }));

/** 说得清结果的状态码。回到一半才断的是 200，写结果。 */
const codeOf = (row: Row) => (row.result === "ok" || (row.result === "error" && row.status >= 400) ? row.status : 0);
/** 现在怎么样：图标加状态码，没有状态码的写结果。点了只看一样的。 */
export function Status(props: { row: Row; compact?: boolean }) {
  const code = () => codeOf(props.row);
  const look = () => ({ ...RESULT[props.row.result], text: code() ? String(code()) : RESULT[props.row.result].text, ...(code() >= 400 ? { tone: T.level.status(code()) as Tone } : {}) });
  const kind = () => (code() ? "status" : "result");
  const value = () => (code() ? String(code()) : props.row.result);
  const ended = () => props.row.awaiting_record;
  const outputting = () => props.row.stream && props.row.ttft_ms != null;
  const liveText = (compact = false) => t(ended() ? (compact ? "requests.awaiting_record_short" : "requests.awaiting_record") : outputting() ? (compact ? "requests.outputting_short" : "requests.outputting") : "requests.running");
  const liveTip = () => [
    liveText(),
    t(props.row.stream ? "ui.stream" : "ui.sync"),
    props.row.attempts > 0 && t("requests.attempt_n", { n: props.row.attempts }),
  ].filter(Boolean).join(" · ");
  return (
    <If when={!props.row.flying} else={<Mini shrink icon={ended() ? "duration" : "spin"} tone={ended() ? "muted" : "blue"} text={liveText(props.compact)} tip={liveTip()} />}>
      <View class="shrink-0"><Tap label={only(kind(), value(), look().text)} onPress={() => { opened.set(null); toggle(kind(), value()); }}><Icon name={look().icon} size="sm" tone={look().tone} /><Label size="xs" tone={look().tone} text={look().text} /></Tap></View>
    </If>
  );
}
function Tries(props: { row: Row; compact?: boolean }) {
  const attempts = () => props.row.attempts;
  const text = () => !props.row.flying ? t("requests.retried", { n: attempts() - 1 })
    : props.compact ? `#${attempts()}` : t("requests.attempt_n", { n: attempts() });
  return <If when={attempts() > (props.row.flying ? 0 : 1)}><View class="shrink-0"><Tap label={t("requests.tried", { n: attempts() })} onPress={() => open(props.row.id, "tries")}><Label size="xs" tone={props.row.flying ? "muted" : "yellow"} text={text()} /></Tap></View></If>;
}
/** 缓存读了、写了多少：只有图标上色。 */
export function Cached(props: { kind: "read" | "write"; text: string; note?: string }) {
  const name = () => [t(props.kind === "read" ? "common.cache_read" : "common.cache_write"), props.note].filter(Boolean).join("\n");
  return <View accessibilityLabel={name()} tooltip={tip(name())} class="shrink-0 flex-row items-center gap-0.5"><Icon name={props.kind === "read" ? "cache" : "cacheWrite"} size="sm" tone={props.kind === "read" ? "blue" : "yellow"} /><Label size="xs" tone="muted" text={props.text} /></View>;
}
const Money = (props: { row: Row }) => {
  const state = () => props.row.cost_state;
  const value = () => <CostValue amount={props.row.cost_usd} state={state()} pending={props.row.cost_pending} />;
  const filter = () => filterOf(state());
  return <If when={!props.row.flying} else={<Amount kind="money" value={null} />}>
    <If when={props.row.cost_usd === null && filter()} else={value()}>
      <Tap label={only("cost_state", filter()!, costName(filter()!))} onPress={() => toggle("cost_state", filter()!)}>{value()}</Tap>
    </If>
  </If>;
};
export function CostNotes(props: { row: Row; detail?: boolean }) {
  const detail = () => open(props.row.id, "cost");
  return <If when={props.row.cost_peak || props.row.cost_over}>
    <View class="max-w-full min-w-0 flex-row items-center gap-1 overflow-hidden">
      <If when={props.row.cost_peak}>
        <If when={props.detail} else={<Tap label={t("requests.cost_peak")} onPress={detail}><Pill text={t("models.peak")} tone="yellow" /></Tap>}><Pill text={t("models.peak")} tone="yellow" tip={t("requests.cost_peak")} /></If>
      </If>
      <If when={props.row.cost_over}>{(over) =>
        <If when={props.detail} else={<Tap label={t("requests.cost_over", { n: T.contextK(over()) })} onPress={detail}><Pill text={`>${T.contextK(over())}`} tone="yellow" /></Tap>}><Pill text={`>${T.contextK(over())}`} tone="yellow" tip={t("requests.cost_over", { n: T.contextK(over()) })} /></If>
      }</If>
    </View>
  </If>;
}
export const TaskQuery = (props: { row: Row }) => <If when={props.row.task_query}><Pill text={t("requests.task_query")} /></If>;
const Subagent = () => <Pill text={t("requests.subagent")} tip={t("requests.subagent_request")} />;
/** 上游回的是 JSON 时只拿里面的那句话；不是 JSON 或里面没有话，就是原文。 */
export function errorText(error: Said | "") {
  const detail = error && error.args?.detail;
  return say(error && typeof detail === "string" ? { ...error, args: { ...error.args, detail: upstream(detail) } } : error);
}
function upstream(raw: string) {
  const at = raw.indexOf("{");
  if (at < 0) return raw;
  try {
    const body = JSON.parse(raw.slice(at));
    const said = body?.error?.message ?? body?.message;
    return typeof said === "string" && said ? said : raw;
  } catch {
    return raw; // 截断的或不是 JSON：原文照显示
  }
}
const PLAIN = ["", "auto", "default", "standard", "standard_only"];
const fast = (tier: string) => tier === "fast" || tier === "priority";

export function tierOf(row: Pick<Row, "tier" | "tier_used" | "flying" | "result" | "status">): (PillSpec & { label?: string }) | undefined {
  const asked = row.tier ?? "", used = row.tier_used ?? "";
  if (fast(used)) {
    return { text: "fast", tone: "openai", label: t("requests.fast_confirmed_label"), tip: t("requests.tier_actual", { asked: asked || "–", used }) };
  }
  if (fast(asked)) {
    let tip = asked;
    if (!row.flying && row.result === "ok") {
      if (used) tip = t("requests.tier_actual", { asked, used });
      else if (row.status > 0) tip = t("requests.tier_unsaid");
    }
    return { text: "fast", tone: "default", label: t("requests.fast_requested_label"), tip };
  }
  if (PLAIN.includes(asked) && PLAIN.includes(used)) return undefined;
  const last = used || asked, text = asked && used && asked !== used ? `${asked} → ${used}` : last;
  const tip = t("common.pair", { name: t("requests.tier"), value: text });
  return { text, tone: PLAIN.includes(last) || last === "flex" ? undefined : "yellow", tip: used ? tip : `${tip}\n${t("requests.tier_unsaid")}` };
}
/** 上游用的名字不一样时才有。 */
const renamed = (row: Row) => (row.upstream_model !== row.model ? row.upstream_model : "");
/** 模型名下面那一行的全部内容，一样一行。那一行放不下时，悬停在格子上能看全。 */
const reported = (row: Row) => row.model_mismatch ? row.reported_model : "";
export const guardTip = (row: Row) => {
  const found = guardSignals().get(row.id)?.split(",");
  const model = reported(row);
  if (!found && !model) return "";
  return [
    model ? t("requests.reported_model_note", { sent: row.upstream_model || row.model, model }) : found?.includes("model") && t("channels.guard_model"),
    found?.includes("top_p") && t("channels.guard_top_p"),
    found?.includes("safety") && t("channels.guard_safety"),
  ].filter(Boolean).join("\n");
};
/** 接口一栏按哪个值筛：独立搜索单独一项。 */
export const apiOf = (row: Row) => (row.search_api ? "search" : row.protocol);
export const apiPill = (row: Row): PillSpec & { tip: string } => (row.search_api ? { text: t("requests.search_api"), tip: t("requests.search_api_tip") } : protocolPill(row.protocol));
const protocolHidden = () => !layout.isShown({ key: "protocol", hidden: fewerColumns() });
/** 接口药丸已经写了“搜索”时不再标联网搜索；失败仍标。 */
const searchMark = (row: Row, faced = !protocolHidden()) => (row.search_api && faced && !row.search?.failed ? "" : searchText(row));

const marks = (row: Row) => [guardTip(row), tierOf(row)?.tip, row.compact && compactLine(row), searchMark(row), renamed(row) && t("common.pair", { name: t("requests.upstream_name"), value: renamed(row) })].filter(Boolean);
const marked = (row: Row, inline: boolean) => (inline && efforts(row).length) || guardTip(row) || tierOf(row) || row.compact || searchMark(row);
const compactPill = (row: Row) => t(row.compact?.failed ? "requests.compaction_failed" : "requests.compaction");
const compactOut = (row: Row) => (row.compact && !row.compact.failed ? `→ ${t("requests.summary", { n: T.tokens(row.compact.out) })}` : "");
function Marks(props: { row: Row; inline: boolean; faced?: boolean }) {
  return <>
    <If when={props.inline}><Efforts row={props.row} /></If>
    <If when={guardTip(props.row)}>{(hint) => <View class="shrink-0"><Tap label={`${t("channels.guard_badge")}\n${hint()}`} onPress={() => open(props.row.id)}><Pill text={t("channels.guard_badge")} tone="yellow" /></Tap></View>}</If>
    <If when={tierOf(props.row)}>{(one) => <Pill {...one()} />}</If>
    <If when={props.row.compact}>
      <View class="shrink-0"><Tap label={`${query().class === "compaction" ? t("requests.undo_compaction") : t("requests.only_compaction")}\n${compactSize(props.row)}`} onPress={() => toggle("class", "compaction")}><Pill text={compactPill(props.row)} /></Tap></View>
    </If>
    <If when={compactOut(props.row)}>{(out) => <View class="shrink-0"><Label size="xs" tone="muted" text={out()} tip={compactLine(props.row)} /></View>}</If>
    <If when={searchMark(props.row, props.faced)}>
      <View class="shrink-0"><Tap label={`${query().class === "search" ? t("requests.undo_search") : t("requests.only_search")}\n${searchText(props.row)}`} onPress={() => toggle("class", "search")}><Pill text={searchText(props.row)} /></Tap></View>
    </If>
  </>;
}
const Failed = (props: { row: Row; center?: boolean }) => <Tap label={errorText(props.row.error)} onPress={() => open(props.row.id, "tries")}><Label size="xs" tone="red" center={props.center} text={errorText(props.row.error)} /></Tap>;
function ModelNotes(props: { row: Row }) {
  const inline = () => !separate("effort");
  const hasMarks = () => marked(props.row, inline());
  return <View class={`w-full min-w-0 flex-row items-center justify-center ${hasMarks() ? "gap-1.5" : ""}`}>
    <If when={hasMarks()}>
      <View class="h-4.5 max-w-full shrink-0 flex-row flex-wrap gap-1 overflow-hidden"><Marks row={props.row} inline={inline()} /></View>
    </If>
    <If when={props.row.error} else={
      <If when={renamed(props.row)}>{(name) => <Tap label={only("model", name(), name())} onPress={() => toggle("model", name())}><Label size="xs" tone="muted" center text={name()} /></Tap>}</If>
    }>
      <Failed row={props.row} center />
    </If>
  </View>;
}
const channelOf = (row: Row) => row.channel || t("requests.no_channel");
/** 放不下全部列的宽度。这时渠道和模型从窄的起步，再多分余下的宽度：数字列变宽时先占这份余量，不把表格撑出框。 */
export const fewerColumns = computed(() => pageWidth() < 1270);
const nameShare = () => (fewerColumns() ? 4 : 1);
/** 定宽用的文字最长多少，长名字不把别的列挤出去。格子里照写全文，拖宽能看全。 */
const clip = (text: string) => { const most = fewerColumns() ? 100 : 210; let width = 0; return [...text].filter((one) => (width += textWidth(one)) <= most).join(""); };

/** 接口药丸。走 WebSocket 的更深，悬停里写明；它只说网关到上游这一段，所以转换过的只看上游那个。 */
const wire = (id: Row["protocol"], ws: boolean): PillSpec & { tip: string } => ({ ...protocolPill(id), tone: protocolTone(id, ws), tip: [protocolPill(id).tip, ws && t("ui.over_ws")].filter(Boolean).join("\n") });
const direct = (row: Row) => (row.search_api ? apiPill(row) : wire(row.protocol, row.upstream_ws && !converted(row)));

function conversionTip(row: Row, upstream: Row["protocol"]) {
  const text = t("requests.protocol_conversion", { client: protocolPill(row.protocol).tip, upstream: protocolPill(upstream).tip });
  return row.upstream_ws ? `${text}\n${t("ui.over_ws")}` : text;
}

export function ProtocolConversion(props: { row: Row }) {
  return <If when={converted(props.row) ? props.row.upstream_protocol : undefined}>{(upstream) => (
    <View class="shrink-0 flex-row items-center gap-1" tooltip={tip(conversionTip(props.row, upstream()))}>
      <Label text="→" size="xs" tone="muted" />
      <Pill text={protocolPill(upstream()).text} tone={protocolTone(upstream(), props.row.upstream_ws)} />
    </View>
  )}</If>;
}

export const layout = createLayout("requests");
const separate = (key: "effort" | "session") => layout.isShown({ key, hidden: true });
const efforts = (r: Row) => {
  const list: PillSpec[] = r.effort ? [effortPill(r.effort)] : [];
  if (r.effort_sent && r.effort_sent !== r.effort) list.push({ ...effortPill(r.effort_sent), tip: t("requests.effort_sent", { name: r.effort_sent }) });
  return list;
};
const Efforts = (props: { row: Row }) => <Each of={efforts(props.row)} key={(p) => p.text}>{(p) => <Pill {...p()} />}</Each>;
function statusText(r: Row) {
  if (!r.flying) return codeOf(r) ? String(codeOf(r)) : RESULT[r.result].text;
  return t(r.awaiting_record ? "requests.awaiting_record_short" : r.stream && r.ttft_ms != null ? "requests.outputting_short" : "requests.running");
}
const triesText = (r: Row) => r.flying ? r.attempts ? "#" + r.attempts : "" : r.attempts > 1 ? t("requests.retried", { n: r.attempts - 1 }) : "";
const subagentText = (r: Row) => (r.class === "subagent" ? t("requests.subagent") : "");
/** 有数才写，没有就不占宽。 */
const some = (n: number, write: (n: number) => string) => (n ? write(n) : "");
const modelText = (r: Row) => [
  ...(separate("effort") ? [] : efforts(r).map((one) => one.text)), guardTip(r) && t("channels.guard_badge"), tierOf(r)?.text, r.compact && compactPill(r), compactOut(r), searchMark(r),
  r.error ? errorText(r.error) : renamed(r),
].filter(Boolean).join("   ");
const costText = (r: Row) => (r.flying ? "" : r.cost_usd === null ? (filterOf(r.cost_state) ? costName(filterOf(r.cost_state)!) : "–") : T.joined(T.parts("money", r.cost_usd, 4)));
const session: Column<Row> = {
  key: "session", hidden: true, fit: (r) => [r.session ? short(r.session) : "–", subagentText(r)], fitPadding: 14, get title() { return t("requests.session"); },
  hint: (row) => [row.session ? only("session", row.session, short(row.session)) : t("requests.no_session_id"), row.class === "subagent" && t("requests.subagent_request")].filter(Boolean).join("\n"),
  press: (row) => (row.session ? toggle("session", row.session) : open(row.id)),
  cell: (row) => <Label text={row().session ? short(row().session!) : "–"} mono={!!row().session} tone={row().session ? "default" : "faint"} />,
  second: (row) => <If when={row().class === "subagent"}><Subagent /></If>,
};

/** 一列只放一件事，列名就是它的名字；相关的小字在第二行。内容区窄时次要的列默认不显示，在列设置里能打开。 */
export const columns: Column<Row>[] = [
  { key: "time", fit: (r) => [when(r.time_ms), `${statusText(r)} ${triesText(r)}`], fitPadding: 8, get title() { return t("requests.time"); }, get note() { return t("requests.time_note"); }, sort: true, text: (row) => when(row.time_ms), press: (row) => open(row.id, row.result === "ok" ? "top" : "tries"), hint: () => t("requests.see_detail"),
    second: (row) => (
      <View class="min-w-0 flex-row items-center gap-1"><Status row={row()} compact /><Tries row={row()} compact /></View>
    ) },
  session,
  { key: "channel", get share() { return nameShare(); }, fit: (r) => [clip(channelOf(r)), clip(`${r.account}    `)], fitPadding: 4, get title() { return t("common.channel"); }, text: channelOf, press: (row) => toggle("channel", String(row.channel_id)), hint: (row) => only("channel", String(row.channel_id), row.channel || t("requests.no_channel_ones")),
    second: (row) => <If when={row().account}><Tap label={only("account", String(row().account_id), row().account)} onPress={() => toggle("account", String(row().account_id))}><Icon name={row().account.includes("@") ? "account" : "key"} size="sm" tone="muted" /><Label size="xs" tone="muted" center text={row().account} /></Tap></If> },
  { key: "model", get share() { return nameShare(); }, fit: (r) => [clip(r.model), clip(modelText(r))], fitPadding: 24, get title() { return t("common.model"); }, get note() { return t("requests.model_note"); }, press: (row) => toggle("model", row.model), hint: (row) => [only("model", row.model, row.model), ...marks(row)].join("\n"),
    cell: (row) => <View class="max-w-full min-w-0 flex-row items-center gap-2"><Brand name={modelBrand(row().model)} /><Label strong center text={row().model} tip={row().model} /></View>,
    second: (row) => <ModelNotes row={row()} /> },
  { key: "effort", hidden: true, fit: (r) => efforts(r).map((one) => one.text).concat("–"), fitPadding: 14, get title() { return t("requests.effort_short"); }, get note() { return t("requests.effort_note"); }, pills: (row) => (row.effort ? [effortPill(row.effort)] : []),
    press: (row) => (row.effort == null ? open(row.id) : toggle("effort", row.effort || "unset")), hint: (row) => (row.effort == null ? t("requests.see_detail") : only("effort", row.effort || "unset", row.effort || t("requests.unset"))),
    second: (row) => <If when={row().effort_sent && row().effort_sent !== row().effort ? row().effort_sent : undefined}>{(sent) => <Pill {...effortPill(sent())} tip={t("requests.effort_sent", { name: sent() })} />}</If> },
  { key: "protocol", get hidden() { return fewerColumns(); }, fit: (r) => [direct(r).text, converted(r) ? `→ ${protocolPill(r.upstream_protocol!).text} →` : "", r.task_query ? t("requests.task_query") : ""], fitPadding: 14, get title() { return t("common.api"); }, get note() { return t("requests.protocol_note"); }, pills: (row) => [direct(row)],
    press: (row) => toggle("protocol", apiOf(row)), hint: (row) => [only("protocol", apiOf(row), apiPill(row).text), row.search_api && apiPill(row).tip, converted(row) ? conversionTip(row, row.upstream_protocol!) : row.upstream_ws && t("ui.over_ws")].filter(Boolean).join("\n"),
    second: (row) => (
      <>
        <ProtocolConversion row={row()} />
        {/* 和箭头一样宽，药丸才和上一行的对齐。 */}
        <If when={converted(row())}><View class="w-3.5" /></If>
        <TaskQuery row={row()} />
      </>
    ) },
  { key: "client", fit: (r) => [r.client || "–"], fitPadding: 21, get title() { return t("requests.client"); }, hidden: true, press: (row) => (row.client ? toggle("client", row.client) : open(row.id)), hint: (row) => (row.client ? only("client", row.client, row.client) : t("requests.see_detail")),
    cell: (row) => <If when={row().client} else={<Label tone="faint" text="–" />}>{(name) => <Client name={name()} />}</If> },
  { key: "key", get title() { return t("common.key"); }, hidden: true, text: (row) => row.key || row.plugin || "–", press: (row) => (row.key ? toggle("key", row.key) : open(row.id)), hint: (row) => (row.key ? only("key", row.key, row.key) : t("requests.see_detail")) },
  { key: "input", get hidden() { return pageWidth() < 910; }, fit: (r) => [used(r) ? T.tokens(inputOf(r.usage)) : "", some(r.usage.cache_write, T.tokens)], fitPadding: 18, get title() { return t("common.input"); }, get note() { return t("requests.input_note"); }, sort: true, press: (row) => open(row.id, used(row) ? "cost" : "tries"), hint: () => t("requests.see_usage"),
    amount: { kind: "tokens", value: (row) => (used(row) ? inputOf(row.usage) : null) },
    second: (row) => <If when={row().usage.cache_write}>{(n) => <Cached kind="write" text={T.tokens(n())} note={row().usage.cache_write_1h ? t("requests.of_1h", { n: T.tokens(row().usage.cache_write_1h) }) : undefined} />}</If> },
  { key: "hit", get hidden() { return pageWidth() < 1120; }, fit: (r) => [T.percent(rateOf(r.usage) ?? 0, 1), some(r.usage.cache_read, T.tokens)], fitPadding: 18, get title() { return t("requests.hit_rate"); }, get note() { return `${t("common.cache_rate")}\n${t("requests.hit_note")}\n${T.bands("cache")}`; }, press: (row) => open(row.id, used(row) ? "cost" : "tries"), hint: () => t("requests.see_usage"),
    amount: { kind: "percent", tone: (row) => T.level.cache(rateOf(row.usage)), value: (row) => rateOf(row.usage) },
    second: (row) => <If when={row().usage.cache_read}>{(n) => <Cached kind="read" text={T.tokens(n())} />}</If> },
  { key: "output", get hidden() { return pageWidth() < 910; }, fit: (r) => [used(r) ? T.tokens(r.usage.output) : "", some(r.usage.reasoning, T.tokens)], fitPadding: 18, get title() { return t("common.output"); }, get note() { return t("requests.output_note"); }, press: (row) => open(row.id, used(row) ? "cost" : "tries"), hint: () => t("requests.see_usage"),
    // 进行中的还没有用量，写收到了多少。
    cell: (row) => <If when={row().flying && row().bytes ? `${Math.ceil(row().bytes! / 1024)} KB` : undefined} else={<Amount kind="tokens" value={used(row()) ? row().usage.output : null} />}>{(size) => <Label tone="muted" text={size()} tip={t("requests.received", { size: size() })} />}</If>,
    second: (row) => <If when={row().usage.reasoning}>{(n) => <Mini icon="reasoning" text={T.tokens(n())} tip={t("requests.reasoning_tokens")} />}</If> },
  { key: "cost", fit: (r) => [costText(r), [r.cost_peak && t("models.peak"), r.cost_over && `>${T.contextK(r.cost_over)}`].filter(Boolean).join("   ")], fitPadding: 10, get title() { return t("common.cost"); }, get note() { return t("common.cost_note"); }, sort: true, press: (row) => open(row.id, "cost"), hint: () => t("requests.see_cost"), cell: (row) => <Money row={row()} />, second: (row) => <CostNotes row={row()} /> },
  { key: "ttft", get hidden() { return pageWidth() < 1010; }, fit: (r) => [whole(r) ? t("ui.sync") : r.ttft_ms == null ? "" : T.duration(r.ttft_ms), separate("session") ? "" : subagentText(r)], fitPadding: 14, get title() { return t("common.ttft"); }, get note() { return T.bands("first"); }, sort: true, press: (row) => open(row.id, "tries"), hint: (row) => [whole(row) && t("requests.no_ttft"), t("requests.see_tries")].filter(Boolean).join("\n"),
    // 流式的没等到首字就失败了、还在进行的，仍写“–”。
    cell: (row) => <If when={whole(row())} else={<Amount kind="time" digits={2} tone={T.level.first(row().ttft_ms)} value={row().ttft_ms} />}><Label size="xs" tone="muted" text={t("ui.sync")} /></If>,
    second: (row) => <If when={row().class === "subagent" && !separate("session")}><Subagent /></If> },
  { key: "duration", fit: (r) => [T.duration(r.duration_ms), some(speedOf(r) ?? 0, T.speed)], fitPadding: 12, get title() { return t("requests.total"); }, get note() { return `${t("requests.total_note")}\n${t("common.pair", { name: t("requests.speed"), value: T.bands("speed") })}`; }, sort: true, press: (row) => open(row.id, "tries"), hint: () => t("requests.see_tries"),
    amount: { kind: "time", digits: 2, value: (row) => row.duration_ms },
    second: (row) => <If when={speedOf(row())}>{(speed) => <Mini icon="speed" tone={speedTone(row(), speed())} text={T.speed(speed())} tip={t("requests.speed")} />}</If> },
];

const hasPills = (r: Row) => marked(r, true) || r.search_api || r.task_query || r.cost_peak || r.cost_over || whole(r) || converted(r) || r.class === "subagent";
/** 窄屏一条一张卡。药丸都在同一行。 */
export function card(row: () => Row) {
  return (
    <View class="gap-1">
      <View class="h-5 flex-row items-center gap-2"><Brand name={modelBrand(row().model)} /><Label text={row().model} strong grow tip={row().model} /><View class="shrink-0"><Money row={row()} /></View></View>
      <If when={row().error}><Failed row={row()} /></If>
      <View class="min-h-5 flex-row items-center gap-1.5"><Label text={channelOf(row())} size="xs" tone="muted" grow tip={channelOf(row())} /></View>
      <View class="min-h-5 flex-row flex-wrap items-center gap-1.5"><Label text={when(row().time_ms)} size="xs" tone="muted" /><Status row={row()} compact /><Tries row={row()} compact /><Amount kind="time" digits={2} value={row().duration_ms} />
        <If when={!row().error && used(row())}><If when={row().ttft_ms}>{(ms) => <Mini icon="firstToken" tone={T.level.first(ms())} text={T.duration(ms())} tip={t("common.ttft")} />}</If><If when={speedOf(row())}>{(speed) => <Mini icon="speed" tone={speedTone(row(), speed())} text={T.speed(speed())} tip={t("requests.speed")} />}</If></If></View>
      <If when={hasPills(row())}><View class="min-h-5 flex-row flex-wrap items-center gap-1.5">
        <Marks row={row()} inline faced /><TaskQuery row={row()} /><CostNotes row={row()} />
        <If when={whole(row())}><Pill {...transportPill("sync")} tip={t("requests.no_ttft")} /></If>
        <If when={row().search_api || converted(row())}><View class="shrink-0 flex-row items-center gap-1"><Pill {...direct(row())} /><ProtocolConversion row={row()} /></View></If>
        <If when={row().class === "subagent"}><Subagent /><If when={row().session}>{(id) => <Label size="xs" tone="muted" text={t("requests.session_n", { id: short(id()) })} />}</If></If>
      </View></If>
      <If when={!row().error}>
        <If when={used(row())}><View class="min-h-5 flex-row flex-wrap items-center gap-x-2.5"><Mini icon="input" text={T.tokens(inputOf(row().usage))} tip={t("common.input")} /><Mini icon="output" text={T.tokens(row().usage.output)} tip={t("common.output")} /><If when={rateOf(row().usage)}>{(rate) => <View class="flex-row items-center gap-1"><Mini icon="cache" tone={T.level.cache(rate())} text={T.percent(rate(), 1)} tip={t("common.cache_rate")} /><Label size="xs" tone="muted" text={T.tokens(row().usage.cache_read)} tip={t("common.cache_read")} /></View>}</If>
          <If when={row().usage.cache_write}>{(n) => <Cached kind="write" text={T.tokens(n())} />}</If><If when={row().usage.reasoning}>{(n) => <Mini icon="reasoning" text={T.tokens(n())} tip={t("requests.reasoning_tokens")} />}</If></View></If>
      </If>
    </View>
  );
}
