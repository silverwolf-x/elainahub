import { t } from "nsh/i18n";
import { computed, type JSX, View, windowSize } from "nsh";
import { inputOf, rateOf, type Row, type Said, say } from "../../api";
import * as T from "../../text";
import { Amount, Brand, Client, type Column, effortPill, Icon, type IconName, Label, Mini, Pill, type PillSpec, protocolPill, Tap, tip, type Tone, type Transport, transportPill } from "../../ui";
import { at, type Kind, newest, open, opened, openSession, query, rows, session, size, toggle, totals } from "./state";

export function speedOf(row: Row) {
  // 和网关的小时汇总一个算法：非流式的首个 Token 和整段一起到，按总用时算。
  const ms = row.duration_ms - (row.stream ? (row.ttft_ms ?? 0) : 0);
  // 不到 0.1 秒是上游攒好了一次吐出来的，算出来的是传输速度。
  return row.usage.output > 0 && ms >= 100 ? row.usage.output / (ms / 1000) : null;
}
export const used = (row: Row) => inputOf(row.usage) + row.usage.output > 0;
export const short = (id: string) => id.slice(-4);
export const converted = (row: Row) => !!row.upstream_protocol && row.upstream_protocol !== row.protocol;
/** 三选一，和接口的 transport 一个意思：最后一次往上游发时走的什么。 */
export const transportOf = (row: Row): Transport => (row.upstream_ws ? "ws" : row.stream ? "stream" : "sync");
/** 列里用的短名，Chat Completions 写 Chat。 */
export const protocolName = (id: Row["protocol"]) => protocolPill(id).text.split(" ")[0];
/** 换成了哪种接口，跟在箭头后面，写最短的。 */
const protocolShort = (id: Row["protocol"]) => ({ chat: "Chat", responses: "Resp", messages: "Msg", gemini: "Gem" })[id];
const FAMILY: [RegExp, string][] = [[/claude/, "anthropic"], [/gpt|^o\d|codex/, "openai"], [/gemini/, "gemini"], [/deepseek/, "deepseek"], [/kimi|moonshot/, "kimi"], [/glm|zhipu/, "zhipu"], [/qwen/, "qwen"], [/grok/, "xai"], [/minimax/, "minimax"], [/doubao/, "doubao"]];
export const brandOf = (model: string) => FAMILY.find(([test]) => test.test(model.toLowerCase()))?.[1] ?? model;
export const RESULT: Record<Row["result"], { text: string; icon: IconName; tone: Tone }> = {
  ok: { get text() { return t("requests.ok"); }, icon: "ok", tone: "green" }, error: { get text() { return t("requests.failed"); }, icon: "bad", tone: "red" }, canceled: { get text() { return t("requests.canceled"); }, icon: "cancel", tone: "yellow" },
  empty: { get text() { return t("requests.empty_reply"); }, icon: "warn", tone: "yellow" }, incomplete: { get text() { return t("requests.incomplete"); }, icon: "warn", tone: "yellow" },
};
export const when = (at: number) => (at >= new Date().setHours(0, 0, 0, 0) ? T.clock(at) : `${T.date(at)} ${T.clock(at).slice(0, 5)}`);
export const only = (kind: Kind, value: string, name: string) => t(query()[kind] === value ? "requests.unfilter" : "requests.filter", { name });

export const compactSize = (row: Row) => (row.compact ? `${T.tokens(row.compact.before)} → ${row.compact.after == null ? t("requests.summary", { n: T.tokens(row.compact.out) }) : T.tokens(row.compact.after)}` : "");
export const compactLine = (row: Row) => t("requests.compacted_here", { size: compactSize(row).replace(" → ", "→") });

