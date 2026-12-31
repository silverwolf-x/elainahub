import { t } from "nsh/i18n";
import { computed, List, signal, View, windowSize } from "nsh";
import { type Channel, firstOf, paceOf, pointer, rateOf } from "../../api";
import { Jump } from "../../shell/Jump";
import { FAILURES, toRequests } from "../../shell/routes";
import { HOUR, midnight } from "../../span";
import * as T from "../../text";
import { Button, Card, Dialog, Icon, IconButton, type IconName, Label, Mini, Page, Protocols, SearchField, type StatItem, Stats, TextField, tip, type Tone, widthOf } from "../../ui";
import { CostBreakdown } from "../requests/Cost";
import { AccountDrawer } from "./Account";
import { AccountBatch, Accounts } from "./Accounts";
import { channelFaces, Fleet, PrintLine, printOf, pursesOf, sharingSite, SIGN, usable, Windows } from "./cells";
import { FacesDialog } from "./Faces";
import { redetect, redetectable } from "./List";
import { Setup } from "./Setup";
import { Spend } from "./Spend";
import { searching, WebSearchDialog } from "./WebSearch";
import { busy, save, today, write } from "./state";
import { keyOf, runOf, test, testable, testing, VERDICT } from "./test";

const narrow = () => windowSize().width < 760;
/** 4.40s 拆成数字和小字的单位。 */
const split = (text: string) => { const [, value = text, unit = ""] = /^([\d.]+)(\D+)$/.exec(text) ?? []; return { value, unit }; };

function numbers(channel: Channel): StatItem[] {
  const mine = { channel: String(channel.id), range: "today" };
  const now = today().channel.get(String(channel.id));
  const rate = now ? rateOf(now.usage) : null;
  const first = now ? firstOf(now) : null;
  const pace = now ? paceOf(now) : null;
  const none = { value: "–", tone: "faint" as const };
  const good = usable(channel.accounts).length;
  // 今天没有请求就没有可看的。
  const see = (hint: string, sort = "") => (now?.requests ? { hint, press: () => toRequests({ ...mine, sort }) } : {});
  return [
    { key: "count", ...see(t("common.see_today")), label: t("channels.requests_today"), icon: "requests", value: T.count(now?.requests ?? 0), note: now?.requests ? <If when={now.errors}><Jump label={t("board.see_failed")} query={{ ...mine, ...FAILURES }}><Mini icon="bad" tone="red" text={T.count(now.errors)} tip={t("board.see_failed")} /></Jump></If> : undefined },
    { key: "cost", ...see(t("common.see_costly"), "cost"), label: t("channels.cost_today"), icon: "cost", tip: t("common.cost_note"), ...(now?.cost_usd == null ? none : { sign: "$", value: T.cash(now.cost_usd) }),
      note: now ? <CostBreakdown counts={now.cost_counts} listed={now.cost_listed} onPick={(state) =>
        toRequests({ ...mine, since: String(Math.floor(midnight() / HOUR) * HOUR), cost_state: state })} /> : undefined },
    { key: "rate", ...see(t("common.see_today")), label: t("common.cache_rate"), icon: "cache", ...(rate == null ? none : { value: (rate * 100).toFixed(1), unit: "%", tone: T.level.cache(rate) }), note: now?.usage.cache_read ? <Mini icon="cache" text={T.tokens(now.usage.cache_read)} tip={t("common.cache_read")} /> : undefined },
    { key: "first", ...see(t("common.see_slow"), "ttft"), label: t("common.upstream_ttft"), tip: T.bands("first", t("common.upstream_ttft_note")), icon: "firstToken", ...(first == null ? none : { ...split(T.duration(first)), tone: T.level.first(first) }), note: now?.requests ? <If when={pace != null}><Mini icon="speed" tone={T.level.speed(pace!)} text={T.speed(pace!)} tip={t("channels.speed")} /></If> : undefined },
    { key: "ok", label: t("channels.usable_accounts"), icon: "account", value: String(good), unit: `/${channel.accounts.length}`, tone: good ? undefined : "red", note: channel.accounts.length ? <View class="flex-1"><Fleet accounts={channel.accounts} /></View> : undefined },
    ...pursesOf(sharingSite(channel.id) === undefined ? channel.accounts : []).slice(0, 2).map((one): StatItem => {
      const checked = Math.max(0, ...channel.accounts.map((account) => account.balance?.checked_ms ?? 0));
      return { key: one.currency, label: t("common.balance"), icon: "balance", sign: SIGN[one.currency] ?? `${one.currency} `, value: T.cash(one.left), tone: one.low ? "yellow" : undefined, note: checked ? <Mini icon="time" text={T.brief(Date.now() - checked)} tip={t("channels.checked_at", { ago: T.ago(checked) })} /> : undefined };
    }),
  ];
}

