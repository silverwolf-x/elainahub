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
import { widthOf, RING, type Tone as IconTone } from "./tokens";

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
  measure?: (row: T, visible: ReadonlySet<string>) => number;
  /** 数字列两行各自的内容宽，0 表示不是数字。单位长短不一的，第一行不算单位，单位宽放第三个，缺的补在右边，小数点才对齐。本页最宽的作槽：槽在列里居中，数字在槽里靠右；不是数字的按列居中。 */
  slots?: (row: T) => [number, number, number?];
  dependsOn?: string;
  shrinkTo?: number;
  /** 放不下时小的先收起。Infinity、手动定过宽和最后一个手动打开的不收，再放不下就横向滚动。 */
  priority?: number;
  /** 多出来的宽度分几份，默认一份。名称列多分。 */
  share?: number;
  /** 表头与两行内容使用同一对齐方式。 */
  align?: "start" | "center" | "end";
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
  /** 同页实时更新只增加内容宽度，换页或筛选时重新测量。 */
  fitPage?: string;
  align?: "center";
}) {
  let table: DataTableRef | undefined;
  let list: ListRef | undefined;
  effect(() => {
    const jump = props.jump;
    if (!jump) return;
    const later = setTimeout(() => {
      const y = jump.to();
      table?.scrollToOffset({ x: 0, y }, false);
      list?.scrollTo({ y, animated: false });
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
  const data = computed(() => Array.from({ length: count() }, () => ROW));
  /** 页面每次刷新都可能给一个新数组。里面还是那几列就当没变，不然格子全部重建，开着的菜单会关，焦点会丢。O(列数)。 */
  const ordered = computed(() => props.layout?.arrange(props.columns) ?? props.columns, { equals: (a, b) => a.length === b.length && a.every((one, i) => one === b[i]) });
  const centered = (c: TableColumn<T>) => (props.align ?? c.align) === "center";
  const room = signal(0);
  const wanted = (one: TableColumn<T>) => props.layout?.isShown(one) ?? !one.hidden;
  // NSH autoFit 只量首次的纯文字行；这里的 ROW 没有文字，两个自绘行分别量，余量交给 grow。
  const maxima = new Map<string,number>();
  let lastContext = "";
  const fitted = computed(() => {
    if (props.fitPage == null) return;
    const manual = props.layout?.settled() ?? {};
    const selected = ordered().filter(wanted);
    const visible = new Set(selected.map(c => c.key));
    const folded = new Set<string>();
    const picked = (c: TableColumn<T>) => props.layout?.explicit(c.key) ?? 0;
    const last = Math.max(1, ...selected.map(picked));
    const rank = (c: TableColumn<T>) => picked(c) * 100 + (c.priority ?? 0);
    const drop = selected.filter(c => manual[c.key] == null && picked(c) !== last && c.priority !== Infinity).sort((a,b) => rank(a) - rank(b));
    const widths = new Map<string, number>();
    const available = room() || Infinity;
    const context = JSON.stringify([props.fitPage, ...visible]);
    if (context !== lastContext) { maxima.clear(); lastContext = context; }
    const measured = new Set<string>();
    for (const candidate of [...drop, undefined]) {
      const list = selected.filter(c => visible.has(c.key));
      let total = 0, slack = 0;
      const flex = new Map<string, number>();
      list.forEach((c,i) => {
        const fixed = manual[c.key];
        const pad = centered(c) && (i === 0 || i === list.length - 1) ? 32 : 12 + (i === 0 ? 10 : 0) + (i === list.length - 1 ? 10 : 0);
        const id = c.dependsOn && !visible.has(c.dependsOn) ? c.key + ":inline" : c.key;
        let w = Math.max(maxima.get(id) ?? 0, widthOf(c.title, 12) + (c.sort && sort().key === c.key ? centered(c) ? 32 : 16 : 0));
        if (!measured.has(id)) {
          const most = [0, 1, 2].map(at => maxima.get(`${c.key}:${at}`) ?? 0);
          for (const row of props.rows) {
            c.slots?.(row).forEach((slot, at) => { most[at] = Math.max(most[at], slot ?? 0); });
            w = Math.max(w, c.measure?.(row, visible) ?? (c.slots ? 0 : widthOf(c.text?.(row) ?? "–", 14)));
          }
          if (c.slots) {
            w = Math.max(w, most[0] + most[2], most[1]);
            most.forEach((slot, at) => { maxima.set(`${c.key}:${at}`, slot); widths.set(`${c.key}:${at}`, slot); });
          }
          maxima.set(id, w);
          measured.add(id);
        }
        const width = fixed ?? Math.max(48, w + pad);
        widths.set(c.key,width);
        total += width;
        if (fixed == null && c.shrinkTo) {
          const spare = Math.max(0,width - c.shrinkTo);
          flex.set(c.key,spare); slack += spare;
        }
      });
      if (total - slack <= available || !candidate) {
        // NSH 将 grow 整除后的余数留在末列。先把这几像素摊给各列，整份仍由 grow 分。
        if (total < available && Number.isFinite(available)) {
          const auto = list.filter(c => manual[c.key] == null);
          const extra = auto.length ? (available - total) % auto.length : 0;
          for (let i = 0; i < extra; i++) {
            const key = auto[i].key;
            widths.set(key, widths.get(key)! + 1);
          }
        }
        // 余量不够补满时平分，缺得少的先补满，一条超长的名称不会把别的列挤短。
        let give = Math.max(0, Math.min(slack, available - total + slack)), left = flex.size;
        for (const [key, spare] of [...flex].sort((a, b) => a[1] - b[1])) {
          const got = Math.min(spare, Math.floor(give / left--));
          widths.set(key,widths.get(key)! - spare + got); give -= got;
        }
        break;
      }
      visible.delete(candidate.key); folded.add(candidate.key);
    }
    return { widths, folded };
  }, { equals: (a, b) => a === b || !!a && !!b && a.widths.size === b.widths.size && a.folded.size === b.folded.size && [...a.widths].every(([key,w]) => b.widths.get(key) === w && a.folded.has(key) === b.folded.has(key)) });
  effect(() => { const fit = fitted(); if (fit) props.layout?.folded.set(fit.folded); });
  const isShown = (one: TableColumn<T>) => wanted(one) && !fitted()?.folded.has(one.key);
  /** 两头的格子多空一点，和卡片标题对齐。 */
  const pads = computed(() => {
    const shown = ordered().filter(isShown);
    return new Map(shown.map((one, i) => [one.key, centered(one) ? (i === 0 || i === shown.length - 1 ? "px-4" : "px-1.5") : `${i ? "pl-1.5" : "pl-4"} ${i === shown.length - 1 ? "pr-4" : "pr-1.5"}`]));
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
        <If when={way() && centered(one())}><View class="w-3 shrink-0" /></If>
        <If when={way() && !centered(one()) && isEnd(one())}>{arrow()}</If>
        <If when={way() ? undefined : one().icon}>{(name) => <Icon name={name()} size="sm" tone={one().tint ?? "muted"} />}</If>
        <Text class={`truncate min-w-0 text-xs ${way() ? "font-semibold text-foreground" : "text-muted-foreground"}`}>{one().title}</Text>
        <If when={way() && (centered(one()) || !isEnd(one()))}>{arrow()}</If>
      </>
    );
  };
  const head = (cell: { key: string }) => {
    const one = () => props.columns.find((column) => column.key === cell.key);
    const pad = () => pads().get(cell.key) ?? "px-1.5";
    return (
      <If when={one()}>
        {(one) => (
          <View tooltip={tip(one().note)} class={`group size-full flex-row items-center gap-1 ${pad()} ${centered(one()) ? "justify-center" : isEnd(one()) ? "justify-end" : ""} ${one().sort ? "cursor-pointer hover:bg-accent active:bg-muted" : ""}`}><If when={one().head} else={title(one)}>{(head) => head()()}</If></View>
        )}
      </If>
    );
  };
  /** 表格的行 Tab 不到，给每行头一个不带点按的格子做成按钮，回车等于点这一行。 */
  const opener = computed(() => (props.onRow ? ordered().find((one) => isShown(one) && !one.head)?.key : undefined));
  const columns = computed(() => ordered().map((one) => {
    const pad = pads().get(one.key) ?? "px-1.5";
    const center = centered(one);
    const end = isEnd(one);
    const wide = untracked(() => props.layout?.width(one.key));
    return {
      key: one.key, title: one.title, width: wide ?? fitted()?.widths.get(one.key) ?? one.width, minWidth: props.layout ? 48 : one.width, grow: wide === undefined ? (fitted() ? 1 : shares().get(one.key)) : undefined, hidden: !isShown(one), align: center ? "center" as const : end ? "end" as const : "start" as const,
      renderCell: (cell: { row: number }) => {
        // 行数变少的那一刻，旧格子还会读一次，留住上一行。行没换就不往下传，只重画真变了的格子。
        const row = computed<T>((last: T | undefined) => view()[cell.row] ?? last!);
        const first = (one: TableColumn<T>) => {
          if (one.pills) return <If when={one.pills(row()).length} else={<Text class="text-sm text-faint">–</Text>}><Pills list={one.pills(row())} /></If>;
          if (one.cell) return one.cell(row);
          if (one.amount) return <Amount kind={one.amount.kind} digits={one.amount.digits} strong={one.amount.strong} tone={one.amount.tone?.(row())} value={one.amount.value(row())} />;
          return <Text class={`truncate min-w-0 shrink text-sm text-card-foreground ${center ? "text-center" : ""}`}>{one.text?.(row()) ?? ""}</Text>;
        };
        const slot = (one: TableColumn<T>, at: 0 | 1, content: JSX.Element) => {
          if (!one.slots) return content;
          const most = (at: number) => fitted()?.widths.get(`${one.key}:${at}`) ?? 0;
          const style = () => {
            const own = one.slots!(row());
            if (!own[at]) return { width: undefined, paddingRight: 0 };
            return at ? { width: most(1), paddingRight: 0 } : { width: most(0) + most(2), paddingRight: most(2) - (own[2] ?? 0) };
          };
          return <View style={style()} class="max-w-full flex-row items-center justify-end">{content}</View>;
        };
        const lines = (one: TableColumn<T>) => (!props.twoLines || one.whole ? first(one) : (
          <View class={`w-full ${center ? "items-center" : isEnd(one) ? "items-end" : ""}`}>
            <View class={center ? "w-full h-5 flex-row items-center justify-center" : "h-5 max-w-full flex-row items-center"}>{slot(one, 0, first(one))}</View>
            <View class={center ? "w-full flex-row items-center justify-center" : "h-5 max-w-full flex-row items-center"}>{slot(one, 1, one.second?.(row))}</View>
          </View>
        ));
        const box = `size-full justify-center ${pad} ${center ? "items-center" : end ? "items-end" : "items-start"}`;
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
  return (
    <If when={props.cards ?? windowSize().width < 760} else={
      <Each of={[`${props.layout?.epoch() ?? 0} ${props.fitPage == null ? props.columns.map((one) => one.width).join() : "fit"}`]} key={(made) => made}>
        {() => (
          <View class="min-h-0 flex-1" onLayout={({ bounds }) => { if (props.fitPage != null) room.set(Math.floor(bounds.size.width)); }}>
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
          </View>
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
