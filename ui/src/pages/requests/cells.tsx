import { t } from "nsh/i18n";
import { computed, effect, locale, signal, View } from "nsh";
import { type Detail, getRequest, inputOf, rateOf, type Row, type Said, say, type Try, why } from "../../api";
import * as T from "../../text";
import { Amount, Brand, Client, type Column, effortPill, Icon, type IconName, Label, Mini, Pill, type PillSpec, protocolPill, Tap, tip, type Tone, type Transport, transportPill } from "../../ui";
import { at, type Kind, newest, open, opened, openSession, query, rows, session, size, toggle, totals } from "./state";

export function speedOf(row: Row) {
  // 和网关的小时汇总一个算法：非流式的首个 Token 和整段一起到，按总用时算。
  const ms = row.duration_ms - (row.stream ? (row.ttft_ms ?? 0) : 0);
  return row.usage.output > 0 && ms > 0 ? row.usage.output / (ms / 1000) : null;
}
export const used = (row: Row) => inputOf(row.usage) + row.usage.output > 0;
export const short = (id: string) => id.slice(-4);
export const converted = (row: Row) => !!row.upstream_protocol && row.upstream_protocol !== row.protocol;
/** 三选一，和接口的 transport 一个意思：最后一次往上游发时走的什么。 */
export const transportOf = (row: Row): Transport => (row.upstream_ws ? "ws" : row.stream ? "stream" : "sync");
/** 列里用的短名，Chat Completions 写 Chat。 */
export const protocolName = (id: Row["protocol"]) => protocolPill(id).text.split(" ")[0];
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
type Tried = Pick<Detail, "result" | "tries">;
/** 尝试没有自己的结果：后面还有一次的就是失败了，最后一次跟着整个请求。 */
export const lookOf = (one: Try, whole: Tried) => ({ ...RESULT[one.seq === whole.tries.at(-1)?.seq ? whole.result : "error"], text: one.status ? String(one.status) : t("requests.no_reply"), ...(one.status >= 400 ? { tone: T.level.status(one.status) as Tone } : {}) });
/** 看过的执行记录，最多记 100 条，先取的先丢。结束了的请求不会再变。 */
const KEPT = 100;
const kept = new Map<number, Promise<Tried>>();
function triesOf(id: number) {
  const old = kept.get(id);
  if (old) return old;
  const mine = getRequest(id).then(({ result, tries }) => ({ result, tries }));
  kept.set(id, mine);
  mine.catch(() => kept.delete(id)); // 没取到的下次再取，报错由等它的人说
  if (kept.size > KEPT) kept.delete(kept.keys().next().value!);
  return mine;
}
/** 停够这么久才去取。提示一个接一个出来时没有延迟，光靠它挡不住快速划过。 */
const REST = 200;
/** 每次尝试用了哪个渠道和账号、状态码、耗时、为什么选它。 */
function Attempts(props: { row: Row }) {
  const id = computed(() => props.row.id);
  const got = signal<Tried | null>(null);
  const failed = signal("");
  effect(() => {
    const now = id();
    let live = true;
    got.set(null);
    failed.set("");
    const load = async () => {
      try {
        const one = await triesOf(now);
        if (live) got.set(one);
      } catch (error) {
        if (live) failed.set(why(error));
      }
    };
    const timer = setTimeout(() => void load(), kept.has(now) ? 0 : REST);
    return () => { live = false; clearTimeout(timer); };
  });
  return (
    <If when={got()} else={<Label size="xs" wrap tone={failed() ? "red" : "muted"} text={failed() ? t("requests.tries_failed", { why: failed() }) : t("requests.tries_loading")} />}>
      {(got) => (
        <Each of={got().tries} key={(one) => one.seq}>
          {(one) => {
            const look = () => lookOf(one(), got());
            return (
              <View class="py-0.5">
                <View class="flex-row items-center gap-2"><Label size="xs" tone="muted" text={String(one().seq)} /><View class="w-14 shrink-0 flex-row items-center gap-1"><Icon name={look().icon} size="sm" tone={look().tone} /><Label size="xs" tone={look().tone} text={look().text} /></View>
                  <Label size="xs" grow text={[one().channel || t("requests.no_channel"), one().account].filter(Boolean).join(" · ")} /><Label size="xs" tone="muted" text={T.duration(one().duration_ms)} /></View>
                <If when={say(one().why)}>{(text) => <View class="pl-4"><Label size="xs" tone="muted" wrap text={text()} /></View>}</If>
              </View>
            );
          }}
        </Each>
      )}
    </If>
  );
}
/** 重试过才有，悬停看每次尝试，点了开抽屉。进行中的还没有记录可取。 */
const Tries = (props: { row: Row }) => <If when={props.row.attempts > 1}><View class="shrink-0"><Tap label={t("requests.tried", { n: props.row.attempts })} detail={() => <If when={!props.row.flying} else={<Label size="xs" tone="muted" text={t("requests.tries_later")} />}><Attempts row={props.row} /></If>} onPress={() => open(props.row.id, "tries")}><Label size="xs" tone="yellow" text={t("requests.retried", { n: props.row.attempts - 1 })} /></Tap></View></If>;
/** 缓存读了、写了多少：只有图标上色。 */
export function Cached(props: { kind: "read" | "write"; text: string }) {
  const name = () => t(props.kind === "read" ? "common.cache_read" : "common.cache_write");
  return <View accessibilityLabel={name()} tooltip={tip(name())} class="shrink-0 flex-row items-center gap-0.5"><Icon name={props.kind === "read" ? "cache" : "cacheWrite"} size="sm" tone={props.kind === "read" ? "blue" : "yellow"} /><Label size="xs" tone="muted" text={props.text} /></View>;
}
const SPENT: { key: "input" | "cache_read" | "cache_write" | "output" | "reasoning"; name: () => string }[] = [
  { key: "input", name: () => t("common.input") }, { key: "cache_read", name: () => t("common.cache_read") }, { key: "cache_write", name: () => t("common.cache_write") },
  { key: "output", name: () => t("common.output") }, { key: "reasoning", name: () => t("requests.of_which_reasoning") },
];
/** 用量和费用的明细，只用列表里已有的数。输入是没命中缓存的，和抽屉里一个算法。 */
const Spent = (props: { row: Row }) => (
  <If when={used(props.row)} else={<Label size="xs" tone="muted" text={props.row.flying ? t("requests.running") : t("requests.no_usage")} />}>
    <Each of={SPENT} key={(one) => one.key}>{(one) => <View class="flex-row items-center gap-6"><Label size="xs" tone="muted" grow text={one().name()} /><Label size="xs" text={T.count(props.row.usage[one().key])} /></View>}</Each>
    <View class="mt-1 flex-row items-center gap-6 border-t border-line pt-1"><Label size="xs" tone="muted" grow text={t("requests.total_cost")} /><If when={props.row.cost_state !== "unpriced"} else={<Label size="xs" tone="yellow" text={t("common.unpriced")} />}><Amount kind="money" digits={4} strong value={props.row.cost_usd} /></If></View>
  </If>
);
/** 花了多少，四位小数。没有价格的能点来只看这些。 */
const Money = (props: { row: Row }) => (
  <If when={props.row.cost_state !== "unpriced"} else={<Tap label={t("requests.only_unpriced")} detail={() => <Spent row={props.row} />} onPress={() => toggle("unpriced", "1")}><Pill text={t("common.unpriced")} tone="yellow" /></Tap>}>
    <Amount kind="money" digits={4} strong value={props.row.cost_usd} />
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
export const tagsOf = (row: Row): PillSpec[] => {
  const tier = row.tier_used ?? row.tier;
  return [
    ...(tier && tier !== "default" && tier !== "auto" ? [{ text: tier, get tip() { return t("requests.tier"); } }] : []),
    ...(row.usage.cache_write_1h > 0 ? [{ text: "1h", get tip() { return t("requests.cache_1h"); } }] : []),
  ];
};
/** 第几轮、和上一轮是不是换了账号。只有看一场对话、新的在前时才算得准。O(行数)。 */
const rounds = computed(() => {
  const out = new Map<number, { n: number; moved: boolean }>();
  const count = totals()?.count;
  if (session() && newest() && count !== undefined) rows().forEach((row, i, list) => out.set(row.id, { n: count - (at() - 1) * size() - i, moved: !!list[i + 1] && list[i + 1].account_id !== row.account_id }));
  return out;
});
const usage = (key: string, title: () => string, icon: IconName, width: number, value: (row: Row) => number, more: Partial<Column<Row>>): Column<Row> => Object.assign({
  // 名字每次现取，换语言才跟着变；Object.assign 不动前一个对象的取值函数，展开会。
  key, get title() { return title(); }, icon, width, amount: { kind: "count", value: (row: Row) => (used(row) ? value(row) : null) },
  press: (row: Row) => open(row.id, used(row) ? "cost" : "tries"), hint: () => t("requests.see_usage"), detail: (row: () => Row) => <Spent row={row()} />,
} satisfies Column<Row>, more);
/** 上游用的名字不一样时才有。 */
const renamed = (row: Row) => (row.upstream_model !== row.model ? row.upstream_model : "");
/** 中英文字长不同。默认的十列加起来要在 958 以内，窗口 1200 宽时才不用横着滚：中文 958，英文 958。 */
const wide = (zh: number, en: number) => (locale().startsWith("zh") ? zh : en);
const channelOf = (row: Row) => row.channel || t("requests.no_channel");

/** 一格一个数字，靠右；相关的小数字在第二行。 */
export const columns: Column<Row>[] = [
  { key: "time", get title() { return t("requests.time"); }, get width() { return wide(118, 134); }, sort: true, text: (row) => when(row.time_ms), press: (row) => open(row.id, row.result === "ok" ? "top" : "tries"), hint: () => t("requests.see_detail"),
    second: (row) => (
      <View class="flex-row items-center gap-1.5"><Status row={row()} /><Tries row={row()} /></View>
    ) },
  { key: "session", get title() { return t("requests.session"); }, width: 88, hidden: true, hint: (row) => (!row.session ? t("requests.no_session_id") : session() ? t("requests.back_all") : t("requests.this_session")),
    press: (row) => (row.session ? openSession(row.session) : open(row.id)),
    cell: (row) => <Label text={row().session ? short(row().session!) : "–"} mono={!!row().session} tone={row().session ? "default" : "faint"} />,
    second: (row) => <If when={rounds().get(row().id)}>{(at) => <View class="flex-row items-center gap-1"><Label size="xs" tone="muted" text={t("requests.round", { n: at().n })} /><If when={at().moved}><Icon name="warn" size="xs" tone="yellow" label={t("requests.moved")} /></If></View>}</If> },
  { key: "channel", get title() { return t("common.channel"); }, get width() { return wide(104, 96); }, name: true, text: channelOf, press: (row) => toggle("channel", String(row.channel_id)), hint: (row) => only("channel", String(row.channel_id), row.channel || t("requests.no_channel_ones")),
    second: (row) => <If when={row().account}><Tap label={only("account", String(row().account_id), row().account)} onPress={() => toggle("account", String(row().account_id))}><Icon name={row().account.includes("@") ? "account" : "key"} size="sm" tone="muted" /><Label size="xs" tone="muted" text={row().account} /></Tap></If> },
  { key: "model", get title() { return t("common.model"); }, get width() { return wide(130, 114); }, name: true, press: (row) => toggle("model", row.model), hint: (row) => only("model", row.model, row.model),
    cell: (row) => <View class="max-w-full min-w-0 flex-row items-center gap-2"><Brand name={brandOf(row().model)} /><Label strong text={row().model} /></View>,
    second: (row) => (
      <View class="w-full min-w-0 flex-row items-center gap-2 pl-6.5">
        <If when={row().effort}>{(effort) => <Tap label={only("effort", effort(), effort())} onPress={() => toggle("effort", effort())}><Pill {...effortPill(effort())} /></Tap>}</If>
        <If when={row().error} else={
          <If when={row().compact} else={<If when={renamed(row())}>{(name) => <Tap label={only("model", name(), name())} onPress={() => toggle("model", name())}><Label size="xs" tone="yellow" text={name()} /></Tap>}</If>}><Label size="xs" tone="muted" text={compactSize(row())} tip={row().upstream_model || undefined} /></If>
        }>
          <View class="min-w-0 shrink flex-row"><Tap label={errorText(row().error)} onPress={() => open(row().id, "tries")}><Label size="xs" tone="red" text={errorText(row().error)} /></Tap></View>
        </If>
        <If when={row().compact}><Tap label={query().class === "compaction" ? t("requests.undo_compaction") : t("requests.only_compaction")} onPress={() => toggle("class", "compaction")}><Pill text={t("requests.compaction")} /></Tap></If>
        <Each of={tagsOf(row())} key={(one) => one.text}>{(one) => <Pill text={one().text} tip={one().tip} />}</Each>
      </View>
    ) },
  { key: "protocol", get title() { return t("common.api"); }, width: 94, pills: (row) => [{ ...protocolPill(row.protocol), text: protocolName(row.protocol) }],
    press: (row) => toggle("protocol", row.protocol), hint: (row) => only("protocol", row.protocol, protocolPill(row.protocol).text),
    second: (row) => (
      <If when={converted(row())}><View class="-ml-1.75"><Pill text={`→ ${protocolName(row().upstream_protocol!)}`} tone={row().upstream_protocol!} tip={t("requests.converted", { name: protocolPill(row().upstream_protocol!).text })} /></View></If>
    ) },
  { key: "client", get title() { return t("requests.client"); }, width: 124, hidden: true, press: (row) => (row.client ? toggle("client", row.client) : open(row.id)), hint: (row) => (row.client ? only("client", row.client, row.client) : t("requests.see_detail")),
    cell: (row) => <If when={row().client} else={<Label tone="faint" text="–" />}>{(name) => <Client name={name()} />}</If> },
  { key: "key", get title() { return t("common.key"); }, width: 112, hidden: true, text: (row) => row.key || row.plugin || "–", press: (row) => (row.key ? toggle("key", row.key) : open(row.id)), hint: (row) => (row.key ? only("key", row.key, row.key) : t("requests.see_detail")) },
  usage("input", () => t("common.input"), "input", 72, (row) => inputOf(row.usage), { sort: true }),
  usage("output", () => t("common.output"), "output", 72, (row) => row.usage.output, { sort: true, second: (row) => <If when={row().usage.reasoning}><Mini quiet icon="reasoning" text={T.count(row().usage.reasoning)} tip={t("requests.reasoning_tokens")} /></If>,
    // 还没回完的只知道收了多少字节。
    amount: undefined, align: "end", cell: (row) => <If when={row().flying ? row().bytes : undefined} else={<Amount kind="count" value={used(row()) ? row().usage.output : null} />}>{(bytes) => { const size = () => `${Math.ceil(bytes() / 1024)} KB`; return <Label tone="muted" text={size()} tip={t("requests.received", { size: size() })} />; }}</If> }),
  { key: "cache_rate", get title() { return t("requests.cache_column"); }, get note() { return T.bands("cache"); }, icon: "cache", width: 120, sort: true, press: (row) => open(row.id, "cost"), hint: () => t("requests.see_usage"), detail: (row) => <Spent row={row()} />,
    amount: { kind: "percent", value: (row) => rateOf(row.usage), tone: (row) => T.level.cache(rateOf(row.usage)) },
    second: (row) => (
      <View class="flex-row items-center gap-1">
        <If when={row().usage.cache_read}><Cached kind="read" text={T.tokens(row().usage.cache_read)} /></If>
        <If when={row().usage.cache_write}><Cached kind="write" text={T.tokens(row().usage.cache_write)} /></If>
      </View>
    ) },
  { key: "cost", get title() { return t("common.cost"); }, get note() { return t("requests.cost_note"); }, icon: "cost", get width() { return wide(74, 78); }, align: "end", sort: true, press: (row) => open(row.id, "cost"), hint: () => t("requests.see_cost"), detail: (row) => <Spent row={row()} />, cell: (row) => <Money row={row()} /> },
  { key: "duration", get title() { return t("requests.total"); }, get note() { return t("common.pair", { name: t("requests.speed"), value: T.bands("speed") }); }, icon: "duration", get width() { return wide(83, 82); }, sort: true, press: (row) => open(row.id, "tries"), hint: () => t("requests.see_tries"),
    amount: { kind: "time", digits: 1, value: (row) => row.duration_ms },
    second: (row) => <If when={speedOf(row())}>{(speed) => <Mini icon="speed" tone={T.level.speed(speed())} text={T.speed(speed())} tip={t("requests.speed")} />}</If> },
  { key: "ttft", get title() { return t("common.ttft"); }, get note() { return T.bands("first"); }, icon: "firstToken", get width() { return wide(91, 96); }, sort: true, press: (row) => open(row.id, "tries"), hint: () => t("requests.see_tries"),
    amount: { kind: "time", digits: 1, value: (row) => row.ttft_ms, tone: (row) => T.level.first(row.ttft_ms) },
    // 进行中的还不知道是不是 WS，先不写。
    second: (row) => <If when={!row().flying}><Tap label={only("transport", transportOf(row()), transportPill(transportOf(row())).text)} onPress={() => toggle("transport", transportOf(row()))}><Pill {...transportPill(transportOf(row()))} /></Tap></If> },
];

/** 窄屏一条一张卡。 */
export function card(row: () => Row) {
  return (
    <View class="gap-1">
      <If when={session() && row().compact}><View class="border-t border-edge pt-1"><Label size="xs" tone="muted" text={compactLine(row())} /></View></If>
      <View class="h-5 flex-row items-center gap-2"><Brand name={brandOf(row().model)} /><Label text={row().model} strong grow /><Money row={row()} /></View>
      <View class="h-5 flex-row items-center gap-1.5"><Label text={when(row().time_ms)} size="xs" tone="muted" /><Label text={channelOf(row())} size="xs" tone="muted" grow /><Status row={row()} /><Tries row={row()} /><Amount kind="time" digits={1} value={row().duration_ms} /></View>
      <If when={row().error} else={
        <If when={used(row())}><View class="h-5 flex-row items-center gap-2.5"><Mini icon="input" text={T.tokens(inputOf(row().usage))} tip={t("common.input")} /><Mini icon="output" text={T.tokens(row().usage.output)} tip={t("common.output")} /><If when={rateOf(row().usage)}>{(rate) => <Mini icon="cache" tone={T.level.cache(rate())} text={T.percent(rate(), 1)} tip={t("common.cache_rate")} />}</If>
          <If when={row().ttft_ms}>{(ms) => <Mini icon="firstToken" tone={T.level.first(ms())} text={T.duration(ms())} tip={t("common.ttft")} />}</If><If when={speedOf(row())}>{(speed) => <Mini icon="speed" tone={T.level.speed(speed())} text={T.speed(speed())} tip={t("requests.speed")} />}</If></View></If>
      }><Label text={errorText(row().error)} size="xs" tone="red" /></If>
    </View>
  );
}