/** 指纹和接口，接在数字下面。窗口够 1400 宽才并排，不够就一上一下；检测时间和按钮放不下时整组换到下一行。 */
function Facts(props: { channel: Channel }) {
  const editing = signal(false);
  const found = () => props.channel.discovery;
  const beside = () => windowSize().width >= 1400;
  return (
    <View class={`w-full border-t border-line ${beside() ? "flex-row" : ""}`}>
      <View class={`min-h-12 flex-row items-center px-4 ${beside() ? "min-w-0 flex-1" : ""}`}><PrintLine print={printOf(props.channel)} run={keyOf(props.channel.id)} hidden={props.channel.hidden} /></View>
      <View class={`min-h-12 flex-row flex-wrap content-center items-center gap-x-2 gap-y-1 px-4 py-2 ${beside() ? "border-l border-line" : "border-t border-line"}`}>
        <Protocols list={channelFaces([props.channel])} />
        <View class="min-w-0 flex-row flex-wrap items-center gap-2">
          <If when={found().latency_ms}>{(ms) => <Mini icon="duration" text={t("channels.latency", { time: T.duration(ms()) })} tip={t("channels.latency_full", { time: T.duration(ms()) })} />}</If>
          <If when={found().checked_at_ms > 0}><Mini icon="time" text={t("channels.detected_at", { ago: T.ago(found().checked_at_ms) })} tip={t("channels.detected_at", { ago: T.ago(found().checked_at_ms) })} /></If>
          <If when={redetectable(props.channel)}>
            <IconButton icon="edit" label={t("channels.edit_faces")} onPress={() => editing.set(true)} />
            <IconButton icon="models" busy={busy()[`detect${props.channel.id}`]} label={t("channels.rediscover_tip")} onPress={() => void redetect(props.channel)} />
          </If>
        </View>
      </View>
      <FacesDialog channel={props.channel} open={editing()} onClose={() => editing.set(false)} />
    </View>
  );
}

/** 标签高 28，左右上下都隔 6，一行就是 34。整块最高 240。 */
const STEP = 34;
const GAP = 6;
const TALL = 240;
/** 一个标签：模型，或者别名。别名的 name 是客户端用的名字，to 是发给上游的。 */
interface Tag { name: string; to?: string }
const idOf = (one: Tag) => (one.to === undefined ? `m${one.name}` : `a${one.name}`);
/** 边框 2、左空 10、右空 2、按钮 26；别名多一个箭头和它两边的空。 */
const tagWidth = (one: Tag) => 40 + widthOf(one.name, 14) + (one.to === undefined ? 0 : 24 + widthOf(one.to, 14));

/** 模型和别名在一处，别名在最前面：客户端用左边的名字，发给上游的是右边的。
 *  标签按量好的宽度分行，行放进 List，只画看得见的那几行。分行 O(标签数)，画面 O(看得见的)。 */
