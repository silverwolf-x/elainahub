import { t } from "nsh/i18n";
import { computed, effect, type JSX, signal, untracked, View, type ViewRef, windowSize } from "nsh";
import { type Bill, type Detail as Full, Failure, getRequest, getModels, rateOf, repriceRequest, type Row, say, type Try, why } from "../../api";
import * as T from "../../text";
import { Amount, Brand, Button, Client, complain, CopyButton, Drawer, effortPill, Empty, Label, Mini, modelBrand, Pill, protocolPill, Segments, StateMark, Stats, Switch, Tap, type StatItem, type Tone, transportPill } from "../../ui";
import { RequestPluginRows, usePluginViews, type ViewGot } from "../plugins/Views";
import { word } from "../plugins/data";
import { approximate, SearchLine } from "./Cost";
import { CostNotes, errorText, guardTip, ProtocolConversion, RESULT, short, speedOf, speedTone, Status, TaskQuery, tierOf, transportOf, whole, compactLine, compactSize, searchText, apiOf, apiPill } from "./cells";
import { all, change, flying, type Kind, merged, open, opened, type Part, RECORD_GRACE_MS, reload, rows, sum } from "./state";
import { showPriceForm } from "../Models";
import { showPlugin } from "../Plugins";

const TIMES = [
  ["sent_ms", "requests.timing_sent"], ["first_byte_ms", "requests.timing_byte"],
  ["first_content_ms", "requests.timing_content"], ["first_text_ms", "requests.timing_text"],
  ["last_output_ms", "requests.timing_last"], ["upstream_end_ms", "requests.timing_end"],
  ["cleanup_ms", "requests.timing_cleanup"],
] as const;

function attemptTimes(one: Try) {
  const timing = one.timing;
  if (!timing) return t("requests.no_record");
  return TIMES.flatMap(([field, label]) => {
    const value = timing[field];
    return value == null ? [] : [t("common.pair", { name: t(label), value: T.duration(value) })];
  }).join(" · ");
}

const LINES = { get input() { return t("common.input"); }, get cache_read() { return t("common.cache_read"); }, get cache_write() { return t("requests.cache_write_5m"); }, get cache_write_1h() { return t("requests.cache_write_1h"); }, get output() { return t("common.output"); } };

/** 让金额不准的说明，写进 doubts，不再当普通说明列一遍。 */
const DOUBTS = ["upstream.incomplete", "bill.no_tier", "bill.capped", "bill.cache_guessed"];
const unpriced = (bill: Bill) => bill.state === "unpriced" && !bill.pending;
/** 缺价而且填了价能重算的才上警告色、给填价按钮。 */
const fillable = (full: Full, bill: Bill) => full.can_reprice && unpriced(bill);
/** 去填价。认得出官方型号的直达模型页的填价表单；认不出的名字只有费用插件的设置能填。 */
async function fillPrice(model: string) {
  try {
    const official = (await getModels()).names.find((one) => one.official === model || one.members.some((member) => member.model === model))?.official;
    opened.set(null);
    if (official) showPriceForm(official);
    else showPlugin("cost");
  } catch (error) {
    complain(error);
  }
}
/** 这次尝试的金额为什么不能照单全收，可以不止一条。网关只告诉整个请求取消了，那就是最后一次尝试。 */
function doubts(full: Full, bill: Bill): string[] {
  const told = bill.note.filter((one) => one.key !== "upstream.incomplete" && DOUBTS.includes(one.key)).map(say);
  const out: string[] = [];
  const cut = bill.note.some((one) => one.key === "upstream.incomplete");
  // 缺档位之类也会记成部分，用量全不全要看这次尝试自己的。
  const short = bill.state === "partial" && full.tries.find((one) => one.seq === bill.seq)?.usage_state !== "complete";
  if (bill.state === "unknown") out.push(t("requests.bill_unknown"));
  else if (cut) out.push(t("requests.bill_cut"));
  else if (short) out.push(t(full.result === "canceled" && bill.seq === full.tries.at(-1)?.seq ? "requests.bill_canceled" : "requests.bill_part"));
  if (unpriced(bill) && !bill.searches) out.push(t(bill.search ? "requests.bill_unpriced_search" : "requests.bill_unpriced"));
  if (bill.state === "off") out.push(t("requests.bill_off"));
  if (bill.state === "unclassified") out.push(t("requests.bill_gone"));
  return [...out, ...told];
}
type Pair = [name: string, value: string];
const DIFF = {
  changed: { sign: "~", label: "requests.headers_changed", box: "bg-warning-soft", tone: "yellow" },
  added: { sign: "+", label: "requests.headers_added", box: "bg-success-soft", tone: "green" },
  removed: { sign: "−", label: "requests.headers_removed", box: "bg-destructive-soft", tone: "red" },
  same: { sign: "=", label: "requests.headers_same", box: "", tone: "muted" },
} as const;
/** 编号类的头：请求、会话、跟踪、组织和账号编号，还有来源地址。密钥在网关里就遮住了，不归它管。 */
const ID_HEADER = /[-_]id$|session|thread|trace|affinity|organization|workspace|-project$|^cf-ray$|^cf-connecting-ip$|^x-real-ip$|^x-forwarded-for$|^baggage$/i;
/** 截图和分享时不想露出编号就打开，复制的内容跟着变。只在这次打开的页面里有效。 */
const hideIds = signal(false);
const shown = (name: string, value: string) => hideIds() && ID_HEADER.test(name) ? "••••" : value;
type Change = { name: string; before: string | null; after: string | null; kind: keyof typeof DIFF };

