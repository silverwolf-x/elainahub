import { t } from "nsh/i18n";
import { computed, effect, type JSX, signal, untracked, View, type ViewRef, windowSize } from "nsh";
import { type Bill, type Detail as Full, Failure, getRequest, inputOf, rateOf, repriceRequest, type Row, say, type Try, why } from "../../api";
import * as T from "../../text";
import { Amount, Brand, Button, Client, complain, CopyButton, Drawer, effortPill, Empty, Label, modelBrand, Pill, protocolPill, SearchField, Section, Segments, Select, StateMark, Stats, Tap, type Tone, transportPill } from "../../ui";
import { PluginViews } from "../plugins/Views";
import { errorText, ProtocolConversion, RESULT, short, speedNote, speedOf, Status, TaskQuery, tierOf, transportOf, used, whole } from "./cells";
import { all, change, flying, type Kind, merged, open, opened, type Part, reload, rows, sum } from "./state";
import { costName, CostValue } from "./Cost";

const TIMES = [
  ["sent_ms", "requests.timing_sent"], ["first_byte_ms", "requests.timing_byte"],
  ["first_content_ms", "common.ttft"], ["first_text_ms", "requests.timing_text"],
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

const COMPACTED = { get prompt() { return t("requests.by_client"); }, get remote() { return t("requests.by_vendor"); }, get inline() { return t("requests.by_vendor_inline"); } };
const LINES = { get input() { return t("common.input"); }, get cache_read() { return t("common.cache_read"); }, get cache_write() { return t("requests.cache_write_5m"); }, get cache_write_1h() { return t("requests.cache_write_1h"); }, get output() { return t("common.output"); } };

/** 让金额不准的说明，写进 doubts，不再当普通说明列一遍。 */
const DOUBTS = ["upstream.incomplete", "bill.no_tier", "bill.capped", "bill.cache_guessed"];
/** 这次尝试的金额为什么不能照单全收，可以不止一条。网关只告诉整个请求取消了，那就是最后一次尝试。 */
function doubts(full: Full, bill: Bill): string[] {
  const told = bill.note.filter((one) => one.key !== "upstream.incomplete" && DOUBTS.includes(one.key)).map(say);
  const out: string[] = [];
  if (bill.note.some((one) => one.key === "upstream.incomplete")) out.push(t("requests.bill_cut"));
  if (bill.state === "unknown") out.push(t("requests.bill_unknown"));
  else if (bill.state === "partial" && !told.length && !out.length) out.push(t(full.result === "canceled" && bill.seq === full.tries.at(-1)?.seq ? "requests.bill_canceled" : "requests.bill_part"));
  if (bill.state === "unpriced" && !bill.pending) out.push(t("requests.bill_unpriced"));
  if (bill.state === "off") out.push(t("requests.bill_off"));
  if (bill.state === "unclassified") out.push(costName("unclassified"));
  return [...out, ...told];
}
type Pair = [name: string, value: string];
const DIFF = {
  changed: { label: "requests.headers_changed", box: "bg-warning-soft", tone: "yellow" },
  added: { label: "requests.headers_added", box: "bg-success-soft", tone: "green" },
  removed: { label: "requests.headers_removed", box: "bg-destructive-soft", tone: "red" },
} as const;
type Change = { name: string; before: string | null; after: string | null; kind: keyof typeof DIFF | null };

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
  const changed: Change[] = [], same: Change[] = [];
  const counts = { changed: 0, added: 0, removed: 0 };
  for (const key of new Set([...left.keys(), ...right.keys()])) {
    const a = left.get(key), b = right.get(key);
    const oldValue = a?.values.join(", ") ?? null;
    const newValue = b?.values.join(", ") ?? null;
    const kind = after === null || oldValue === newValue ? null
      : oldValue === null ? "added" : newValue === null ? "removed" : "changed";
    const row: Change = { name: (a ?? b)!.name, before: oldValue, after: newValue, kind };
    if (kind) {
      counts[kind]++;
      changed.push(row);
    } else same.push(row);
  }
  return { list: [...changed, ...same], counts };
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

function HeaderDiff(props: { block: HeaderBlock; search: string }) {
  const shown = computed(() => props.block.list.filter(({ name, before, after }) =>
    [name, before, after].some((value) => value?.toLowerCase().includes(props.search))));
  const counts = () => (["changed", "added", "removed"] as const)
    .filter((key) => props.block.counts[key])
    .map((key) => t(DIFF[key].label, { n: props.block.counts[key] })).join(" · ");
  return (
    <View class="overflow-hidden rounded-lg border border-border">
      <View class="min-h-8 flex-row flex-wrap items-center gap-x-2 border-b border-line bg-head px-2.5 py-1">
        <Label text={props.block.title} size="xs" strong wrap />
        <Label text={props.block.note} size="xs" tone="muted" wrap grow />
        <If when={counts()}><Label text={counts()} size="xs" tone="muted" wrap /></If>
      </View>
      <Each of={shown()} key={(row) => row.name}>{(row) => {
        const look = () => { const { kind } = row(); return kind ? DIFF[kind] : null; };
        return (
          <View class={`gap-1 px-2.5 py-1 ${windowSize().width < 520 ? "" : "flex-row items-start gap-2"} ${look()?.box ?? ""}`}>
            <View class={windowSize().width < 520 ? "" : "w-36 shrink-0"}>
              <Label text={row().name} size="xs" mono tone={look() ? "default" : "muted"} wrap />
            </View>
            <If when={look()} else={<Label text={row().before ?? ""} size="xs" mono tone="muted" wrap grow />}>{(style) => (
              <View class="min-w-0 flex-1 flex-row items-start gap-1.5">
                <Label text={row().before ?? "–"} size="xs" mono tone="muted" wrap grow />
                <Label text="→" size="xs" tone={style().tone} />
                <Label text={row().after ?? "–"} size="xs" mono wrap grow strong />
              </View>
            )}</If>
          </View>
        );
      }}</Each>
      <If when={!shown().length}>
        <View class="p-2.5"><Label text={t(props.block.list.length ? "common.no_match" : "requests.no_record")} size="xs" tone="muted" /></View>
      </If>
    </View>
  );
}

type ComparedValues = [client: string | null, sent: string | null, returned: string | null];

function comparisons(full: Full, attempt?: Try) {
  const sent = attempt?.header_trace?.send === "not_sent" ? undefined : attempt;
  const effort = (value?: string | null) => value ? effortPill(value).text : null;
  const protocol = (value?: Row["protocol"] | null) => value ? protocolPill(value).text : null;
  const tierValues: ComparedValues = [full.tier || null, sent?.tier_sent || null, attempt?.tier_reported || null];
  const tier = tierOf({
    tier: tierValues[0],
    tier_used: tierValues[2],
    status: attempt?.status ?? 0,
    result: attempt && attempt.seq !== full.tries.at(-1)?.seq ? "error" : full.result,
  });
  const rows: { name: string; values: ComparedValues; sameReturned?: boolean; tier?: ReturnType<typeof tierOf> }[] = [
    { name: t("common.model"), values: [full.model || null, sent?.model_sent || null, attempt?.model_last || null], sameReturned: sent?.model_matches_sent },
    { name: t("requests.effort"), values: [effort(full.effort), effort(sent?.effort_sent), effort(attempt?.effort_reported)] },
    ...(tierValues.some(Boolean) ? [{ name: t("requests.tier"), values: tierValues, tier }] : []),
    { name: "top_p", values: [null, sent?.top_p_sent == null ? null : String(sent.top_p_sent), attempt?.top_p_reported == null ? null : String(attempt.top_p_reported)] },
    { name: t("common.api"), values: [protocol(full.protocol), protocol(sent?.protocol), null] },
  ];
  return rows.map((row) => {
    const [client, sent, returned] = row.values;
    const normalize = (value: string) => row.values === tierValues && value === "priority" ? "fast" : value;
    const differs = (left: string | null, right: string | null) => left !== null && right !== null && normalize(left) !== normalize(right);
    const clientChanged = differs(client, sent ?? returned);
    const sentChanged = differs(client, sent);
    const returnedChanged = !row.sameReturned && differs(sent ?? client, returned);
    const tones: Tone[] = [
      clientChanged ? "red" : "muted",
      sentChanged ? "green" : returnedChanged && sent !== null ? "red" : "muted",
      returnedChanged ? "green" : "muted",
    ];
    const transitions = [
      sentChanged ? `${client} → ${sent}` : null,
      returnedChanged ? `${sent ?? client} → ${returned}` : null,
    ].filter(Boolean);
    return { ...row, tones, transitions, changed: transitions.length > 0 };
  });
}

const COMPARE_COLUMNS = ["requests.compare_client", "requests.compare_sent", "requests.compare_returned"] as const;
const COMPARE_CELL = "min-w-0 flex-1";
const COMPARE_NAME = "w-28 shrink-0";

function Comparison(props: { full: Full; attempt?: Try }) {
  const narrow = () => windowSize().width < 520;
  const rows = computed(() => comparisons(props.full, props.attempt));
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
          <View class={`gap-1 border-t border-line px-2 py-1.5 ${narrow() ? "" : "flex-row items-start gap-2"} ${row().changed ? "bg-success-soft" : ""}`}>
            <View class={narrow() ? "flex-row flex-wrap items-center gap-2" : COMPARE_NAME}>
              <Label text={row().name} size="xs" tone={row().changed ? "default" : "muted"} wrap strong />
            </View>
            <View class={narrow() ? "min-w-0 flex-row items-start gap-2" : "min-w-0 flex-1 flex-row items-start gap-2"}>
              <Each of={COMPARE_COLUMNS} key={(key) => key}>{(key) => {
                const index = () => COMPARE_COLUMNS.indexOf(key());
                const value = () => row().values[index()];
                const tone = () => row().tones[index()];
                const prefix = () => tone() === "red" ? "− " : tone() === "green" ? "+ " : "";
                return <View class={COMPARE_CELL}><Label text={value() === null ? "–" : prefix() + value()} size="xs" tone={tone()} wrap tip={value() ?? undefined} /></View>;
              }}</Each>
            </View>
          </View>
        )}</Each>
      </View>
    </If>
  );
}

