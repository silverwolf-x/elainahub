import { t } from "nsh/i18n";
import { cleanup, computed, effect, type JSX, List, type ListRef, signal, Text, untracked, View, type ViewRef, windowSize } from "nsh";
import { Button as Base, DataTable as BaseTable, type DataTableRef } from "nsh/base";
import type { AmountKind } from "../text";
import { Amount } from "./Amount";
import { Pills, type PillSpec } from "./Badge";
import { Button } from "./Button";
import type { Layout } from "./Columns";
import { Icon, type IconName } from "./Icon";
import { Tap } from "./Line";
import { pressed } from "./opener";
import { tip } from "./Tip";
import { RING, textWidth, type Tone as IconTone } from "./tokens";

export type Column<T> = TableColumn<T> & { width: number };
export interface TableColumn<T> {
  key: string;
  title: string;
  /** 画在标题前面。tint 是图标的颜色，默认灰。 */
  icon?: IconName;
  tint?: IconTone;
  /** 悬停在标题上时说明这一列。 */
  note?: string;
  width?: number;
  /** 给表格定宽用的文字，两行各一条，只取宽的那条。不给就用 text。 */
  fit?: (row: T) => string[];
  /** 定宽时给图标、药丸留的地方。 */
  fitPadding?: number;
  /** 多出来的宽度分几份，默认一份。名称列多分。 */
  share?: number;
  /** 表头与两行内容使用同一对齐方式。 */
  align?: "start" | "end";
  /** 能按这列排序。true 是由外面排；给函数就在这里排，没有值的排最后。 */
  sort?: true | ((row: T) => string | number | null | undefined);
  /** 第一次点从小到大还是从大到小。不给就是：数字和由外面排的从大到小，名字从小到大。 */
  asc?: boolean;
  /** 数字列：靠右，小数点对齐。 */
  amount?: { kind: AmountKind; value: (row: T) => number | null | undefined; digits?: number; tone?: Tone<T>; strong?: boolean; approx?: (row: T) => boolean };
  /** 自己画表头，比如全选框。 */
  head?: () => JSX.Element;
  /** cell 占满整行高，不分两行。 */
  whole?: boolean;
  /** 普通文字。 */
  text?: (row: T) => string;
  /** 自己画。row 是函数：格子会被别的行复用，要在 JSX 里现读。 */
  cell?: (row: () => T) => JSX.Element;
  /** 第一行画药丸，一个都没有时写“–”。 */
  pills?: (row: T) => PillSpec[];
  /** 第二行，小图标加字。 */
  second?: (row: () => T) => JSX.Element;
  /** 默认收起，在列设置里能打开。 */
  hidden?: boolean;
  /** 点这一格做什么，不给就是点整行。hint 是悬停时说会做什么。 */
  press?: (row: T) => void;
  hint?: (row: T) => string;
}
type Tone<T> = (row: T) => Parameters<typeof Amount>[0]["tone"];
export interface Sort { key: string; asc: boolean }

const isEnd = <T,>(one: TableColumn<T>) => (one.align ?? (one.amount ? "end" : "start")) === "end";
/** 点一下按这列排，再点反过来，第三下回到原来的。 */
function nextSort<T>(now: Sort | null, column: TableColumn<T>): Sort | null {
  const asc = column.asc ?? (typeof column.sort === "function" && !isEnd(column));
  return now?.key !== column.key ? { key: column.key, asc } : now.asc === asc ? { key: column.key, asc: !asc } : null;
}

/** 每行都给表格同一个空对象：格子全是自己画的，它看不出行变了就不会整格重画，变了的字由信号去改。 */
const ROW = {};