function compare(before: Pair[], after: Pair[] | null) {
  const collect = (pairs: Pair[]) => {
    const entries = new Map<string, { name: string; values: string[] }>();
    for (const [name, value] of pairs) {
      const key = name.toLowerCase();
      const entry = entries.get(key);
      if (entry) entry.values.push(value);
      else entries.set(key, { name, values: [value] });
    }
    return entries;
  };
  const left = collect(before), right = collect(after ?? []);
  const list: Change[] = [], same: Change[] = [];
  const counts = { changed: 0, added: 0, removed: 0, same: 0 };
  for (const key of new Set([...left.keys(), ...right.keys()])) {
    const a = left.get(key), b = right.get(key);
    const oldValue = a?.values.join(", ") ?? null;
    const newValue = b?.values.join(", ") ?? null;
    const kind = after === null || oldValue === newValue ? "same"
      : oldValue === null ? "added" : newValue === null ? "removed" : "changed";
    // 没送出就没有对照，只列不计数。
    if (after !== null) counts[kind]++;
    (kind === "same" ? same : list).push({ name: (a ?? b)!.name, before: oldValue, after: newValue, kind });
  }
  return { list: [...list, ...same], counts };
}

function changes(full: Full, attempt?: Try) {
  const trace = attempt?.header_trace;
  const unsent = !attempt || trace?.send === "not_sent";
  const request = unsent ? null : trace?.ws_request.length ? trace.ws_request : attempt.req_headers;
  const response = [...(trace?.ws_response.length ? trace.ws_response : attempt?.res_headers ?? []), ...(attempt?.stream_headers ?? [])];
  const block = (id: string, title: string, before: Pair[], after: Pair[] | null, status = "") => {
    const truncated = (pairs: Pair[]) => pairs.some(([name, value]) =>
      (value === "" && name.startsWith("[") && name.includes(" 16 KiB")) || value.endsWith(" (truncated)"));
    const note = [status, (truncated(before) || (after && truncated(after))) && t("requests.headers_truncated")].filter(Boolean).join(" · ");
    return { id, title, note, ...compare(before, after) };
  };
  return [
    block("request", t("requests.headers_request"), full.req_headers, request,
      unsent ? t("requests.headers_not_sent") : trace?.send === "reused_websocket" ? t("requests.headers_ws_reused") : ""),
    block("response", t("requests.headers_response"), response, full.sent_headers,
      full.early_headers === true ? t("requests.headers_early") : ""),
  ];
}

type HeaderBlock = ReturnType<typeof changes>[number];

function HeaderDiff(props: { block: HeaderBlock }) {
  const counts = () => (["changed", "added", "removed", "same"] as const).filter((key) => props.block.counts[key]);
  return (
    <View class="overflow-hidden rounded-lg border border-border">
      <View class="min-h-8 flex-row flex-wrap items-center gap-x-2 border-b border-line bg-head px-2.5 py-1">
        <Label text={props.block.title} size="xs" strong wrap />
        <Label text={props.block.note} size="xs" tone="muted" wrap grow />
        <Each of={counts()} key={(key) => key}>{(key) => (
          <Label text={DIFF[key()].sign + props.block.counts[key()]} size="xs" tone="muted" tip={t(DIFF[key()].label, { n: props.block.counts[key()] })} />
        )}</Each>
      </View>
      <Each of={props.block.list} key={(row) => row.name}>{(row) => (
        <View class={`gap-1 px-2.5 py-1 ${windowSize().width < 520 ? "" : "flex-row items-start gap-2"} ${DIFF[row().kind].box}`}>
          <View class={windowSize().width < 520 ? "" : "w-36 shrink-0"}><Label text={row().name} size="xs" mono wrap /></View>
          <View class="min-w-0 flex-1 flex-row items-start gap-1.5">
            <Label text={row().before === null ? "–" : shown(row().name, row().before!)} size="xs" mono tone="muted" wrap grow />
            <If when={row().kind !== "same"}>
              <Label text="→" size="xs" tone={DIFF[row().kind].tone} />
              <Label text={row().after === null ? "–" : shown(row().name, row().after!)} size="xs" mono wrap grow strong />
            </If>
          </View>
        </View>
      )}</Each>
    </View>
  );
}

type ComparedValues = [client: string | null, sent: string | null, returned: string | null];
type Field = "model" | "effort" | "tier" | "top_p";
type Evidence = Map<number, Map<Field, { value: string; hint: string }>>;