/** 说得清结果的状态码。回到一半才断的是 200，写结果。 */
const codeOf = (row: Row) => (row.result === "ok" || (row.result === "error" && row.status >= 400) ? row.status : 0);
/** 现在怎么样：图标加状态码，没有状态码的写结果。点了只看一样的。 */
export function Status(props: { row: Row }) {
  const code = () => codeOf(props.row);
  const look = () => ({ ...RESULT[props.row.result], text: code() ? String(code()) : RESULT[props.row.result].text, ...(code() >= 400 ? { tone: T.level.status(code()) as Tone } : {}) });
  const kind = () => (code() ? "status" : "result");
  const value = () => (code() ? String(code()) : props.row.result);
  return (
    <If when={!props.row.flying} else={<Mini icon="spin" tone="blue" text={t("requests.running")} tip={t("requests.running")} />}>
      <View class="shrink-0"><Tap label={only(kind(), value(), look().text)} onPress={() => { opened.set(null); toggle(kind(), value()); }}><Icon name={look().icon} size="sm" tone={look().tone} /><Label size="xs" tone={look().tone} text={look().text} /></Tap></View>
    </If>
  );
}
/** 重试过才有，点了开抽屉。 */
const Tries = (props: { row: Row }) => <If when={props.row.attempts > 1}><View class="shrink-0"><Tap label={t("requests.tried", { n: props.row.attempts })} onPress={() => open(props.row.id, "tries")}><Label size="xs" tone="yellow" text={t("requests.retried", { n: props.row.attempts - 1 })} /></Tap></View></If>;
/** 缓存读了、写了多少：只有图标上色。 */
export function Cached(props: { kind: "read" | "write"; text: string; note?: string }) {
  const name = () => [t(props.kind === "read" ? "common.cache_read" : "common.cache_write"), props.note].filter(Boolean).join("\n");
  return <View accessibilityLabel={name()} tooltip={tip(name())} class="shrink-0 flex-row items-center gap-0.5"><Icon name={props.kind === "read" ? "cache" : "cacheWrite"} size="sm" tone={props.kind === "read" ? "blue" : "yellow"} /><Label size="xs" tone="muted" text={props.text} /></View>;
}
/** 三格等宽，数字靠右，上下两行对齐。 */
const Slot = (props: { children?: JSX.Element }) => <View class="h-5 min-w-0 flex-row items-center justify-end" style={{ flexGrow: 1, flexBasis: 0 }}>{props.children}</View>;
/** 大数字：总输入和输出。 */
const Total = (props: { icon: IconName; tip: string; value: number }) => <View accessibilityLabel={props.tip} tooltip={tip(props.tip)} class="shrink-0 flex-row items-center gap-0.5"><Icon name={props.icon} size="sm" tone="muted" /><Amount flush kind="tokens" value={props.value} /></View>;
/** 六个数：左两格是输入组，右一格是输出组。上面总输入、命中率、输出，下面是各自的细分：缓存读、缓存写、推理。没有的那格空着。 */
function Usage(props: { row: Row }) {
  const usage = () => props.row.usage;
  const size = () => `${Math.ceil((props.row.bytes ?? 0) / 1024)} KB`;
  const received = () => !!(props.row.flying && props.row.bytes);
  const hitTip = () => `${t("common.cache_rate")}\n${t("requests.hit_note")}\n${T.bands("cache")}`;
  return (
    <If when={used(props.row) || received()} else={<View class="items-end"><View class="h-5 justify-center"><Label tone="faint" text="–" /></View><View class="h-5" /></View>}>
      <View class="w-full">
        <View class="flex-row">
          <Slot><If when={used(props.row)}><Total icon="input" tip={t("requests.input_note")} value={inputOf(usage())} /></If></Slot>
          <Slot><If when={used(props.row) && inputOf(usage()) ? { rate: rateOf(usage())! } : undefined}>{(hit) => <View accessibilityLabel={hitTip()} tooltip={tip(hitTip())} class="shrink-0"><Amount kind="percent" value={hit().rate} tone={T.level.cache(hit().rate)} /></View>}</If></Slot>
          <Slot><If when={received()} else={<If when={used(props.row)}><Total icon="output" tip={t("requests.output_note")} value={usage().output} /></If>}><Label tone="muted" text={size()} tip={t("requests.received", { size: size() })} /></If></Slot>
        </View>
        <View class="flex-row">
          <Slot><If when={usage().cache_read}>{(n) => <Cached kind="read" text={T.tokens(n())} />}</If></Slot>
          <Slot><If when={usage().cache_write}>{(n) => <Cached kind="write" text={T.tokens(n())} note={usage().cache_write_1h ? t("requests.of_1h", { n: T.tokens(usage().cache_write_1h) }) : undefined} />}</If></Slot>
          <Slot><If when={usage().reasoning}>{(n) => <Mini icon="reasoning" text={T.tokens(n())} tip={t("requests.reasoning_tokens")} />}</If></Slot>
        </View>
      </View>
    </If>
  );
}
/** 花了多少，四位小数。没有价格的能点来只看这些。 */
const Money = (props: { row: Row }) => (
  <If when={props.row.cost_state !== "unpriced"} else={<Tap label={t("requests.only_unpriced")} onPress={() => toggle("unpriced", "1")}><Pill text={t("common.unpriced")} tone="yellow" /></Tap>}>
    <If when={props.row.cost_state === "partial"} else={<Amount kind="money" digits={4} strong value={props.row.cost_usd} />}>
      <View accessibilityLabel={t("requests.bill_partial")} tooltip={tip(t("requests.bill_partial"))} class="flex-row items-center gap-0.5"><Icon name="warn" size="sm" tone="yellow" /><Amount kind="money" digits={4} strong tone="yellow" value={props.row.cost_usd} /></View>
    </If>
  </If>
);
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
/** 服务层级照原文写，上游回报的为准，没回报写请求的；两个不一样写“请求的 → 实际的”。两边都是标准档时不写。 */
export function tierOf(row: Row): PillSpec | undefined {
  const asked = row.tier ?? "", used = row.tier_used ?? "";
  if (PLAIN.includes(asked) && PLAIN.includes(used)) return undefined;
  const last = used || asked;
  const tip = t("common.pair", { name: t("requests.tier"), value: last });
  return { text: asked && used && asked !== used ? `${asked} → ${used}` : last, tone: PLAIN.includes(last) || last === "flex" ? undefined : "yellow", tip: used ? tip : `${tip}\n${t("requests.tier_unsaid")}` };
}
/** 第几轮、和上一轮是不是换了账号。只有看一场对话、新的在前时才算得准。O(行数)。 */
const rounds = computed(() => {
  const out = new Map<number, { n: number; moved: boolean }>();
  const count = totals()?.count;
  if (session() && newest() && count !== undefined) rows().forEach((row, i, list) => out.set(row.id, { n: count - (at() - 1) * size() - i, moved: !!list[i + 1] && list[i + 1].account_id !== row.account_id }));
  return out;
});
/** 上游用的名字不一样时才有。 */
const renamed = (row: Row) => (row.upstream_model !== row.model ? row.upstream_model : "");
const channelOf = (row: Row) => row.channel || t("requests.no_channel");

