import { type JSX, Scroll, Text, View } from "nsh";
import { Dialog as BaseDialog, Menu as BaseMenu, MenuItem as BaseItem, MenuSeparator as BaseSeparator, Popover as BasePopover, Sheet } from "nsh/base";
import { Button, IconButton, type ButtonProps } from "./Button";
import { Icon, type IconName } from "./Icon";
import { useLayer } from "./Toast";
import { OPTION, POPUP, POPUP_END, POPUP_START } from "./tokens";

/** 菜单。trigger 给一个 Button 或 IconButton。 */
export function Menu(props: { trigger: JSX.Element; children?: JSX.Element }) {
  return (
    <BaseMenu trigger={props.trigger} offset={5} align="end" popupClass={`min-w-44 p-1 ${POPUP}`} popupStartingClass={POPUP_START} popupEndingClass={POPUP_END} backdropClass="bg-scrim">
      {props.children}
    </BaseMenu>
  );
}
export function MenuItem(props: { text: string; icon?: IconName; danger?: boolean; checked?: boolean; keepOpen?: boolean; disabled?: boolean; onSelect: () => void }) {
  return (
    <BaseItem onSelect={() => props.onSelect()} disabled={props.disabled} destructive={props.danger} checked={props.checked} closeOnSelect={!props.keepOpen} class={OPTION}>
      <If when={props.icon}>{(name) => <Icon name={name()} tone={props.danger ? "red" : "muted"} />}</If>
      <Text class={`flex-1 text-sm ${props.danger ? "text-destructive" : "text-popover-foreground"}`}>{props.text}</Text>
      <If when={props.checked}><Icon name="check" tone="brand" /></If>
    </BaseItem>
  );
}
export const MenuSeparator = () => <BaseSeparator class="my-1 h-px bg-line" />;

/** 点开的小块内容。 */
export function Popover(props: { trigger: JSX.Element; open?: boolean; onOpenChange?: (open: boolean) => void; label: string; children?: JSX.Element }) {
  return (
    <BasePopover trigger={props.trigger} open={props.open} onOpenChange={({ open }) => props.onOpenChange?.(open)} accessibilityLabel={props.label} offset={5} margin={8} align="end"
      popupClass={`max-w-96 gap-3 p-4 ${POPUP}`} popupStartingClass={POPUP_START} popupEndingClass={POPUP_END}>
      {props.children}
    </BasePopover>
  );
}

function Head(props: { title: string; note?: string; onClose: () => void }) {
  return (
    <View class="min-h-13 flex-row items-center gap-2 border-b border-line py-2 pl-5 pr-3">
      <Text role="header" accessibilityLevel={2} class="truncate min-w-0 shrink text-base font-semibold text-popover-foreground">{props.title}</Text>
      <Text class="truncate min-w-0 flex-1 text-xs text-muted-foreground">{props.note ?? ""}</Text>
      <IconButton icon="close" label="关闭" size="md" onPress={props.onClose} />
    </View>
  );
}

interface PanelProps { open: boolean; onClose: () => void; title: string; note?: string; footer?: JSX.Element; children?: JSX.Element }

/** 对话框。footer 放按钮，靠右，主按钮在最后。 */
export function Dialog(props: PanelProps) {
  const Toasts = useLayer(() => props.open);
  return (
    <BaseDialog open={props.open} onOpenChange={({ open }) => { if (!open) props.onClose(); }} accessibilityLabel={props.title} backdropClass="bg-scrim"
      class="m-auto max-h-[90%] w-130 max-w-[94%] overflow-hidden rounded-xl border border-border bg-popover shadow-2xl">
      <Head title={props.title} note={props.note} onClose={props.onClose} />
      <Scroll class="min-h-0 shrink" contentClass="gap-3.5 px-5 py-4">{props.children}</Scroll>
      <If when={props.footer}><View class="flex-row justify-end gap-2 border-t border-line px-5 py-3">{props.footer}</View></If>
      <Toasts />
    </BaseDialog>
  );
}

/** 先问一句。只用在不能撤销的事上，能撤销的直接做并给撤销。 */
export function Confirm(props: { open: boolean; onClose: () => void; title: string; text: string; action: string; danger?: boolean; busy?: boolean; onConfirm: () => void }) {
  const variant = (): ButtonProps["variant"] => (props.danger ? "danger" : "primary");
  return (
    <Dialog open={props.open} onClose={props.onClose} title={props.title}
      footer={<><Button text="取消" onPress={props.onClose} /><Button text={props.action} variant={variant()} busy={props.busy} onPress={props.onConfirm} /></>}>
      <Text class="text-sm text-popover-foreground">{props.text}</Text>
    </Dialog>
  );
}

/** 右边滑出的抽屉，看一条的详情。窄屏占满。 */
export function Drawer(props: PanelProps) {
  const Toasts = useLayer(() => props.open);
  return (
    <Sheet open={props.open} onOpenChange={({ open }) => { if (!open) props.onClose(); }} side="right" accessibilityLabel={props.title} backdropClass="bg-scrim"
      popupClass="h-full w-144 max-w-full border-l border-border bg-popover shadow-2xl">
      <Head title={props.title} note={props.note} onClose={props.onClose} />
      <Scroll class="min-h-0 flex-1" contentClass="gap-3.5 px-5 py-4">{props.children}</Scroll>
      <If when={props.footer}><View class="flex-row justify-end gap-2 border-t border-line px-5 py-3">{props.footer}</View></If>
      <Toasts />
    </Sheet>
  );
}