function requestViews(list: ViewGot[]) {
  const evidence: Evidence = new Map();
  const views = list.flatMap((one) => {
    if (!one.table || !["codex-guard", "model-check"].includes(one.id)) return [one];
    const table = one.table;
    const columns = new Map(table.columns.map((column, i) => [column.key, i]));
    const rows = table.rows.slice(0, 20).filter((row) => {
      const read = (key: string) => String(row[columns.get(key) ?? -1] ?? "");
      const verdict = read("verdict");
      if (verdict === "no_evidence" || verdict === "insufficient") return false;
      const raw = read(one.id === "codex-guard" ? "signal" : "field");
      const field = one.id === "codex-guard"
        ? raw === "model" || raw === "top_p" ? raw : null
        : ["model_hdr", "model_first", "model_last", "fallback"].includes(raw) ? "model"
          : raw === "effort" || raw === "tier" ? raw : null;
      const seq = Number(read("seq"));
      if (!field || !seq) return true;
      const items = evidence.get(seq) ?? new Map();
      const value = read("reported");
      const description = one.id === "codex-guard"
        ? say(row[columns.get("detail") ?? -1] as Parameters<typeof say>[0])
        : word(one.id, `value_field_${raw}`, table.columns[columns.get("field") ?? -1]?.values?.[raw]) || raw;
      const previous = items.get(field);
      items.set(field, { value: previous?.value || value, hint: [previous?.hint, description || value].filter(Boolean).join("\n") });
      evidence.set(seq, items);
      return false;
    });
    const compact = one.id === "codex-guard" && rows.every((row) => row[columns.get("signal") ?? -1] === "safety");
    return rows.length || one.press ? [{ ...one, table: { ...table,
      columns: compact ? table.columns.filter((column) => column.key === "signal") : table.columns,
      rows: compact ? rows.map((row) => [row[columns.get("signal") ?? -1]]) : rows,
    } }] : [];
  });
  return { evidence, views };
}

function comparisons(full: Full, attempt: Try, evidence: Evidence) {
  const effort = (value?: string | null) => value ? effortPill(value).text : null;
  const fields: { key: Field; name: string; values: ComparedValues }[] = [
    { key: "model", name: t("common.model"), values: [full.model || null, attempt.model_sent || null, attempt.model_last || null] },
    { key: "effort", name: t("requests.effort"), values: [effort(full.effort), effort(attempt.effort_sent), effort(attempt.effort_reported)] },
    { key: "tier", name: t("requests.tier"), values: [full.tier || null, attempt.tier_sent || null, attempt.tier_reported || null] },
    { key: "top_p", name: "top_p", values: [null, attempt.top_p_sent == null ? null : String(attempt.top_p_sent), attempt.top_p_reported == null ? null : String(attempt.top_p_reported)] },
  ];
  return fields.flatMap(({ key, name, values }) => {
    const [client, sent, returned] = values;
    const known = evidence.get(attempt.seq)?.get(key);
    const normalize = (value: string | null) => key === "tier" && value === "priority" ? "fast" : value;
    const expected = sent ?? client;
    const different = returned !== null && expected !== null && normalize(expected) !== normalize(returned)
      && !(key === "model" && attempt.model_matches_sent);
    const low = key === "top_p" && sent === null && returned !== null && Math.abs(Number(returned) - 0.98) < 0.0005;
    const warn = !!known || different || low;
    if (!warn && (key === "top_p" || normalize(client) === normalize(sent))) return [];
    if (!warn && sent === null) return [];
    if (warn && !different && !low && known?.value) values[2] = key === "effort" ? effort(known.value) : known.value;
    return [{ name, values, warn, hint: known?.hint }];
  });
}

const COMPARE_COLUMNS = ["requests.compare_client", "requests.compare_sent", "requests.compare_returned"] as const;
const COMPARE_CELL = "min-w-0 flex-1";
const COMPARE_NAME = "w-28 shrink-0";

