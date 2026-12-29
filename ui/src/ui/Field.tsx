import { t } from "nsh/i18n";
import { type InputRef, type JSX, signal, Text, View } from "nsh";
import { Button as Base, Checkbox as BaseCheckbox, Input, Switch as BaseSwitch } from "nsh/base";
import { IconButton } from "./Button";
import { Icon, type IconName } from "./Icon";
import { RING, SIZE } from "./tokens";

const BOX = "min-w-0 flex-row items-center border bg-card transition-colors duration-[120ms]";

/** 标签、控件、说明和错误。row 是左文右控件，用在设置里。 */
export function Field(props: { label: string; help?: string; error?: string | null; icon?: IconName; row?: boolean; children?: JSX.Element }) {
  const message = () => props.error || props.help;
  return (
    <View class={props.row ? "min-h-11 flex-row items-center gap-3" : "gap-1.25"}>
      <View class={props.row ? "min-w-0 flex-1 gap-0.5" : "gap-0.5"}>
        <View class="flex-row items-center gap-1.5">
          <If when={props.icon}>{(name) => <Icon name={name()} size="sm" tone="muted" />}</If>
          <Text class="text-sm font-semibold text-foreground">{props.label}</Text>
        </View>
        <If when={props.row && message()}><Text class={`text-xs ${props.error ? "text-destructive" : "text-muted-foreground"}`}>{message()}</Text></If>
      </View>
      {props.children}
      <If when={!props.row && message()}><Text class={`text-xs ${props.error ? "text-destructive" : "text-muted-foreground"}`}>{message()}</Text></If>
    </View>
  );
}

export interface TextFieldProps {
  value: string;
  onChange: (value: string) => void;
  /** 看得见的标签由外面的 Field 给，这里是读屏的名字。 */
  label: string;
  placeholder?: string;
  icon?: IconName;
  unit?: string;
  /** 等宽字，给地址和密钥。 */
  mono?: boolean;
  /** 多行。 */
  multiline?: boolean;
  /** 遮住内容，带显示按钮。 */
  secret?: boolean;
  number?: boolean;
  invalid?: boolean;
  disabled?: boolean;
  clearable?: boolean;
  onSubmit?: () => void;
  onBlur?: () => void;
  /** 拿到焦点时全选，给改名这种大多整个重打的。 */
  selectOnFocus?: boolean;
  ref?: (input: InputRef) => void;
  class?: string;
}

export function TextField(props: TextFieldProps) {
  const shown = signal(false);
  return (
    <View class={`${BOX} ${props.multiline ? `items-start ${SIZE.fieldTall}` : SIZE.field} ${props.invalid ? "border-destructive" : "border-input hover:border-edge focus-within:border-ring focus-within:ring-1 focus-within:ring-ring"} ${props.disabled ? "opacity-50" : ""} ${props.class ?? ""}`}>
      <If when={props.icon}>{(name) => <Icon name={name()} size="sm" tone="muted" />}</If>
      <Input
        ref={(input: InputRef) => props.ref?.(input)}
        value={props.value}
        selectTextOnFocus={props.selectOnFocus}
        onChange={({ value }) => props.onChange(value)}
        onSubmit={() => props.onSubmit?.()}
        onBlur={() => props.onBlur?.()}
        accessibilityLabel={props.label}
        accessibilityState={{ invalid: !!props.invalid }}
        placeholder={props.placeholder}
        multiline={props.multiline}
        masked={props.secret && !shown()}
        readonly={props.disabled}
        keyboardType={props.number ? "decimal-pad" : "default"}
        class={`min-w-0 flex-1 text-sm text-foreground placeholder:text-muted-foreground ${props.mono || props.secret ? "font-mono" : ""} ${props.multiline ? "self-stretch" : "h-full"}`}
      />
      <If when={props.unit}><Text class="text-xs text-muted-foreground">{props.unit}</Text></If>
      <If when={props.clearable && props.value}><IconButton icon="close" label={t("ui.clear")} onPress={() => props.onChange("")} /></If>
      <If when={props.secret}>
        <IconButton icon={shown() ? "eyeoff" : "eye"} label={shown() ? t("ui.hide") : t("ui.show")} onPress={() => shown.update((on) => !on)} />
      </If>
    </View>
  );
}

/** 搜索框：放大镜、清空。 */
export function SearchField(props: { value: string; onChange: (value: string) => void; placeholder?: string; label?: string; class?: string }) {
  return <TextField value={props.value} onChange={props.onChange} label={props.label ?? t("common.search")} placeholder={props.placeholder ?? t("common.search")} icon="search" clearable class={props.class} />;
}

/** 立刻生效的开关。text 是右边的字；没有就要给 label。 */
export function Switch(props: { on: boolean; onChange: (on: boolean) => void; label: string; text?: string; disabled?: boolean }) {
  return (
    <BaseSwitch checked={props.on} disabled={props.disabled} accessibilityLabel={props.label} onChange={({ checked }) => props.onChange(checked)}
      class={`shrink-0 flex-row items-center gap-2 rounded-lg disabled:opacity-50 ${RING}`}
      trackClass="h-4.5 w-7.5 rounded-full bg-edge p-0.5 transition-colors duration-[120ms] checked:bg-switch-on"
      thumbClass="size-3.5 rounded-full bg-primary-foreground transition-transform duration-[120ms] checked:translate-x-3">
      <If when={props.text}><Text class="text-sm text-foreground">{props.text}</Text></If>
    </BaseSwitch>
  );
}

/** 勾选。some 是只选了一部分。 */
export function Checkbox(props: { on: boolean; some?: boolean; onChange: (on: boolean) => void; label: string; text?: string; disabled?: boolean; focusable?: boolean }) {
  return (
    <BaseCheckbox checked={props.on} indeterminate={props.some} disabled={props.disabled} focusable={props.focusable} accessibilityLabel={props.label} onChange={({ checked }) => props.onChange(checked)}
      class={`shrink-0 flex-row items-center gap-2 rounded-sm disabled:opacity-50 ${RING}`}
      indicatorClass="size-4 items-center justify-center rounded-sm border-[1.5px] border-edge bg-card transition-colors duration-[120ms] checked:border-primary checked:bg-primary indeterminate:border-primary indeterminate:bg-primary"
      indicator={<If when={props.some} else={<If when={props.on}><Icon name="check" size="xs" tone="inverse" /></If>}><View class="h-0.5 w-2 bg-primary-foreground" /></If>}>
      <If when={props.text}><Text class="text-sm text-foreground">{props.text}</Text></If>
    </BaseCheckbox>
  );
}

export { Base as PressArea };
