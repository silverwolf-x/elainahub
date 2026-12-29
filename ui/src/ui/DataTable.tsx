import { t } from "nsh/i18n";
import { computed, effect, type JSX, List, type ListRef, signal, Text, untracked, View, windowSize } from "nsh";
import { Button as Base, DataTable as BaseTable, type DataTableRef } from "nsh/base";
import type { AmountKind } from "../text";
import { Amount } from "./Amount";
import { Pill, type PillSpec } from "./Badge";
import { Button } from "./Button";
import type { Layout } from "./Columns";
import { Icon, type IconName } from "./Icon";
import { Tap } from "./Line";
import { tip } from "./Tip";
import { RING, share, SIZE, type Tone as IconTone } from "./tokens";

export interface Column<T> {
  key: string;
  title: string;
  /** 画在标题前面。tint 是图标的颜色，默认灰。 */
  icon?: IconName;
  tint?: IconTone;
  /** 悬停在标题上时说明这一列。 */
  note?: string;
  width: number;
  /** 多出来的宽度分几份，默认一份。名称列多分。 */
  share?: number;
  align?: "start" | "end";
  /** 能按这列排序。true 是由外面排；给函数就在这里排，没有值的排最后。 */
  sort?: true | ((row: T) => string | number | null | undefined);
  /** 第一次点从小到大还是从大到小。不给就是：数字和由外面排的从大到小，名字从小到大。 */
  asc?: boolean;
  /** 数字列：靠右，小数点对齐。 */
  amount?: { kind: AmountKind; value: (row: T) => number | null | undefined; digits?: number; tone?: Tone<T>; strong?: boolean };
  /** 自己画表头，比如全选框。 */
  head?: () => JSX.Element;
  /** cell 占满整行高，不分两行。 */
  whole?: boolean;
  /** 普通文字。 */
  text?: (row: T) => string;
  /** 自己画。row 是函数：格子会被别的行复用，要在 JSX 里现读。 */
  cell?: (row: () => T) => JSX.Element;
  /** 第一行画药丸。表格负责挂出去，让药丸的字和表头的字对齐。 */
  pills?: (row: T) => PillSpec[];
  /** 第二行，小图标加字。 */
  second?: (row: () => T) => JSX.Element;
  /** 一列里并排的几小列：表头各写各的、各自能排序，拖动和列设置里还是一列。 */
  parts?: Column<T>[];
  /** 默认收起，在列设置里能打开。 */
  hidden?: boolean;
  /** 点这一格做什么，不给就是点整行。hint 是悬停时说会做什么。 */
  press?: (row: T) => void;
  hint?: (row: T) => string;
}
type Tone<T> = (row: T) => Parameters<typeof Amount>[0]["tone"];
export interface Sort { key: string; asc: boolean }

const isEnd = <T,>(one: Column<T>) => (one.align ?? (one.amount ? "end" : "start")) === "end";
/** 点一下按这列排，再点反过来，第三下回到原来的。 */
function nextSort<T>(now: Sort | null, column: Column<T>): Sort | null {
  const asc = column.asc ?? (typeof column.sort === "function" && !isEnd(column));
  return now?.key !== column.key ? { key: column.key, asc } : now.asc === asc ? { key: column.key, asc: !asc } : null;
}

/** 每行都给表格同一个空对象：格子全是自己画的，它看不出行变了就不会整格重画，变了的字由信号去改。 */
const ROW = {};