const asText = (blocks: HeaderBlock[]) => blocks.map(({ title, note, list }) =>
  [`# ${title}`, note, ...list.flatMap(({ name, kind, before, after }) => {
    if (!kind) return [`  ${name}: ${before}`];
    if (kind === "added") return [`+ ${name}: ${after}`];
    if (kind === "removed") return [`- ${name}: ${before}`];
    return [`- ${name}: ${before}`, `+ ${name}: ${after}`];
  })].filter(Boolean).join("\n"),
).join("\n\n");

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
  const find = signal("");
  const attemptId = signal<string | null>(null);
  const selectedAttempt = computed(() => {
    const tries = full()?.tries;
    const selected = attemptId();
    return (selected === null ? undefined : tries?.find(({ seq }) => String(seq) === selected)) ?? tries?.at(-1);
  });
  const blocks = computed(() => {
    const record = full();
    return record ? changes(record, selectedAttempt()) : [];
  });
  const attemptSelect = () => (
    <If when={(full()?.tries.length ?? 0) > 1}>
      <Select label={t("requests.header_attempt")} value={String(selectedAttempt()?.seq ?? "")} onChange={attemptId.set}
        class="w-28" options={full()?.tries.map(({ seq }) => ({ value: String(seq), text: t("requests.attempt_n", { n: seq }) })) ?? []} />
    </If>
  );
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
      show(part === "tries" && !got.tries.length ? "top" : part);
    } catch (error) {
      if (opened() !== selection) return;
      if (tries > 0 && error instanceof Failure && error.status === 404) {
        setTimeout(() => { if (opened() === selection) void load(id, part, tries - 1); }, 500);
      } else failed.set(why(error));
    }
  };
  // 切换记录或实时行结束时读取详情，加载过程中的信号不触发重取。
  effect(() => { const now = opened(), busy = live(); untracked(() => { full.set(null); failed.set(""); attemptId.set(null); if (now && !busy) void load(now.id, now.part, inflight() ? 6 : 0); }); });
  const row = (): Row | null => full() ?? merged().find((one) => one.id === opened()?.id) ?? inflight()?.row ?? null;
  const beside = (by: number) => { const at = rows().findIndex((one) => one.id === opened()?.id); return at < 0 ? undefined : rows()[at + by]; };
  const step = (by: number) => { const next = beside(by); if (next) open(next.id); };
  return (
    <Drawer open={!!opened()} onClose={() => opened.set(null)} title={t("requests.detail")} note={opened() ? `#${opened()!.id}` : ""}
      footer={<><Button size="sm" icon="up" text={t("requests.prev")} disabled={!beside(-1)} onPress={() => step(-1)} /><Button size="sm" icon="down" text={t("requests.next")} disabled={!beside(1)} onPress={() => step(1)} /></>}>
      <If when={row()}>{(row) => (
        <Section title={t("requests.summary_title")} ref={(view) => (places.top = view)}>
          <View class="flex-row items-center gap-2"><Brand name={modelBrand(row().model)} /><View class="min-w-0 flex-1 flex-row"><See kind="model" value={row().model} name={row().model}><Label text={row().model} size="base" strong wrap /></See></View><Status row={row()} /></View>
          <View class="flex-row flex-wrap items-center gap-1.5"><View class="shrink-0 flex-row items-center gap-1"><See kind="protocol" value={row().protocol} name={protocolPill(row().protocol).tip}><Pill {...protocolPill(row().protocol)} /></See><ProtocolConversion row={row()} /></View>
            <TaskQuery row={row()} /><If when={row().effort}>{(effort) => <See kind="effort" value={effort()} name={effort()}><Pill {...effortPill(effort())} /></See>}</If><If when={tierOf(row())}>{(tier) => <Pill {...tier()} />}</If><If when={!row().flying}><See kind="transport" value={transportOf(row())} name={transportPill(transportOf(row())).text}><Pill {...transportPill(transportOf(row()))} /></See></If></View>
          <View class="flex-row flex-wrap items-center gap-x-3 gap-y-1"><Label size="xs" tone="muted" text={`${T.date(row().time_ms)} ${T.clock(row().time_ms)}`} /><Where one={row()} size="xs" /><If when={row().client}><See kind="client" value={row().client} name={row().client}><Client name={row().client} /></See></If>
            <If when={row().class === "main" || row().class === "subagent"}><Pill text={t(row().class === "main" ? "requests.main_agent" : "requests.subagent")} /></If>
            <If when={row().session} else={<If when={!row().flying}><Label size="xs" tone="muted" text={t("requests.no_session")} /></If>}>{(id) => <Button size="sm" icon="sessions" text={t("requests.session_n", { id: short(id()) })} onPress={() => { opened.set(null); change({ session: id() }); }} />}</If></View>
          <If when={row().error}><StateMark icon="bad" tone="red" text={t("requests.why_failed")} /><Label text={errorText(row().error)} wrap /><If when={errorText(row().error) !== say(row().error)}><Label size="xs" tone="muted" text={t("requests.original", { text: say(row().error) })} wrap /></If></If>
          <If when={!row().flying} else={<View class="flex-row flex-wrap items-center gap-x-3"><If when={row().attempts > 0}><Label size="xs" tone="muted" text={t("requests.attempt_n", { n: row().attempts })} /></If><Label size="xs" tone="muted" text={t("requests.elapsed", { time: T.duration(row().duration_ms) })} /><If when={row().ttft_ms}>{(ms) => <Label size="xs" tone="muted" text={t("common.pair", { name: t("common.ttft"), value: T.duration(ms()) })} />}</If><If when={row().bytes}>{(bytes) => <Label size="xs" tone="muted" text={t("requests.received", { size: `${Math.ceil(bytes() / 1024)} KB` })} />}</If></View>}>
          <Stats columns={windowSize().width < 760 ? 2 : 4} items={[{ key: "first", get label() { return t("common.ttft"); }, icon: "firstToken", ...(whole(row()) ? { tip: t("requests.no_ttft"), value: "–", tone: "faint" as const, note: <If when={full()?.tries.at(-1)?.ttft_ms}>{(ms) => <Label size="xs" tone="muted" text={t("requests.upstream_ttft", { time: T.duration(ms()) })} />}</If> } : { tip: T.bands("first"), value: row().ttft_ms == null ? "–" : T.duration(row().ttft_ms!), tone: row().ttft_ms == null ? "faint" as const : T.level.first(row().ttft_ms) }) },
            { key: "dur", get label() { return t("requests.total"); }, icon: "duration", value: T.duration(row().duration_ms) }, { key: "speed", get label() { return t("requests.speed"); }, icon: "speed", tip: speedOf(row()) == null ? speedNote(row().gen_reason) : t("requests.speed_window"), value: speedOf(row()) == null ? "–" : T.speed(speedOf(row())!), tone: speedOf(row()) == null ? "faint" : T.level.speed(speedOf(row())) }, { key: "cost", get label() { return t("common.cost"); }, icon: "cost", value: row().cost_usd == null ? "–" : T.money(row().cost_usd!) }]} />
          </If>
        </Section>
      )}</If>
      <If when={full()}>{(full) => (
        <>
          <Section title={t("requests.compare")} actions={attemptSelect()}>
            <Comparison full={full()} attempt={selectedAttempt()} />
          </Section>
          <PluginViews slot="request" subject={full().id} />
        </>
      )}</If>
      <If when={row()?.compact}>
        <Section title={t("requests.compaction_title")} note={COMPACTED[row()!.compact!.kind]}>
          <Label wrap text={row()!.result === "ok" ? t("requests.compact_ok") : t("requests.compact_failed")} />
          <Label wrap text={row()!.compact!.after == null ? t("requests.compact_pending", { before: T.count(row()!.compact!.before), summary: T.count(row()!.compact!.out) }) : t("requests.compact_sizes", { before: T.count(row()!.compact!.before), summary: T.count(row()!.compact!.out), after: T.count(row()!.compact!.after!) })} />
          <Label size="xs" tone="muted" text={t("requests.compact_cost", { cost: row()!.cost_usd == null ? "–" : T.money(row()!.cost_usd!), time: T.duration(row()!.duration_ms) })} />
        </Section>
      </If>
      <If when={failed()}><Empty icon="warn" title={t("requests.detail_failed")} text={failed()}><Button text={t("common.retry")} icon="refresh" onPress={() => { const now = opened(); if (now) void load(now.id, now.part, 0); }} /></Empty></If>
      <If when={!full() && !failed() && !live()}><Label tone="muted" text={t("requests.detail_loading")} /></If>
      <If when={full()}>{(full) => (
        <>
          <Section title={t("requests.headers")} ref={(view) => (places.head = view)} actions={<View class="min-w-0 shrink flex-row flex-wrap items-center gap-2">
            {attemptSelect()}
            <SearchField value={find()} onChange={find.set} label={t("requests.search_headers")} class={windowSize().width < 520 ? "w-24" : "w-44"} />
            <CopyButton label={t("requests.copy_masked")} text={() => asText(blocks())} />
          </View>}>
            <Each of={blocks()} key={(one) => one.id}>{(one) => <HeaderDiff block={one()} search={find().toLowerCase()} />}</Each>
          </Section>
          <Section title={t("requests.tries")} note={full().tries.length > 1 ? t("requests.tried_n", { n: full().tries.length }) : full().result === "ok" ? t("requests.first_try") : ""} ref={(view) => (places.tries = view)}>
            <Each of={full().tries} key={(one) => one.seq}>{(one) => {
              // 尝试没有自己的结果：后面还有一次的就是失败了，最后一次跟着整个请求。
              const look = () => ({ ...RESULT[one().seq === full().tries.at(-1)?.seq ? full().result : "error"], ...(one().status >= 400 ? { tone: T.level.status(one().status) as Tone } : {}) });
              return (
              <View class="border-b border-line"><View class="h-8 flex-row items-center gap-2"><Label text={String(one().seq)} size="xs" tone="muted" />
                <View class="w-14"><StateMark icon={look().icon} tone={look().tone} text={one().status ? String(one().status) : t("requests.no_reply")} /></View>
                <View class="min-w-0 flex-1 flex-row"><Where one={one()} /></View><View class="shrink-0"><Pill text={say(one().why)} tip={t("requests.why_picked")} /></View><Amount kind="time" digits={2} value={one().duration_ms} /></View>
                <If when={one().error || one().rule || null}>{(reason) => <Label size="xs" tone="muted" wrap text={errorText(reason())} />}</If>
                <If when={one().started_ms}>{(ms) => <Label size="xs" tone="muted" text={t("common.pair", { name: t("requests.attempt_started"), value: `${T.date(ms())} ${T.clock(ms())}` })} />}</If>
                <Label size="xs" tone="muted" wrap text={one().usage_state === "missing" ? t("requests.no_usage") : t("requests.attempt_usage", { input: T.count(inputOf(one().usage)), output: T.count(one().usage.output) })} />
                <If when={one().upstream_ws || one().ws_fallback}><Label size="xs" tone="muted" wrap text={wsLine(one())} /></If>
                <If when={one().seq !== selectedAttempt()?.seq}>
                  <View class="flex-row flex-wrap items-center gap-1">
                    <Each of={comparisons(full(), one()).filter(({ changed, tier }) => changed || tier)} key={(row) => row.name}>{(row) => (
                      <If when={row().changed && row().tier?.text !== "fast"} else={<Pill {...row().tier!} />}>
                        <Pill {...row().tier} text={t("common.pair", { name: row().name, value: row().transitions.join(" · ") })} />
                      </If>
                    )}</Each>
                  </View>
                </If>
                <If when={one().ttft_ms != null}><Label size="xs" tone="muted" text={t("requests.upstream_ttft", { time: T.duration(one().ttft_ms!) })} /></If>
                <Label size="xs" tone="muted" wrap text={attemptTimes(one())} />
                <If when={one().timing?.unknown_event}><Label size="xs" tone="muted" wrap text={t("requests.timing_unknown_event", { name: one().timing!.unknown_event! })} /></If>
              </View>
              );
            }}</Each>
            <If when={full().gen_ms}>
              <Segments label={t("requests.split")} parts={[
                { key: "wait", size: full().ttft_ms ?? 0, tone: "default" },
                { key: "out", size: full().gen_ms, tone: "blue" },
                { key: "tail", size: Math.max(0, full().duration_ms - (full().ttft_ms ?? 0) - full().gen_ms), tone: "default" },
              ]} />
              <Label size="xs" tone="muted" text={t("requests.wait_out", { wait: T.duration(full().ttft_ms ?? 0), out: T.duration(full().gen_ms) })} />
            </If>
          </Section>
          <Section title={t("common.cost")} note={t("common.cost_note")} tall={windowSize().height - 150} ref={(view) => (places.cost = view)}
            actions={<If when={full().can_reprice}><Button size="sm" variant="ghost" icon="refresh" text={t("requests.reprice")} busy={repricing().has(full().id)} onPress={() => void reprice(full().id)} /></If>}>
            <If when={used(full()) || full().bill.length} else={<Label tone="muted" text={t("requests.no_usage")} />}>
              <Each of={full().bill} key={(bill) => bill.seq}>{(bill) => (
                <View><If when={full().bill.length > 1}><Label size="xs" strong text={[t("requests.attempt_n", { n: bill().seq }), full().tries.find((one) => one.seq === bill().seq)?.channel].filter(Boolean).join(" · ")} /></If>
                  <Each of={bill().lines} key={(one) => one.kind}>{(one) => <View class={windowSize().width < 760 ? "border-b border-line py-1" : "h-8 flex-row items-center border-b border-line"}><View class={windowSize().width < 760 ? "" : "min-w-0 flex-1 flex-row"}><Label grow={windowSize().width >= 760} text={LINES[one().kind]} /></View><View class="flex-row items-center"><View class={windowSize().width < 760 ? "min-w-0 flex-1" : "w-24 items-end"}><Label text={T.count(one().tokens)} /></View><View class="w-28 items-end"><Label tone="muted" text={T.price(one().per_million)} /></View><View class="w-28 items-end"><Amount kind="money" digits={4} value={one().usd} /></View></View></View>}</Each>
                  <If when={!bill().lines.length && bill().usd != null}><View class="h-8 flex-row items-center border-b border-line"><Label grow text={t("common.cost")} /><Amount kind="money" digits={4} value={bill().usd} /></View></If>
                  <Each of={doubts(full(), bill())} key={(one) => one}>{(one) => <Label size="xs" tone="yellow" wrap text={one()} />}</Each>
                  <If when={bill().source}><Label size="xs" tone="muted" wrap text={t("requests.price_source", { source: bill().source === "manual" ? t("requests.price_manual") : t("requests.price_table", { date: bill().source }) })} /></If>
                  <If when={bill().note.filter((one) => !DOUBTS.includes(one.key)).map(say).join(" · ")}>{(text) => <Label size="xs" tone="muted" wrap text={text()} />}</If></View>
              )}</Each>
              <If when={full().usage.reasoning}><Label size="xs" tone="muted" text={t("requests.of_reasoning", { n: T.count(full().usage.reasoning) })} /></If>
              <If when={rateOf(full().usage) != null}><View class="h-6 flex-row items-center"><Label grow text={t("requests.rate_of", { n: T.count(inputOf(full().usage)) })} /><Label strong tone={T.level.cache(rateOf(full().usage))} text={T.percent(rateOf(full().usage) ?? 0, 1)} /></View></If>
            </If>
            <View class="h-8 flex-row items-center"><Label grow strong text={t("requests.sum")} /><CostValue amount={full().cost_usd} state={full().cost_state} pending={full().cost_pending} /></View>
          </Section>
        </>
      )}</If>
    </Drawer>
  );
}

/** 这次尝试走了 WebSocket，还是退回了 HTTP 和原因。 */
function wsLine(one: Try) {
  if (one.upstream_ws) return t("requests.ws_used");
  const why = [t("requests.ws_cooling"), t("requests.ws_status"), t("requests.ws_connect"), t("requests.ws_timeout"), t("requests.ws_upgrade"), t("requests.ws_body"), t("requests.ws_closed")][one.ws_fallback - 1];
  return [t("requests.ws_fallback", { why: why ?? String(one.ws_fallback) }), one.ws_error].filter(Boolean).join(" · ");
}
