import { effect, signal, untracked, View } from "nsh";
import { t } from "nsh/i18n";
import { call, type Plugin, type PluginAction, type PluginList, type PluginTable, type Said, say, why, type Words } from "../../api";
import * as T from "../../text";
import { Button, Card, CopyButton, Icon, Label, Section } from "../../ui";
import { facts, register, word } from "./data";

/** 清单里一个视图查回来的结果。at 是它在清单里的第几个。 */
export interface ViewGot { key: string; at: number; id: string; words: Words; table: PluginTable | null; error: string; press?: { subject: number; actions: PluginAction[] } }

/** 查一个插件里挑中的视图。query 是 "?hours=…&subject=…"。 */
export function readViews(plugin: Plugin, want: (slot: string) => boolean, query: (slot: string) => string): Promise<ViewGot[]> {
  const wanted = (plugin.manifest.view ?? []).map((view, at) => ({ view, at })).filter((one) => want(one.view.slot));
  return Promise.all(wanted.map(async ({ view, at }) => {
    const got = { key: plugin.id + "/" + at, at, id: plugin.id, words: view.label };
    try {
      const table = await call<PluginTable>("GET", `plugins/${encodeURIComponent(plugin.id)}/view/${at}${query(view.slot)}`);
      register([], [[plugin.id, table]]);
      return { ...got, table, error: "" };
    } catch (error) {
      return { ...got, table: null, error: why(error) };
    }
  }));
}

function cell(id: string, column: PluginTable["columns"][number], value: unknown) {
  if (value == null || value === "") return "";
  // 单元格里插件用 said! 给的话，网关已经补好键。
  if (typeof value === "object") return say(value as Said);
  const n = Number(value);
  const text = column.kind === "time" ? T.date(n) + " " + T.clock(n) : column.kind === "money" ? T.money(n) : column.kind === "percent" ? T.percent(n, 1) : word(id, `value_${column.key}_${value}`, column.values?.[String(value)]) || String(value);
  return text;
}

function Rows(props: { one: ViewGot }) {
  return (
    <>
      <If when={props.one.table} else={<Label size="xs" wrap tone="red" text={props.one.error} />}>
        {(table) => (
          <If when={table().rows.length} else={<Label size="xs" tone="muted" text={t("plugins.no_records")} />}>
            <Each of={table().rows.slice(0, 20)} key={(_, at) => at}>
              {(row) => (
                <View class="gap-1 border-b border-line pb-1.5">
                  <Each of={table().columns.map((c, i) => ({ key: c.key, name: word(props.one.id, `column_${c.key}`, c.label), value: cell(props.one.id, c, row()[i]) })).filter((one) => one.value)} key={(one) => one.key}>
                    {(one) => <View class="flex-row gap-2"><View class="w-28 shrink-0"><Label size="xs" tone="muted" wrap text={one().name} /></View><View class="min-w-0 flex-1"><Label size="xs" wrap text={one().value} /></View></View>}
                  </Each>
                </View>
              )}
            </Each>
            <If when={table().more || table().rows.length > 20}><Label size="xs" tone="muted" text={t("plugins.first_20")} /></If>
          </If>
        )}
      </If>
    </>
  );
}

/** 按钮的回答。带 items 的逐份显示全文，别的摊成一句话。 */
interface Answer { items?: { kind: string; text: string | null; error: Said | null }[]; error?: Said }

/** 请求上的按钮（比如 bodies 的“展开”），回答显示在表下面。 */
function Press(props: { one: ViewGot; action: PluginAction }) {
  const got = signal("");
  const failed = signal(false);
  const name = () => word(props.one.id, `action_${props.action.id}`, props.action.label);
  const title = (kind: string) => {
    const column = props.one.table?.columns.find((c) => c.key === "kind");
    return column ? word(props.one.id, `column_${column.key}`, column.label) + " " + cell(props.one.id, column, kind) : kind;
  };
  const press = async () => {
    try {
      const answer = await call<Answer>("POST", `plugins/${encodeURIComponent(props.one.id)}/action/${props.action.id}`, { request: props.one.press?.subject });
      failed.set(!!answer.error);
      got.set(answer.error ? say(answer.error) : answer.items?.length ? answer.items.map((item) => title(item.kind) + "\n" + (item.error ? say(item.error) : item.text ?? "")).join("\n\n") : facts(answer));
    } catch (error) {
      failed.set(true);
      got.set(t("plugins.action_failed", { name: name(), why: why(error) }));
    }
  };
  return (
    <View class="gap-1.5">
      <View class="flex-row items-center gap-2"><Button size="sm" text={name()} onPress={press} /><If when={got() && !failed()}><CopyButton text={() => got()} /></If></View>
      <If when={got()}><Label size="xs" mono wrap tone={failed() ? "red" : "default"} text={got()} /></If>
    </View>
  );
}

