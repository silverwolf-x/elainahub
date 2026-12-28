import { View } from "nsh";
import type { Row } from "../../api";
import * as T from "../../text";
import { Amount, PILL_HANG, Brand, Client, type Column, effortPill, Icon, type IconName, Label, Metric, Pill, type PillSpec, REQUEST_COLUMN as WIDTH, REQUEST_SIZE as SIZE, protocolPill, ProtocolPill, StateMark, StreamPill, Tap, type Tone } from "../../ui";
import { type Kind, open, openSession, query, rows, session, toggle } from "./state";

export const inputTotal = (row: Row) => row.usage.input + row.usage.cache_read + row.usage.cache_write;
export const cacheRate = (row: Row) => (inputTotal(row) ? row.usage.cache_read / inputTotal(row) : null);
export function speedOf(row: Row) {
  const ms = row.duration_ms - (row.ttft_ms ?? 0);
  return row.usage.output > 0 && ms > 0 ? row.usage.output / (ms / 1000) : null;
}
export const used = (row: Row) => inputTotal(row) + row.usage.output > 0;
export const short = (id: string) => id.slice(-4);
export const converted = (row: Row) => !!row.upstream_protocol && row.upstream_protocol !== row.protocol;
export const protocolName = (id: Row["protocol"]) => protocolPill(id).text;
const FAMILY: [RegExp, string][] = [[/claude/, "anthropic"], [/gpt|^o\d|codex/, "openai"], [/gemini/, "gemini"], [/deepseek/, "deepseek"], [/kimi|moonshot/, "kimi"], [/glm|zhipu/, "zhipu"], [/qwen/, "qwen"], [/grok/, "xai"], [/minimax/, "minimax"], [/doubao/, "doubao"]];
export const brandOf = (model: string) => FAMILY.find(([test]) => test.test(model.toLowerCase()))?.[1] ?? model;
export const digits = (n: number) => (n >= 1e6 ? T.tokens(n) : T.count(n));
export const RESULT: Record<Row["result"], { text: string; icon: IconName; tone: Tone }> = {
  ok: { text: "成功", icon: "ok", tone: "green" }, error: { text: "失败", icon: "bad", tone: "red" }, canceled: { text: "取消", icon: "cancel", tone: "yellow" },
  empty: { text: "空回复", icon: "warn", tone: "yellow" }, incomplete: { text: "没说完", icon: "warn", tone: "yellow" },
};
export const when = (at: number) => (at >= new Date().setHours(0, 0, 0, 0) ? T.clock(at) : `${T.date(at)} ${T.clock(at).slice(0, 5)}`);
const only = (kind: Kind, value: string, name: string) => `${query()[kind] === value ? "取消只看" : "只看"} ${name}`;

export const compactSize = (row: Row) => (row.compact ? `${T.tokens(row.compact.before)} → ${row.compact.after == null ? `摘要 ${T.tokens(row.compact.out)}` : T.tokens(row.compact.after)}` : "");
export const compactLine = (row: Row) => `这里压缩过，${compactSize(row).replace(" → ", "→")}`;
function CompactPill(props: { hang?: boolean }) {
  return (
    <Tap label={query().class === "compaction" ? "取消只看压缩" : "只看压缩"} onPress={() => toggle("class", "compaction")}>
      <View class={props.hang ? PILL_HANG : ""}><Pill text="压缩" /></View>
    </Tap>
  );
}

export function Status(props: { row: Row }) {
  const look = () => RESULT[props.row.result];
  const code = () => (props.row.result === "ok" || props.row.result === "error" ? props.row.status : 0);
  return <StateMark icon={look().icon} tone={look().tone} text={code() ? String(code()) : look().text} />;
}
export function Money(props: { row: Row }) {
  return (
    <If when={props.row.cost_state !== "unpriced"} else={<Tap label="只看无价格" onPress={() => toggle("unpriced", "1")}><Pill text="无价格" tone="yellow" /></Tap>}>
      <Amount kind="money" digits={4} int={3} value={props.row.cost_usd} />
    </If>
  );
}
/** 上游回的是 JSON 时只拿里面的那句话；不是 JSON 或里面没有话，就是原文。 */
export function errorText(raw: string) {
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
    ...(tier && tier !== "default" && tier !== "auto" ? [{ text: tier, tip: "服务档位" }] : []),
    ...(inputTotal(row) > 272000 ? [{ text: "272K", tip: "输入超过 272K" }] : []),
    ...(row.usage.cache_write_1h > 0 ? [{ text: "1h", tip: "缓存写入保留 1 小时" }] : []),
  ];
};
/** 第几轮只有服务器的总数和整场对话都在手上时才算得准，所以只在看一场对话时写。 */
function round(row: Row, count: number) {
  const at = rows().findIndex((one) => one.id === row.id);
  const past = rows()[at + 1];
  return { n: count - at, moved: !!past && past.account_id !== row.account_id };
}

