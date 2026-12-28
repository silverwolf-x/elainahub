import { t } from "nsh/i18n";
import { cleanup, computed, signal, View, windowSize } from "nsh";
import { say, listen, type Loose, type Official } from "../api";
import * as T from "../text";
import { Amount, Button, Card, Checkbox, Confirm, Dialog, Empty, Field, FilterChip, Label, pickAll, Pill, PressArea, SearchField, Segmented, Select, SelectBar, StateMark, Switch, TextField } from "../ui";
import { able, Caps, COMMON, Context, toggleCan } from "./models/about";
import { KEYS, marks, Marks, PriceHeads, Prices, vendorName } from "./models/cells";
import { Detail } from "./models/Detail";
import { Custom } from "./models/Route";
import { accept, canFilter, change, data, loadPrices, opened, picked, prices, priceProblem, problem, pulling, reload, setPattern, split, turn } from "./models/state";

type Tab = "all" | "on" | "off" | "loose";
const narrow = () => windowSize().width < 760;
/** 价格四列排不下时挪到名字下面，先保证模型名看得见。 */
const compact = () => windowSize().width < 1100;
/** 能力和上下文单独成列要这么宽，窄了挪到名字下面。 */
const wide = () => windowSize().width >= 1200;
const query = signal("");
const tab = signal<Tab>("all");
const adding = signal(false);
const confirming = signal<string[] | null>(null);

// 和网关归类时一样清理名字（src/channels/names.rs 的 clean）：规则比的是清理后的写法。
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
const shown = computed(() => rows().filter((one) => (has(one.official) || one.members.some((member) => has(member.model))) && (tab() !== "on" || one.enabled) && (tab() !== "off" || !one.enabled) && (!canFilter() || able(one.about, canFilter()!))));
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
const pick = (names: string[], on: boolean) => picked.set(pickAll(picked(), names, on));
const channelNames = (ids: number[]) => [...new Set(ids)].map((id) => data()?.channels.find((one) => one.id === id)?.name ?? t("models.channel_n", { id: id })).join(t("models.sep"));
/** 整页价格的整数位一样宽，小数点才对得齐。 */
const whole = computed(() => Math.max(1, ...rows().flatMap((one) => KEYS.map(([key]) => String(Math.floor(prices()?.models[one.official]?.[key] ?? 0)).length))));

/** 顶栏右边：添加模型。 */
export const ModelsHead = () => <Button text={t("models.add")} icon="plus" variant="primary" onPress={() => adding.set(true)} />;

const priceName = (field: string) => {
  const key = KEYS.find((one) => one[0] === field);
  return key ? t(key[1]) : field;
};