function Comparison(props: { full: Full; attempt: Try; evidence: Evidence }) {
  const narrow = () => windowSize().width < 520;
  const rows = computed(() => comparisons(props.full, props.attempt, props.evidence));
  return (
    <If when={rows().length > 0}>
      <View class="min-w-0 overflow-hidden rounded-lg border border-border">
        <View class="flex-row items-start gap-2 bg-head px-2 py-1">
          <If when={!narrow()}><View class={COMPARE_NAME} /></If>
          <Each of={COMPARE_COLUMNS} key={(key) => key}>{(key) => (
            <View class={COMPARE_CELL}><Label text={t(key())} size="xs" tone="muted" wrap strong /></View>
          )}</Each>
        </View>
        <Each of={rows()} key={(row) => row.name}>{(row) => (
          <View class={`gap-1 border-t border-line px-2 py-1.5 ${narrow() ? "" : "flex-row items-start gap-2"}`}>
            <View class={narrow() ? "flex-row flex-wrap items-center gap-2" : COMPARE_NAME}>
              <Label text={row().name} size="xs" tone="default" wrap strong />
            </View>
            <View class={narrow() ? "min-w-0 flex-row items-start gap-2" : "min-w-0 flex-1 flex-row items-start gap-2"}>
              <Each of={COMPARE_COLUMNS} key={(key) => key}>{(key) => {
                const index = () => COMPARE_COLUMNS.indexOf(key());
                const value = () => row().values[index()];
                const warn = () => index() === 2 && row().warn;
                const same = () => index() > 0 && value() !== null && value() === row().values[index() - 1];
                const hint = () => warn() ? [t("requests.compare_warning"), row().hint].filter(Boolean).join("\n")
                  : same() ? t("requests.compare_same", { value: value()! }) : value() ?? t("requests.compare_empty");
                return <View class={COMPARE_CELL}><View class="min-w-0 flex-row items-start gap-1">
                  <If when={warn()}><Mini icon="warn" tone="yellow" tip={hint()} /></If>
                  <Label text={same() && !warn() ? "=" : value() ?? "–"} size="xs" tone={warn() ? "yellow" : "default"} wrap tip={hint()} />
                </View></View>;
              }}</Each>
            </View>
          </View>
        )}</Each>
      </View>
    </If>
  );
}

function asText(full: Full) {
  const headers = (label: string, pairs: Pair[]) => [label, ...pairs.map(([key, value]) => key + ": " + shown(key, value))].join("\n");
  return [
    `#${full.id}`, say(full.error),
    headers(t("requests.compare_client"), full.req_headers),
    headers(t("requests.headers_response"), full.sent_headers),
    ...full.tries.flatMap((one) => [
      t("requests.attempt_n", { n: one.seq }), one.channel, say(one.error || one.rule), attemptTimes(one),
      one.timing?.unknown_event && t("requests.timing_unknown_event", { name: one.timing.unknown_event }),
      one.ws_fallback && wsLine(one),
      headers(t("requests.compare_sent"), one.req_headers),
      headers(t("requests.compare_returned"), one.res_headers),
      one.stream_headers.length && headers(t("requests.stream_headers"), one.stream_headers),
      one.header_trace?.ws_request.length && headers("WebSocket →", one.header_trace.ws_request),
      one.header_trace?.ws_response.length && headers("WebSocket ←", one.header_trace.ws_response),
    ]),
    ...full.bill.filter((bill) => bill.source).map((bill) => t("requests.attempt_n", { n: bill.seq }) + " · " +
      t("requests.price_source", { source: bill.source === "manual" ? t("requests.price_manual") : t("requests.price_table", { date: bill.source }) })),
  ].filter(Boolean).join("\n\n");
}

/** 一次尝试在上游各阶段用了多久。 */
function phases(one: Try, stream: boolean) {
  const duration = Math.max(0, one.duration_ms ?? 0);
  const { sent_ms: sent, first_content_ms: content, last_output_ms: last } = one.timing ?? {};
  // 缺一个时间就是不知道，不补 0，也不拿整段顶替。
  if (!stream || sent == null || content == null || last == null) return { duration, parts: null };
  const first = Math.min(duration, Math.max(0, content - sent));
  const end = Math.min(duration, Math.max(first, last - sent));
  return { duration, parts: { first, output: end - first, tail: duration - end } };
}

function summary(row: Row & { first_text_ms?: number | null }, attempt?: Try): StatItem[] {
  const speed = speedOf(row);
  const first: StatItem = { key: "first", label: t("common.ttft"), icon: "firstToken",
    value: row.ttft_ms == null ? "–" : T.duration(row.ttft_ms),
    tone: row.ttft_ms == null ? "faint" : T.level.first(row.ttft_ms), tip: whole(row) ? t("requests.no_ttft") : T.bands("first"),
    ...(row.first_text_ms == null ? {} : { note: <Label size="xs" tone="muted" text={t("requests.first_text", { time: T.duration(row.first_text_ms) })} tip={t("requests.first_text_note")} /> }) };
  const duration: StatItem = { key: "duration", label: t("requests.total"), icon: "duration", value: T.duration(row.duration_ms), tip: t("requests.total_note") };
  if (row.flying) return [...(row.ttft_ms == null ? [] : [first]), duration,
    ...(row.bytes ? [{ key: "bytes", label: t("requests.bytes_received"), icon: "input" as const, value: `${Math.ceil(row.bytes / 1024)} KB` }] : [])];
  const output = row.stream && attempt && phases(attempt, true).parts?.output;
  return [first, { key: "output", label: t("common.output"), icon: "output", value: output ? T.duration(output) : "–",
    ...(speed == null ? {} : { note: <Label size="xs" tone={speedTone(row, speed)} text={T.speed(speed)} tip={t("requests.speed_window")} /> }) },
    duration, { key: "cost", label: t("common.cost"), icon: "cost", value: row.cost_usd == null ? "–" : T.money(row.cost_usd),
      ...(approximate(row.cost_state, row.cost_usd) ? { sign: "≈", spoken: t("ui.about", { value: T.money(row.cost_usd!) }) } : {}) }];
}

