import { effect, signal, View, type ViewRef, windowSize } from "nsh";
import { type Detail as Full, getRequest, type Row } from "../../api";
import * as T from "../../text";
import { Amount, Brand, Button, type Change, Changes, Client, CopyButton, Drawer, effortPill, Empty, IconButton, Label, Pill, ProtocolPill, SearchField, Section, Segments, StateMark, Stats, StreamPill, toast } from "../../ui";
import { brandOf, cacheRate, converted, errorText, inputTotal, short, speedOf, Status, tagsOf, used } from "./cells";
import { all, open, opened, openSession, type Part, rows, session } from "./state";

const WHY: Record<string, string> = { weighted: "轮流", priority: "优先级", least_used: "余量最多", least_inflight: "最空闲", prefer: "优先选它", replay: "同账号重试", strip: "去掉不认的字段再试", refresh: "刷新登录后再试" };
const COMPACTED = { prompt: "客户端自己压的", remote: "原厂压的", inline: "原厂边答边压的" };
const LINES = { input: "输入", cache_read: "缓存读", cache_write: "缓存写 5m", cache_write_1h: "缓存写 1h", output: "输出" };

/** 两边合成一份，名字不分大小写；改过的在前，一样的在后。 */
function compare(before: [string, string][], after: [string, string][]): Change[] {
  const join = (list: [string, string][]) => { const map = new Map<string, string>(); for (const [name, value] of list) { const key = name.toLowerCase(); map.set(key, map.has(key) ? map.get(key) + ", " + value : value); } return map; };
  const a = join(before), b = join(after);
  const list = [...new Set([...a.keys(), ...b.keys()])].map((name) => ({ name, before: a.get(name) ?? null, after: b.get(name) ?? null }));
  return [...list.filter((one) => one.before !== one.after), ...list.filter((one) => one.before === one.after)];
}
const facts = (model: string | null, effort: string | null, protocol: string | null) => [["模型", model], ["思考", effort], ["接口", protocol]].filter((one): one is [string, string] => !!one[1]);
function changes(full: Full) {
  const last = full.tries.at(-1);
  const request = last && (full.req_headers.length || last.req_headers.length) ? compare([...facts(full.model, full.effort, full.protocol), ...full.req_headers], [...facts(last.model_sent || full.upstream_model, full.effort_sent, last.protocol ?? full.upstream_protocol), ...last.req_headers]) : [];
  return [{ title: "请求", note: "客户端 → 上游", list: request }, { title: "返回", note: "上游 → 客户端", list: compare([...(last?.res_headers ?? []), ...(last?.stream_headers ?? [])], full.sent_headers) }];
}
const asText = (blocks: ReturnType<typeof changes>) => blocks.map((block) => `# ${block.title} ${block.note}\n` + block.list.map((one) => (one.before === one.after ? `  ${one.name}: ${one.after}` : `${one.name}: ${one.before ?? ""} → ${one.after ?? ""}`)).join("\n")).join("\n\n");

