import { cleanup, computed, signal, View, windowSize } from "nsh";
import { listen, type Loose, type Official } from "../api";
import * as T from "../text";
import { Amount, Button, Card, Checkbox, Confirm, Dialog, Empty, Field, Label, Pill, PressArea, SearchField, Segmented, Select, StateMark, Switch, TextField } from "../ui";
import { KEYS, marks, Marks, PriceHeads, Prices, vendorName } from "./models/cells";
import { Detail } from "./models/Detail";
import { accept, change, data, loadPrices, opened, picked, prices, priceProblem, problem, pulling, reload, setPattern, turn } from "./models/state";

type Tab = "all" | "on" | "off" | "loose";
const narrow = () => windowSize().width < 760;
const query = signal("");
const tab = signal<Tab>("all");
const adding = signal(false);
const confirming = signal<string[] | null>(null);

// 和网关归类时一样清理名字（src/names.rs 的 clean）：规则比的是清理后的写法。
function cleaned(model: string) {
  const untag = (text: string) => text.replace(/^(\s*(\[[^\]]*\]|【[^】]*】))+/, "");
  return untag(untag(model).split("/").pop()!).trim().toLowerCase().replace(/(\d)p(?=\d)/g, "$1-")
    .replace(/[-._:@\s]+/g, "-").replace(/^-|-$/g, "").replace(/(-free)+$/, "").replace(/^(claude.*?)(-(free|thinking))+$/, "$1");
}
const literal = (model: string) => cleaned(model).replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

const rows = () => data()?.names ?? [];
const rule = (name: string) => literal(name).replace(/(?<!\d)-|-(?!\d)/g, "-?");
const targets = computed(() => [...new Set([...rows().map((one) => one.official), ...Object.keys(prices()?.models ?? {})])].sort().map((value) => ({ value, text: value })));
const has = (text: string) => text.toLowerCase().includes(query().trim().toLowerCase());
const shown = computed(() => rows().filter((one) => (has(one.official) || one.members.some((member) => has(member.model))) && (tab() !== "on" || one.enabled) && (tab() !== "off" || !one.enabled)));
/** 分组一次算完，O(模型数)。 */
const groups = computed(() => {
  const out = new Map<string, Official[]>();
  for (const one of shown()) {
    const list = out.get(one.vendor);
    if (list) list.push(one);
    else out.set(one.vendor, [one]);
  }
  return out;
});
const vendors = computed(() => [...groups().keys()].sort((a, b) => Number(!a) - Number(!b) || vendorName(a).localeCompare(vendorName(b))));
const of = (vendor: string) => groups().get(vendor) ?? [];
const marked = computed(() => new Set(picked()));
const loose = () => (data()?.unnamed ?? []).filter((one) => has(one.model));
const named = (list: Official[]) => list.map((one) => ({ name: one.official, enabled: one.enabled }));
const chosen = computed(() => rows().filter((one) => marked().has(one.official)));
const pick = (names: string[], on: boolean) => picked.set(on ? [...new Set([...picked(), ...names])] : picked().filter((name) => !names.includes(name)));
const channelNames = (ids: number[]) => [...new Set(ids)].map((id) => data()?.channels.find((one) => one.id === id)?.name ?? `渠道 ${id}`).join("、");
/** 整页价格的整数位一样宽，小数点才对得齐。 */
const whole = computed(() => Math.max(1, ...rows().flatMap((one) => KEYS.map(([key]) => String(Math.floor(prices()?.models[one.official]?.[key] ?? 0)).length))));

/** 顶栏右边：添加模型。 */
export const ModelsHead = () => <Button text="添加模型" icon="plus" variant="primary" onPress={() => adding.set(true)} />;

function Source() {
  const note = () => {
    const now = prices();
    if (!now) return priceProblem() || "正在读取价格";
    return now.fetched_ms ? `LiteLLM 官方价 · 上次同步 ${T.ago(now.fetched_ms)}` : `还没有同步过，用内置价格（${now.updated}）`;
  };
  const failed = () => (prices() ? priceProblem() || prices()!.error || "" : "");
  const held = () => prices()?.held ?? [];
  return (
    <View class="gap-2">
      <View class="min-h-8 flex-row flex-wrap items-center gap-2">
        <Label tone="muted" text={note()} />
        <Button size="sm" icon="refresh" text="立即更新" busy={pulling()} onPress={() => void loadPrices(true)} />
        <If when={failed()}><StateMark icon="bad" tone="red" text="更新失败，沿用旧价" tip={failed()} /></If>
      </View>
      <If when={held().length}>
        <Card title={`${held().length} 个模型的价格变化很大，确认后才用`} icon="warn" actions={<Button size="sm" text="全部用新价" onPress={() => confirming.set(held().map((one) => one.name))} />}>
          <Each of={held()} key={(one) => one.name}>
            {(one) => (
              <View class="flex-row items-center gap-2">
                <Label grow text={`${one().name}：${one().changes.map((c) => `${c.over ? "长上下文 " : ""}${c.week ? "分时段 " : ""}${KEYS.find((key) => key[0] === c.field)?.[1] ?? c.field} ${c.old ?? "无"} → ${c.new ?? "无"}`).join("，") || "新型号"}`} wrap />
                <Button size="sm" text="用新价" onPress={() => confirming.set([one().name])} />
              </View>
            )}
          </Each>
        </Card>
      </If>
    </View>
  );
}

