import { effect, signal, untracked, View } from "nsh";
import { t } from "nsh/i18n";
import { call, type Plugin, type PluginList, type PluginTable, type Said, say, why, type Words } from "../../api";
import * as T from "../../text";
import { Card, Label, Section } from "../../ui";
import { register, word } from "./data";

/** 清单里一个视图查回来的结果。at 是它在清单里的第几个。 */
export interface ViewGot { key: string; at: number; id: string; words: Words; table: PluginTable | null; error: string }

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
  if (typeof value === "object") return word(id, `column_${column.key}`, column.label) + " " + say(value as Said);
  const n = Number(value);
  const text = column.kind === "time" ? T.date(n) + " " + T.clock(n) : column.kind === "money" ? T.money(n) : column.kind === "percent" ? T.percent(n, 1) : word(id, `value_${column.key}_${value}`, column.values?.[String(value)]) || String(value);
  return word(id, `column_${column.key}`, column.label) + " " + text;
}

function Rows(props: { one: ViewGot }) {
  return (
    <>
      <If when={props.one.table?.needs}><Label size="xs" wrap tone="muted" text={t("plugins.needs", { list: T.list(props.one.table?.needs ?? []) })} /></If>
      <If when={!props.one.table?.needs}>
        <If when={props.one.table} else={<Label size="xs" wrap tone="red" text={props.one.error} />}>
          {(table) => (
            <If when={table().rows.length} else={<Label size="xs" tone="muted" text={t("plugins.no_records")} />}>
              <Each of={table().rows.slice(0, 20)} key={(_, at) => at}>
                {(row) => <View class="border-b border-line pb-1"><Label size="xs" wrap text={table().columns.map((c, i) => cell(props.one.id, c, row()[i])).filter(Boolean).join(t("common.comma"))} /></View>}
              </Each>
              <If when={table().more || table().rows.length > 20}><Label size="xs" tone="muted" text={t("plugins.first_20")} /></If>
            </If>
          )}
        </If>
      </If>
    </>
  );
}

/** 插件视图的表。抽屉里是小节，页面上 card 是卡片。 */
export function ViewList(props: { list: ViewGot[]; card?: boolean }) {
  return (
    <Each of={props.list} key={(one) => one.key}>
      {(one) => (
        <If when={props.card} else={<Section title={word(one().id, `view_${one().at}`, one().words)}><Rows one={one()} /></Section>}>
          <Card title={word(one().id, `view_${one().at}`, one().words)}><Rows one={one()} /></Card>
        </If>
      )}
    </Each>
  );
}

/**
 * 启用着的插件在某个位置的视图。没有内容的不显示，整个不占地方。
 * subject 是请求或渠道的编号；stamp 变了就重查。
 */
export function PluginViews(props: { slot: "request" | "overview" | "channel"; subject?: number; stamp?: unknown; card?: boolean }) {
  const list = signal<ViewGot[]>([]);
  let turn = 0;
  const load = async (slot: string, subject: number | undefined) => {
    const mine = ++turn;
    try {
      const plugins = (await call<PluginList>("GET", "plugins")).items.filter((one) => one.enabled && !one.stopped);
      register(plugins);
      const query = subject === undefined ? "" : "?subject=" + subject;
      const got = (await Promise.all(plugins.map((one) => readViews(one, (s) => s === slot, () => query)))).flat();
      if (mine === turn) list.set(got.filter((one) => one.error || (!one.table?.needs && one.table?.rows.length)));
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
      void load(slot, subject);
    });
  });
  return <ViewList list={list()} card={props.card} />;
}