function timeline(full: Full, evidence?: Evidence) {
  // 并进来的更早几次排在前面。插件的标记按 seq 对，只认这次请求自己的。
  const all = [...full.earlier, ...full.tries], own = new Set(full.tries);
  const origin = all.find((one) => one.started_ms != null)?.started_ms ?? 0;
  let cursor = 0, span = 0;
  const groups: { one: Try; last: boolean; count: number; duration: number; error: string; model: string; modelHint: string; fallback: string; runs: { start: number; end: number; parts: Parameters<typeof Segments>[0]["parts"]; hint: string }[] }[] = [];
  for (const one of all) {
    const last = one === full.tries.at(-1);
    const ok = last && full.result === "ok";
    const start = one.started_ms == null ? cursor : Math.max(0, one.started_ms - origin);
    const { duration, parts: known } = phases(one, full.stream);
    const end = start + duration;
    cursor = end;
    const check = own.has(one) ? evidence?.get(one.seq)?.get("model") : undefined;
    const reported = check?.value;
    const model = last ? "" : !one.model_matches_sent && one.model_last !== one.model_sent ? one.model_last ?? reported ?? "" : reported ?? "";
    const error = last && full.error ? "" : errorText(one.error || one.rule || "");
    const fallback = one.ws_fallback ? wsLine(one) : "";
    const previous = groups.at(-1);
    const group = !last && previous && previous.one.channel_id === one.channel_id && previous.one.account_id === one.account_id
      && previous.one.status === one.status && previous.error === error && previous.model === model && previous.fallback === fallback
      ? previous : { one, last, count: 0, duration: 0, error, model, modelHint: "", fallback, runs: [] };
    group.count++;
    group.duration += duration;
    if (check?.hint && !group.modelHint.includes(check.hint)) group.modelHint = [group.modelHint, check.hint].filter(Boolean).join("\n");
    if (group !== previous) groups.push(group);
    span = Math.max(span, end);
    const parts: Parameters<typeof Segments>[0]["parts"] = !ok ? [{ key: "failed", size: duration, tone: one.status >= 500 ? "red" : "yellow" }]
      : !known ? [{ key: "whole", size: duration, tone: full.stream ? "default" : "blue" }]
      : ([{ key: "first", size: known.first, tone: "default" }, { key: "output", size: known.output, tone: "blue" }, { key: "tail", size: known.tail, tone: "default" }] as const).filter((part) => part.size > 0);
    const hint = known ? t("requests.timeline_parts", { first: T.duration(known.first), output: T.duration(known.output), tail: T.duration(known.tail) })
      : full.stream ? t("requests.timeline_unknown", { time: T.duration(duration) }) : T.duration(duration);
    if (end > start) group.runs.push({ start, end, parts, hint });
  }
  return { groups, span };
}

function Timeline(props: { data: ReturnType<typeof timeline>["groups"][number]; span: number; track?: boolean }) {
  return <If when={props.track || (props.data.runs.length > 0 && props.span > 0)}>
    <View class={`w-full flex-row ${props.track ? "h-2 rounded-full bg-track" : ""}`}>
      <Each of={props.data.runs} key={(_, i) => i}>{(run, i) => (
        <>
          <View style={{ flexBasis: 0, flexGrow: Math.max(0, run().start - (props.data.runs[i() - 1]?.end ?? 0)) }} />
          <View class="min-w-0" style={{ flexBasis: 0, flexGrow: run().end - run().start }}><Segments label={run().hint} hint={run().hint} contiguous parts={run().parts} /></View>
        </>
      )}</Each>
      <View style={{ flexBasis: 0, flexGrow: Math.max(0, props.span - (props.data.runs.at(-1)?.end ?? 0)) }} />
    </View>
  </If>;
}

function Attempts(props: { full: Full; evidence: Evidence }) {
  const data = computed(() => timeline(props.full, props.evidence));
  return <>
    <If when={props.full.earlier_omitted}><Label size="xs" tone="muted" wrap text={t("requests.earlier_omitted", { n: props.full.earlier_omitted })} /></If>
    <Each of={data().groups} key={(_, i) => i}>{(group) => {
    const one = () => group().one;
    const look = () => RESULT[group().last ? props.full.result : "error"];
    return <View class="gap-1">
      <View class="flex-row items-start gap-2">
        <View class="min-w-0 flex-1 flex-row flex-wrap items-center gap-2">
          <StateMark icon={look().icon} tone={one().status >= 400 ? T.level.status(one().status) as Tone : look().tone}
            text={(one().status ? String(one().status) : t("requests.no_reply")) + (group().count > 1 ? ` ×${group().count}` : "")} />
          <Where one={one()} size="xs" />
          <If when={one().why}><Pill text={say(one().why)} tip={t("requests.why_picked")} /></If>
          <If when={group().model}><Mini icon="warn" tip={[t("requests.compare_warning"), group().modelHint].filter(Boolean).join("\n")} text={group().model} tone="yellow" /></If>
        </View>
        <View class="shrink-0">
          <Label size="xs" text={group().last && props.full.result === "ok" && group().duration < 1
            ? T.duration(0) : group().duration > 0 ? T.duration(group().duration) : "–"} />
        </View>
      </View>
      <If when={group().error}><Label size="xs" wrap text={group().error} /></If>
      <If when={group().fallback}><Label size="xs" tone="yellow" wrap text={group().fallback} /></If>
      <Timeline data={group()} span={data().span} track />
    </View>;
  }}</Each></>;
}