/** 表格。只画看得见的行，外面要有高度（页面里用 min-h-0 flex-1）。排序 O(n log n)，画面 O(可见行)。 */
export function DataTable<T extends { id: string | number }>(props: {
  rows: T[];
  columns: TableColumn<T>[];
  label: string;
  onRow?: (row: T) => void;
  empty?: JSX.Element;
  /** 窄屏改画成一条条卡片。row 是函数，理由同上。 */
  card: (row: () => T) => JSX.Element;
  /** 什么时候画卡片，不给就是窗口窄于 760。 */
  cards?: boolean;
  /** 每行两行字，两条基线全表对齐。 */
  twoLines?: boolean;
  /** 一行多高，不给就按几行字算。 */
  rowHeight?: number;
  /** 离顶上多远。 */
  onOffset?: (offset: number) => void;
  /** 换一个就等行排好后恢复位置。 */
  jump?: { to: () => number; done: () => void };
  /** 现在按哪列排。行由外面排时给 onSort，点表头就问它；不给 onSort 就在这里排，sort 是一开始的。 */
  sort: Sort;
  onSort?: (sort: Sort | null) => void;
  /** 给了就能拖表头换先后、拖边改宽度，都记住。 */
  layout?: Layout;
  /** 给了就按内容定宽，换一个就整张表重建、重新定。同页实时更新不动列宽。 */
  fitPage?: string;
  align?: "center";
}) {
  let table: DataTableRef | undefined;
  let list: ListRef | undefined;
  const cards = () => props.cards ?? windowSize().width < 760;
  const center = () => props.align === "center";
  effect(() => {
    const jump = props.jump;
    if (!jump) return;
    const later = setTimeout(() => {
      const y = jump.to();
      if (!cards()) table?.scrollToOffset({ x: 0, y }, false);
      else if (count()) list?.scrollTo({ y, animated: false });
      jump.done();
    });
    cleanup(() => clearTimeout(later));
  });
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
  const filled = computed(() => count() > 0);
  /** 定宽只看这一页刚有行时的文字，之后不跟着行变：文字一变，表格会重画那一格。 */
  const texts = computed(() => (props.fitPage == null || !filled() ? [] : untracked(() => view().map((row) => Object.fromEntries(props.columns.map((one) => [one.key, (one.fit?.(row) ?? [one.text?.(row) ?? ""]).reduce((a, b) => (textWidth(b) > textWidth(a) ? b : a))]))))));
  const data = computed(() => Array.from({ length: count() }, (_, i) => texts()[i] ?? ROW));
  /** 页面每次刷新都可能给一个新数组。里面还是那几列就当没变，不然格子全部重建，开着的菜单会关，焦点会丢。O(列数)。 */
  const ordered = computed(() => props.layout?.arrange(props.columns) ?? props.columns, { equals: (a, b) => a.length === b.length && a.every((one, i) => one === b[i]) });
  const isShown = (one: TableColumn<T>) => props.layout?.isShown(one) ?? !one.hidden;
  /** 两头的格子多空一点，和卡片标题对齐。居中的表各列一样，换先后不改宽度。 */
  const pads = computed(() => {
    const shown = ordered().filter(isShown);
    return new Map(shown.map((one, i) => [one.key, center() ? "px-1.5" : `${i ? "pl-1.5" : "pl-4"} ${i === shown.length - 1 ? "pr-4" : "pr-1.5"}`]));
  });
  /** 多出来的宽度按 share 分。后面紧跟右对齐列的左对齐列不分：那一列分到的已经是它俩之间的空白。 */
  const shares = computed(() => {
    const shown = ordered().filter(isShown);
    return new Map(shown.map((one, i) => [one.key, !isEnd(one) && shown[i + 1] && isEnd(shown[i + 1]) ? 0 : one.share ?? 1]));
  });
  const press = (one: TableColumn<T> | undefined) => {
    if (!one?.sort) return;
    const next = nextSort(sort(), one);
    if (props.onSort) props.onSort(next); else own.set(next);
  };
  /** 表头里的字：图标、名字，按它排时换成箭头。 */
  const title = (one: () => TableColumn<T>) => {
    const way = () => (sort().key === one().key ? (sort().asc ? "ascending" : "descending") : undefined);
    const arrow = () => <Icon name={way() === "ascending" ? "up" : "down"} size="xs" tone="brand" label={t(way() === "ascending" ? "ui.ascending" : "ui.descending")} />;
    return (
      <>
        <If when={way() && center()}><View class="w-3 shrink-0" /></If>
        <If when={way() && !center() && isEnd(one())}>{arrow()}</If>
        <If when={way() ? undefined : one().icon}>{(name) => <Icon name={name()} size="sm" tone={one().tint ?? "muted"} />}</If>
        <Text class={`truncate min-w-0 text-xs ${way() ? "font-semibold text-foreground" : "text-muted-foreground"}`}>{one().title}</Text>
        <If when={way() && (center() || !isEnd(one()))}>{arrow()}</If>
      </>
    );
  };
  const head = (cell: { key: string }) => {
    const one = () => props.columns.find((column) => column.key === cell.key);
    const pad = () => pads().get(cell.key) ?? "px-1.5";
    return (
      <If when={one()}>
        {(one) => (
          <View tooltip={tip(one().note)} class={`group size-full flex-row items-center gap-1 ${pad()} ${center() ? "justify-center" : isEnd(one()) ? "justify-end" : ""} ${one().sort ? "cursor-pointer hover:bg-accent active:bg-muted" : ""}`}><If when={one().head} else={title(one)}>{(head) => head()()}</If></View>
        )}
      </If>
    );
  };
  /** 表格的行 Tab 不到，给每行头一个不带点按的格子做成按钮，回车等于点这一行。 */
  const opener = computed(() => (props.onRow ? ordered().find((one) => isShown(one) && !one.head)?.key : undefined));
  const columns = computed(() => ordered().map((one) => {
    const pad = pads().get(one.key) ?? "px-1.5";
    const end = isEnd(one);
    const wide = untracked(() => props.layout?.width(one.key));
    return {
      key: one.key, title: one.title, width: wide ?? one.width, minWidth: props.layout ? 48 : one.width, autoFit: props.fitPage != null && wide === undefined, fitPadding: 12 + (one.fitPadding ?? 0), grow: wide === undefined ? (props.fitPage != null ? one.share ?? 1 : shares().get(one.key)) : undefined, hidden: !isShown(one), align: center() ? "center" as const : end ? "end" as const : "start" as const,
      renderCell: (cell: { row: number }) => {
        // 行数变少的那一刻，旧格子还会读一次，留住上一行。行没换就不往下传，只重画真变了的格子。
        const row = computed<T>((last: T | undefined) => view()[cell.row] ?? last!);
        const first = (one: TableColumn<T>) => {
          if (one.pills) return <If when={one.pills(row()).length} else={<Text class="text-sm text-faint">–</Text>}><Pills list={one.pills(row())} /></If>;
          if (one.cell) return one.cell(row);
          if (one.amount) return <Amount kind={one.amount.kind} digits={one.amount.digits} strong={one.amount.strong} tone={one.amount.tone?.(row())} value={one.amount.value(row())} approx={one.amount.approx?.(row())} />;
          return <Text class={`truncate min-w-0 shrink text-sm text-card-foreground ${center() ? "text-center" : ""}`}>{one.text?.(row()) ?? ""}</Text>;
        };
        const lines = (one: TableColumn<T>) => (!props.twoLines || one.whole ? first(one) : (
          <View class={`w-full ${center() ? "items-center" : isEnd(one) ? "items-end" : ""}`}>
            <View class={center() ? "w-full h-5 flex-row items-center justify-center" : "h-5 max-w-full flex-row items-center"}>{first(one)}</View>
            <View class={center() ? "w-full flex-row items-center justify-center" : "h-5 max-w-full flex-row items-center"}>{one.second?.(row)}</View>
          </View>
        ));
        const box = `size-full justify-center ${pad} ${center() ? "items-center" : end ? "items-end" : "items-start"}`;
        return (
          <View class="size-full">
            <If when={opener() === one.key} else={<If when={one.press} else={<View class={box}>{lines(one)}</View>}><Tap fill={box} label={one.hint?.(row()) ?? one.title} onPress={() => from(row(), () => one.press!(row()))}>{lines(one)}</Tap></If>}>
              <Door row={row} label={one.hint?.(row())} onPress={() => (one.press ?? props.onRow)?.(row())} class={box}>{lines(one)}</Door>
            </If>
          </View>
        );
      },
    };
  }));
  /** 画着的每一行的按钮。 */
  const doors = new Set<{ row: () => T; view?: ViewRef }>();
  /** 点这一行打开的抽屉关掉后，焦点回到这一行。按编号找：开着的时候行可能换了位置。O(画着的行)。 */
  const from = (row: T, run: () => void) => pressed(() => [...doors].find((door) => untracked(door.row).id === row.id)?.view, run);
  const open = (at: number) => { const row = view()[at]; if (row) from(row, () => props.onRow?.(row)); };
  const Door = (one: { row: () => T; label?: string; class: string; onPress: () => void; children?: JSX.Element }) => {
    const door: { row: () => T; view?: ViewRef } = { row: one.row };
    doors.add(door);
    cleanup(() => { doors.delete(door); });
    return <Base ref={(ref: ViewRef) => { door.view = ref; }} accessibilityLabel={one.label} onPress={() => from(one.row(), one.onPress)} class={`${one.class} ${RING}`}>{one.children}</Base>;
  };
  const card = (row: () => T) => <Door row={row} onPress={() => props.onRow?.(row())} class="border-b border-line bg-card px-4 py-3 hover:bg-accent active:bg-muted">{props.card(row)}</Door>;
  /** 没有行时留着原来的表，列名不跳位。 */
  const fitPage = computed<string | undefined>((last) => (last !== undefined && !filled() ? last : props.fitPage));
  return (
    <If when={cards()} else={
      <Each of={[`${props.layout?.epoch() ?? 0} ${fitPage() ?? props.columns.map((one) => one.width).join()}`]} key={(made) => made}>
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