function Models(props: { channel: Channel }) {
  const word = signal("");
  const adding = signal(false);
  const marking = signal(false);
  /** 编辑模型列表：上游模型可删，多一行添加。 */
  const editing = signal(false);
  const more = signal("");
  const from = signal("");
  const to = signal("");
  const room = signal(0);
  const models = () => props.channel.discovery.models;
  const tags = computed<Tag[]>(() => {
    const text = word().trim().toLowerCase();
    const all: Tag[] = [...Object.entries(props.channel.aliases).map(([name, to]) => ({ name, to })), ...models().map((name) => ({ name }))];
    return all.filter((one) => one.name.toLowerCase().includes(text) || one.to?.toLowerCase().includes(text));
  }, { equals: (a, b) => a.length === b.length && a.every((one, i) => one.name === b[i].name && one.to === b[i].to) });
  const rows = computed(() => {
    const out: Tag[][] = [];
    if (!room()) return out;
    let left = 0;
    for (const one of tags()) {
      const width = tagWidth(one);
      if (out.length && width + GAP <= left) { out.at(-1)!.push(one); left -= width + GAP; } else { out.push([one]); left = room() - width; }
    }
    return out;
  });
  const put = (next: Record<string, string>, text: string) => save([{ channel: props.channel.id, name: "aliases", value: next }], text);
  const add = async () => {
    if (!from().trim() || !to().trim()) return;
    if (await put({ ...props.channel.aliases, [from().trim()]: to().trim() }, t("channels.alias_added", { name: from().trim() }))) { from.set(""); to.set(""); adding.set(false); }
  };
  const drop = (name: string) => void put(Object.fromEntries(Object.entries(props.channel.aliases).filter(([one]) => one !== name)), t("channels.alias_removed", { name }));
  /** 手写的列表盖过自动发现；null 是删掉手写的，空列表同样按恢复处理。 */
  const list = (next: string[] | null, text: string) => write({ [pointer("upstream", String(props.channel.id), "models")]: next?.length ? next : null }, text);
  const append = async () => {
    const names = [...new Set(more().split(/[\s,，]+/).filter((name) => name && !models().includes(name)))];
    if (names.length && await list([...models(), ...names], t("channels.model_added", { name: names.join(", ") }))) more.set("");
  };
  const remove = (name: string) => void list(models().filter((one) => one !== name), t("channels.model_removed", { name }));
  return (
    <Card title={t("channels.models_title", { n: models().length })} icon="models" actions={
      <>
        <If when={models().length > 12}><SearchField class={narrow() ? "w-28" : "w-48"} label={t("channels.find_model")} placeholder={t("channels.find_model")} value={word()} onChange={word.set} /></If>
        <If when={searching(props.channel).length}><Button size="sm" text={t("channels.web_search")} onPress={() => marking.set(true)} /></If>
        <Button size="sm" text={t(editing() ? "channels.model_done" : "channels.model_edit")} onPress={() => editing.update((now) => !now)} />
        <Button size="sm" icon="plus" text={t("channels.add_alias")} onPress={() => adding.update((now) => !now)} />
      </>
    }>
      <If when={props.channel.models_written || editing()}>
        <View class="flex-row flex-wrap items-center gap-2">
          <Label size="xs" tone="muted" grow wrap text={t(props.channel.models_written ? "channels.model_written" : "channels.model_auto")} />
          <If when={props.channel.models_written}><Button size="sm" icon="undo" text={t("channels.model_restore")} onPress={() => void list(null, t("channels.model_restored"))} /></If>
        </View>
      </If>
      <If when={editing()}>
        <View class="flex-row items-center gap-2">
          <TextField mono class="min-w-0 flex-1" label={t("channels.model_new")} placeholder={t("channels.model_new")} value={more()} onChange={more.set} onSubmit={append} />
          <Button text={t("common.add")} disabled={!more().trim()} onPress={append} />
        </View>
      </If>
      <If when={adding()}>
        <View class="flex-row flex-wrap items-center gap-2">
          <TextField mono class="min-w-40 flex-1" label={t("channels.alias_from")} placeholder={t("channels.alias_from")} value={from()} onChange={from.set} onSubmit={add} />
          <Icon name="to" size="xs" tone="muted" />
          <TextField mono class="min-w-40 flex-1" label={t("channels.alias_to")} placeholder={t("channels.alias_to")} value={to()} onChange={to.set} onSubmit={add} />
          <Button text={t("common.add")} disabled={!from().trim() || !to().trim()} onPress={add} />
        </View>
      </If>
      <If when={tags().length} else={<Label tone="muted" text={models().length ? t("common.no_match") : redetectable(props.channel) ? t("channels.not_read") : t("channels.no_models")} />}>
        <View onLayout={({ bounds }) => room.set(bounds.size.width)} style={{ height: Math.min(TALL, Math.max(1, rows().length) * STEP) }}>
          <List each={rows()} keyExtractor={(row) => idOf(row[0])} estimatedItemSize={STEP} accessibilityLabel={t("nav.models")} class="flex-1">
            {(row) => <View class="h-8.5 flex-row items-start gap-1.5"><Each of={row()} key={idOf}>{(one) => <Chip channel={props.channel} tag={one()} editing={editing()} onDrop={drop} onRemove={remove} />}</Each></View>}
          </List>
        </View>
      </If>
      <WebSearchDialog channel={props.channel} open={marking()} onClose={() => marking.set(false)} />
    </Card>
  );
}
/** 点名字看这个渠道这个模型的请求；模型右边是测试，测过后按钮换成结论。 */
function Chip(props: { channel: Channel; tag: Tag; editing: boolean; onDrop: (name: string) => void; onRemove: (name: string) => void }) {
  const hint = () => t("common.see_of", { name: `${props.channel.name} · ${props.tag.name}` });
  const key = () => keyOf(props.channel.id, undefined, props.tag.name);
  const found = (): { icon: IconName; tone?: Tone; text: string } => {
    const run = runOf(key());
    if (run?.error) return { icon: "bad", tone: "red", text: t("channels.test_error", { why: run.error }) };
    if (!run?.got) return { icon: "test", text: "" };
    const look = VERDICT[run.got.verdict];
    return { icon: look.icon, tone: look.tone, text: look.text(run.got.model, run.got.top[0]?.[0] ?? "") };
  };
  return (
    <View class="h-7 min-w-0 shrink flex-row items-center rounded-md border border-line pr-0.5 hover:border-edge">
      <Jump label={hint()} query={{ channel: String(props.channel.id), model: props.tag.name }} class="h-full flex-row items-center gap-1.5 pl-2.5">
        <Label text={props.tag.name} tip={hint()} />
        <If when={props.tag.to}>{(to) => <><Icon name="to" size="xs" tone="muted" /><Label tone="muted" text={to()} tip={hint()} /></>}</If>
      </Jump>
      <If when={props.tag.to === undefined} else={<IconButton icon="close" label={t("channels.alias_remove", { name: props.tag.name })} onPress={() => props.onDrop(props.tag.name)} />}>
        <If when={!props.editing} else={<IconButton icon="close" label={t("channels.model_remove", { name: props.tag.name })} onPress={() => props.onRemove(props.tag.name)} />}>
          <IconButton icon={found().icon} tone={found().tone} disabled={!testable(props.channel)} busy={testing(key())} label={[found().text, t("channels.test_model", { name: props.tag.name })].filter(Boolean).join("\n")} onPress={() => void test(props.channel, undefined, props.tag.name)} />
        </If>
      </If>
    </View>
  );
}

