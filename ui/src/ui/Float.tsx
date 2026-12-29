import { cleanup, context, createMotion, effect, type JSX, keymap, signal, Text, View } from "nsh";
import { t } from "nsh/i18n";
import { IconButton } from "./Button";

/** 操作条露着几个。提示条靠它抬高，免得盖住按钮。 */
export const floating = signal(0);
/** 所在的页是不是在最上面。被别的页盖住时还在，但 Esc 不归它。外壳按页给。 */
export const Shown = context<() => boolean>(() => true);

function Panel(props: { n: number; onClear: () => void; children?: JSX.Element }) {
  const come = createMotion({ enter: { duration: 140, keyframes: { opacity: [0, 1], translateY: [8, 0] } } });
  const shown = Shown();
  effect(() => {
    if (!shown()) return;
    floating.update((n) => n + 1);
    cleanup(() => floating.update((n) => n - 1));
    // 不用 Overlay 接 Esc：框架会为它多压一条浏览器历史，后退一次只取消了勾选。菜单和对话框自己的 Esc 排在这个前面。
    return keymap.bind("escape", () => props.onClear());
  });
  return (
    <View role="toolbar" accessibilityLabel={t("common.selected", { n: props.n })} style={come.style} class="absolute bottom-4 max-w-full flex-row flex-wrap items-center gap-1 self-center rounded-xl border border-border bg-popover px-2 py-1.5 shadow-xl">
      <Text class="px-2 text-sm font-semibold tabular-nums text-foreground">{t("common.selected", { n: props.n })}</Text>
      {props.children}
      <IconButton icon="close" size="md" label={t("common.deselect")} onPress={() => props.onClear()} />
    </View>
  );
}
/** 勾了几行以后浮在底部的操作条。外面要是相对定位、有高度的一块。 */
export const FloatBar = (props: { n: number; onClear: () => void; children?: JSX.Element }) => <If when={props.n > 0}><Panel {...props} /></If>;
