import { type JSX, View, windowSize } from "nsh";
import { EditField, Label, Segmented, Select, Switch } from "../../ui";
import { put } from "./api";

/** 一行设置：左边名字和一句说明，右边控件。 */
export function Row(props: { title: string; note?: string; tone?: "muted" | "red" | "yellow"; children?: JSX.Element }) {
  return (
    <View class="min-h-13 flex-row flex-wrap items-center gap-x-3 gap-y-1.5 border-t border-line px-4 py-2">
      <View class="min-w-40 flex-1 gap-0.5">
        <Label strong text={props.title} />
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

/** 数字下拉。现在的值不在选项里时也列出来。 */
export function Pick(props: { value: number; options: number[]; unit: (n: number) => string; label: string; onPick: (n: number) => void }) {
  const options = () => [...new Set([...props.options, props.value])].sort((a, b) => a - b).map((n) => ({ value: String(n), text: props.unit(n) }));
  return <Select class="w-32" label={props.label} value={String(props.value)} options={options()} onChange={(value) => { if (value) props.onPick(Number(value)); }} />;
}
export const Amounts = (props: Item<number> & { options: number[]; unit: (n: number) => string }) => (
  <Row title={props.title} note={props.note}><Pick label={props.title} value={props.value} options={props.options} unit={props.unit} onPick={(n) => void put(props.path, n, props.value, props.title)} /></Row>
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
