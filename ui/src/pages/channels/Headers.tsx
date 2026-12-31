import { t } from "nsh/i18n";
import { signal, View } from "nsh";
import { type Account, type Channel, pointer } from "../../api";
import { Button, IconButton, Label, Section, TextField } from "../../ui";
import { write } from "./state";

/** 账号的请求头覆盖。网关给的值是遮住的，没改的原样交回去，网关换回原值。 */
export function Headers(props: { channel: Channel; account: Account }) {
  /** 改了还没存的值，按账号和头名。 */
  const drafts = signal<Record<string, string>>({});
  const name = signal("");
  const value = signal("");
  const rows = () => Object.keys(props.account.headers);
  const key = (header: string) => `${props.account.id} ${header}`;
  const shown = (header: string) => drafts()[key(header)] ?? props.account.headers[header] ?? "";
  const changed = (header: string) => shown(header) !== (props.account.headers[header] ?? "");
  const forget = (header: string) => drafts.update(({ [key(header)]: _, ...rest }) => rest);
  const put = (next: Record<string, string>, text: string) =>
    write({ [pointer("upstream", String(props.channel.id), "account", String(props.account.id), "headers")]: Object.keys(next).length ? next : null }, text);
  const without = (header: string) => Object.fromEntries(Object.entries(props.account.headers).filter(([one]) => one.toLowerCase() !== header.toLowerCase()));
  const store = async (header: string) => {
    if (!changed(header) || !shown(header).trim()) return;
    if (await put({ ...props.account.headers, [header]: shown(header).trim() }, t("channels.header_saved", { name: header }))) forget(header);
  };
  const drop = async (header: string) => { if (await put(without(header), t("channels.header_removed", { name: header }))) forget(header); };
  const add = async () => {
    const header = name().trim();
    if (!header || !value().trim()) return;
    if (await put({ ...without(header), [header]: value().trim() }, t("channels.header_saved", { name: header }))) { name.set(""); value.set(""); }
  };
  return (
    <Section title={t("channels.headers")}>
      <Label size="xs" tone="muted" wrap text={t("channels.headers_note")} />
      <Each of={rows()} key={(one) => one}>
        {(header) => (
          <View class="flex-row items-center gap-2">
            <View class="w-32 shrink-0"><Label mono size="xs" text={header()} tip={header()} /></View>
            <TextField mono selectOnFocus class="min-w-0 flex-1" label={header()} value={shown(header())} onChange={(next) => drafts.update((now) => ({ ...now, [key(header())]: next }))} onSubmit={() => void store(header())} />
            <If when={changed(header())}><Button size="sm" text={t("common.save")} disabled={!shown(header()).trim()} onPress={() => void store(header())} /></If>
            <IconButton icon="trash" label={t("channels.header_remove", { name: header() })} onPress={() => void drop(header())} />
          </View>
        )}
      </Each>
      <View class="flex-row items-center gap-2">
        <TextField mono class="w-32 shrink-0" label={t("channels.header_name")} placeholder={t("channels.header_name")} value={name()} onChange={name.set} onSubmit={add} />
        <TextField secret class="min-w-0 flex-1" label={t("channels.header_value")} placeholder={t("channels.header_value")} value={value()} onChange={value.set} onSubmit={add} />
        <Button size="sm" text={t("common.add")} disabled={!name().trim() || !value().trim()} onPress={add} />
      </View>
    </Section>
  );
}