const COST_ICONS = { input: "input", cache_read: "cache", cache_write: "cacheWrite", cache_write_1h: "cacheWrite", output: "output" } as const;
function Costs(props: { full: Full }) {
  const tries = computed(() => new Map(props.full.tries.map((one) => [one.seq, one])));
  const billed = computed(() => props.full.bill.filter((bill) => bill.usd !== 0 || bill.searches?.per_call === null));
  const narrow = () => windowSize().width < 520;
  return <>
    <CostNotes row={props.full} detail />
    <If when={!props.full.bill.length}><Label size="xs" tone="muted" wrap text={t("requests.bill_unknown")} /></If>
    <Each of={billed()} key={(bill) => bill.seq}>{(bill) => {
      const usage = () => tries().get(bill().seq)?.usage ?? props.full.usage;
      return <View class="gap-1">
        <If when={billed().length > 1}><View class="flex-row items-center gap-2"><Label strong grow text={tries().get(bill().seq)?.channel || t("requests.attempt_n", { n: bill().seq })} /><Amount kind="money" digits={4} value={bill().usd} approx={approximate(bill().state, bill().usd)} /></View></If>
        <If when={bill().source === "manual"}><View class="flex-row"><Pill text={t("requests.price_manual")} /></View></If>
        <Each of={bill().lines.filter((one) => one.tokens > 0)} key={(one) => one.kind}>{(one) => (
          <View class={narrow() ? "gap-1 border-b border-line py-1" : "min-h-8 flex-row items-center border-b border-line"}>
            <View class="min-w-0 flex-1 flex-row items-center gap-1.5">
              <Mini icon={COST_ICONS[one().kind]} tip={LINES[one().kind]} text={LINES[one().kind]} />
              <If when={one().kind === "cache_read" && rateOf(usage()) != null}><Label size="xs" tone={T.level.cache(rateOf(usage()))} text={T.percent(rateOf(usage()) ?? 0, 1)} /></If>
              <If when={one().kind === "output" && usage().reasoning}><Mini icon="reasoning" tip={t("requests.of_reasoning", { n: T.count(usage().reasoning) })} text={T.count(usage().reasoning)} /></If>
            </View>
            <View class="flex-row items-center">
              <View class={narrow() ? "flex-1" : "w-16 items-end"}><Label size="xs" text={T.count(one().tokens)} /></View>
              <View class="w-20 items-end"><Label size="xs" tone="muted" text={T.price(one().per_million)} /></View>
              <View class="w-20 items-end"><Amount kind="money" digits={4} value={one().usd} /></View>
            </View>
          </View>
        )}</Each>
        <If when={bill().searches}>{(searches) => <SearchLine searches={searches()} narrow={narrow()} />}</If>
        <If when={doubts(props.full, bill()).length}><Label size="xs" tone={fillable(props.full, bill()) ? "yellow" : "muted"} wrap text={doubts(props.full, bill()).join(" · ")} /></If>
        <If when={fillable(props.full, bill()) || (props.full.can_reprice && bill().searches?.per_call === null)}><View class="flex-row"><Button size="sm" icon="edit" text={t("requests.fill_price")} onPress={() => void fillPrice(tries().get(bill().seq)?.model_sent || props.full.model)} /></View></If>
      </View>;
    }}</Each>
  </>;
}

/** 点了关抽屉，只看和它一样的请求。 */
const See = (props: { kind: Kind; value: string; name: string; children?: JSX.Element }) => <Tap label={t("requests.filter", { name: props.name })} onPress={() => { opened.set(null); change({ [props.kind]: props.value }); }}>{props.children}</Tap>;
/** 渠道和账号，各点各的。没选到渠道的编号是 0。 */
const Where = (props: { one: Pick<Row, "channel" | "channel_id" | "account" | "account_id">; size?: "xs" }) => (
  <View class="min-w-0 shrink flex-row items-center gap-1">
    <If when={props.one.channel} else={<Label size={props.size} tone="muted" text={t("requests.no_channel")} />}><See kind="channel" value={String(props.one.channel_id)} name={props.one.channel}><Label size={props.size} text={props.one.channel} /></See></If>
    <If when={props.one.account}><Label size={props.size} tone="muted" text="·" /><See kind="account" value={String(props.one.account_id)} name={props.one.account}><Label size={props.size} text={props.one.account} /></See></If>
  </View>
);

