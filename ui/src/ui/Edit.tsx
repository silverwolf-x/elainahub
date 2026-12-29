import { t } from "nsh/i18n";
import { signal } from "nsh";
import { TextField } from "./Field";
import { toast } from "./Toast";

/** 改完就存的输入框：按回车或离开时存，没有变就不存。onType 是每打一个字说一声。 */
export function EditField(props: { value: string; onSave: (value: string) => void; onType?: (value: string) => void; label: string; placeholder?: string; unit?: string; number?: boolean; mono?: boolean; required?: boolean; class?: string }) {
  const draft = signal<string | null>(null);
  const commit = () => {
    const now = draft()?.trim();
    draft.set(null);
    if (now === undefined || now === props.value) return;
    if (props.number && !/^\d{1,5}$/.test(now)) toast({ text: t("ui.need_int", { name: props.label, value: props.value }), tone: "red" });
    else if (props.required && !now) toast({ text: t("ui.required", { name: props.label }), tone: "red" });
    else props.onSave(now);
  };
  return <TextField label={props.label} value={draft() ?? props.value} onChange={(value) => { draft.set(value); props.onType?.(value); }} onSubmit={commit} onBlur={commit} placeholder={props.placeholder} unit={props.unit} number={props.number} mono={props.mono} class={props.class} />;
}