function Row(props: { one: Official }) {
  const price = () => prices()?.models[props.one.official];
  const sub = () => `${props.one.members.length} 个叫法 · ${channelNames(props.one.members.map((member) => member.channel_id)) || "没有渠道"}`;
  const tags = () => (props.one.changed ? [{ text: "自定规则" }] : []);
  const open = () => (
    <PressArea accessibilityLabel={`查看 ${props.one.official}`} onPress={() => opened.set(props.one.official)} class="min-w-0 flex-1 rounded-sm hover:bg-accent">
      <View class="h-5 flex-row items-center gap-3"><Label strong text={props.one.official} /><View class="flex-row items-center gap-1"><Marks list={tags()} /></View></View>
      <View class="h-5 flex-row items-center"><Label size="xs" tone="muted" text={sub()} /></View>
    </PressArea>
  );
  const none = () => <If when={prices() && !price()}><Pill text="无价格" tone="yellow" /></If>;
  return (
    <View class="border-b border-line px-3 py-1.5">
      <View class="flex-row items-center gap-2">
        <Checkbox label={`选择 ${props.one.official}`} on={marked().has(props.one.official)} onChange={(on) => pick([props.one.official], on)} />
        {open()}
        <View class="flex-row items-center justify-end gap-1 md:w-28"><Marks list={marks(price())} /></View>
        <If when={!narrow()}>
          <If when={price() || !prices()} else={<View class="w-96 items-end">{none()}</View>}><View class="flex-row"><Prices rate={price()} int={whole()} /></View></If>
        </If>
        <View class="w-12 items-end"><Switch label={`启用 ${props.one.official}`} on={props.one.enabled} onChange={(on) => void turn(named([props.one]), on)} /></View>
      </View>
      <If when={narrow()}>
        <View class="min-h-5 flex-row flex-wrap items-center pl-6">
          <If when={price()} else={none()}>
            <Each of={KEYS} key={(key) => key[0]}>{(key) => <View class="w-1/2 flex-row items-center justify-between pr-4"><Label size="xs" tone="muted" text={key()[1]} /><Amount kind="price" digits={3} int={whole()} value={price()?.[key()[0]]} /></View>}</Each>
          </If>
        </View>
      </If>
    </View>
  );
}

function Group(props: { vendor: string }) {
  const list = () => of(props.vendor);
  const names = () => list().map((one) => one.official);
  const count = () => names().filter((name) => marked().has(name)).length;
  return (
    <View>
      <View class="min-h-9 flex-row items-center gap-2 border-b border-line bg-head px-3">
        <Checkbox label={`全选 ${vendorName(props.vendor)}`} on={count() === names().length} some={count() > 0 && count() < names().length} onChange={(on) => pick(names(), on)} />
        <Label strong text={vendorName(props.vendor)} />
        <Label size="xs" tone="muted" text={String(names().length)} />
        <View class="flex-1" />
        <View class="w-12 items-end"><Switch label={`${vendorName(props.vendor)} 全部开关`} on={list().every((one) => one.enabled)} onChange={(on) => void turn(named(list()), on)} /></View>
      </View>
      <Each of={list()} key={(one) => one.official}>{(one) => <Row one={one()} />}</Each>
    </View>
  );
}

function Stray(props: { one: Loose }) {
  const assign = (official: string | null) => {
    if (!official) return;
    // 价表里有、渠道还没有的官方名不在列表里，规则从默认写法接上。
    const target = rows().find((one) => one.official === official) ?? { official, vendor: "", pattern: rule(official), builtin: true, changed: false, enabled: true, members: [] };
    void setPattern(target, `${target.pattern}|${literal(props.one.model)}`, `已归到 ${official}`);
  };
  const flip = (on: boolean) => void change([{ name: props.one.model, field: "enabled", value: on ? null : false }], [{ name: props.one.model, field: "enabled", value: on ? false : null }], on ? "已启用" : "已停用");
  return (
    <View class="flex-row flex-wrap items-center gap-2 border-b border-line px-3 py-1.5">
      <View class="min-w-40 flex-1">
        <View class="h-5 flex-row items-center"><Label mono text={props.one.model} /></View>
        <View class="h-5 flex-row items-center"><Label size="xs" tone="muted" text={channelNames(props.one.channel_ids)} /></View>
      </View>
      <Select class="w-52" searchable label={`把 ${props.one.model} 归到`} placeholder="归到…" value={null} options={targets()} onChange={assign} />
      <View class="w-12 items-end"><Switch label={`启用 ${props.one.model}`} on={props.one.enabled} onChange={flip} /></View>
    </View>
  );
}

