import { computed, signal, Text, View, type ViewRef } from "nsh";
import { Icon } from "./Icon";
import { RING } from "./tokens";

type Key = string | number;
interface At { y: number; height: number }
/** 拖着行换位置：松手落在哪一行的上半还是下半。每行自己只看插入线在不在自己身上。 */
export function createDrop(land: (from: Key, to: Key, after: boolean) => void) {
  const line = signal<{ to: Key; after: boolean } | null>(null, { equals: (a, b) => a?.to === b?.to && a?.after === b?.after });
  return {
    /** 插入线在这一行的哪边。格子会换给别的行用，所以编号要现取。 */
    mark: (id: () => Key) => computed(() => { const now = line(); return now?.to !== id() ? null : now.after ? "after" as const : "before" as const; }),
    over: (id: Key, { y, height }: At) => line.set({ to: id, after: y > height / 2 }),
    leave: (id: Key) => { if (line()?.to === id) line.set(null); },
    drop: (id: Key, { value, y, height }: At & { value: unknown }) => { line.set(null); land(value as Key, id, y > height / 2); },
  };
}
/** 行首的拖动手柄。只有它是拖动源，行里的按钮和选字不受影响。给了 onStep 就能用键盘选中，按上下键挪。 */
export function Grip(props: { value: Key; label: string; preview: string; onStep?: (way: -1 | 1) => void; ref?: (view: ViewRef) => void }) {
  return (
    <View ref={(view: ViewRef) => props.ref?.(view)} dragValue={props.value} accessibilityLabel={props.label} focusable={!!props.onStep} captureKeys={props.onStep ? ["up", "down"] : "none"}
      onKeyDown={({ key, modifiers }) => { if (!modifiers.alt && (key === "ArrowUp" || key === "ArrowDown")) props.onStep?.(key === "ArrowUp" ? -1 : 1); }}
      dragPreview={<View class="rounded-md bg-tip px-3 py-2 shadow-xl"><Text class="text-sm text-tip-foreground">{props.preview}</Text></View>}
      class={`h-8 w-4 shrink-0 cursor-grab items-center justify-center rounded-sm opacity-40 focus:opacity-100 group-hover:opacity-100 data-dragging:opacity-20 ${RING}`}>
      <Icon name="grip" tone="muted" />
    </View>
  );
}
/** 插入线，画在行里，不占高度。 */
export const DropLine = (props: { at: "before" | "after" | null }) => <If when={props.at}><View class={`absolute inset-x-0 h-0.5 bg-primary ${props.at === "after" ? "bottom-0" : "top-0"}`} /></If>;

/** 把 ids 整批放到 target 前面或后面，批内先后不变。O(N)。 */
export function move(all: readonly number[], ids: readonly number[], target: number, after: boolean): number[] {
  const moving = new Set(ids);
  if (moving.has(target)) return [...all];
  const rest = all.filter((id) => !moving.has(id));
  const at = rest.indexOf(target) + (after ? 1 : 0);
  return [...rest.slice(0, at), ...all.filter((id) => moving.has(id)), ...rest.slice(at)];
}
/** 整批放到第 place 位，从 1 数。O(N)。 */
export function moveTo(all: readonly number[], ids: readonly number[], place: number): number[] {
  const moving = new Set(ids);
  const rest = all.filter((id) => !moving.has(id));
  const at = Math.max(0, Math.min(rest.length, place - 1));
  return [...rest.slice(0, at), ...all.filter((id) => moving.has(id)), ...rest.slice(at)];
}
