import { t } from "nsh/i18n";
import { computed, effect, type JSX, List, type ListRef, signal, Text, View, windowSize } from "nsh";
import { Button as Base, DataTable as BaseTable, type DataTableRef } from "nsh/base";
import type { AmountKind } from "../text";
import { Amount, widest } from "./Amount";
import { Button } from "./Button";
import { Checkbox } from "./Field";
import { Pill, type PillSpec } from "./Badge";
import { Tap } from "./Line";
import { RING, SIZE } from "./tokens";

export interface Column<T> {
  key: string;
  title: string;
  width: number;
  /** 分多余的宽度。 */
  grow?: number;
  align?: "start" | "center" | "end";
  /** 横着滚时钉在哪边。 */
  fixed?: "left" | "right";
  /** 这一格的文字：默认画它，也给读屏。 */
  text: (row: T) => string;
  /** 给了就能按这列排序。没有值的排最后。 */
  sort?: (row: T) => string | number | null | undefined;
  /** 数字列：小数点和单位自动对齐。 */
  amount?: { kind: AmountKind; value: (row: T) => number | null | undefined; digits?: number };
  /** 自己画。row 是函数：格子会被别的行复用，要在 JSX 里现读。 */
  cell?: (row: () => T) => JSX.Element;
  /** 第一行画药丸。表格负责挂出去，让药丸的字和表头的字对齐。 */
  pills?: (row: T) => PillSpec[];
  /** 跟在文字后面的标签（272K、fast、1h），靠这一列的右边对齐。 */
  tags?: (row: T) => PillSpec[];
  /** 第二行，小图标加字。 */
  second?: (row: () => T) => JSX.Element;
  hidden?: boolean;
  /** 点这一格做什么，不给就是点整行。hint 是悬停时说会做什么。 */
  press?: (row: T) => void;
  hint?: (row: T) => string;
}

function Pills(props: { list: PillSpec[]; end?: boolean }) {
  return (
    <View class={`shrink-0 flex-row items-center gap-1 ${props.end ? SIZE.pillHangEnd : SIZE.pillHangStart}`}>
      <Each of={props.list} key={(one) => one.text}>{(one) => <Pill text={one().text} tone={one().tone} tip={one().tip} />}</Each>
    </View>
  );
}

/** 勾上或去掉一批。O(已选 × 这批)。 */
export function pickAll<K>(picked: K[], ids: K[], on: boolean) {
  return on ? [...new Set([...picked, ...ids])] : picked.filter((id) => !ids.includes(id));
}

/** 批量操作栏：已选几个、各页自己的按钮、取消选择。放进一个横排的行里。 */
export function SelectBar(props: { n: number; onClear: () => void; children?: JSX.Element }) {
  return (
    <>
      <Text class="shrink-0 text-sm font-semibold text-foreground">{t("common.selected", { n: props.n })}</Text>
      {props.children}
      <Button size="sm" variant="ghost" text={t("common.deselect")} onPress={() => props.onClear()} />
    </>
  );
}

