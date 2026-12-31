import { t } from "nsh/i18n";
import { batch, signal, Storage, View } from "nsh";
import { Button } from "./Button";
import type { TableColumn as Column } from "./DataTable";
import { Checkbox } from "./Field";
import { Popup } from "./Popup";
import { complain } from "./Toast";

interface Saved { order: string[]; shown: Record<string, boolean>; widths: Record<string, number> }
export type Layout = ReturnType<typeof createLayout>;

/** 一张表的列：先后、显示哪些、多宽。只记改过的，存在这台设备上。 */
export function createLayout(name: string) {
  const key = `columns:${name}`;
  const folded = signal<ReadonlySet<string>>(new Set());
  const order = signal<string[]>([]);
  const shown = signal<Record<string, boolean>>({});
  // 拖边时每一步都报，表格自己已经是新的宽度，先只记在这里。停手 300 毫秒后和存盘一起交给 settled，别的列那时才重新排。
  let widths: Record<string, number> = {};
  const settled = signal(widths);
  /** 变了就整张表重建：表格记着用户拖过的宽度，只能这样忘掉。 */
  const epoch = signal(0);
  let timer: ReturnType<typeof setTimeout> | undefined;
  const save = () => {
    clearTimeout(timer);
    timer = setTimeout(() => {
      settled.set(widths);
      void Storage.setItem(key, JSON.stringify({ order: order(), shown: shown(), widths } satisfies Saved)).catch(complain);
    }, 300);
  };
  const apply = (saved: Saved) => batch(() => { widths = saved.widths; settled.set(widths); order.set(saved.order); shown.set(saved.shown); epoch.update((n) => n + 1); });
  Storage.getItem(key).then((text) => { if (text) apply(JSON.parse(text)); }).catch(complain);
  return {
    epoch, folded, settled,
    /** 手动打开的列里排第几，后打开的大，没手动打开是 0。 */
    explicit: (column: string) => (shown()[column] ? Object.keys(shown()).indexOf(column) + 1 : 0),
    width: (column: string): number | undefined => widths[column],
    isShown: (column: Pick<Column<never>, "key" | "hidden">) => shown()[column.key] ?? !column.hidden,
    /** 照存的先后排。后来才有的列放在它本来的位置。O(列数 log 列数)。 */
    arrange<C extends { key: string }>(columns: C[]): C[] {
      const at = new Map(order().map((one, i) => [one, i]));
      if (!at.size) return columns;
      const out = columns.filter((one) => at.has(one.key)).sort((a, b) => at.get(a.key)! - at.get(b.key)!);
      columns.forEach((one, i) => { if (!at.has(one.key)) out.splice(i, 0, one); });
      return out;
    },
    move: (next: string[]) => { order.set(next); save(); },
    resize: (column: string, width: number) => { widths = { ...widths, [column]: Math.round(width) }; save(); },
    show: (column: string, on: boolean) => { shown.update(({ [column]: _, ...rest }) => ({ ...rest, [column]: on })); save(); },
    reset: () => { apply({ order: [], shown: {}, widths: {} }); save(); },
  };
}

/** 列设置：勾选显示哪些列。换先后和改宽度直接在表头上拖。 */
export function ColumnPicker<T>(props: { layout: Layout; columns: Column<T>[] }) {
  const list = () => props.layout.arrange(props.columns);
  const left = () => list().filter((one) => props.layout.isShown(one)).length;
  const folded = () => props.layout.folded();
  return (
    <Popup icon="settings" n={folded().size} label={folded().size ? t("ui.columns_folded", { n: folded().size }) : t("ui.columns")}>
      <View class={`${folded().size ? "w-72" : "w-44"} gap-0.5`}>
        <Each of={list()} key={(one) => one.key}>
          {(one) => {
            const narrow = () => folded().has(one().key);
            const name = () => (narrow() ? t("ui.columns_narrow", { name: one().title }) : one().title);
            return <View class="h-7 flex-row items-center justify-between"><Checkbox label={name()} text={name()} on={props.layout.isShown(one())} disabled={props.layout.isShown(one()) && left() === 1} onChange={(on) => props.layout.show(one().key, on)} /><If when={narrow()}><Button size="sm" text={t("ui.columns_prefer")} label={t("ui.columns_prefer_one", { name: one().title })} onPress={() => props.layout.show(one().key, true)} /></If></View>;
          }}
        </Each>
        <View class="mt-1.5 border-t border-line pt-2"><Button size="sm" icon="undo" text={t("ui.columns_reset")} onPress={() => props.layout.reset()} /></View>
      </View>
    </Popup>
  );
}