/** 窄于 1440 时接口列写短名，省出的宽度给模型名。 */
const tight = () => windowSize().width < 1440;
/** 一格一个数字，靠右；相关的小数字在第二行。默认的列加起来 958 以内，窗口 1200 宽时不用横着滚，中英文都是。 */
export const columns: Column<Row>[] = [
  { key: "time", get title() { return t("requests.time"); }, get width() { return tight() ? 102 : T.wide(108, 116); }, sort: true, text: (row) => when(row.time_ms), press: (row) => open(row.id, row.result === "ok" ? "top" : "tries"), hint: () => t("requests.see_detail"),
    second: (row) => (
      <View class="flex-row items-center gap-1.5"><Status row={row()} /><Tries row={row()} /></View>
    ) },
  { key: "session", get title() { return session() ? t("requests.turns") : t("requests.session"); }, get width() { return T.wide(48, 56); }, hint: (row) => (!row.session ? t("requests.no_session_id") : session() ? t("requests.back_all") : t("requests.this_session")),
    press: (row) => (row.session ? openSession(row.session) : open(row.id)),
    // 看一场对话时每行都是同一个编号，改写第几轮。
    cell: (row) => <If when={rounds().get(row().id)} else={<Label text={row().session ? short(row().session!) : "–"} mono={!!row().session} tone={row().session ? "default" : "faint"} />}>{(at) => <Label text={String(at().n)} />}</If>,
    second: (row) => <If when={rounds().get(row().id)?.moved}><Icon name="warn" size="sm" tone="yellow" label={t("requests.moved")} /></If> },
  { key: "channel", get title() { return t("common.channel"); }, get width() { return tight() ? T.wide(108, 104) : T.wide(108, 104); }, share: 2, text: channelOf, press: (row) => toggle("channel", String(row.channel_id)), hint: (row) => only("channel", String(row.channel_id), row.channel || t("requests.no_channel_ones")),
    second: (row) => <If when={row().account}><Tap label={only("account", String(row().account_id), row().account)} onPress={() => toggle("account", String(row().account_id))}><Icon name={row().account.includes("@") ? "account" : "key"} size="sm" tone="muted" /><Label size="xs" tone="muted" text={row().account} /></Tap></If> },
  { key: "model", get title() { return t("common.model"); }, get width() { return tight() ? T.wide(160, 158) : T.wide(126, 118); }, share: 3, press: (row) => toggle("model", row.model), hint: (row) => only("model", row.model, row.model),
    cell: (row) => <View class="max-w-full min-w-0 flex-row items-center gap-2"><Brand name={brandOf(row().model)} /><Label strong text={row().model} /></View>,
    second: (row) => (
      // “请求的 → 实际的”比模型列缩进后的位置长，这一种不缩进。
      <View class={`w-full min-w-0 flex-row items-center gap-2 overflow-hidden ${tierOf(row())?.text.includes("→") ? "" : "pl-6.5"}`}>
        <If when={tierOf(row())}>{(tier) => <Pill {...tier()} />}</If>
        <If when={row().compact}><View class="shrink-0"><Tap label={`${query().class === "compaction" ? t("requests.undo_compaction") : t("requests.only_compaction")}\n${compactSize(row())}`} onPress={() => toggle("class", "compaction")}><Pill text={t("requests.compaction")} /></Tap></View><If when={row().compact!.after}>{(after) => <Label size="xs" tone="muted" text={`→ ${T.tokens(after())}`} tip={compactLine(row())} />}</If></If>
        <If when={row().error} else={
          <If when={renamed(row())}>{(name) => <Tap label={only("model", name(), name())} onPress={() => toggle("model", name())}><Label size="xs" tone="yellow" text={name()} /></Tap>}</If>
        }>
          <View class="min-w-0 shrink flex-row"><Tap label={errorText(row().error)} onPress={() => open(row().id, "tries")}><Label size="xs" tone="red" text={errorText(row().error)} /></Tap></View>
        </If>
      </View>
    ) },
  { key: "effort", get title() { return t("requests.effort_short"); }, get note() { return t("requests.effort_note"); }, width: 74, pills: (row) => (row.effort ? [effortPill(row.effort)] : []), cell: () => <Label tone="faint" text="–" />,
    press: (row) => (row.effort == null ? open(row.id) : toggle("effort", row.effort || "unset")), hint: (row) => (row.effort == null ? t("requests.see_detail") : only("effort", row.effort || "unset", row.effort || t("requests.unset"))),
    // 发给上游的强度不一样时才写。
    second: (row) => <If when={row().effort_sent && row().effort_sent !== row().effort ? row().effort_sent : undefined}>{(sent) => <Label size="xs" tone="muted" text={`→ ${sent()}`} tip={t("requests.effort_sent", { name: sent() })} />}</If> },
  { key: "protocol", get title() { return t("common.api"); }, get width() { return tight() ? 64 : 84; }, pills: (row) => [{ ...protocolPill(row.protocol), text: tight() ? protocolShort(row.protocol) : protocolName(row.protocol) }],
    press: (row) => toggle("protocol", row.protocol), hint: (row) => only("protocol", row.protocol, protocolPill(row.protocol).text),
    second: (row) => (
      <If when={converted(row())}><View class="-ml-1.75"><Pill text={`→ ${protocolShort(row().upstream_protocol!)}`} tone={row().upstream_protocol!} tip={t("requests.converted", { name: protocolPill(row().upstream_protocol!).text })} /></View></If>
    ) },
  { key: "client", get title() { return t("requests.client"); }, width: 124, hidden: true, press: (row) => (row.client ? toggle("client", row.client) : open(row.id)), hint: (row) => (row.client ? only("client", row.client, row.client) : t("requests.see_detail")),
    cell: (row) => <If when={row().client} else={<Label tone="faint" text="–" />}>{(name) => <Client name={name()} />}</If> },
  { key: "key", get title() { return t("common.key"); }, width: 112, hidden: true, text: (row) => row.key || row.plugin || "–", press: (row) => (row.key ? toggle("key", row.key) : open(row.id)), hint: (row) => (row.key ? only("key", row.key, row.key) : t("requests.see_detail")) },
  // 键是 input：整列只能按一样排，按总输入。
  { key: "input", get title() { return t("common.tokens"); }, get note() { return t("requests.sort_input"); }, get width() { return tight() ? T.wide(196, 188) : 196; }, share: 2, align: "end", sort: true, press: (row) => open(row.id, used(row) ? "cost" : "tries"), hint: () => t("requests.see_usage"),
    cell: (row) => <Usage row={row()} />, whole: true },
  { key: "cost", get title() { return t("common.cost"); }, get note() { return t("requests.cost_note"); }, get icon() { return tight() ? undefined : "cost" as const; }, get width() { return tight() ? 66 : T.wide(74, 76); }, align: "end", sort: true, press: (row) => open(row.id, "cost"), hint: () => t("requests.see_cost"), cell: (row) => <Money row={row()} /> },
  { key: "ttft", get title() { return t("common.ttft"); }, get note() { return T.bands("first"); }, get icon() { return tight() ? undefined : "firstToken" as const; }, get width() { return tight() ? T.wide(68, 74) : T.wide(82, 84); }, sort: true, press: (row) => open(row.id, "tries"), hint: () => t("requests.see_tries"),
    amount: { kind: "time", digits: 1, value: (row) => row.ttft_ms, tone: (row) => T.level.first(row.ttft_ms) },
    // 进行中的还不知道是不是 WS，先不写。
    second: (row) => <If when={!row().flying}><Tap label={only("transport", transportOf(row()), transportPill(transportOf(row())).text)} onPress={() => toggle("transport", transportOf(row()))}><Pill {...transportPill(transportOf(row()))} /></Tap></If> },
  { key: "duration", get title() { return t("requests.total"); }, get note() { return t("common.pair", { name: t("requests.speed"), value: T.bands("speed") }); }, get icon() { return tight() ? undefined : "duration" as const; }, get width() { return tight() ? 72 : 80; }, sort: true, press: (row) => open(row.id, "tries"), hint: () => t("requests.see_tries"),
    amount: { kind: "time", digits: 1, value: (row) => row.duration_ms },
    second: (row) => <If when={speedOf(row())}>{(speed) => <Mini icon="speed" tone={T.level.speed(speed())} text={T.speed(speed())} tip={t("requests.speed")} />}</If> },
];

