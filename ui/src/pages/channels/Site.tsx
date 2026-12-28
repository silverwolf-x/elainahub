import { t } from "nsh/i18n";
import { signal, View } from "nsh";
import { importSite, listSites, lookSite, say, type Site, type SiteGroup, type SiteLogin, type Skipped, type Synced, syncSite } from "../../api";
import { Button, Card, Checkbox, complain, Field, Label, TextField, toast } from "../../ui";
import { busy, load, run } from "./state";

const KIND = { new_api: "new-api", sub2api: "sub2api" };
const skippedText = (list: Skipped[]) => list.map((one) => `${one.group}: ${say(one.why)}`).join("; ");
const changed = (got: Synced) => [
  got.disabled.length && t("channels.site_disabled", { names: got.disabled.join(", ") }),
  got.new.length && t("channels.site_new", { names: got.new.join(", ") }),
  got.rekeyed.length && t("channels.site_rekeyed", { names: got.rekeyed.join(", ") }),
  got.deleted_here.length && t("channels.site_deleted_here", { names: got.deleted_here.join(", ") }),
  got.skipped.length && t("channels.site_skipped", { why: skippedText(got.skipped) }),
].filter(Boolean).join("\n") || t("channels.site_same");

export function SiteImport() {
  const url = signal("");
  const user = signal("");
  const secret = signal("");
  const userId = signal("");
  const found = signal<SiteGroup[] | null>(null);
  const picked = signal<ReadonlySet<string>>(new Set<string>());
  const sites = signal<Site[]>([]);
  const results = signal<Record<number, string>>({});
  const skipped = signal("");
  const reload = () => listSites().then((got) => sites.set(got.items), complain);
  void reload();
  const login = (): SiteLogin => ({ base_url: url().trim(), user: user().trim(), secret: secret().trim(), user_id: Number(userId()) || undefined });
  /** 填的东西一改，列出来的就不算数了。 */
  const edit = (field: { set: (value: string) => void }) => (value: string) => { field.set(value); found.set(null); };
  const look = () => run("siteLook", async () => {
    const got = await lookSite(login());
    picked.set(new Set(got.groups.map((one) => one.name)));
    found.set(got.groups);
  });
  const flip = (name: string, on: boolean) => picked.update((all) => { const next = new Set(all); if (on) next.add(name); else next.delete(name); return next; });
  const bring = () => run("siteImport", async () => {
    const got = await importSite(login(), [...picked()]);
    skipped.set(got.skipped.length ? t("channels.site_skipped", { why: skippedText(got.skipped) }) : "");
    found.set(null);
    secret.set("");
    await Promise.all([load(), reload()]);
    toast(t("channels.site_imported", { n: Object.keys(got.channels).length }));
  });
  const sync = (id: number) => run(`site${id}`, async () => {
    const got = await syncSite(id);
    results.update((all) => ({ ...all, [id]: changed(got) }));
    await Promise.all([load(), reload()]);
  });
  return (
    <View class="gap-3">
      <Card title={t("channels.site_tile")} icon="import">
        <Field label={t("channels.url")}><TextField mono clearable label={t("channels.url")} placeholder="api.example.com" value={url()} onChange={edit(url)} /></Field>
        <Field label={t("channels.site_user")} help={t("channels.site_user_help")}><TextField label={t("channels.site_user")} value={user()} onChange={edit(user)} /></Field>
        <Field label={t("channels.site_secret")}><TextField secret label={t("channels.site_secret")} value={secret()} onChange={edit(secret)} /></Field>
        <Field label={t("channels.site_user_id")} help={t("channels.site_user_id_help")}><TextField label={t("channels.site_user_id")} value={userId()} onChange={edit(userId)} /></Field>
        <View class="flex-row justify-end"><Button text={t("channels.site_list")} icon="search" busy={busy().siteLook} disabled={!url().trim() || !secret().trim()} onPress={look} /></View>
        <If when={found()}>{(groups) => (
          <View class="gap-2">
            <Each of={groups()} key={(one) => one.name}>{(one) => (
              <View class="gap-0.5">
                <View class="flex-row items-center gap-2">
                  <Checkbox label={one().name} text={one().name} on={picked().has(one().name)} onChange={(on) => flip(one().name, on)} />
                  <Label size="xs" tone="muted" grow text={[one().ratio == null ? t("channels.site_no_ratio") : `×${one().ratio}`, t("channels.site_keys_n", { n: one().keys }), one().description].filter(Boolean).join(" · ")} />
                </View>
                <Label size="xs" tone="muted" wrap text={one().models.length ? one().models.join(", ") : t("channels.site_models_later")} />
              </View>
            )}</Each>
            <View class="flex-row justify-end"><Button text={t("channels.site_import")} icon="plus" variant="primary" busy={busy().siteImport} disabled={!picked().size} onPress={bring} /></View>
          </View>
        )}</If>
        <If when={skipped()}><Label wrap tone="yellow" text={skipped()} /></If>
      </Card>
      <If when={sites().length}>
        <Card title={t("channels.site_done")} icon="refresh">
          <Each of={sites()} key={(one) => one.id}>{(one) => (
            <View class="gap-1">
              <View class="flex-row items-center gap-2">
                <Label grow text={`${one().base_url} · ${KIND[one().kind]} · ${Object.keys(one().groups).join(", ")}`} />
                <Button size="sm" icon="refresh" text={t("channels.site_sync")} busy={busy()[`site${one().id}`]} onPress={() => sync(one().id)} />
              </View>
              <If when={results()[one().id]}><Label size="xs" tone="muted" wrap text={results()[one().id]} /></If>
            </View>
          )}</Each>
        </Card>
      </If>
    </View>
  );
}
