import { cleanup, createMotion, type JSX, Overlay, signal, Text, View } from "nsh";
import { t } from "nsh/i18n";
import { IconButton } from "./Button";

/** 操作条露着几个。提示条靠它抬高，免得盖住按钮。 */
export const floating = signal(0);

function Panel(props: { n: number; onClear: () => void; children?: JSX.Element }) {
  const come = createMotion({ enter: { duration: 140, keyframes: { opacity: [0, 1], translateY: [8, 0] } } });
  floating.update((n) => n + 1);
  cleanup(() => floating.update((n) => n - 1));
  return (
    <View role="toolbar" accessibilityLabel={t("common.selected", { n: props.n })} style={come.style} class="absolute bottom-4 max-w-full flex-row flex-wrap items-center gap-1 self-center rounded-xl border border-border bg-popover px-2 py-1.5 shadow-xl">
      <Text class="px-2 text-sm font-semibold tabular-nums text-foreground">{t("common.selected", { n: props.n })}</Text>
      {props.children}
      <IconButton icon="close" size="md" label={t("common.deselect")} onPress={() => props.onClear()} />
      {/* 只为接 Esc：后开的菜单和对话框排在它上面，先关它们。 */}
      <Overlay onCancel={() => props.onClear()} />
    </View>
  );
}
/** 勾了几行以后浮在底部的操作条。外面要是相对定位、有高度的一块。 */
export const FloatBar = (props: { n: number; onClear: () => void; children?: JSX.Element }) => <If when={props.n > 0}><Panel {...props} /></If>;
