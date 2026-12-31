import { signal, View, windowSize } from "nsh";
import { t } from "nsh/i18n";
import { call, type ClientKey, getModels, pointer } from "../../api";
import { toRequests } from "../../shell/routes";
import { Button, Card, Checkbox, complain, CopyButton, Dialog, IconButton, Label, MoreMenu, SearchField, Switch, TextField } from "../../ui";
import { act, ask, put, state } from "./api";
import { Row } from "./Row";

/** 一把密钥能用哪些模型。"*" 是全部；后端也认以 * 结尾的前缀。 */
const picking = signal<{ id: string; chosen: string[] } | null>(null);
const catalog = signal<string[]>([]);
const sought = signal("");
const limit = (models: string[]) => (models.includes("*") ? t("settings.all_models") : models.length ? t("settings.models_n", { n: models.length }) : t("settings.no_models"));
async function pickModels(client: ClientKey) {
  sought.set("");
  try {
    const all = await getModels();
    catalog.set([...new Set([...all.names.map((n) => n.official), ...all.unnamed.map((u) => u.model), ...client.models.filter((m) => m !== "*")])].sort());
    picking.set({ id: client.id, chosen: client.models });
  } catch (error) {
    complain(error);
  }
}
function Models() {
  const chosen = () => picking()?.chosen ?? [];
  const all = () => chosen().includes("*");
  const choose = (next: string[]) => picking.set({ id: picking()!.id, chosen: next });
  const commit = async () => {
    const { id, chosen: next } = picking()!;
    picking.set(null);
    await put(pointer("client", id, "models"), next, state()!.clients.find((c) => c.id === id)!.models, id);
  };
  return (
    <Dialog open={!!picking()} onClose={() => picking.set(null)} title={t("settings.models_of", { id: picking()?.id ?? "" })}
      footer={<><Button text={t("common.cancel")} onPress={() => picking.set(null)} /><Button text={t("common.save")} variant="primary" onPress={commit} /></>}>
      <Checkbox label={t("settings.all_models")} text={t("settings.all_models")} on={all()} onChange={(on) => choose(on ? ["*"] : [])} />
      <If when={!all()}>
        <SearchField label={t("settings.search_models")} placeholder={t("settings.search_models")} value={sought()} onChange={sought.set} />
        <Each of={catalog().filter((m) => m.toLowerCase().includes(sought().trim().toLowerCase()))} key={(m) => m}>
          {(model) => <Checkbox label={model()} text={model()} on={chosen().includes(model())} onChange={(on) => choose(on ? [...chosen(), model()] : chosen().filter((m) => m !== model()))} />}
        </Each>
      </If>
    </Dialog>
  );
}

const naming = signal<string | null>(null);
function Create() {
  const id = () => naming()?.trim() ?? "";
  const make = () => { const name = id(); if (!name) return; naming.set(null); void act(() => call("POST", "clients", { id: name, models: ["*"], role: "inference" }), t("settings.created", { id: name })); };
  return (
    <Dialog open={naming() !== null} onClose={() => naming.set(null)} title={t("settings.new_key")}
      footer={<><Button text={t("common.cancel")} onPress={() => naming.set(null)} /><Button text={t("settings.create")} variant="primary" disabled={!id()} onPress={make} /></>}>
      <TextField label={t("settings.key_name")} placeholder={t("settings.name_hint")} value={naming() ?? ""} onChange={(value) => naming.set(value)} onSubmit={make} />
    </Dialog>
  );
}