function Source() {
  const note = () => {
    const now = prices();
    if (!now) return priceProblem() || t("models.loading_price");
    return now.fetched_ms ? t("models.synced", { ago: T.ago(now.fetched_ms) }) : t("models.builtin", { date: now.updated });
  };
  const failed = () => (prices() ? priceProblem() || say(prices()!.error) : "");
  const held = () => prices()?.held ?? [];
  return (
    <View class="gap-2">
      <View class="min-h-8 flex-row flex-wrap items-center gap-2">
        <Label tone="muted" text={note()} />
        <Button size="sm" icon="refresh" text={t("models.update_now")} busy={pulling()} onPress={() => void loadPrices(true)} />
        <If when={failed()}><StateMark icon="bad" tone="red" text={t("models.update_failed")} tip={failed()} /></If>
      </View>
      <If when={held().length}>
        <Card title={t("models.held", { n: held().length })} icon="warn" actions={<Button size="sm" text={t("models.use_all")} onPress={() => confirming.set(held().map((one) => one.name))} />}>
          <Each of={held()} key={(one) => one.name}>
            {(one) => (
              <View class="flex-row items-center gap-2">
                <Label grow text={`${one().name}: ${one().changes.map((c) => `${c.over ? t("models.long") + " " : ""}${c.week ? t("models.peak") + " " : ""}${priceName(c.field)} ${c.old ?? t("models.none")} → ${c.new ?? t("models.none")}`).join(t("models.sep")) || t("models.new_model")}`} wrap />
                <Button size="sm" text={t("models.use_new")} onPress={() => confirming.set([one().name])} />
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
  const sub = () => `${t("models.names", { n: props.one.members.length })} · ${channelNames(props.one.members.map((member) => member.channel_id)) || t("models.no_channel")}`;
  const tags = () => (props.one.changed ? [{ get text() { return t("models.custom_rule"); } }] : []);
  const open = () => (
    <PressArea accessibilityLabel={t("models.view", { name: props.one.official })} onPress={() => opened.set(props.one.official)} class="min-w-0 flex-1 rounded-sm hover:bg-accent">
      <View class="h-5 flex-row items-center gap-3"><Label strong text={props.one.official} /><View class="flex-row items-center gap-1"><Marks list={tags()} /></View></View>
      <View class="h-5 flex-row items-center"><Label size="xs" tone="muted" text={sub()} /></View>
    </PressArea>
  );
  const none = () => <If when={prices() && !price()}><Pill text={t("common.unpriced")} tone="yellow" /></If>;
  return (
    <View class="border-b border-line px-3 py-1.5">
      <View class="flex-row items-center gap-2">
        <Checkbox label={t("models.select", { name: props.one.official })} on={marked().has(props.one.official)} onChange={(on) => pick([props.one.official], on)} />
        {open()}
        <If when={wide()}><Caps about={props.one.about} /><Context about={props.one.about} /></If>
        <View class="flex-row items-center justify-end gap-1 md:w-28"><Marks list={marks(price())} /></View>
        <If when={!compact()}>
          <If when={price() || !prices()} else={<View class="w-96 items-end">{none()}</View>}><View class="flex-row"><Prices rate={price()} int={whole()} /></View></If>
        </If>
        <View class="w-12 items-end"><Switch label={t("common.enable_name", { name: props.one.official })} on={props.one.enabled} onChange={(on) => void turn(named([props.one]), on)} /></View>
      </View>
      <If when={!wide()}>
        <View class="flex-row items-center gap-2 pl-6"><Caps about={props.one.about} /><Context about={props.one.about} /></View>
      </If>
      <If when={compact()}>
        <View class="min-h-5 flex-row flex-wrap items-center pl-6">
          <If when={price()} else={none()}>
            <Each of={KEYS} key={(key) => key[0]}>{(key) => <View class={`${narrow() ? "w-1/2" : "w-1/4"} flex-row items-center justify-between pr-4`}><Label size="xs" tone="muted" text={t(key()[1])} /><Amount kind="price" digits={3} int={whole()} value={price()?.[key()[0]]} /></View>}</Each>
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
        <Checkbox label={t("models.select_all", { name: vendorName(props.vendor) })} on={count() === names().length} some={count() > 0 && count() < names().length} onChange={(on) => pick(names(), on)} />
        <Label strong text={vendorName(props.vendor)} />
        <Label size="xs" tone="muted" text={String(names().length)} />
        <View class="flex-1" />
        <View class="w-12 items-end"><Switch label={t("models.toggle_all", { name: vendorName(props.vendor) })} on={list().every((one) => one.enabled)} onChange={(on) => void turn(named(list()), on)} /></View>
      </View>
      <Each of={list()} key={(one) => one.official}>{(one) => <Row one={one()} />}</Each>
    </View>
  );
}

function Stray(props: { one: Loose }) {
  const assign = (official: string | null) => {
    if (!official) return;
    // 价表里有、渠道还没有的官方名不在列表里，规则从默认写法接上。
    const target = rows().find((one) => one.official === official) ?? { official, vendor: "", pattern: rule(official), builtin: true, changed: false, enabled: true, members: [], about: null };
    void setPattern(target, `${target.pattern}|${literal(props.one.model)}`, t("models.moved_to", { name: official }));
  };
  const flip = (on: boolean) => void change([{ name: props.one.model, field: "enabled", value: on ? null : false }], [{ name: props.one.model, field: "enabled", value: on ? false : null }], on ? t("common.enabled") : t("common.disabled"));
  return (
    <View class="flex-row flex-wrap items-center gap-2 border-b border-line px-3 py-1.5">
      <View class="min-w-40 flex-1">
        <View class="h-5 flex-row items-center"><Label mono text={props.one.model} /></View>
        <View class="h-5 flex-row items-center"><Label size="xs" tone="muted" text={channelNames(props.one.channel_ids)} /></View>
      </View>
      <If when={props.one.unsplit}><Button size="sm" text={t("models.split_back")} tip={t("models.split_help")} onPress={() => void split(props.one.model, true, t("models.split_on"))} /></If>
      <Select class="w-52" searchable label={t("models.assign", { name: props.one.model })} placeholder={t("models.assign_to")} value={null} options={targets()} onChange={assign} />
      <View class="w-12 items-end"><Switch label={t("common.enable_name", { name: props.one.model })} on={props.one.enabled} onChange={flip} /></View>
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
    void change([{ name: official, field: "pattern", value: pattern() }], [{ name: official, field: "pattern", value: null }], t("models.added", { name: official }));
    close();
  };
  return (
    <Dialog open={adding()} onClose={close} title={t("models.add")} footer={<><Button text={t("common.cancel")} onPress={close} /><Button text={t("common.add")} variant="primary" disabled={!name().trim() || taken()} onPress={submit} /></>}>
      <Field label={t("models.official_name")} help={t("models.official_help")} error={taken() ? t("models.exists") : null}><TextField label={t("models.official_name")} value={name()} onChange={name.set} onSubmit={submit} /></Field>
      <Field label={t("models.rule")} help={t("models.rule_help")}><TextField mono label={t("models.rule")} value={pattern()} onChange={rule.set} onSubmit={submit} /></Field>
    </Dialog>
  );
}

const Clear = () => <Button text={t("common.clear_filters")} onPress={() => { query.set(""); tab.set("all"); canFilter.set(null); }} />;

export function Models() {
  void reload();
  void loadPrices();
  cleanup(listen((event) => { if (event === "open") void reload(); }));
  return (
    <If when={data()} else={<If when={problem()} else={<Empty icon="spin" title={t("models.loading")} />}><Empty icon="warn" title={t("models.load_failed")} text={problem()}><Button text={t("common.retry")} icon="refresh" variant="primary" onPress={() => { void reload(); void loadPrices(); }} /></Empty></If>}>
      <View class="flex-row flex-wrap items-center gap-2">
        <SearchField class={narrow() ? "w-full" : "w-64"} value={query()} placeholder={t("models.find")} onChange={query.set} />
        <Segmented label={t("models.which")} value={tab()} options={[{ value: "all", get text() { return t("common.all"); } }, { value: "on", get text() { return t("models.on"); } }, { value: "off", get text() { return t("models.off"); } }, { value: "loose", text: `${t("models.loose")} ${data()?.unnamed.length || ""}`.trim() }]} onChange={tab.set} />
        <If when={tab() !== "loose"}>
          <Each of={COMMON} key={(one) => one.key}>{(one) => <FilterChip text={one().text} icon={one().icon} on={canFilter() === one().key} onChange={() => toggleCan(one().key)} />}</Each>
        </If>
      </View>
      <Source />
      <Custom />
      <View class="min-h-8 flex-row items-center gap-2">
        <If when={chosen().length} else={<Label size="xs" tone="muted" text={t("models.only_listed")} />}>
          <SelectBar n={chosen().length} onClear={() => picked.set([])}>
          <Button size="sm" icon="check" text={t("common.enable")} onPress={() => void turn(named(chosen()), true)} />
          <Button size="sm" icon="pause" text={t("common.disable")} onPress={() => void turn(named(chosen()), false)} />
          </SelectBar>
        </If>
      </View>
      <If when={tab() !== "loose"} else={
        <If when={loose().length} else={<Empty icon="ok" title={query() ? t("models.no_alias_match") : t("models.all_sorted")} />}>
          <View class="overflow-hidden rounded-lg border border-border bg-card"><Each of={loose()} key={(one) => one.model}>{(one) => <Stray one={one()} />}</Each></View>
        </If>
      }>
        <If when={vendors().length} else={<Empty icon="models" title={rows().length ? t("models.no_match") : t("models.empty")} text={rows().length ? undefined : data()?.unnamed.length ? t("models.loose_hint") : t("models.empty_hint")}><If when={rows().length}><Clear /></If></Empty>}>
          <View class="overflow-hidden rounded-lg border border-border bg-card">
            <If when={!compact()}>
              <View class="min-h-9 flex-row items-center gap-2 border-b border-border bg-head px-3">
                <View class="w-4" />
                <PriceHeads first={t("common.model")} marks>
                  <If when={wide()}>
                    <View class="w-24 items-center"><Label size="xs" tone="muted" text={t("models.abilities")} /></View>
                    <View class="w-14 items-end"><Label size="xs" tone="muted" text={t("models.context")} tip={t("models.context_tip")} /></View>
                  </If>
                </PriceHeads>
                <View class="w-12" />
              </View>
            </If>
            <Each of={vendors()} key={(vendor) => vendor}>{(vendor) => <Group vendor={vendor()} />}</Each>
          </View>
        </If>
      </If>
      <Detail />
      <Add />
      <Confirm open={!!confirming()} onClose={() => confirming.set(null)} title={t("models.new_prices")} text={t("models.new_prices_text", { n: confirming()?.length ?? 0 })} action={t("models.use_new")} onConfirm={() => { void accept(confirming()!); confirming.set(null); }} />
    </If>
  );
}
