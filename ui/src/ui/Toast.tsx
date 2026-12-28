import { cleanup, effect, Overlay, safeAreaInsets, signal, Text, View } from "nsh";
import { Button as Base, Toast, type ToastEntry, ToastManager, ToastStack } from "nsh/base";
import { Icon } from "./Icon";
import { RING, WASH } from "./tokens";

export interface ToastOptions {
  text: string;
  tone?: "default" | "red" | "green";
  /** 给了就有“撤销”按钮。删除不问，删完给撤销。 */
  undo?: () => void;
  action?: { text: string; onPress: () => void };
}

const manager = new ToastManager();
const shown = signal<ToastEntry[]>([]);
const expanded = signal(false);
// 回调放不进 manager（它只收 JSON），按编号另存。
const presses = new Map<string, () => void>();
let next = 0;
const sync = () => shown.set(manager.visible(3));
const dismiss = (id: string) => {
  manager.dismiss(id);
  sync();
};

/** 在底部说一句话。时间到自己走，悬停时不走。 */
export function toast(options: ToastOptions | string) {
  const given = typeof options === "string" ? { text: options } : options;
  const action = given.action ?? (given.undo && { text: "撤销", onPress: given.undo });
  const id = `toast-${++next}`;
  if (action) presses.set(id, action.onPress);
  manager.push(id, { text: given.text, tone: given.tone ?? "default", action: action?.text ?? "" }, { timeout: action ? 8000 : 4000 });
  sync();
}

type Shown = { text: string; tone: string; action: string };

/** 提示条的位置，整个界面只放一个。 */
export function Toaster() {
  const insets = safeAreaInsets();
  effect(() => {
    if (!shown().length) return;
    const timer = setInterval(() => {
      const step = manager.advance(expanded());
      if (!step.changed) return;
      for (const one of shown()) if (!manager.get(one.id)) presses.delete(one.id);
      sync();
    }, 50);
    cleanup(() => clearInterval(timer));
  });
  return (
    <Overlay class="inset-x-0 bottom-0 items-center px-3" style={{ paddingBottom: insets().bottom + 20 }}>
      <ToastStack placement="bottomCenter" class="w-96 max-w-full" onExpandedChange={(e) => expanded.set(e.expanded)} onCancel={() => {
        const newest = shown().filter((one) => one.status !== "ending").at(-1);
        if (newest) dismiss(newest.id);
      }}>
        <Each of={shown()} key={(one) => one.id}>
          {(one) => {
            const value = () => one().value as Shown;
            return (
              <Toast role="status" transitionStatus={one().status} accessibilityLabel={value().text} onDismissRequest={() => dismiss(one().id)}
                class="min-h-10.5 flex-row items-center gap-2.5 rounded-lg bg-tip py-1.5 pl-3.5 pr-2 shadow-xl transition duration-200 ease-out" startingClass="opacity-0 translate-y-2" endingClass="opacity-0">
                <If when={value().tone !== "default"}><Icon name={value().tone === "red" ? "bad" : "ok"} tone="tip" /></If>
                <Text class="flex-1 text-sm text-tip-foreground">{value().text}</Text>
                <If when={value().action}>
                  <Base onPress={() => { presses.get(one().id)?.(); dismiss(one().id); }} class={`h-7 justify-center rounded-md bg-tip-foreground/15 px-2.5 hover:bg-tip-foreground/25 ${WASH} ${RING}`}>
                    <Text class="text-sm font-semibold text-tip-foreground">{value().action}</Text>
                  </Base>
                </If>
              </Toast>
            );
          }}
        </Each>
      </ToastStack>
    </Overlay>
  );
}