export const columns = (count: () => number): Column<Row>[] => [
  { key: "time", title: "时间", width: WIDTH.time, text: (row) => when(row.time_ms), press: (row) => open(row.id, row.result === "ok" ? "top" : "tries"), hint: () => "看详情",
    second: (row) => (
      <View class="flex-row items-center gap-2">
        <Tap label={only("result", row().result, RESULT[row().result].text)} onPress={() => toggle("result", row().result)}><Status row={row()} /></Tap>
        <If when={row().attempts > 1}><Tap label={`试了 ${row().attempts} 次，看经过`} onPress={() => open(row().id, "tries")}><Pill text={`×${row().attempts}`} /></Tap></If>
      </View>
    ) },
  { key: "session", title: "会话", width: WIDTH.session, text: (row) => (row.session ? short(row.session) : "没有会话"), hint: (row) => (!row.session ? "客户端没有带会话编号" : session() ? "回到全部请求" : "只看这个会话"),
    press: (row) => (row.session ? openSession(row.session) : open(row.id)),
    cell: (row) => <Label text={row().session ? short(row().session!) : "没有会话"} mono={!!row().session} tone={row().session ? "default" : "muted"} />,
    second: (row) => (
      <View class="flex-row items-center gap-2">
        <If when={row().compact}><CompactPill hang /></If>
        <If when={session() && row().session && !row().compact}>
          <View class="flex-row items-center gap-1"><Label size="xs" tone="muted" text={`第 ${round(row(), count()).n} 轮`} /><If when={round(row(), count()).moved}><Icon name="warn" size="xs" tone="yellow" label="换了账号" /></If></View>
        </If>
      </View>
    ) },
  { key: "channel", title: "渠道", width: WIDTH.channel, grow: 2, text: (row) => row.channel || "没选到渠道", press: (row) => toggle("channel", String(row.channel_id)), hint: (row) => only("channel", String(row.channel_id), row.channel || "没选到渠道的"),
    second: (row) => (
      <View class="w-full min-w-0 flex-row items-center gap-1.5">
        <If when={row().client}><View class="shrink-0"><Tap label={only("client", row().client, row().client)} onPress={() => toggle("client", row().client)}><View class={SIZE.clientIcon}><Client name={row().client} /></View></Tap></View></If>
        <If when={row().account}><Tap label={only("account", String(row().account_id), row().account)} onPress={() => toggle("account", String(row().account_id))}><Label size="xs" tone="muted" text={row().account} /></Tap></If>
      </View>
    ) },
  { key: "model", title: "模型", width: WIDTH.model, grow: 3, text: (row) => row.model, press: (row) => toggle("model", row.model), hint: (row) => only("model", row.model, row.model),
    cell: (row) => <View class="max-w-full min-w-0 flex-row items-center gap-1.5"><Brand name={brandOf(row().model)} /><Label text={row().model} /></View>,
    second: (row) => (
      <View class="w-full min-w-0 flex-row items-center gap-2 pl-6">
        <If when={row().error} else={<Label size="xs" tone="muted" grow text={row().upstream_model && row().upstream_model !== row().model ? row().upstream_model : ""} />}>
          <View class="min-w-0 flex-1 flex-row"><Tap label={errorText(row().error)} onPress={() => open(row().id, "tries")}><Label size="xs" tone="red" text={errorText(row().error)} /></Tap></View>
        </If>
        <Each of={tagsOf(row())} key={(one) => one.text}>{(one) => <Pill text={one().text} tip={one().tip} />}</Each>
      </View>
    ) },
  { key: "effort", title: "思考", width: WIDTH.effort, text: (row) => row.effort || "没有写", pills: (row) => (row.effort ? [effortPill(row.effort)] : []),
    press: (row) => (row.effort === null ? open(row.id) : toggle("effort", row.effort || "unset")), hint: (row) => (row.effort === null ? "不知道强度，看详情" : only("effort", row.effort || "unset", row.effort || "没有写强度的")),
    // 没有药丸时第一行画 cell，和别的列同一条基线。
    cell: (row) => <Label tone="faint" text={row().usage.reasoning ? "" : "–"} />,
    second: (row) => <If when={row().usage.reasoning}><Metric icon="reasoning" label="思考的 Tokens" text={digits(row().usage.reasoning)} /></If> },
  { key: "protocol", title: "接口", width: WIDTH.protocol, grow: 1, text: (row) => row.protocol, pills: (row) => [protocolPill(row.protocol), ...(row.transport === "ws" ? [{ text: "WS", tip: "WebSocket" }] : [])],
    press: (row) => toggle("protocol", row.protocol), hint: (row) => only("protocol", row.protocol, protocolPill(row.protocol).text),
    second: (row) => <If when={converted(row())}><View class="flex-row items-center gap-1.5"><Icon name="to" size="sm" tone="muted" label="上游用" /><ProtocolPill protocol={row().upstream_protocol!} /></View></If> },
  { key: "tokens", title: "Tokens", width: WIDTH.tokens, text: (row) => String(inputTotal(row)), press: (row) => open(row.id, used(row) ? "cost" : "tries"), hint: () => "看用量和花费",
    cell: (row) => <If when={used(row())} else={<Label tone="faint" text="–" />}><View class="flex-row gap-2"><Metric icon="input" label="输入" chars={7} text={digits(inputTotal(row()))} /><Metric icon="output" label="输出" chars={6} text={digits(row().usage.output)} /></View></If>,
    second: (row) => <If when={row().compact} else={<View class="flex-row gap-2"><Metric icon="cache" iconTone="blue" label="缓存读" chars={7} text={row().usage.cache_read ? digits(row().usage.cache_read) : null} /><Metric icon="cacheWrite" iconTone="yellow" label="缓存写" chars={6} text={row().usage.cache_write ? digits(row().usage.cache_write) : null} /></View>}><Label size="xs" tone="muted" text={compactSize(row())} /></If> },
  { key: "rate", title: "缓存率", width: WIDTH.rate, align: "end", text: (row) => String(cacheRate(row) ?? ""), press: (row) => open(row.id, "cost"), hint: () => "看用量和花费",
    cell: (row) => <Amount kind="percent" digits={0} int={3} value={cacheRate(row())} tone={cacheRate(row()) == null ? "faint" : T.level.cache(cacheRate(row())!)} /> },
  { key: "cost", title: "花费", width: WIDTH.cost, align: "end", text: (row) => String(row.cost_usd ?? ""), press: (row) => open(row.id, "cost"), hint: (row) => (row.cost_pending ? "还在算，看花费" : "看花费，按官方价算的美元"), cell: (row) => <Money row={row()} /> },
  { key: "dur", title: "用时", width: WIDTH.dur, text: (row) => T.duration(row.duration_ms), press: (row) => open(row.id, "tries"), hint: () => "看经过",
    cell: (row) => <View class="flex-row gap-0.75"><View class={SIZE.timed}><Timed icon="duration" label="总用时" value={row().duration_ms} /></View><If when={row().ttft_ms != null}><Timed icon="firstToken" label="首字" value={row().ttft_ms} tone={T.level.first(row().ttft_ms ?? 0)} /></If></View>,
    second: (row) => (
      <View class="flex-row gap-0.75">
        <View class={SIZE.timed}><Timed icon="speed" label="速度" speed value={speedOf(row())} tone={T.level.speed(speedOf(row()) ?? 0)} /></View>
        <Tap label={only("stream", row().stream ? "1" : "0", row().stream ? "流式" : "非流式")} onPress={() => toggle("stream", row().stream ? "1" : "0")}><View class="-ml-1.75"><StreamPill kind={row().stream ? "stream" : "sync"} /></View></Tap>
      </View>
    ) },
  { key: "head", title: "", width: WIDTH.head, text: () => "", press: (row) => open(row.id, "head"), hint: () => "看请求头", cell: () => <Icon name="headers" tone="muted" label="请求头" /> },
];
function Timed(props: { icon: IconName; label: string; value: number | null; tone?: Tone; speed?: boolean }) {
  return <View class={`flex-row items-center gap-0.75 ${props.value == null ? "opacity-0" : ""}`}><Icon name={props.icon} size="sm" tone="muted" label={props.label} /><Amount kind={props.speed ? "speed" : "time"} digits={props.speed ? 0 : 1} int={3} value={props.value} tone={props.tone} /></View>;
}

