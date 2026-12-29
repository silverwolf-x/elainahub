import { type JSX, signal, View, windowSize } from "nsh";
import { t } from "nsh/i18n";
import { Button, Dialog, EditField, Field, Label, Segmented, Select, Switch, TextField } from "../../ui";
import { put } from "./api";

/** 一行设置：左边名字和一句说明，右边控件。 */
export function Row(props: { title: string; note?: string; tone?: "muted" | "red" | "yellow"; children?: JSX.Element }) {
  return (
    <View class="min-h-13 flex-row flex-wrap items-center gap-x-3 gap-y-1.5 border-t border-line px-4 py-2">
      <View class="min-w-40 flex-1 gap-0.5">
        <Label strong wrap text={props.title} />
        <If when={props.note}><Label size="xs" wrap tone={props.tone ?? "muted"} text={props.note ?? ""} /></If>
      </View>
      {props.children}
    </View>
  );
}

/** path 是配置文件里的位置，改了就存。 */
interface Item<T> { path: string; value: T; title: string; note?: string }

export const Flag = (props: Item<boolean>) => (
  <Row title={props.title} note={props.note}><Switch label={props.title} on={props.value} onChange={(on) => void put(props.path, on, !on, props.title)} /></Row>
);

export const UINT_MAX = 4294967295;
export const timeouts = { first_timeout: [0, 60, 120, 300, 600], stream_timeout: [0, 60, 180, 300, 600] };
export const timeoutLabel = (n: number) => n ? t("settings.seconds", { n }) : t("settings.turned_off");

interface AmountOptions { options: number[]; unit: (n: number) => string; max?: number }

/** 有序档位插入当前值，时间和空间 O(档位数)。未指定 max 的存储设置只选档位。 */
export function Pick(props: AmountOptions & { value: number | null | undefined; label: string; onPick: (n: number) => void; onFollow?: () => void }) {
  const draft = signal<string | null>(null);
  const options = () => {
    const values = [...props.options];
    const now = props.value;
    if (typeof now === "number" && !values.includes(now)) {
      const index = values.findIndex((n) => n > now);
      values.splice(index < 0 ? values.length : index, 0, now);
    }
    const items = values.map((n) => ({ value: String(n), text: props.unit(n) }));
    if (props.onFollow) items.unshift({ value: "global", text: t("channels.follow_global") });
    if (props.max !== undefined) items.push({ value: "custom", text: t("ui.custom") });
    return items;
  };
  const choose = (next: string | null) => {
    if (next === "custom") draft.set(String(props.value ?? ""));
    else if (next === "global") props.onFollow?.();
    else if (next !== null) props.onPick(Number(next));
  };
  const raw = () => draft()?.trim() ?? "";
  const valid = () => /^\d+$/.test(raw()) && Number(raw()) <= props.max!;
  const close = () => draft.set(null);
  const apply = () => {
    if (!valid()) return;
    const n = Number(raw());
    close();
    if (n !== props.value) props.onPick(n);
  };
  return (
    <>
      <Select class={props.max === undefined ? "w-32" : "w-40"} label={props.label} placeholder={t("channels.mixed")} value={props.value === undefined ? null : props.value === null ? "global" : String(props.value)} options={options()} onChange={choose} />
      <If when={draft() !== null}>
        <Dialog open onClose={close} title={props.label} footer={<><Button text={t("common.cancel")} onPress={close} /><Button variant="primary" text={t("ui.apply")} disabled={!valid()} onPress={apply} /></>}>
          <Field label={t("ui.custom")} help={valid() ? props.unit(Number(raw())) : t("channels.need_number", { max: props.max! })} error={!raw() || valid() ? null : t("channels.need_number", { max: props.max! })}>
            <TextField number selectOnFocus label={props.label} value={draft() ?? ""} onChange={(next) => draft.set(next)} invalid={!!raw() && !valid()} onSubmit={apply} />
          </Field>
        </Dialog>
      </If>
    </>
  );
}

export const Amounts = (props: Item<number> & AmountOptions) => (
  <Row title={props.title} note={props.note}><Pick label={props.title} value={props.value} options={props.options} unit={props.unit} max={props.max ?? UINT_MAX} onPick={(n) => void put(props.path, n, props.value, props.title)} /></Row>
);

export const Either = <T extends string>(props: Item<T> & { options: { value: T; text: string }[] }) => (
  <Row title={props.title} note={props.note}><Segmented label={props.title} value={props.value} options={props.options} onChange={(value) => void put(props.path, value, props.value, props.title)} /></Row>
);

/** 多个以逗号分隔。 */
export const Names = (props: Item<string[]> & { placeholder?: string }) => (
  <Row title={props.title} note={props.note}><Typed label={props.title} placeholder={props.placeholder} value={props.value.join(", ")} onSave={(text) => put(props.path, text.split(/[,，\s]+/).filter(Boolean), props.value, props.title)} /></Row>
);
export const Typed = (props: { label: string; value: string; placeholder?: string; onSave: (value: string) => unknown }) => (
  <EditField mono class={windowSize().width < 760 ? "w-48" : "w-72"} label={props.label} placeholder={props.placeholder} value={props.value} onSave={(value) => void props.onSave(value)} />
);
