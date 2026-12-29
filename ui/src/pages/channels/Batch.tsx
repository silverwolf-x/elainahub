import { cleanup, computed, signal, untracked, View, windowSize } from "nsh";
import { t } from "nsh/i18n";
import type { Channel, Site } from "../../api";
import { Button, Card, Confirm, Dialog, Drawer, Field, Label, Segmented, TextField, toast } from "../../ui";
import { FormColumns } from "./Form";
import { ACCOUNT, accountTarget, CHANNEL, channelTarget, type Setting, type Target } from "./settings";
import { accountById, byId, type Edit, groupsIn, save, tally } from "./state";
import { counted, staged } from "./submit";

/** ids 是打开时勾着的。开着的时候筛选结果变了也不换目标，删掉的才去掉。 */
interface Props { ids: number[]; open: boolean; onClose: () => void }
const channelsOf = (ids: number[]) => ids.flatMap((id) => byId().get(id) ?? []);
const store = (edits: Edit[]) => save(edits, t("channels.batch_saved", { what: counted(edits) }));

/** 一页：一组设置、改谁、攒着的改动。 */
function part<T>(settings: Setting<T>[], targets: () => Target<T>[], tab: () => string) {
  const changes = staged(settings, targets);
  return { tab, changes, size: () => targets().length, form: (split: boolean) => <FormColumns settings={settings} targets={targets()} changes={changes} split={split} /> };
}
type Part = ReturnType<typeof part>;
/** 改这些渠道：渠道一页，它们的账号一页。 */
function channelParts(rows: () => Channel[], settings = CHANNEL) {
  const accounts = computed(() => rows().flatMap((row) => row.accounts.map((one) => accountTarget(row.id, one))));
  return [part(settings, computed(() => rows().map(channelTarget)), () => t("channels.how")), part(ACCOUNT, accounts, () => t("channels.how_accounts", { n: accounts().length }))];
}

/** 一次改多个：几页各攒各的，点应用合成一次请求。抽屉和站点的页都用。done 是存好以后做的事。 */
function createBatch(all: Part[], done: () => void) {
  const at = signal(0);
  const saving = signal(false);
  const parts = () => all.filter((one) => one.size() > 0);
  const page = () => Math.min(at(), parts().length - 1);
  const edits = computed(() => all.flatMap((one) => one.changes.edits()));
  const apply = async () => {
    saving.set(true);
    const ok = await store(edits());
    saving.set(false);
    if (ok) done();
  };
  return {
    size: () => all.reduce((sum, one) => sum + one.changes.size(), 0),
    clear: () => all.forEach((one) => one.changes.clear()),
    first: () => at.set(0),
    fields: (split: () => boolean) => (
      <>
        <If when={parts().length > 1}><Segmented label={t("nav.settings")} value={String(page())} options={parts().map((one, i) => ({ value: String(i), text: one.tab() }))} onChange={(value) => at.set(Number(value))} /></If>
        <Each of={parts().slice(page(), page() + 1)}>{(one) => <View>{one().form(split())}</View>}</Each>
      </>
    ),
    action: () => <Button variant="primary" text={edits().length ? t("channels.apply_to", { what: counted(edits()) }) : t("channels.apply")} busy={saving()} disabled={!edits().length || all.some((one) => one.changes.wrong())} onPress={() => void apply()} />,
  };
}

function Panel(props: { open: boolean; title: string; parts: Part[]; onClose: () => void }) {
  const asking = signal(false);
  const close = () => { asking.set(false); batch.first(); batch.clear(); props.onClose(); };
  const batch = createBatch(props.parts, close);
  const leave = () => { if (batch.size()) asking.set(true); else close(); };
  return (
    <>
      <Drawer open={props.open} ask={batch.size() > 0} onClose={leave} title={props.title} note={t("channels.batch_note")} footer={<><Button text={t("common.cancel")} onPress={leave} />{batch.action()}</>}>{batch.fields(() => false)}</Drawer>
      <Confirm danger open={asking()} onClose={() => asking.set(false)} title={t("channels.discard")} text={t("channels.discard_text", { n: batch.size() })} action={t("channels.discard")} onConfirm={close} />
    </>
  );
}

export function ChannelsDrawer(props: Props) {
  const rows = computed(() => channelsOf(props.ids));
  const parts = channelParts(rows);
  return <Panel open={props.open && rows().length > 0} title={tally(rows().map((row) => row.id))} parts={parts} onClose={props.onClose} />;
}
/** 站点的页里直接摆着的：改它的全部分组。名字和地址是每个分组自己的，不在这里。 */
export function SiteSettings(props: { site: Site }) {
  const rows = () => groupsIn(props.site.id);
  const batch = createBatch(channelParts(rows, CHANNEL.filter((one) => !one.own)), () => batch.clear());
  // 没应用就走了，说一声，不悄悄丢掉。
  cleanup(() => { const n = untracked(batch.size); if (n) toast({ text: t("channels.not_applied", { n }), tone: "red" }); });
  return (
    <Card icon="settings" title={t("channels.site_settings")} note={t("channels.batch_note")}>
      {batch.fields(() => windowSize().width >= 1180)}
      <View class="flex-row justify-end gap-2"><If when={batch.size()}><Button text={t("channels.discard")} onPress={batch.clear} /></If>{batch.action()}</View>
    </Card>
  );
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
