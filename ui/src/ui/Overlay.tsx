import { t } from "nsh/i18n";
import { cleanup, type JSX, Scroll, Text, untracked, View } from "nsh";
import { Dialog as BaseDialog, Sheet } from "nsh/base";
import { Button, IconButton, type ButtonProps } from "./Button";
import { closes, giveBack } from "./opener";
import { useLayer } from "./Toast";

const Close = (props: { onClose: () => void }) => <IconButton icon="close" label={t("common.close")} size="md" onPress={props.onClose} />;

/** 打开时焦点给里面第一个能聚焦的控件，所以对话框的关闭按钮画在最后（closeLast），这里只给它留位置。 */
function Head(props: { title: string; note?: string; onClose: () => void; closeLast?: boolean }) {
  return (
    <View class={`min-h-13 flex-row items-center gap-2 border-b border-line py-2 pl-5 ${props.closeLast ? "pr-13" : "pr-3"}`}>
      <Text role="header" accessibilityLevel={2} class="truncate min-w-0 shrink text-base font-semibold text-popover-foreground">{props.title}</Text>
      <Text class="truncate min-w-0 flex-1 text-xs text-muted-foreground">{props.note ?? ""}</Text>
      <If when={!props.closeLast}><Close onClose={props.onClose} /></If>
    </View>
  );
}

interface PanelProps { open: boolean; onClose: () => void; title: string; note?: string; footer?: JSX.Element; children?: JSX.Element }

/** 焦点还给打开它的按钮。开着时整页换走了（手改地址）就算关掉，不然后退回来又弹出来；有没存的留着。 */
function leaving(props: PanelProps & { ask?: boolean }) {
  giveBack(() => props.open);
  const free = () => untracked(() => props.open && !props.ask);
  closes(() => { if (free()) props.onClose(); });
  cleanup(() => { if (free()) setTimeout(props.onClose); });
}

/** 对话框。footer 放按钮，靠右，主按钮在最后。 */
export function Dialog(props: PanelProps) {
  const Toasts = useLayer(() => props.open);
  leaving(props);
  return (
    <BaseDialog open={props.open} onOpenChange={({ open }) => { if (!open) props.onClose(); }} accessibilityLabel={props.title} backdropClass="bg-scrim"
      class="m-auto max-h-[90%] w-130 max-w-[94%] overflow-hidden rounded-xl border border-border bg-popover shadow-2xl">
      <Head closeLast title={props.title} note={props.note} onClose={props.onClose} />
      <Scroll class="min-h-0 shrink" contentClass="gap-3.5 px-5 py-4">{props.children}</Scroll>
      <If when={props.footer}><View class="flex-row justify-end gap-2 border-t border-line px-5 py-3">{props.footer}</View></If>
      <View class="absolute right-3 top-2.5"><Close onClose={props.onClose} /></View>
      <Toasts />
    </BaseDialog>
  );
}

/** 先问一句。只用在不能撤销的事上，能撤销的直接做并给撤销。 */
export function Confirm(props: { open: boolean; onClose: () => void; title: string; text: string; action: string; danger?: boolean; busy?: boolean; onConfirm: () => void }) {
  const variant = (): ButtonProps["variant"] => (props.danger ? "danger" : "primary");
  return (
    <Dialog open={props.open} onClose={props.onClose} title={props.title}
      footer={<><Button text={t("common.cancel")} onPress={props.onClose} /><Button text={props.action} variant={variant()} busy={props.busy} onPress={props.onConfirm} /></>}>
      <Text class="text-sm text-popover-foreground">{props.text}</Text>
    </Dialog>
  );
}

/** 右边滑出的抽屉，看一条的详情。窄屏占满。ask 是里面有没存的：怎么关都只叫 onClose，由外面问过再关。 */
export function Drawer(props: PanelProps & { ask?: boolean; contentClass?: string }) {
  const Toasts = useLayer(() => props.open);
  leaving(props);
  return (
    <Sheet open={props.open} closeOnEscape={!props.ask} closeOnBackdropPress={!props.ask} onCancel={() => { if (props.ask) props.onClose(); }} onOpenChange={({ open }) => { if (!open) props.onClose(); }} side="right" accessibilityLabel={props.title} backdropClass="bg-scrim"
      popupClass="h-full w-144 max-w-full border-l border-border bg-popover shadow-2xl">
      <Head title={props.title} note={props.note} onClose={props.onClose} />
      <Scroll class="min-h-0 flex-1" contentClass={props.contentClass ?? "gap-3.5 px-5 py-4"}>{props.children}</Scroll>
      <If when={props.footer}><View class="flex-row justify-end gap-2 border-t border-line px-5 py-3">{props.footer}</View></If>
      <Toasts />
    </Sheet>
  );
}