/** 窄屏一条一张卡。 */
export function card(row: () => Row) {
  return (
    <View class="gap-1">
      <If when={session() && row().compact}><View class="border-t border-edge pt-1"><Label size="xs" tone="muted" text={compactLine(row())} /></View></If>
      <View class="h-5 flex-row items-center gap-2"><Brand name={brandOf(row().model)} /><Label text={row().model} strong grow /><If when={tierOf(row())}>{(tier) => <Pill {...tier()} />}</If><If when={row().effort}>{(effort) => <Pill {...effortPill(effort())} />}</If><Money row={row()} /></View>
      <View class="h-5 flex-row items-center gap-1.5"><Label text={when(row().time_ms)} size="xs" tone="muted" /><Label text={channelOf(row())} size="xs" tone="muted" grow /><Status row={row()} /><Tries row={row()} /><Amount kind="time" digits={1} value={row().duration_ms} /></View>
      <If when={row().error} else={
        <If when={used(row())}><View class="min-h-5 flex-row flex-wrap items-center gap-x-2.5"><Mini icon="input" text={T.tokens(inputOf(row().usage))} tip={t("common.input")} /><Mini icon="output" text={T.tokens(row().usage.output)} tip={t("common.output")} /><If when={rateOf(row().usage)}>{(rate) => <Mini icon="cache" tone={T.level.cache(rate())} text={T.percent(rate(), 1)} tip={t("common.cache_rate")} />}</If>
          <If when={row().ttft_ms}>{(ms) => <Mini icon="firstToken" tone={T.level.first(ms())} text={T.duration(ms())} tip={t("common.ttft")} />}</If><If when={speedOf(row())}>{(speed) => <Mini icon="speed" tone={T.level.speed(speed())} text={T.speed(speed())} tip={t("requests.speed")} />}</If>
          <If when={row().usage.cache_read}>{(n) => <Cached kind="read" text={T.tokens(n())} />}</If><If when={row().usage.cache_write}>{(n) => <Cached kind="write" text={T.tokens(n())} />}</If><If when={row().usage.reasoning}>{(n) => <Mini icon="reasoning" text={T.tokens(n())} tip={t("requests.reasoning_tokens")} />}</If></View></If>
      }><Label text={errorText(row().error)} size="xs" tone="red" /></If>
    </View>
  );
}
