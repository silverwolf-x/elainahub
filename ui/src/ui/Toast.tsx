import { t } from "nsh/i18n";
import { cleanup, createMotion, effect, Overlay, safeAreaInsets, signal, Text, untracked, View, windowSize } from "nsh";
import { Button as Base } from "nsh/base";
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

interface Note { id: number; text: string; tone: string; action?: { text: string; onPress: () => void }; left: number }

// 只留一条，新的换掉旧的，撤销按钮也就只对应最近一次改动。
const now = signal<Note | null>(null);
// 报错要留满它的时间：这期间来的普通提示先等着（只留最新一条），报错走了再出。
let after: Note | null = null;
let next = 0;

function close(note: Note) {
  if (untracked(now) !== note) return;
  now.set(after);
  after = null;
}

/** 在底部说一句话。时间到自己走，鼠标或键盘焦点停在上面时不走。 */
export function toast(options: ToastOptions | string) {
  const given = typeof options === "string" ? { text: options } : options;
  // 登录失效时登录页已经写了原因，后台刷新跟着失败的不再弹。
  if (locked() && given.tone === "red") return console.warn(given.text);
  const action = given.action ?? (given.undo && { text: t("ui.undo"), onPress: given.undo });
  const note: Note = { id: ++next, text: given.text, tone: given.tone ?? "default", action, left: action ? 8000 : 4000 };
  if (note.tone !== "red" && untracked(now)?.tone === "red") after = note;
  else now.set(note);
}

export const complain = (error: unknown) => toast({ text: why(error), tone: "red" });

// 对话框和抽屉盖在根视图上面，提示条要画在最后打开的那一层里，才看得见、点得到。0 是根视图。
const layers = signal<number[]>([0]);
let layer = 0;
/** 有对话框或抽屉开着。 */
export const covered = () => layers().length > 1;

/** 对话框、抽屉用：返回的组件放在弹层里面，开着并且在最上面时提示条画在这里。 */
export function useLayer(open: () => boolean) {
  const id = ++layer;
  effect(() => {
    if (!open()) return;
    layers.update((all) => [...all, id]);
    cleanup(() => layers.update((all) => all.filter((one) => one !== id)));
  });
  return () => <Slot layer={id} />;
}

/** 提示条的位置，整个界面只放一个。 */
export const Toaster = () => <Slot layer={0} />;

function Slot(props: { layer: number }) {
  return (
    <If when={layers().at(-1) === props.layer}>
      <Each of={now() ? [now()!] : []} key={(note) => note.id}>{(note) => <Strip note={note()} layer={props.layer} />}</Each>
    </If>
  );
}

function Strip(props: { note: Note; layer: number }) {
  const note = props.note;
  const insets = safeAreaInsets();
  const come = createMotion({ enter: { duration: 200, keyframes: { opacity: [0, 1], translateY: [8, 0] } } });
  // 停住的状态跟着这个组件走，换层重画时一起丢掉，剩下的时间记在 note 上。
  const hover = signal(false);
  const focus = signal(false);
  effect(() => {
    if (hover() || focus()) return;
    const from = Date.now();
    const timer = setTimeout(() => close(note), note.left);
    cleanup(() => {
      clearTimeout(timer);
      note.left -= Date.now() - from;
    });
  });
  // 窄屏要让开底部导航（高 71，含版本号一行）；抽屉和对话框里要让开底部按钮条；勾了行时要让开操作条。
  const lift = () => insets().bottom + (props.layer ? 67 : windowSize().width < 760 ? 83 : 20) + (!props.layer && floating() ? 72 : 0);
  const press = `h-7 justify-center rounded-md hover:bg-tip-foreground/25 active:bg-tip-foreground/35 ${WASH} ${RING}`;
  return (
    // 用 bottom 抬高，不用内边距：内边距那一块会挡住下面的导航和抽屉按钮。
    // 不给 onCancel：给了框架就压一条浏览器历史，提示一关就退回去，这期间换的地址会丢。
    <Overlay class="inset-x-0 items-center px-3" style={{ bottom: lift() }}>
      <View role="status" accessibilityLabel={note.text} style={come.style} onMouseEnter={() => hover.set(true)} onMouseLeave={() => hover.set(false)} onFocusIn={() => focus.set(true)} onFocusOut={() => focus.set(false)}
        class="min-h-10.5 w-96 max-w-full flex-row items-center gap-2.5 rounded-lg bg-tip py-1.5 pl-3.5 pr-2 shadow-xl">
        <If when={note.tone !== "default"}><Icon name={note.tone === "red" ? "bad" : "ok"} tone="tip" /></If>
        <Text class="flex-1 text-sm text-tip-foreground">{note.text}</Text>
        <If when={note.action}>
          <Base onPress={() => { close(note); note.action!.onPress(); }} class={`bg-tip-foreground/15 px-2.5 ${press}`}>
            <Text class="text-sm font-semibold text-tip-foreground">{note.action!.text}</Text>
          </Base>
        </If>
        <Base accessibilityLabel={t("common.close")} onPress={() => close(note)} class={`w-7 items-center ${press}`}>
          <Icon name="close" tone="tip" />
        </Base>
      </View>
    </Overlay>
  );
}
