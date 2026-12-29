import { t } from "nsh/i18n";
import { cleanup, effect, Overlay, safeAreaInsets, signal, Text, windowSize } from "nsh";
import { Button as Base, Toast, type ToastEntry, ToastManager, ToastStack } from "nsh/base";
import { locked, why } from "../api";
import { floating } from "./Float";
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
  // 登录失效时登录页已经写了原因，后台刷新跟着失败的不再弹。
  if (locked() && given.tone === "red") return console.warn(given.text);
  const action = given.action ?? (given.undo && { text: t("ui.undo"), onPress: given.undo });
  const id = `toast-${++next}`;
  if (action) presses.set(id, action.onPress);
  manager.push(id, { text: given.text, tone: given.tone ?? "default", action: action?.text ?? "" }, { timeout: action ? 8000 : 4000 });
  sync();
}

export const complain = (error: unknown) => toast({ text: why(error), tone: "red" });

type Shown = { text: string; tone: string; action: string };

// 对话框和抽屉盖在根视图上面，提示条要画在最后打开的那一层里，才看得见、点得到。0 是根视图。
const layers = signal<number[]>([0]);
let layer = 0;

/** 对话框、抽屉用：返回的组件放在弹层里面，开着并且在最上面时提示条画在这里。 */
export function useLayer(open: () => boolean) {
  const id = ++layer;
  effect(() => {
    if (!open()) return;
    layers.update((all) => [...all, id]);
    cleanup(() => layers.update((all) => all.filter((one) => one !== id)));
  });
  return () => <Stack layer={id} />;
}

/** 提示条的位置，整个界面只放一个。 */
export function Toaster() {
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
  return <Stack layer={0} />;
}

function Stack(props: { layer: number }) {
  const insets = safeAreaInsets();
  // 窄屏要让开底部导航（高 55）；抽屉和对话框里要让开底部按钮条；勾了行时要让开操作条。
  const lift = () => insets().bottom + (props.layer || windowSize().width < 760 ? 67 : 20) + (!props.layer && floating() ? 72 : 0);
  return (
    <If when={layers().at(-1) === props.layer}>
    {/* 用 bottom 抬高，不用内边距：内边距那一块会挡住下面的导航和抽屉按钮。 */}
    <Overlay class="inset-x-0 items-center px-3" style={{ bottom: lift() }}>
      <ToastStack placement="bottomCenter" closeOnEscape={props.layer === 0} class="w-96 max-w-full" onExpandedChange={(e) => expanded.set(e.expanded)} onCancel={() => {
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
                  <Base onPress={() => { presses.get(one().id)?.(); dismiss(one().id); }} class={`h-7 justify-center rounded-md bg-tip-foreground/15 px-2.5 hover:bg-tip-foreground/25 active:bg-tip-foreground/35 ${WASH} ${RING}`}>
                    <Text class="text-sm font-semibold text-tip-foreground">{value().action}</Text>
                  </Base>
                </If>
              </Toast>
            );
          }}
        </Each>
      </ToastStack>
    </Overlay>
    </If>
  );
}
