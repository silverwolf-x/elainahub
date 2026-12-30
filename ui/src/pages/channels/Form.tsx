import { View, windowSize } from "nsh";
import { t } from "nsh/i18n";
import { EditField, Field, IconButton, Segmented, Select, Switch } from "../../ui";
import { Pick, timeoutLabel, timeouts, UINT_MAX } from "../settings/Row";
import { common, type Control, fitting, problem, type Setting, type Target } from "./settings";
import type { Changes } from "./submit";

interface Props<T> { targets: Target<T>[]; changes: Changes }

/** 一组设置，一项一行。排几列由外面定。 */
export function Form<T>(props: Props<T> & { settings: Setting<T>[] }) {
  const shown = () => props.settings.filter((one) => (one.own ? props.targets.length === 1 : fitting(one, props.targets).length > 0));
  return <Each of={shown()} key={(one) => one.name}>{(one) => <Line setting={one()} targets={props.targets} changes={props.changes} />}</Each>;
}
/** 同一组设置，split 时分两列。 */
export function FormColumns<T>(props: Props<T> & { settings: Setting<T>[]; split: boolean }) {
  const half = Math.ceil(props.settings.length / 2);
  return (
    <View class={props.split ? "flex-row gap-10" : "gap-3"}>
      <Each of={[props.settings.slice(0, half), props.settings.slice(half)]}>{(settings) => <View class={props.split ? "min-w-0 flex-1 gap-3" : "gap-3"}><Form settings={settings()} targets={props.targets} changes={props.changes} /></View>}</Each>
    </View>
  );
}

function Line<T>(props: Props<T> & { setting: Setting<T> }) {
  // 定义是写死的，一行只对一项。
  const { name, label, help, control } = props.setting;
  const changed = () => props.changes.has(name);
  const fits = () => fitting(props.setting, props.targets);
  const same = () => common(props.setting, props.targets);
  const mixed = () => same() === undefined;
  const value = () => (changed() ? props.changes.get(name) : same());
  const text = () => String(value() ?? "");
  const set = (next: unknown, done = true) => props.changes.set(name, next, done);
  const note = () => [help?.(), fits().length < props.targets.length && t("channels.fits", { n: fits().length, total: props.targets.length })].filter(Boolean).join(" ");
  const hint = (usual?: string) => (mixed() && !changed() ? t("channels.mixed") : usual);
  const wide = () => (windowSize().width < 760 ? "w-44" : "w-60");

  const input = (one: Control<T>) => {
    switch (one.kind) {
      case "switch":
        return (
          <If when={mixed()} else={<Switch label={label()} on={value() === true} onChange={set} />}>
            <Segmented label={label()} value={text()} options={[{ value: "true", text: t("common.enable") }, { value: "false", text: t("common.disable") }]} onChange={(next) => set(next === "true")} />
          </If>
        );
      case "select": {
        const choices = () => one.choices(fits().map((target) => props.setting.read(target.row)));
        return <Select class="w-40" label={label()} placeholder={hint()} value={value() === undefined ? null : String(value())} options={choices().map((choice) => ({ value: String(choice.value), text: choice.text }))} onChange={(next) => { const found = choices().find((choice) => String(choice.value) === next); if (found) set(found.value); }} />;
      }
      case "timeout":
        return <Pick label={label()} value={value() as number | null | undefined} options={timeouts[one.key]} unit={timeoutLabel} max={UINT_MAX} onFollow={() => set(null)} onPick={set} />;
      case "number": {
        const put = (next: string, done: boolean) => set(/^\d+$/.test(next.trim()) ? Number(next) : next.trim(), done);
        return <EditField number class="w-28" label={label()} unit={one.unit?.()} placeholder={hint()} value={text()} onType={(next) => put(next, false)} onSave={(next) => put(next, true)} />;
      }
      case "text":
        return (
          <>
            <If when={mixed() && !changed()}><IconButton icon="close" label={t("ui.clear_of", { name: label() })} onPress={() => set("")} /></If>
            <EditField class={wide()} mono={one.mono} required={one.required} label={label()} placeholder={hint(fits()[0] && one.placeholder?.(fits()[0].row))} value={text()} onType={(next) => set(next.trim(), false)} onSave={(next) => set(next)} />
          </>
        );
    }
  };
  return (
    <Field row icon={changed() ? "edit" : undefined} label={label()} help={note()} error={changed() ? problem(props.setting, value()) : null}>
      <If when={changed()}><IconButton icon="undo" label={t("channels.restore", { name: label() })} onPress={() => props.changes.drop(name)} /></If>
      {input(control)}
    </Field>
  );
}