/** 窄屏一条一张卡。 */
export function card(row: () => Row) {
  return (
    <View class="gap-1.5">
      <If when={session() && row().compact}><View class="border-t border-edge pt-1"><Label size="xs" tone="muted" text={compactLine(row())} /></View></If>
      <View class="h-5 flex-row items-center gap-2"><Brand name={brandOf(row().model)} /><Label text={row().model} strong grow /><If when={row().compact}><CompactPill /></If><Status row={row()} /><Tap label="看花费" onPress={() => open(row().id, "cost")}><Money row={row()} /></Tap></View>
      <View class="h-5 flex-row items-center gap-2"><Label text={when(row().time_ms)} size="xs" tone="muted" /><Label text={row().channel || "没选到渠道"} size="xs" tone="muted" grow />
        <If when={row().session}><Tap label="只看这个会话" onPress={() => openSession(row().session!)}><Label text={short(row().session!)} size="xs" mono /></Tap></If>
        <If when={row().effort}>{(effort) => <Pill text={effort()} tone={effortPill(effort()).tone} />}</If><Label text={T.duration(row().duration_ms)} size="xs" /></View>
      <View class="h-5 flex-row items-center gap-2">
        <If when={!row().error} else={<Label text={errorText(row().error)} size="xs" tone="red" grow />}><View class="min-w-0 flex-1 flex-row gap-2"><Metric icon="input" label="输入" text={T.tokens(inputTotal(row()))} /><Metric icon="output" label="输出" text={T.tokens(row().usage.output)} /></View></If>
        <If when={cacheRate(row()) != null}><Label text={T.percent(cacheRate(row()) ?? 0)} size="xs" tone={T.level.cache(cacheRate(row()) ?? 0)} /></If><ProtocolPill protocol={row().protocol} />
        <Tap label="看请求头" onPress={() => open(row().id, "head")}><Icon name="headers" size="sm" tone="muted" /></Tap></View>
    </View>
  );
}