/** 表格。只画看得见的行，外面要有高度（页面里用 min-h-0 flex-1）。排序 O(n log n)，画面 O(可见行)。 */
export function DataTable<T extends { id: string | number }>(props: {
  rows: T[];
  columns: Column<T>[];
  label: string;
  onRow?: (row: T) => void;
  /** 一行两行字时 52，一行字时 44。 */
  rowHeight?: number;
  hasMore?: boolean;
  loading?: boolean;
  onLoadMore?: () => void;
  empty?: JSX.Element;
  /** 窄屏（小于 760）改画成一条条卡片。row 是函数，理由同上。 */
  card?: (row: () => T) => JSX.Element;
  /** 每行两行字，两条基线全表对齐。 */
  twoLines?: boolean;
  /** 这一行上方画一条细线。线浮在行里，不改行高。 */
  ruled?: (row: T) => boolean;
  /** 放在卡片里时给：按内容定高，最多这么多行，再多就里面滚。外面不要再写高度。 */
  fit?: number;
  /** 离顶上多远。 */
  onOffset?: (offset: number) => void;
  /** 变了就回到最上面。 */
  topKey?: string | number;
  /** 给了就在最前面加一列勾选，表头全选当前这些行。 */
  select?: { picked: T["id"][]; onChange: (picked: T["id"][]) => void; name: (row: T) => string };
}) {
  let table: DataTableRef | undefined;
  let list: ListRef | undefined;
  effect(() => { void props.topKey; table?.scrollToOffset({ x: 0, y: 0 }, false); list?.scrollTo({ y: 0, animated: false }); });
  const sort = signal<{ key: string; direction?: "ascending" | "descending" } | null>(null);
  const view = computed(() => {
    const now = sort();
    const by = now && props.columns.find((one) => one.key === now.key)?.sort;
    if (!now || !by) return props.rows;
    const way = now.direction === "descending" ? -1 : 1;
    return props.rows.slice().sort((a, b) => {
      const x = by(a);
      const y = by(b);
      if (x == null || y == null) return x == null ? (y == null ? 0 : 1) : -1;
      return way * (typeof x === "string" ? x.localeCompare(String(y), "zh") : x - Number(y));
    });
  });
  const slots = computed(() => Object.fromEntries(props.columns.filter((one) => one.amount).map((one) => [one.key, widest(one.amount!.kind, props.rows.map(one.amount!.value), one.amount!.digits)])));
  const data = computed(() => view().map((row) => Object.fromEntries([["id", String(row.id)], ...props.columns.map((one) => [one.key, one.text(row)])])));
  /** 有没有勾选列。直接看 props.select 会连勾了哪些一起跟着，勾一行就重建所有格子。 */
  const selectable = computed(() => !!props.select);
  const picked = computed(() => new Set<T["id"]>(props.select?.picked));
  const pick = (ids: T["id"][], on: boolean) => props.select!.onChange(pickAll(props.select!.picked, ids, on));
  const box = (row: () => T) => <Checkbox focusable={false} label={t("common.select_name", { name: props.select!.name(row()) })} on={picked().has(row().id)} onChange={(on) => pick([row().id], on)} />;
  const all = () => {
    const count = () => view().filter((row) => picked().has(row.id)).length;
    return <Checkbox focusable={false} label={t("common.select_every")} on={!!view().length && count() === view().length} some={count() > 0 && count() < view().length} onChange={(on) => pick(view().map((row) => row.id), on)} />;
  };
  // 表头要么全由表格画，要么全自己画：带勾选列时其余标题照原样补上。
  const head = (cell: { key: string; title: string }) => {
    if (cell.key === "pick") return <View class="size-full items-center justify-center">{all()}</View>;
    const end = props.columns.find((one) => one.key === cell.key)?.align === "end";
    return <View class={`size-full justify-center px-2 ${end ? "items-end" : "items-start"}`}><Text class="truncate text-xs text-muted-foreground">{cell.title}</Text></View>;
  };
  const ticks = () => (selectable() ? [{
    key: "pick", title: "", width: 40, minWidth: 40,
    renderCell: (cell: { row: number }) => {
      let last = view()[cell.row];
      const row = () => (last = view()[cell.row] ?? last);
      return <View class="size-full items-center justify-center">{box(row)}</View>;
    },
  }] : []);
  const columns = () => [...ticks(), ...props.columns.map((one) => ({
    key: one.key, title: one.title, width: one.width, minWidth: one.width, grow: one.grow, fixed: one.fixed, hidden: one.hidden,
    align: one.align ?? (one.amount ? "end" as const : "start" as const),
    sortable: !!one.sort,
    renderCell: (cell: { row: number }) => {
      // 行数变少的那一刻，旧格子还会读一次，留住上一行。
      let last = view()[cell.row];
      const row = () => (last = view()[cell.row] ?? last);
      const end = (one.align ?? (one.amount ? "end" : "start")) === "end";
      const first = () => {
        if (one.pills) return <If when={one.pills(row()).length || !one.cell} else={one.cell!(row)}><Pills list={one.pills(row())} end={end} /></If>;
        if (one.cell) return one.cell(row);
        if (one.amount) return <Amount kind={one.amount.kind} digits={one.amount.digits} value={one.amount.value(row())} int={slots()[one.key]} />;
        return <Text class="truncate min-w-0 shrink text-sm text-card-foreground">{one.text(row())}</Text>;
      };
      const inside = () => (!one.tags && !one.second && !props.twoLines ? first() : (
        <View class={`w-full ${end ? "items-end" : ""}`}>
          <View class={props.twoLines ? "h-5 max-w-full flex-row items-center" : one.tags ? "w-full flex-row items-center justify-between gap-2" : "flex-row items-center"}>
            {first()}
            <If when={one.tags}>{(tags) => <Pills list={tags()(row())} end />}</If>
          </View>
          <If when={props.twoLines} else={one.second?.(row)}><View class="h-5 max-w-full flex-row items-center">{one.second?.(row)}</View></If>
        </View>
      ));
      const whole = () => (!one.press
        ? <View class={`size-full justify-center px-2 ${end ? "items-end" : "items-start"}`}>{inside()}</View>
        : <Tap fill end={end} label={one.hint?.(row()) ?? one.title} onPress={() => one.press!(row())}>{inside()}</Tap>);
      if (!props.ruled) return whole();
      return <View class="size-full">{whole()}<If when={props.ruled(row())}><View class="absolute inset-x-0 top-0 h-px bg-edge" /></If></View>;
    },
  }))];
  const open = (at: number) => { const row = view()[at]; if (row) props.onRow?.(row); };
  const fitted = () => (props.fit ? { height: 36 + Math.max(1, Math.min(props.fit, view().length)) * (props.rowHeight ?? (props.twoLines ? 52 : 44)) } : undefined);
  const card = (row: () => T) => (
    <Base onPress={() => props.onRow?.(row())} class={`border-b border-line bg-card px-4 py-3 hover:bg-accent active:bg-muted ${RING}`}>
      <If when={props.select} else={props.card!(row)}>
        <View class="flex-row gap-3"><View class="h-6.5 justify-center">{box(row)}</View><View class="min-w-0 flex-1">{props.card!(row)}</View></View>
      </If>
    </Base>
  );
  // 手机上的卡片高度说不准，行数不多时直接排开，下面不留空白。
  const flat = () => !!props.fit && view().length <= props.fit;
  return (
    <If when={props.card && windowSize().width < 760} else={
      <View class={props.fit ? "" : "min-h-0 flex-1"} style={fitted()}>
      <BaseTable
        ref={(ref: DataTableRef) => (table = ref)} onScroll={({ offset }) => props.onOffset?.(offset.y)} columnSelectable={false} movableColumns={false} resizableColumns={false}
        data={data()} columns={columns()} accessibilityLabel={props.label} class="min-h-0 flex-1"
        rowHeight={props.rowHeight ?? (props.twoLines ? 52 : 44)} headerHeight={34} fontSize={14} rowHeader={false}
        sort={sort()} onSortChange={(event) => sort.set(event.sort)}
        renderHeaderCell={selectable() ? head : undefined}
        onRowPress={({ row, column }) => { if (!props.select || column !== 0) open(row); }} onRowActivate={({ row }) => open(row)}
        hasMore={props.hasMore} loading={props.loading} onLoadMore={() => props.onLoadMore?.()}
        empty={props.empty}
        classes={{
          root: "bg-card", header: "border-b border-border bg-head", headerCell: "px-2 text-xs text-muted-foreground",
          row: "border-b border-line bg-card", rowHover: "bg-accent", cell: "px-0 text-sm text-card-foreground", fixedEdge: "border-border",
        }}
      />
      </View>
    }>
      <If when={view().length} else={props.empty}>
        <If when={props.select}><View class="min-h-9 flex-row items-center border-b border-border bg-head px-4">{all()}</View></If>
        <If when={flat()} else={
          <View class={props.fit ? "" : "min-h-0 flex-1"} style={props.fit ? { height: props.fit * 92 } : undefined}>
            <List ref={(ref: ListRef) => (list = ref)} onScroll={(event) => props.onOffset?.(event.offset.y)} each={view()} keyExtractor={(row) => String(row.id)} estimatedItemSize={92} accessibilityLabel={props.label} class="min-h-0 flex-1" onLoadMore={() => { if (props.hasMore && !props.loading) props.onLoadMore?.(); }}>
              {card}
            </List>
          </View>
        }>
          <View accessibilityLabel={props.label}><Each of={view()} key={(row) => String(row.id)}>{card}</Each></View>
        </If>
      </If>
    </If>
  );
}