function Add() {
  const name = signal("");
  const rule = signal<string | null>(null);
  const pattern = () => rule() ?? (name() ? literal(name()).replace(/(?<!\d)-|-(?!\d)/g, "-?") : "");
  const taken = () => rows().some((one) => one.official === name().trim());
  const close = () => { adding.set(false); name.set(""); rule.set(null); };
  const submit = () => {
    const official = name().trim();
    if (!official || taken() || !pattern()) return;
    void change([{ name: official, field: "pattern", value: pattern() }], [{ name: official, field: "pattern", value: null }], `已添加 ${official}`);
    close();
  };
  return (
    <Dialog open={adding()} onClose={close} title="添加模型" footer={<><Button text="取消" onPress={close} /><Button text="添加" variant="primary" disabled={!name().trim() || taken()} onPress={submit} /></>}>
      <Field label="官方名" help="价格按这个名字查价表" error={taken() ? "已经有这个模型" : null}><TextField label="官方名" value={name()} onChange={name.set} onSubmit={submit} /></Field>
      <Field label="名字规则" help="正则，匹配清理后的叫法"><TextField mono label="名字规则" value={pattern()} onChange={rule.set} onSubmit={submit} /></Field>
    </Dialog>
  );
}

const Clear = () => <Button text="清除筛选" onPress={() => { query.set(""); tab.set("all"); }} />;

export function Models() {
  void reload();
  void loadPrices();
  cleanup(listen((event) => { if (event === "open") void reload(); }));
  return (
    <If when={data()} else={<If when={problem()} else={<Empty icon="spin" title="正在读取模型" />}><Empty icon="warn" title="读不到模型" text={problem()}><Button text="重试" icon="refresh" variant="primary" onPress={() => { void reload(); void loadPrices(); }} /></Empty></If>}>
      <View class="flex-row flex-wrap items-center gap-2">
        <SearchField class={narrow() ? "w-full" : "w-64"} value={query()} placeholder="找模型或叫法" onChange={query.set} />
        <Segmented label="看哪些" value={tab()} options={[{ value: "all", text: "全部" }, { value: "on", text: "启用" }, { value: "off", text: "停用" }, { value: "loose", text: `未归类 ${data()?.unnamed.length || ""}`.trim() }]} onChange={tab.set} />      </View>
      <Source />
      <View class="min-h-8 flex-row items-center gap-2">
        <If when={chosen().length} else={<Label size="xs" tone="muted" text="只列出渠道里有的、改过规则的和停用的模型" />}>
          <Label strong text={`已选 ${chosen().length}`} />
          <Button size="sm" icon="check" text="启用" onPress={() => void turn(named(chosen()), true)} />
          <Button size="sm" icon="pause" text="停用" onPress={() => void turn(named(chosen()), false)} />
          <Button size="sm" variant="ghost" text="取消选择" onPress={() => picked.set([])} />
        </If>
      </View>
      <If when={tab() !== "loose"} else={
        <If when={loose().length} else={<Empty icon="ok" title={query() ? "没有匹配的叫法" : "叫法都归好了"} />}>
          <View class="overflow-hidden rounded-lg border border-border bg-card"><Each of={loose()} key={(one) => one.model}>{(one) => <Stray one={one()} />}</Each></View>
        </If>
      }>
        <If when={vendors().length} else={<Empty icon="models" title={rows().length ? "没有匹配的模型" : "还没有模型"} text={rows().length ? undefined : data()?.unnamed.length ? "渠道里的叫法都还没归类，到“未归类”里看。" : "加好渠道，它们的模型会出现在这里。"}><If when={rows().length}><Clear /></If></Empty>}>
          <View class="overflow-hidden rounded-lg border border-border bg-card">
            <If when={!narrow()}>
              <View class="min-h-9 flex-row items-center gap-2 border-b border-border bg-head px-3">
                <View class="w-4" />
                <PriceHeads first="模型" marks />
                <View class="w-12" />
              </View>
            </If>
            <Each of={vendors()} key={(vendor) => vendor}>{(vendor) => <Group vendor={vendor()} />}</Each>
          </View>
        </If>
      </If>
      <Detail />
      <Add />
      <Confirm open={!!confirming()} onClose={() => confirming.set(null)} title="换成新价" text={`${confirming()?.length ?? 0} 个模型以后按新价计费，换了不能撤销。`} action="用新价" onConfirm={() => { void accept(confirming()!); confirming.set(null); }} />
    </If>
  );
}