export function Detail() {
  const full = signal<Full | null>(null);
  const repricing = signal(new Set<number>());
  const failed = signal("");
  const plugins = usePluginViews({ slot: "request", get subject() { return full()?.tries.length ? full()?.id : undefined; } });
  const pluginRows = computed(() => requestViews(plugins()));
  const last = () => full()?.tries.at(-1);
  const tried = (got: Full) => got.earlier.length + got.tries.length;
  const single = computed(() => full() && tried(full()!) === 1 ? timeline(full()!) : null);
  const blocks = computed(() => {
    const record = full();
    return record ? changes(record, last()).filter((block) => block.list.length || block.note) : [];
  });
  const places: Partial<Record<Part, ViewRef>> = {};
  const show = (part: Part) => setTimeout(() => places[part]?.reveal({ vertical: "start", animated: false }), 0);
  async function reprice(id: number) {
    if (repricing().has(id)) return;
    repricing.update((old) => new Set(old).add(id));
    try {
      await repriceRequest(id);
      const got = await getRequest(id);
      if (opened()?.id === id) full.set(got);
      await Promise.all([reload(), sum()]);
    } catch (error) {
      complain(error);
    } finally {
      repricing.update((old) => new Set([...old].filter((one) => one !== id)));
    }
  }
  /** 进行中的库里还没有，只有在途表里这一行；编号结束前后不变。 */
  const inflight = () => { const id = opened()?.id; const one = id ? flying().get(id) : undefined; return one && !all().some((row) => row.id === id) ? one : undefined; };
  const live = computed(() => { const one = inflight(); return !!one && !one.ended; });
  // tries 大于 0：刚结束的那一条可能还没写进库，没取到就再取几次。
  const load = async (id: number, part: Part, tries: number) => {
    const selection = opened();
    failed.set("");
    try {
      const got = await getRequest(id);
      if (opened() !== selection) return;
      full.set(got);
      // 一次尝试都没有时，原因只写在最上面的概要里，不能滚过去。
      show(part === "tries" && tried(got) <= 1 ? "top" : part);
    } catch (error) {
      if (opened() !== selection) return;
      if (tries > 0 && error instanceof Failure && error.status === 404) {
        setTimeout(() => { if (opened() === selection) void load(id, part, tries - 1); }, 500);
      } else failed.set(why(error));
    }
  };
  // 切换记录或实时行结束时读取详情，加载过程中的信号不触发重取。
  effect(() => { const now = opened(), busy = live(); untracked(() => { full.set(null); failed.set(""); if (now && !busy) void load(now.id, now.part, inflight() ? RECORD_GRACE_MS / 500 : 0); }); });
  const row = (): Row | null => full() ?? merged().find((one) => one.id === opened()?.id) ?? inflight()?.row ?? null;
  const beside = (by: number) => { const at = rows().findIndex((one) => one.id === opened()?.id); return at < 0 ? undefined : rows()[at + by]; };
  const step = (by: number) => { const next = beside(by); if (next) open(next.id); };
  const bare = () => full() !== null && !full()!.tries.length;
  return (
    <Drawer open={!!opened()} onClose={() => opened.set(null)} title={t("requests.detail")} note={opened() ? `#${opened()!.id}` : ""} contentClass="gap-3 px-5 pb-4"
      footer={<>
        <If when={full()}>{(detail) => <CopyButton label={t(hideIds() ? "requests.copy_no_ids" : "requests.copy_masked")} text={() => asText(detail())} />}</If>
        <If when={full()?.can_reprice}><Button size="sm" variant="ghost" icon="refresh" text={t("requests.reprice")} busy={repricing().has(full()!.id)} onPress={() => void reprice(full()!.id)} /></If>
        <View class="flex-1" />
        <Button size="sm" icon="up" text={t("requests.prev")} disabled={!beside(-1)} onPress={() => step(-1)} />
        <Button size="sm" icon="down" text={t("requests.next")} disabled={!beside(1)} onPress={() => step(1)} />
      </>}>
      <If when={row()}>{(row) => (
        <View class="gap-2 pt-5" ref={(view: ViewRef) => (places.top = view)}>
          <View class="flex-row items-center gap-2">
            <If when={!bare()}><Brand name={modelBrand(row().model)} /><View class="min-w-0 flex-1 flex-row"><See kind="model" value={row().model} name={row().model}><Label text={row().model} size="base" strong wrap /></See></View></If>
            <Status row={row()} />
            <If when={row().attempts > 1}><Label size="xs" tone="yellow" text={row().flying ? t("requests.attempt_n", { n: row().attempts }) : t("requests.retried", { n: row().attempts - 1 })} /></If>
          </View>
          <If when={row().error}><Label text={errorText(row().error)} tone="red" wrap /></If>
          <If when={!bare()}>
            <View class="flex-row flex-wrap items-center gap-1.5">
              <View class="shrink-0 flex-row items-center gap-1"><See kind="protocol" value={apiOf(row())} name={apiPill(row()).text}><Pill {...apiPill(row())} /></See><ProtocolConversion row={row()} /></View>
              <TaskQuery row={row()} />
              <If when={row().effort}>{(effort) => <See kind="effort" value={effort()} name={effort()}><Pill {...effortPill(effort())} /></See>}</If>
              <If when={guardTip(row())}>{(hint) => <Pill text={t("channels.guard_badge")} tip={hint()} tone="yellow" />}</If>
              <If when={tierOf(row())}>{(tier) => <Pill {...tier()} />}</If>
              <If when={transportOf(row()) !== "stream"}><See kind="transport" value={transportOf(row())} name={transportPill(transportOf(row())).text}><Pill {...transportPill(transportOf(row()))} /></See></If>
            </View>
            <View class="flex-row flex-wrap items-center gap-x-3 gap-y-1">
              <Label size="xs" tone="muted" text={`${T.date(row().time_ms)} ${T.clock(row().time_ms)}`} />
              <Where one={row()} size="xs" />
              <If when={full()?.tries.length === 1 && !full()!.earlier.length && last()?.why}><Pill text={say(last()?.why)} tip={t("requests.why_picked")} /></If>
              <If when={row().client}><See kind="client" value={row().client} name={row().client}><Client name={row().client} /></See></If>
              <If when={row().class === "main" || row().class === "subagent"}><Pill text={t(row().class === "main" ? "requests.main_agent" : "requests.subagent")} /></If>
              <If when={row().session}>{(id) => <Button size="sm" icon="sessions" text={t("requests.session_n", { id: short(id()) })} onPress={() => { opened.set(null); change({ session: id() }); }} />}</If>
            </View>
            <View class="pt-1"><Stats columns={windowSize().width < 760 ? 2 : 4} items={summary(row(), last())} /></View>
            <If when={single()}>{(data) => <><If when={row().stream || row().result !== "ok"}><Timeline data={data().groups[0]} span={data().span} /></If><If when={last()?.ws_fallback}><Label size="xs" tone="yellow" wrap text={wsLine(last()!)} /></If></>}</If>
          </If>
        </View>
      )}</If>
      <If when={failed()}><Empty icon="warn" title={t("requests.detail_failed")} text={failed()}><Button text={t("common.retry")} icon="refresh" onPress={() => { const now = opened(); if (now) void load(now.id, now.part, 0); }} /></Empty></If>
      <If when={!full() && !failed() && !live()}><Label tone="muted" text={t("requests.detail_loading")} /></If>
      <If when={full() && tried(full()!) > 1 ? full() : null}>{(detail) => <View class="gap-3" ref={(view: ViewRef) => (places.tries = view)}><Attempts full={detail()} evidence={pluginRows().evidence} /></View>}</If>
      <If when={full()?.tries.length ? full() : null}>{(detail) => (
        <>
          <Comparison full={detail()} attempt={detail().tries.at(-1)!} evidence={pluginRows().evidence} />
          <RequestPluginRows list={pluginRows().views} />
          <If when={detail().compact}>{() => <Mini icon="reasoning" tip={compactLine(detail())} text={detail().compact!.failed ? compactSize(detail()) : `${t("requests.compaction")} ${compactSize(detail())}`} />}</If>
          <If when={detail().search && (!detail().search_api || detail().search!.failed)}>{() => <Mini icon="log" tip={searchText(detail())} text={searchText(detail())} />}</If>
          <If when={detail().cost_peak || detail().cost_over || !detail().bill.length || detail().bill.some((bill) => bill.usd !== 0 || bill.searches?.per_call === null)}><View class="gap-1" ref={(view: ViewRef) => (places.cost = view)}><Costs full={detail()} /></View></If>
          <If when={blocks().length}><View class="gap-3" style={{ minHeight: Math.max(0, windowSize().height - 150) }} ref={(view: ViewRef) => (places.head = view)}>
            <View class="flex-row flex-wrap items-center gap-x-3 gap-y-1">
              <Label size="xs" tone="muted" wrap grow text={t("requests.headers_note")} />
              <Switch on={hideIds()} label={t("requests.hide_ids_tip")} text={t("requests.hide_ids")} onChange={(on) => hideIds.set(on)} />
            </View>
            <Each of={blocks()} key={(one) => one.id}>{(one) => <HeaderDiff block={one()} />}</Each>
          </View></If>
        </>
      )}</If>
    </Drawer>
  );
}

/** 这次尝试走了 WebSocket，还是退回了 HTTP 和原因。 */
function wsLine(one: Try) {
  const why = [t("requests.ws_cooling"), t("requests.ws_status"), t("requests.ws_connect"), t("requests.ws_timeout"), t("requests.ws_upgrade"), t("requests.ws_body"), t("requests.ws_closed")][one.ws_fallback - 1];
  return [t("requests.ws_fallback", { why: why ?? String(one.ws_fallback) }), one.ws_error].filter(Boolean).join(" · ");
}