function Body(props: { one: ViewGot }) {
  return <><Rows one={props.one} /><Each of={props.one.press?.actions ?? []} key={(a) => a.id}>{(a) => <Press one={props.one} action={a()} />}</Each></>;
}

/** 插件视图的表。抽屉里是小节，页面上 card 是卡片。 */
export function ViewList(props: { list: ViewGot[]; card?: boolean }) {
  return (
    <Each of={props.list} key={(one) => one.key}>
      {(one) => (
        <If when={props.card} else={<Section title={word(one().id, `view_${one().at}`, one().words)}><Body one={one()} /></Section>}>
          <Card title={word(one().id, `view_${one().at}`, one().words)}><Rows one={one()} /></Card>
        </If>
      )}
    </Each>
  );
}

/**
 * 启用着的插件在某个位置的视图。没有内容的不显示，整个不占地方。
 * subject 是请求的编号；stamp 变了就重查。
 */
export function usePluginViews(props: { slot: "request" | "overview"; subject?: number; stamp?: unknown }) {
  const list = signal<ViewGot[]>([]);
  let turn = 0;
  const load = async (slot: string, subject: number | undefined) => {
    const mine = ++turn;
    try {
      const plugins = (await call<PluginList>("GET", "plugins")).items.filter((one) => one.enabled && !one.stopped);
      register(plugins);
      const query = subject === undefined ? "" : "?subject=" + subject;
      const got = (await Promise.all(plugins.map((one) => readViews(one, (s) => s === slot, () => query)))).flat();
      const shownViews = got.filter((one) => one.error || one.table?.rows.length);
      // 请求上的按钮跟着这个插件的第一块内容走；没内容就不给按钮。
      if (subject !== undefined && slot === "request") {
        const firstByPlugin = new Map<string, ViewGot>();
        for (const one of shownViews) if (one.table && !firstByPlugin.has(one.id)) firstByPlugin.set(one.id, one);
        for (const plugin of plugins) {
          const first = firstByPlugin.get(plugin.id);
          const actions = (plugin.manifest.action ?? []).filter((a) => a.slot === "request");
          if (first && actions.length) first.press = { subject, actions };
        }
      }
      if (mine === turn) list.set(shownViews);
    } catch (error) {
      if (mine === turn) list.set([{ key: "", at: 0, id: "", words: t("nav.plugins"), table: null, error: why(error) }]);
    }
  };
  let shown: number | undefined;
  effect(() => {
    const { slot, subject } = props;
    void props.stamp;
    untracked(() => {
      if (subject !== shown) list.set([]); // 换了请求，上一个的内容不能留着
      shown = subject;
      if (slot === "request" && subject === undefined) turn++;
      else void load(slot, subject);
    });
  });
  return list;
}

export function PluginViews(props: { slot: "request" | "overview"; subject?: number; stamp?: unknown; card?: boolean }) {
  const list = usePluginViews(props);
  return <ViewList list={list()} card={props.card} />;
}

export function RequestPluginRows(props: { list: ViewGot[] }) {
  return <Each of={props.list} key={(one) => one.key}>{(one) => (
    <View class="min-w-0 flex-row items-start gap-2">
      <Icon name="plugins" size="sm" tone="muted" />
      <Label size="xs" strong wrap text={word(one().id, `view_${one().at}`, one().words)} />
      <View class="min-w-0 flex-1 gap-1">
        <If when={one().error}><Label wrap size="xs" tone="red" text={one().error} /></If>
        <Each of={one().table?.rows.slice(0, 20) ?? []} key={(_, at) => at}>{(row) => (
          <Label size="xs" wrap text={one().table?.columns.map((column, at) => cell(one().id, column, row()[at])).filter(Boolean).join(" · ") ?? ""} />
        )}</Each>
      </View>
      <Each of={one().press?.actions ?? []} key={(a) => a.id}>{(a) => <Press one={one()} action={a()} />}</Each>
    </View>
  )}</Each>;
}
