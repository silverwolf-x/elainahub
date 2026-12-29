import { computed, signal, View } from "nsh";
import { t } from "nsh/i18n";
import { Button, Confirm, Dialog, Drawer, Field, Label, Segmented, TextField } from "../../ui";
import { Form } from "./Form";
import { ACCOUNT, accountTarget, CHANNEL, channelTarget, type Setting, type Target } from "./settings";
import { accountById, byId, type Edit, save, tally } from "./state";
import { counted, staged } from "./submit";

/** ids 是打开时勾着的。开着的时候筛选结果变了也不换目标，删掉的才去掉。 */
interface Props { ids: number[]; open: boolean; onClose: () => void }
const channelsOf = (ids: number[]) => ids.flatMap((id) => byId().get(id) ?? []);
const store = (edits: Edit[]) => save(edits, t("channels.batch_saved", { what: counted(edits) }));

/** 抽屉里的一页：一组设置、改谁、攒着的改动。 */
function part<T>(settings: Setting<T>[], targets: () => Target<T>[], tab: () => string) {
  const changes = staged(settings, targets);
  return { tab, changes, size: () => targets().length, form: () => <Form settings={settings} targets={targets()} changes={changes} /> };
}
type Part = ReturnType<typeof part>;

/** 一次改多个：几页各攒各的，点应用合成一次请求。 */
function Panel(props: { open: boolean; title: string; note?: string; parts: Part[]; onClose: () => void }) {
  const at = signal(0);
  const asking = signal(false);
  const saving = signal(false);
  const parts = () => props.parts.filter((one) => one.size() > 0);
  const page = () => Math.min(at(), parts().length - 1);
  const size = () => props.parts.reduce((all, one) => all + one.changes.size(), 0);
  const edits = computed(() => props.parts.flatMap((one) => one.changes.edits()));
  const close = () => { asking.set(false); at.set(0); props.parts.forEach((one) => one.changes.clear()); props.onClose(); };
  const leave = () => { if (size()) asking.set(true); else close(); };
  const apply = async () => {
    saving.set(true);
    const done = await store(edits());
    saving.set(false);
    if (done) close();
  };
  return (
    <>
      <Drawer open={props.open} ask={size() > 0} onClose={leave} title={props.title} note={props.note ?? t("channels.batch_note")}
        footer={<><Button text={t("common.cancel")} onPress={leave} /><Button variant="primary" text={edits().length ? t("channels.apply_to", { what: counted(edits()) }) : t("channels.apply")} busy={saving()} disabled={!edits().length || props.parts.some((one) => one.changes.wrong())} onPress={() => void apply()} /></>}>
        <If when={parts().length > 1}><Segmented label={t("nav.settings")} value={String(page())} options={parts().map((one, i) => ({ value: String(i), text: one.tab() }))} onChange={(value) => at.set(Number(value))} /></If>
        <Each of={parts().slice(page(), page() + 1)}>{(one) => <View class="gap-3">{one().form()}</View>}</Each>
      </Drawer>
      <Confirm danger open={asking()} onClose={() => asking.set(false)} title={t("channels.discard")} text={t("channels.discard_text", { n: size() })} action={t("channels.discard")} onConfirm={close} />
    </>
  );
}

/** 在站点详情里打开时传 site：改的是这一个渠道的全部分组。 */
export function ChannelsDrawer(props: Props & { site?: string }) {
  const rows = computed(() => channelsOf(props.ids));
  const accounts = computed(() => rows().flatMap((row) => row.accounts.map((one) => accountTarget(row.id, one))));
  const parts = [part(CHANNEL, computed(() => rows().map(channelTarget)), () => t("channels.how")), part(ACCOUNT, accounts, () => t("channels.how_accounts", { n: accounts().length }))];
  return <Panel open={props.open && rows().length > 0} title={props.site ?? tally(rows().map((row) => row.id))} note={props.site === undefined ? undefined : t("channels.site_batch_note", { n: rows().length })} parts={parts} onClose={props.onClose} />;
}
export function AccountsDrawer(props: Props) {
  const targets = computed(() => props.ids.flatMap((id) => { const found = accountById().get(id); return found ? [accountTarget(found.channel.id, found.account)] : []; }));
  const parts = [part(ACCOUNT, targets, () => "")];
  return <Panel open={props.open && targets().length > 0} title={t("channels.accounts_n", { n: targets().length })} parts={parts} onClose={props.onClose} />;
}

/** 给几个渠道加同一条别名，各自原有的别名留着。 */
export function AliasDialog(props: Props) {
  const from = signal("");
  const to = signal("");
  const name = () => from().trim();
  const model = () => to().trim();
  const rows = () => channelsOf(props.ids).filter((one) => one.aliases[name()] !== model());
  const covered = () => rows().filter((one) => Object.hasOwn(one.aliases, name())).length;
  const ready = () => !!name() && !!model() && rows().length > 0;
  const close = () => { from.set(""); to.set(""); props.onClose(); };
  const apply = async () => { if (ready() && (await store(rows().map((one) => ({ channel: one.id, name: "aliases", value: { ...one.aliases, [name()]: model() } }))))) close(); };
  return (
    <Dialog open={props.open} onClose={close} title={t("channels.add_alias")} note={tally(props.ids)} footer={<><Button text={t("common.cancel")} onPress={close} /><Button variant="primary" text={t("common.add")} disabled={!ready()} onPress={() => void apply()} /></>}>
      <Field label={t("channels.alias_from")}><TextField mono label={t("channels.alias_from")} value={from()} onChange={from.set} onSubmit={() => void apply()} /></Field>
      <Field label={t("channels.alias_to")}><TextField mono label={t("channels.alias_to")} value={to()} onChange={to.set} onSubmit={() => void apply()} /></Field>
      <If when={covered()}>{(n) => <Label wrap tone="yellow" text={t("channels.alias_covers", { n: n() })} />}</If>
    </Dialog>
  );
}
