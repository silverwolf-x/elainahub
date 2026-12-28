import { t } from "nsh/i18n";
import { computed, signal, View } from "nsh";
import type { Target } from "../../api";
import { Button, Card, Dialog, Field, IconButton, Label, Select, Switch, TextField } from "../../ui";
import { custom, data, opened, reroute, setReplay } from "./state";

const channelName = (id: number) => data()?.channels.find((one) => one.id === id)?.name ?? t("models.channel_n", { id });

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

/** 一个名字换到哪里：加、减、调先后。 */
export function Targets(props: { name: string }) {
  const list = () => custom(props.name)?.targets ?? [];
  const save = (next: Target[]) => void reroute(props.name, next, t("models.route_saved"));
  const swap = (a: number, b: number) => {
    const next = [...list()];
    [next[a], next[b]] = [next[b]!, next[a]!];
    save(next);
  };
  return (
    <View class="gap-2">
      <View>
        <Each of={list().map((one, at) => ({ one, at }))} key={(row) => `${row.at} ${row.one.upstream} ${row.one.model}`}>
          {(row) => (
            <View class="min-h-9 flex-row items-center gap-2 border-b border-line">
              <Label grow mono text={row().one.model} />
              <Label size="xs" tone="muted" text={channelName(row().one.upstream)} />
              <IconButton icon="up" label={t("models.move_up")} disabled={row().at === 0} onPress={() => swap(row().at, row().at - 1)} />
              <IconButton icon="down" label={t("models.move_down")} disabled={row().at === list().length - 1} onPress={() => swap(row().at, row().at + 1)} />
              <IconButton icon="trash" label={t("models.remove_target")} onPress={() => save(list().filter((_, at) => at !== row().at))} />
            </View>
          )}
        </Each>
      </View>
      <Select searchable label={t("models.add_target")} placeholder={t("models.add_target")} value={null} options={choices()} onChange={(value) => { if (value) save([...list(), target(value, props.name)]); }} />
      <View class="flex-row items-center gap-2">
        <Switch label={t("models.replay")} text={t("models.replay")} on={data()?.replay_unknown ?? true} onChange={(on) => void setReplay(on)} />
        <Label size="xs" tone="muted" wrap grow text={t("models.replay_note")} />
      </View>
    </View>
  );
}

const adding = signal(false);

function New() {
  const name = signal("");
  const first = signal<string | null>(null);
  const taken = () => !!custom(name().trim());
  const close = () => { adding.set(false); name.set(""); first.set(null); };
  const submit = () => {
    const own = name().trim();
    const picked = first();
    if (!own || taken() || !picked) return;
    void reroute(own, [target(picked, own)], t("models.added", { name: own }));
    close();
  };
  return (
    <Dialog open={adding()} onClose={close} title={t("models.new_custom")} footer={<><Button text={t("common.cancel")} onPress={close} /><Button text={t("common.add")} variant="primary" disabled={!name().trim() || taken() || !first()} onPress={submit} /></>}>
      <Field label={t("models.custom_name")} error={taken() ? t("models.exists") : null}><TextField mono label={t("models.custom_name")} value={name()} onChange={name.set} onSubmit={submit} /></Field>
      <Field label={t("models.route")} help={t("models.route_note")}><Select searchable label={t("models.route")} placeholder={t("models.add_target")} value={first()} options={choices()} onChange={first.set} /></Field>
    </Dialog>
  );
}

/** 模型页上的自定义名字列表；点一个在详情里改。 */
export function Custom() {
  return (
    <Card title={t("models.custom")} actions={<Button size="sm" icon="plus" text={t("models.new_custom")} onPress={() => adding.set(true)} />}>
      <If when={data()?.models.length} else={<Label size="xs" tone="muted" wrap text={t("models.custom_note")} />}>
        <View class="flex-row flex-wrap gap-2">
          <Each of={data()?.models ?? []} key={(one) => one.name}>{(one) => <Button size="sm" text={one().name} onPress={() => opened.set(one().name)} />}</Each>
        </View>
      </If>
      <New />
    </Card>
  );
}