const QUOTA_PREVIEW = 4;

function QuotaComparison(props: { channel: Channel }) {
  const open = signal(false);
  const accounts = computed(() => props.channel.accounts.filter((one) => one.windows.length));
  const columns = () => Math.min(accounts().length, narrow() ? 2 : windowSize().width < 1180 ? 3 : QUOTA_PREVIEW);
  const title = () => t("channels.quota_used");
  return (
    <If when={accounts().length}>
      <Card title={title()} icon="quota" actions={<If when={accounts().length > QUOTA_PREVIEW}><Button size="sm" text={t("channels.quota_all", { n: accounts().length })} onPress={() => open.set(true)} /></If>}>
        <View class="flex-row flex-wrap gap-y-2">
          <Each of={accounts().slice(0, QUOTA_PREVIEW)} key={(one) => one.id}>
            {(one) => <View class="min-w-0 gap-1.5 pr-3" style={{ width: accounts().length === 1 ? "100%" : `${100 / columns()}%` }}>
              <Label strong text={T.accountName(one())} tip={T.accountName(one())} />
              <Windows account={one()} stacked={accounts().length > 1} resetTime />
            </View>}
          </Each>
        </View>
      </Card>
      <Dialog title={title()} open={open()} onClose={() => open.set(false)}>
        <If when={open()}>
          <Each of={accounts()} key={(one) => one.id}>
            {(one) => <View class="gap-1"><Label strong text={T.accountName(one())} tip={T.accountName(one())} /><Windows account={one()} resetTime /></View>}
          </Each>
        </If>
      </Dialog>
    </If>
  );
}

export function Detail(props: { channel: Channel }) {
  const items = () => numbers(props.channel);
  return (
    <>
      <Page class="pb-20">
        <Stats columns={narrow() ? 2 : windowSize().width < 1180 ? 4 : items().length} items={items()}><Facts channel={props.channel} /></Stats>
        <QuotaComparison channel={props.channel} />
        <Accounts channel={props.channel} />
        <If when={props.channel.spend}><Spend channel={props.channel} /></If>
        <Models channel={props.channel} />
        <Setup channel={props.channel} />
      </Page>
      <AccountBatch channel={props.channel} />
      <AccountDrawer channel={props.channel} />
    </>
  );
}