export function Detail() {
  const full = signal<Full | null>(null);
  const failed = signal("");
  const find = signal("");
  const places: Partial<Record<Part, ViewRef>> = {};
  const show = (part: Part) => setTimeout(() => places[part]?.reveal({ vertical: "start", animated: false }), 0);
  const load = async (id: number, part: Part) => {
    full.set(null);
    failed.set("");
    try {
      const got = await getRequest(id);
      if (opened()?.id !== id) return;
      full.set(got);
      show(part);
    } catch (error) {
      if (opened()?.id === id) failed.set(error instanceof Error ? error.message : String(error));
    }
  };
  effect(() => { const now = opened(); if (now) void load(now.id, now.part); });
  const row = (): Row | null => full() ?? all().find((one) => one.id === opened()?.id) ?? null;
  const step = (by: number) => {
    const next = rows()[rows().findIndex((one) => one.id === opened()?.id) + by];
    if (next) open(next.id); else toast(by > 0 ? "已经是最后一条" : "已经是第一条");
  };
  return (
    <Drawer open={!!opened()} onClose={() => opened.set(null)} title="请求详情" note={opened() ? `#${opened()!.id}` : ""}
      footer={<><Button size="sm" icon="up" text="上一条" onPress={() => step(-1)} /><Button size="sm" icon="down" text="下一条" onPress={() => step(1)} /></>}>
      <If when={row()}>{(row) => (
        <Section title="概要" ref={(view) => (places.top = view)}>
          <View class="flex-row items-center gap-2"><Brand name={brandOf(row().model)} /><Label text={row().model} size="base" strong grow wrap /><Status row={row()} /></View>
          <View class="flex-row flex-wrap items-center gap-1.5"><ProtocolPill protocol={row().protocol} /><If when={converted(row())}><Label text="上游用" size="xs" tone="muted" /><ProtocolPill protocol={row().upstream_protocol!} /></If>
            <If when={row().effort}>{(effort) => <Pill text={effort()} tone={effortPill(effort()).tone} />}</If><StreamPill kind={row().stream ? "stream" : "sync"} /><Each of={tagsOf(row())} key={(one) => one.text}>{(one) => <Pill text={one().text} tip={one().tip} />}</Each></View>
          <View class="flex-row flex-wrap items-center gap-x-3 gap-y-1"><Label size="xs" tone="muted" text={`${T.date(row().time_ms)} ${T.clock(row().time_ms)}`} /><Label size="xs" tone="muted" text={[row().channel, row().account].filter(Boolean).join(" · ") || "没选到渠道"} /><If when={row().client}><Client name={row().client} /></If>
            <If when={row().session} else={<Label size="xs" tone="muted" text="没有会话" />}>{(id) => <Button size="sm" icon="sessions" text={`会话 ${short(id())}`} onPress={() => { opened.set(null); if (session() !== id()) openSession(id()); }} />}</If></View>
          <If when={row().error}><StateMark icon="bad" tone="red" text="失败原因" /><Label text={errorText(row().error)} wrap /><If when={errorText(row().error) !== row().error}><Label size="xs" tone="muted" text={"原文 " + row().error} wrap /></If></If>
          <Stats columns={4} items={[{ key: "dur", label: "总时", icon: "duration", value: T.duration(row().duration_ms) }, { key: "first", label: "首字", icon: "firstToken", value: row().ttft_ms == null ? "–" : T.duration(row().ttft_ms!), tone: row().ttft_ms == null ? "faint" : T.level.first(row().ttft_ms!) },
            { key: "speed", label: "速度", icon: "speed", value: speedOf(row()) == null ? "–" : T.speed(speedOf(row())!), tone: speedOf(row()) == null ? "faint" : T.level.speed(speedOf(row())!) }, { key: "cost", label: "花费", icon: "cost", value: row().cost_usd == null ? "–" : T.money(row().cost_usd!) }]} />
        </Section>
      )}</If>
      <If when={row()?.compact}>
        <Section title="上下文压缩" note={COMPACTED[row()!.compact!.kind]}>
          <Label wrap text={row()!.result === "ok" ? "压成了。" : "没压成。"} />
          <Label wrap text={`压缩前 ${T.count(row()!.compact!.before)}，摘要 ${T.count(row()!.compact!.out)}，${row()!.compact!.after == null ? "压缩后还没有下一次请求" : `压缩后 ${T.count(row()!.compact!.after!)}`}`} />
          <Label size="xs" tone="muted" text={`这次请求花费 ${row()!.cost_usd == null ? "–" : T.money(row()!.cost_usd!)}，用时 ${T.duration(row()!.duration_ms)}`} />
        </Section>
      </If>
      <If when={failed()}><Empty icon="warn" title="读不到这条请求" text={failed()}><Button text="重试" icon="refresh" onPress={() => { const now = opened(); if (now) void load(now.id, now.part); }} /></Empty></If>
      <If when={!full() && !failed()}><Label tone="muted" text="正在读取经过、花费和请求头…" /></If>
      <If when={full()}>{(full) => (
        <>
          <Section title="经过" note={full().tries.length > 1 ? `试了 ${full().tries.length} 次` : full().result === "ok" ? "一次成功" : ""} ref={(view) => (places.tries = view)}>
            <Each of={full().tries} key={(one) => one.seq}>{(one) => (
              <View class="h-8 flex-row items-center gap-2 border-b border-line"><Label text={String(one().seq)} size="xs" tone="muted" />
                <View class="w-14"><StateMark icon={one().status >= 200 && one().status < 400 ? "ok" : "bad"} tone={one().status >= 200 && one().status < 400 ? "green" : "red"} text={one().status ? String(one().status) : "没回应"} /></View>
                <Label grow text={[one().channel, one().account].filter(Boolean).join(" · ")} /><Pill text={WHY[one().why] ?? one().why} tip="为什么选这个账号" /><Amount kind="time" digits={1} int={3} value={one().duration_ms} /></View>
            )}</Each>
            <Segments label="等首字和输出各占多久" parts={full().result === "error" ? [{ key: "bad", size: 1, tone: "red" }] : full().ttft_ms == null ? [{ key: "all", size: 1, tone: "default" }] : [{ key: "wait", size: full().ttft_ms!, tone: "default" }, { key: "out", size: Math.max(0, full().duration_ms - full().ttft_ms!), tone: "blue" }]} />
            <Label size="xs" tone="muted" text={full().result === "error" ? `失败前 ${T.duration(full().duration_ms)}` : full().ttft_ms == null ? `等整段返回 ${T.duration(full().duration_ms)}` : `等首字 ${T.duration(full().ttft_ms!)}，输出 ${T.duration(Math.max(0, full().duration_ms - full().ttft_ms!))}`} />
          </Section>
          <Section title="花费" note="按官方价算的美元" ref={(view) => (places.cost = view)}>
            <If when={used(full())} else={<Label tone="muted" text="上游没有返回用量" />}>
              <Each of={full().bill} key={(bill) => bill.seq}>{(bill) => (
                <View><If when={full().bill.length > 1}><Label size="xs" strong text={`第 ${bill().seq} 次`} /></If>
                  <Each of={bill().lines} key={(one) => one.kind}>{(one) => <View class="h-8 flex-row items-center border-b border-line"><Label grow text={LINES[one().kind]} /><View class="w-24 items-end"><Label text={T.count(one().tokens)} /></View><View class="w-28 items-end"><Label tone="muted" text={T.price(one().per_million)} /></View><View class="w-28 items-end"><Amount kind="money" digits={4} int={3} value={one().usd} /></View></View>}</Each>
                  <If when={bill().note}><Label size="xs" tone="muted" wrap text={bill().note} /></If></View>
              )}</Each>
              <If when={full().usage.reasoning}><Label size="xs" tone="muted" text={`输出里有 ${T.count(full().usage.reasoning)} 是思考`} /></If>
              <If when={cacheRate(full()) != null}><View class="h-6 flex-row items-center"><Label grow text={`缓存率（输入共 ${T.count(inputTotal(full()))}）`} /><Label strong tone={T.level.cache(cacheRate(full()) ?? 0)} text={T.percent(cacheRate(full()) ?? 0, 1)} /></View></If>
              <View class="h-8 flex-row items-center"><Label grow strong text="合计" /><If when={full().cost_usd != null} else={<Pill text={full().cost_pending ? "还在算" : "无价格"} tone="yellow" />}><Amount kind="money" digits={4} int={3} strong value={full().cost_usd} /></If></View>
            </If>
          </Section>
          <Section title="请求头" tall={windowSize().height - 150} ref={(view) => (places.head = view)} actions={<><SearchField value={find()} onChange={find.set} label="搜索请求头" class="w-44" /><CopyButton label="复制，密钥保持遮住" text={() => asText(changes(full()))} /></>}>
            <Each of={changes(full())} key={(one) => one.title}>{(one) => <Changes title={one().title} note={one().note} list={one().list.filter((item) => `${item.name} ${item.before} ${item.after}`.toLowerCase().includes(find().toLowerCase()))} empty={one().list.length ? "没有匹配的" : "没有记录，或者已经清掉了"} />}</Each>
          </Section>
        </>
      )}</If>
    </Drawer>
  );
}