/** 表格。只画看得见的行，外面要有高度（页面里用 min-h-0 flex-1）。排序 O(n log n)，画面 O(可见行)。 */
export function DataTable<T extends { id: string | number }>(props: {
  rows: T[];
  columns: Column<T>[];
  label: string;
  onRow?: (row: T) => void;
  empty?: JSX.Element;
  /** 窄屏（小于 760）改画成一条条卡片。row 是函数，理由同上。 */
  card: (row: () => T) => JSX.Element;
  /** 每行两行字，两条基线全表对齐。 */
  twoLines?: boolean;
  /** 一行多高，不给就按几行字算。 */
  rowHeight?: number;
  /** 这一行上方画一条细线。线浮在行里，不改行高。 */
  ruled?: (row: T) => boolean;
  /** 离顶上多远。 */
  onOffset?: (offset: number) => void;
  /** 变了就回到最上面。 */
  topKey?: string | number;
  /** 现在按哪列排。行由外面排时给 onSort，点表头就问它；不给 onSort 就在这里排，sort 是一开始的。 */
  sort: Sort;
  onSort?: (sort: Sort | null) => void;
  /** 给了就能拖表头换先后、拖边改宽度，都记住。 */
  layout?: Layout;
}) {
  let table: DataTableRef | undefined;
  let list: ListRef | undefined;
  effect(() => { void props.topKey; table?.scrollToOffset({ x: 0, y: 0 }, false); list?.scrollTo({ y: 0, animated: false }); });
  const own = signal<Sort | null>(null);
  const sort = () => (props.onSort ? null : own()) ?? props.sort;
  const view = computed(() => {
    const now = sort();
    const by = props.columns.find((one) => one.key === now.key)?.sort;
    if (typeof by !== "function") return props.rows;
    const way = now.asc ? 1 : -1;
    return props.rows.map((row) => ({ row, by: by(row) })).sort(({ by: x }, { by: y }) => (x == null || y == null ? Number(x == null) - Number(y == null) : way * (typeof x === "string" ? x.localeCompare(String(y), "zh") : x - Number(y)))).map(({ row }) => row);
  });
  const count = computed(() => view().length);
  const data = computed(() => Array.from({ length: count() }, () => ROW));
  const ordered = computed(() => props.layout?.arrange(props.columns) ?? props.columns);
  const isShown = (one: Column<T>) => props.layout?.isShown(one) ?? !one.hidden;
  /** 两头的格子多空一点，和卡片标题对齐。 */
  const pads = computed(() => {
    const shown = ordered().filter(isShown);
    return new Map(shown.map((one, i) => [one.key, `${i ? "pl-2" : "pl-4"} ${i === shown.length - 1 ? "pr-4" : "pr-2"}`]));
  });
  /** 多出来的宽度按 share 分。后面紧跟右对齐列的左对齐列不分：那一列分到的已经是它俩之间的空白。 */
  const shares = computed(() => {
    const shown = ordered().filter(isShown);
    return new Map(shown.map((one, i) => [one.key, !isEnd(one) && shown[i + 1] && isEnd(shown[i + 1]) ? 0 : one.share ?? 1]));
  });
  const press = (one: Column<T> | undefined) => {
    if (!one?.sort) return;
    const next = nextSort(sort(), one);
    if (props.onSort) props.onSort(next); else own.set(next);
  };
  /** 表头里的字：图标、名字，按它排时换成箭头。 */
  const title = (one: () => Column<T>) => {
    const way = () => (sort().key === one().key ? (sort().asc ? "ascending" : "descending") : undefined);
    const arrow = () => <Icon name={way() === "ascending" ? "up" : "down"} size="xs" tone="brand" label={t(way() === "ascending" ? "ui.ascending" : "ui.descending")} />;
    return (
      <>
        <If when={way() && isEnd(one())}>{arrow()}</If>
        <If when={way() ? undefined : one().icon}>{(name) => <Icon name={name()} size="sm" tone={one().tint ?? "muted"} />}</If>
        <Text class={`truncate min-w-0 text-xs ${way() ? "font-semibold text-foreground" : "text-muted-foreground"}`}>{one().title}</Text>
        <If when={way() && !isEnd(one())}>{arrow()}</If>
      </>
    );
  };
  const head = (cell: { key: string }) => {
    const one = () => props.columns.find((column) => column.key === cell.key);
    const pad = () => pads().get(cell.key) ?? "px-2";
    return (
      <If when={one()}>
        {(one) => (
          <If when={one().parts} else={
            <View tooltip={tip(one().note)} class={`group size-full flex-row items-center gap-1 ${pad()} ${isEnd(one()) ? "justify-end" : ""} ${one().sort ? "cursor-pointer hover:bg-accent active:bg-muted" : ""}`}><If when={one().head} else={title(one)}>{(head) => head()()}</If></View>
          }>
            {(parts) => (
              <View class={`size-full flex-row ${pad()}`}>
                <Each of={parts()} key={(part) => part.key}>
                  {(part) => <Base accessibilityLabel={part().title} tooltip={tip(part().note)} onPress={() => press(part())} style={share(part().width, 1, 1)} class={`h-full flex-row items-center justify-end gap-1 hover:bg-accent active:bg-muted ${RING}`}>{title(part)}</Base>}
                </Each>
              </View>
            )}
          </If>
        )}
      </If>
    );
  };
  const columns = computed(() => ordered().map((one) => {
    const pad = pads().get(one.key) ?? "px-2";
    const end = isEnd(one);
    const wide = untracked(() => props.layout?.width(one.key));
    return {
      key: one.key, title: one.title, width: wide ?? one.width, minWidth: props.layout ? 48 : one.width, grow: wide === undefined ? shares().get(one.key) : undefined, hidden: !isShown(one), align: end ? "end" as const : "start" as const,
      renderCell: (cell: { row: number }) => {
        // 行数变少的那一刻，旧格子还会读一次，留住上一行。行没换就不往下传，只重画真变了的格子。
        const row = computed<T>((last: T | undefined) => view()[cell.row] ?? last!);
        const first = (one: Column<T>) => {
          if (one.pills) return <If when={one.pills(row()).length} else={one.cell?.(row)}><Pills list={one.pills(row())} /></If>;
          if (one.cell) return one.cell(row);
          if (one.amount) return <Amount kind={one.amount.kind} digits={one.amount.digits} strong={one.amount.strong} tone={one.amount.tone?.(row())} value={one.amount.value(row())} />;
          return <Text class="truncate min-w-0 shrink text-sm text-card-foreground">{one.text?.(row()) ?? ""}</Text>;
        };
        const lines = (one: Column<T>) => (!props.twoLines || one.whole ? first(one) : (
          <View class={`w-full ${isEnd(one) ? "items-end" : ""}`}>
            <View class="h-5 max-w-full flex-row items-center">{first(one)}</View>
            <View class="h-5 max-w-full flex-row items-center">{one.second?.(row)}</View>
          </View>
        ));
        const inside = () => (
          <If when={one.parts} else={lines(one)}>
            {(parts) => <View class="w-full flex-row"><Each of={parts()} key={(part) => part.key}>{(part) => <View style={share(part().width, 1, 1)}>{lines(part())}</View>}</Each></View>}
          </If>
        );
        const box = `size-full justify-center ${pad} ${end ? "items-end" : "items-start"}`;
        return (
          <View class="size-full">
            <If when={one.press} else={<View class={box}>{inside()}</View>}>
              <Tap fill={box} label={one.hint?.(row()) ?? one.title} onPress={() => one.press!(row())}>{inside()}</Tap>
            </If>
            <If when={props.ruled?.(row())}><View class="absolute inset-x-0 top-0 h-px bg-edge" /></If>
          </View>
        );
      },
    };
  }));
  const open = (at: number) => { const row = view()[at]; if (row) props.onRow?.(row); };
  const card = (row: () => T) => <Base onPress={() => props.onRow?.(row())} class={`border-b border-line bg-card px-4 py-3 hover:bg-accent active:bg-muted ${RING}`}>{props.card(row)}</Base>;
  return (
    <If when={windowSize().width < 760} else={
      <Each of={[`${props.layout?.epoch() ?? 0} ${props.columns.map((one) => one.width).join()}`]} key={(made) => made}>
        {() => (
          <BaseTable
            ref={(ref: DataTableRef) => (table = ref)} onScroll={({ offset }) => props.onOffset?.(offset.y)}
            columnSelectable={false} movableColumns={!!props.layout} resizableColumns={!!props.layout}
            onColumnMove={({ order }) => props.layout?.move(order)} onColumnResize={({ key, width }) => props.layout?.resize(key, width)} onColumnPress={({ column }) => press(ordered()[column])}
            data={data()} columns={columns()} accessibilityLabel={props.label} class="min-h-0 flex-1"
            rowHeight={props.rowHeight ?? (props.twoLines ? 52 : 44)} headerHeight={36} fontSize={14} rowHeader={false}
            renderHeaderCell={head}
            onRowPress={({ row }) => open(row)} onRowActivate={({ row }) => open(row)}
            empty={props.empty}
            classes={{
              root: "bg-card", header: "border-b border-border bg-head", headerCell: "px-0",
              row: "border-b border-line bg-card", rowHover: "bg-accent", cell: "px-0 text-sm text-card-foreground",
            }}
          />
        )}
      </Each>
    }>
      <If when={count()} else={props.empty}>
        <List ref={(ref: ListRef) => (list = ref)} onScroll={(event) => props.onOffset?.(event.offset.y)} each={view()} keyExtractor={(row) => String(row.id)} estimatedItemSize={92} accessibilityLabel={props.label} class="min-h-0 flex-1">
          {card}
        </List>
      </If>
    </If>
  );
}

function Pills(props: { list: PillSpec[] }) {
  return (
    <View class={`shrink-0 flex-row items-center gap-1 ${SIZE.pillHangStart}`}>
      <Each of={props.list} key={(one) => one.text}>{(one) => <Pill text={one().text} tone={one().tone} tip={one().tip} />}</Each>
    </View>
  );
}
