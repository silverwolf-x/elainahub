import { t } from "nsh/i18n";
import { cleanup, Clipboard, signal, Text, type ViewRef } from "nsh";
import { Button as Base } from "nsh/base";
import { Icon, type IconName } from "./Icon";
import { tip } from "./Tip";
import { why } from "../api";
import { pressed } from "./opener";
import { toast } from "./Toast";
import { PRESS, RING, SIZE, type Tone } from "./tokens";

export type ButtonVariant = "secondary" | "primary" | "danger" | "ghost";
export type ButtonSize = "sm" | "md";

const LOOK: Record<ButtonVariant, { box: string; text: string; tone: Tone }> = {
  secondary: { box: "border-border bg-card hover:border-edge hover:bg-accent active:bg-muted expanded:bg-accent", text: "text-foreground", tone: "default" },
  primary: { box: "border-primary bg-primary hover:border-primary-hover hover:bg-primary-hover", text: "font-semibold text-primary-foreground", tone: "inverse" },
  danger: { box: "border-border bg-card hover:border-destructive hover:bg-destructive-soft", text: "text-destructive", tone: "red" },
  ghost: { box: "border-transparent hover:bg-accent active:bg-muted expanded:bg-accent", text: "text-muted-foreground", tone: "muted" },
};
const FRAME = `shrink-0 flex-row items-center justify-center border disabled:opacity-50 ${PRESS} ${RING}`;

export interface ButtonProps {
  text: string;
  /** 读屏的名字，不给就念 text。 */
  label?: string;
  icon?: IconName;
  /** 右边的小箭头，表示会展开。 */
  chevron?: boolean;
  variant?: ButtonVariant;
  size?: ButtonSize;
  disabled?: boolean;
  /** 正在做：转圈，不能再按。 */
  busy?: boolean;
  tip?: string;
  /** 只放版面用的类：宽度、伸缩、外边距。 */
  class?: string;
  onPress?: () => void;
}

export function Button(props: ButtonProps) {
  const look = () => LOOK[props.variant ?? "secondary"];
  const small = () => props.size === "sm";
  let me: ViewRef | undefined;
  cleanup(() => { me = undefined; });
  return (
    <Base
      ref={(ref: ViewRef) => (me = ref)}
      disabled={props.disabled || props.busy}
      busy={props.busy}
      accessibilityLabel={props.label ?? props.text}
      tooltip={tip(props.tip)}
      onPress={() => pressed(() => me, props.onPress)}
      class={`${FRAME} ${small() ? SIZE.buttonSmall : SIZE.button} ${look().box} ${props.class ?? ""}`}
    >
      <If when={props.busy ? "spin" as const : props.icon}>{(name) => <Icon name={name()} size={small() ? "sm" : "md"} tone={look().tone} />}</If>
      <Text class={`${small() ? "text-xs" : "text-sm"} ${look().text}`}>{props.text}</Text>
      <If when={props.chevron}><Icon name="down" size="xs" tone="muted" /></If>
    </Base>
  );
}

export interface IconButtonProps {
  expanded?: boolean;
  tip?: string;
  /** 画得小，按得到的地方往外多出多少。 */
  hitSlop?: number;
  onRef?: (view: ViewRef) => void;
  icon: IconName;
  /** 读屏的名字，也是悬停提示。 */
  label: string;
  variant?: ButtonVariant;
  size?: ButtonSize;
  tone?: Tone;
  disabled?: boolean;
  busy?: boolean;
  onPress?: () => void;
}

/** 只有图标的方按钮。 */
export function IconButton(props: IconButtonProps) {
  const look = () => LOOK[props.variant ?? "ghost"];
  let me: ViewRef | undefined;
  cleanup(() => { me = undefined; });
  return (
    <Base
      ref={(ref: ViewRef) => { me = ref; props.onRef?.(ref); }}
      disabled={props.disabled || props.busy}
      busy={props.busy}
      accessibilityLabel={props.label}
      expanded={props.expanded}
      hitSlop={props.hitSlop}
      tooltip={tip(props.tip ?? props.label)}
      onPress={() => pressed(() => me, props.onPress)}
      class={`${FRAME} ${props.size === "md" ? SIZE.iconButton : SIZE.iconButtonSmall} ${look().box}`}
    >
      <Icon name={props.busy ? "spin" : props.icon} tone={props.tone ?? look().tone} />
    </Base>
  );
}

/** 把文字放进剪贴板，成不成都说一声。 */
export async function copyText(text: string) {
  try {
    if ((await Clipboard.writeText(text)) === "failed") throw new Error(t("ui.refused"));
    return true;
  } catch (error) {
    toast({ text: t("ui.copy_failed", { why: why(error) }), tone: "red" });
    return false;
  }
}

/** 复制按钮，成功后图标变成对勾一会儿。text 可以是函数，按下时才取。 */
export function CopyButton(props: { text: string | (() => string | Promise<string>); label?: string; icon?: IconName; size?: ButtonSize }) {
  const done = signal(false);
  const press = async () => {
    const given = props.text;
    let text: string;
    try {
      text = typeof given === "string" ? given : await given();
    } catch (error) {
      toast({ text: t("ui.copy_failed", { why: why(error) }), tone: "red" });
      return;
    }
    if (!(await copyText(text))) return;
    done.set(true);
    setTimeout(() => done.set(false), 1500);
  };
  return <IconButton icon={done() ? "check" : props.icon ?? "copy"} tone={done() ? "green" : undefined} label={done() ? t("ui.copied") : props.label ?? t("common.copy")} size={props.size} onPress={press} />;
}