const editingProfile = signal<{ id: string; value: string; before: string } | null>(null);
function Profile() {
  const close = () => editingProfile.set(null);
  const save = async () => {
    const draft = editingProfile();
    if (draft && await put(pointer("client", draft.id, "codex_profile"), draft.value.trim(), draft.before, draft.id)) close();
  };
  return <Dialog open={!!editingProfile()} onClose={close} title={t("settings.codex_profile")}
    footer={<><Button text={t("common.cancel")} onPress={close} /><Button text={t("common.save")} variant="primary" onPress={save} /></>}>
    <TextField label={t("settings.codex_profile")} value={editingProfile()?.value ?? ""} onChange={(value) => { const draft = editingProfile(); if (draft) editingProfile.set({ ...draft, value }); }} />
    <Label tone="muted" text={t("settings.codex_profile_help")} />
  </Dialog>;
}

const keyOf = async (id: string) => (await call<{ key: string }>("GET", `clients/${encodeURIComponent(id)}/key`)).key;
function Key(props: { client: ClientKey }) {
  const one = () => props.client;
  const at = () => `clients/${encodeURIComponent(one().id)}`;
  const rotate = () => { const id = one().id, path = at(); ask.set({ title: t("settings.rotate_key"), text: t("settings.rotate_warn", { id }), action: t("settings.rotate"), run: () => act(() => call("POST", path + "/key"), t("settings.rotated")) }); };
  const remove = () => { const id = one().id, path = at(); ask.set({ title: t("settings.delete_key"), text: t("settings.delete_warn", { id }), action: t("common.delete"), run: () => act(() => call("DELETE", path), t("settings.deleted", { id })) }); };
  return (
    <Row title={one().id} tone={one().usable ? "muted" : "red"} note={one().usable ? limit(one().models) + (one().role === "detector" ? t("settings.for_detect") : "") : t("settings.unreadable")}>
      <View class="flex-row items-center gap-2">
        <Label mono tone="muted" text={"••••" + one().key_tail} />
        <CopyButton label={t("settings.copy_key_of", { id: one().id })} text={() => keyOf(one().id)} />
        <IconButton icon="edit" label={t("settings.models_of", { id: one().id })} onPress={() => void pickModels(one())} />
        <MoreMenu label={t("settings.more_of", { id: one().id })} items={[{ text: t("settings.codex_profile"), icon: "edit", onSelect: () => { const value = one().codex_profile ?? ""; editingProfile.set({ id: one().id, value, before: value }); } }, { text: t("common.see_requests"), icon: "requests", onSelect: () => toRequests({ key: one().id }) }, { text: t("settings.rotate_key"), icon: "refresh", onSelect: rotate }, null, { text: t("common.delete"), icon: "trash", danger: true, onSelect: remove }]} />
        <Switch label={t("common.enable_name", { name: one().id })} on={one().enabled} onChange={(on) => void put(pointer("client", one().id, "enabled"), on, !on, one().id)} />
      </View>
    </Row>
  );
}

function Address(props: { who: string; url: string }) {
  return (
    <View class="min-w-0 flex-1 gap-1">
      <Label size="xs" tone="muted" text={props.who} />
      <View class="h-9 flex-row items-center gap-2 rounded-(--radius) bg-muted pl-3 pr-1.5"><Label mono strong grow text={props.url} /><CopyButton label={t("settings.copy_url_of", { who: props.who })} text={props.url} /></View>
    </View>
  );
}
export function Access() {
  const url = () => "http://" + state()!.address.replace("0.0.0.0", "127.0.0.1");
  return (
    <>
      <Card><View class={windowSize().width < 760 ? "gap-3" : "flex-row gap-4"}><Address who="Claude Code · Gemini CLI" url={url()} /><Address who={t("settings.openai_clients")} url={url() + "/v1"} /></View></Card>
      <Card title={t("settings.keys")} flush actions={<Button size="sm" icon="plus" text={t("settings.new_key")} onPress={() => naming.set("")} />}>
        <Each of={state()!.clients} key={(one) => one.id}>{(one) => <Key client={one()} />}</Each>
        <If when={!state()!.clients.length}><Row title={t("settings.no_keys")} /></If>
      </Card>
      <Profile />
      <Models />
      <Create />
    </>
  );
}
