import { t } from "nsh/i18n";
import { computed, signal, View } from "nsh";
import type { Target } from "../../api";
import { Button, createDrop, Dialog, DropLine, Field, Grip, IconButton, Label, move, Select, TextField } from "../../ui";
import { custom, data, reroute } from "./state";

export const channelName = (id: number) => data()?.channels.find((one) => one.id === id)?.name ?? t("common.deleted_channel");

/** 能当目标的渠道和模型。value 是“渠道编号 模型名”，模型名空着是同名。时间 O(模型数)。 */
const choices = computed(() => {
  const found = new Map<number, string[]>((data()?.channels ?? []).map((one) => [one.id, [""]]));
  for (const name of data()?.names ?? []) for (const member of name.members) found.get(member.channel_id)?.push(member.model);
  for (const loose of data()?.unnamed ?? []) for (const id of loose.channel_ids) found.get(id)?.push(loose.model);
  return [...found].flatMap(([id, models]) => models.map((model) => ({ value: `${id} ${model}`, text: `${channelName(id)} · ${model || t("models.same_name")}`, group: channelName(id) })));
});
function target(value: string, name: string): Target {
  const at = value.indexOf(" ");
  return { upstream: Number(value.slice(0, at)), model: value.slice(at + 1) || name };
}

/** 一个名字换到哪里：加、减、拖动换先后。 */
export function Targets(props: { name: string }) {
  const list = () => custom(props.name)?.targets ?? [];
  const save = (next: Target[]) => void reroute(props.name, next, t("models.route_saved", { name: props.name }));
  const order = () => list().map((_, at) => at);
  const drop = createDrop((from, to, after) => { const old = list(); save(move(order(), [Number(from)], Number(to), after).map((at) => old[at]!)); });
  return (
    <View class="gap-2">
      <View>
        <Each of={list().map((one, at) => ({ one, at }))} key={(row) => `${row.at} ${row.one.upstream} ${row.one.model}`}>
          {(row) => (
            <View class="group min-h-9 flex-row items-center gap-2 border-b border-line" onDragOver={(e) => drop.over(row().at, e)} onDragLeave={() => drop.leave(row().at)} onDrop={(e) => drop.drop(row().at, e)}>
              <If when={list().length > 1}><Grip value={row().at} label={t("models.drag")} preview={row().one.model} /></If>
              <Label grow mono text={row().one.model} />
              <Label size="xs" tone="muted" text={channelName(row().one.upstream)} />
              <IconButton icon="trash" label={t("models.remove_target")} onPress={() => save(list().filter((_, at) => at !== row().at))} />
              <DropLine at={drop.mark(() => row().at)()} />
            </View>
          )}
        </Each>
      </View>
      <Select searchable label={t("models.add_target")} placeholder={t("models.add_target")} value={null} options={choices()} onChange={(value) => { if (value) save([...list(), target(value, props.name)]); }} />
    </View>
  );
}

/** 正在起名字。 */
export const naming = signal(false);

export function New() {
  const name = signal("");
  const first = signal<string | null>(null);
  const taken = () => !!custom(name().trim());
  const close = () => { naming.set(false); name.set(""); first.set(null); };
  const submit = () => {
    const own = name().trim();
    const picked = first();
    if (!own || taken() || !picked) return;
    void reroute(own, [target(picked, own)], t("models.added", { name: own }));
    close();
  };
  return (
    <Dialog open={naming()} onClose={close} title={t("models.new_custom")} footer={<><Button text={t("common.cancel")} onPress={close} /><Button text={t("common.add")} variant="primary" disabled={!name().trim() || taken() || !first()} onPress={submit} /></>}>
      <Field label={t("models.custom_name")} error={taken() ? t("models.exists") : null}><TextField mono label={t("models.custom_name")} value={name()} onChange={name.set} onSubmit={submit} /></Field>
      <Field label={t("models.route")} help={t("models.route_note")}><Select searchable label={t("models.route")} placeholder={t("models.add_target")} value={first()} options={choices()} onChange={first.set} /></Field>
    </Dialog>
  );
}
