import { t } from "nsh/i18n";
import { type JSX, Picker, signal, View, windowSize } from "nsh";
import { addClientLogin, addKeys, type Channel, createChannel, discover, type Discovery, importAccounts, type ImportReport, type Preset, say, why } from "../../api";
import { go } from "../../shell/routes";
import * as T from "../../text";
import { Brand, Button, Card, Dialog, Field, Label, Page, PressArea, Protocols, Segmented, Select, StateMark, TextField, toast } from "../../ui";
import { RING, WASH } from "../../ui/tokens";
import { follow, fromSettings, LoginDialog, loginTo } from "./Login";
import { parsePaste, withScheme } from "./paste";
import { choosing, SiteGroups, SiteHome } from "./Site";
import { busy, channels, discard, load, place, presets, run } from "./state";

const narrow = () => windowSize().width < 760;
const report = signal<ImportReport | null>(null);
/** 加完以后：都成了说一句，有没成的列出来。 */
async function settle(channel: number, got: ImportReport) {
  await load();
  if (got.rejected.length || got.notes.length) report.set(got);
  else toast({ text: got.updated.length ? t("channels.added_updated", { added: got.added.length, updated: got.updated.length }) : t("channels.added_n", { n: got.added.length }), tone: "green" });
  if (got.added.length || got.updated.length) go("channels", String(channel));
}
/** 换渠道种类就清空，免得把这家的密钥交给那家。 */
const keys = signal("");
const url = signal("");
const look = signal<{ url: string; found?: Discovery; wrong?: string } | null>(null);

/** 能用订阅账号登录的两家，放在最前面。 */
const LOGIN = ["codex", "anthropic"];
const BRAND: Record<string, string> = { codex: "openai", moonshot: "kimi" };
const brandOf = (id: string) => BRAND[id] ?? id;

/** 图标在上、名字在下的方块。wide 占一整行，字在右边。 */
function Tile(props: { id: string; name: string; note?: string; wide?: boolean }) {
  const on = () => { const now = place(); return now.at === "new" && (now.preset || (narrow() ? "" : "custom")) === props.id; };
  return (
    <PressArea accessibilityLabel={props.name} selected={on()} onPress={() => { keys.set(""); way.set("login"); go("channels", "new", props.id); }}
      class={`rounded-lg border ${props.wide ? "h-14 w-full flex-row items-center gap-3 px-3" : `h-20 items-center justify-center gap-1.5 ${narrow() ? "w-[31.5%]" : "w-29"}`} ${on() ? "border-brand bg-brand-soft" : "border-border bg-card hover:border-edge hover:bg-accent active:bg-muted"} ${WASH} ${RING}`}>
      <Brand name={brandOf(props.id)} title={props.name} size="lg" />
      <View class={props.wide ? "min-w-0 flex-1" : "max-w-full px-1"}><Label strong text={props.name} /><If when={props.note}><Label size="xs" tone="muted" text={props.note ?? ""} /></If></View>
    </PressArea>
  );
}
const Shelf = (props: { title: string; children?: JSX.Element }) => <View class="gap-2"><Label size="xs" tone="muted" text={props.title} /><View class="flex-row flex-wrap gap-2">{props.children}</View></View>;
function Shelves() {
  const some = (login: boolean) => presets().filter((one) => one.base_url && LOGIN.includes(one.id) === login).sort((a, b) => LOGIN.indexOf(a.id) - LOGIN.indexOf(b.id));
  return (
    <View class={narrow() ? "gap-4" : "w-60 gap-4"}>
      <Shelf title={t("channels.use_login")}><Each of={some(true)} key={(one) => one.id}>{(one) => <Tile id={one().id} name={one().name.split(/[（(]/)[0]} />}</Each></Shelf>
      <Shelf title={t("common.key")}>
        <Each of={some(false)} key={(one) => one.id}>{(one) => <Tile id={one().id} name={one().name} />}</Each>
        <Tile wide id="custom" name={t("channels.custom_url")} note={t("channels.custom_note")} />
      </Shelf>
      <Shelf title={t("channels.site_tile")}><Tile wide id="site" name="New API · Sub2API" note={t("channels.site_note")} /></Shelf>
    </View>
  );
}

function Custom() {
  const take = (text: string, into: (value: string) => void) => {
    // 一次粘了两样就分到两个框里。一个字一个字敲的不拆，不然密钥没敲完就被切开。
    const pasted = text.length - (into === url.set ? url() : keys()).length > 1;
    const got = pasted && (/\s|=|"/.test(text.trim()) || into === url.set) ? parsePaste(text) : null;
    if (got?.url && got.keys) { url.set(got.url); keys.set(got.keys); } else into(text);
    look.set(null);
  };
  const check = () => run("discover", async () => {
    const at = withScheme(url());
    try { look.set({ url: at, found: await discover(at, keys().trim().split("\n")[0].split(/[,，\t]/)[0].trim()) }); } catch (error) { look.set({ url: at, wrong: why(error) }); }
  });
  const free = (name: string) => { const taken = new Set(channels().map((one) => one.name)); let next = name; for (let n = 2; taken.has(next); n++) next = `${name} ${n}`; return next; };
  const add = () => run("add", async () => {
    const at = withScheme(url());
    const name = free(at.replace(/^https?:\/\//, "").replace(/^(api|www)\./, "").split(/[/:]/)[0]);
    const made = await createChannel({ name, base_url: at, keys: keys(), discovery: look()?.found });
    keys.set(""); url.set(""); look.set(null);
    await settle(made.id, made.accounts);
    if (!made.accounts.added.length) go("channels", String(made.id));
  });
  const ready = () => !!url().trim() && !!keys().trim();
  return (
    <Card title={t("channels.custom_url")} icon="address">
      <Field label={t("channels.url")} help={url().trim() ? t("channels.will_use", { url: withScheme(url()) }) : t("channels.url_help")}><TextField mono clearable label={t("channels.url")} placeholder="api.example.com" value={url()} onChange={(text) => take(text, url.set)} /></Field>
      <Field label={t("common.key")} help={t("channels.keys_help")}><TextField mono multiline label={t("common.key")} placeholder="sk-…" value={keys()} onChange={(text) => take(text, keys.set)} /></Field>
      <If when={look()}>{(got) => (
        <View class="gap-2 rounded-(--radius) bg-muted px-3 py-2.5">
          <If when={got().found} else={<><StateMark icon="bad" tone="red" text={t("channels.unreachable")} /><Label wrap text={got().wrong ?? ""} /></>}>{(found) => (
            <><View class="flex-row items-center gap-2"><StateMark icon="ok" tone="green" text={t("channels.usable")} /><Label size="xs" tone="muted" grow text={[t("channels.models_n", { n: found().models.length }), found().latency_ms != null && t("channels.latency", { time: T.duration(found().latency_ms!) }), ...found().quota.map(say)].filter(Boolean).join(" · ")} /></View>
              <View class="-ml-1.75"><Protocols compact={narrow()} list={found().endpoints.filter((one) => one.status === "yes").map((one) => one.protocol)} /></View>
              <Label size="xs" tone="muted" wrap text={found().models.slice(0, 12).join(", ") + (found().models.length > 12 ? " …" : "")} /></>
          )}</If>
        </View>
      )}</If>
      <View class="flex-row flex-wrap justify-end gap-2"><Button text={t("channels.try_first")} icon="test" busy={busy().discover} disabled={!ready()} onPress={check} /><Button text={t("common.add")} icon="plus" variant="primary" busy={busy().add} disabled={!ready()} onPress={add} /></View>
    </Card>
  );
}

type Way = "login" | "paste" | "local" | "client";
const way = signal<Way>("login");
/** 一家官方：一张卡，几种加法用分段切换。target 是往已有的渠道里加。 */
function Official(props: { preset: Preset; target?: Channel }) {
  const kind = () => (props.preset.id === "anthropic" ? "claude" : "codex") as "claude" | "codex";
  const has = (one: string) => props.preset.logins.some((login) => login === one);
  const who = () => (kind() === "claude" ? "Claude" : "ChatGPT");
  // 新建时 OpenAI 只收密钥，订阅账号走 Codex 那一格。
  const oauth = () => has("oauth") && (!!props.target || LOGIN.includes(props.preset.id));
  const ways = (): { value: Way; text: string }[] => [
    ...(oauth() ? [{ value: "login" as const, text: t("channels.way_login") }] : []),
    { value: "paste", text: has("api_key") ? t("channels.way_paste") : t("channels.paste_login") },
    ...(oauth() ? [{ value: "local" as const, text: t("channels.way_local") }] : []),
    ...(oauth() && has("client") && !props.target?.accounts.some((one) => one.kind === "client_login") ? [{ value: "client" as const, text: t("channels.use_client") }] : []),
  ];
  const at = () => (ways().find((one) => one.value === way()) ?? ways()[0]).value;
  const login = () => props.target ? loginTo(props.target.id, kind()) : run("login", async () => { const made = await createChannel({ preset: props.preset.id, login: "oauth" }); await load(); if (made.login) follow(made.id, kind(), made.login, true); });
  /** 网页的文件选择框；取消就什么都不做。 */
  const pickFile = () => run("file", async () => {
    const [picked] = await Picker.pickFiles({ filters: [{ name: "JSON", extensions: ["json"] }], maxSize: 1 << 20 });
    if (!picked) return;
    if (!picked.file) throw new Error(t("channels.file_big"));
    await bring({ content: await picked.file.text() }, t("channels.file_no_login"));
  });
  const local = () => run("local", () => bring({ local: kind() }, t("channels.local_no_login")));
  const bring = async (from: Parameters<typeof importAccounts>[1], none: string) => {
    const id = props.target?.id ?? (await createChannel({ channel: props.preset.id, name: props.preset.name, base_url: props.preset.base_url })).id;
    try {
      const got = await importAccounts(id, from);
      if (!got.added.length && !got.updated.length) throw new Error(say(got.rejected[0]?.[1]) || none);
      await settle(id, got);
    } catch (error) {
      if (!props.target) { await discard(id); await load(); }
      throw error;
    }
  };
  const client = () => run("client", async () => {
    if (props.target) return settle(props.target.id, await addClientLogin(props.target.id));
    const made = await createChannel({ preset: props.preset.id, login: "client" });
    await settle(made.id, made.accounts);
  });
  const add = () => run("add", async () => {
    const text = keys().trim();
    const gateway = fromSettings(text);
    // 只能登录的一家，这个框里粘的只会是登录数据。
    const file = !gateway.keys && (!has("api_key") && !props.target || /^([[{]|rt_|sk-ant-ort)/.test(text));
    if (gateway.keys && props.target) throw new Error(t("channels.gateway_new"));
    if (file) await bring({ content: text }, t("channels.file_no_login"));
    else if (props.target) await settle(props.target.id, await addKeys(props.target.id, text));
    else {
      const made = await createChannel({ preset: props.preset.id, login: text.startsWith("sk-ant-oat") ? "setup_token" : "api_key", keys: text, ...gateway });
      await settle(made.id, made.accounts);
    }
    keys.set("");
  });
  const help = () => [oauth() && t(kind() === "claude" ? "channels.how_claude" : "channels.how_codex"), props.target ? t("channels.paste_more") : has("api_key") && t("channels.keys_help")].filter(Boolean).join("\n");
  const label = () => (oauth() ? t("channels.login_data") : t("common.key"));
  return (
    <Card>
      <If when={props.preset.id}>
        <View class="flex-row items-center gap-3">
          <Brand name={brandOf(props.preset.id)} title={props.preset.name} size="lg" />
          <View class="min-w-0 flex-1"><Label strong size="base" text={props.preset.name} /><Label size="xs" tone="muted" text={oauth() ? t("channels.subscription", { name: who() }) : props.preset.base_url} /></View>
        </View>
      </If>
      <If when={ways().length > 1}>
        <If when={narrow()} else={<Segmented label={t("channels.way")} value={at()} options={ways()} onChange={way.set} />}><Select label={t("channels.way")} value={at()} options={ways()} onChange={(value) => { if (value) way.set(value as Way); }} /></If>
      </If>
      <If when={at() === "login"}>
        <Label wrap size="xs" tone="yellow" text={t("channels.tos")} />
        <View class="flex-row"><Button text={t("channels.sign_in", { name: who() })} icon="external" variant="primary" busy={busy().login} onPress={login} /></View>
      </If>
      <If when={at() === "paste"}>
        <Field label={label()} help={help()}><TextField mono multiline label={label()} placeholder={props.preset.id === "anthropic" ? "sk-ant-…" : has("api_key") ? "sk-…" : "rt_…"} value={keys()} onChange={keys.set} /></Field>
        <View class="flex-row justify-end gap-2">
          <If when={oauth()}><Button text={t("channels.pick_file")} icon="file" busy={busy().file} onPress={pickFile} /></If>
          <Button text={t("common.add")} icon="plus" variant="primary" busy={busy().add} disabled={!keys().trim()} onPress={add} />
        </View>
      </If>
      <If when={at() === "local"}>
        <Label wrap size="xs" tone="muted" text={t("channels.import_note")} />
        <View class="flex-row"><Button text={t("channels.read_local")} icon="import" variant="primary" busy={busy().local} onPress={local} /></View>
      </If>
      <If when={at() === "client"}>
        <Label wrap size="xs" tone="muted" text={t("channels.use_client_note")} />
        <View class="flex-row"><Button text={t("channels.use_client")} icon="client" variant="primary" busy={busy().client} onPress={client} /></View>
      </If>
    </Card>
  );
}

export function Add(props: { target?: Channel }) {
  keys.set("");
  way.set("login");
  const preset = () => { const now = place(); return now.at === "new" ? now.preset : ""; };
  const chosen = () => presets().find((one) => one.id === preset() && one.base_url);
  // 没有预设的渠道只收密钥。
  const owner = (): Preset => presets().find((one) => one.id === props.target?.preset) ?? { id: "", name: "", base_url: "", allow_private: false, logins: ["api_key"] };
  return (
    <If when={!props.target} else={<Page class="pb-6"><View class="w-full max-w-200"><Official preset={owner()} target={props.target} /></View></Page>}>
      <If when={!(preset() === "site" && choosing())} else={<SiteGroups />}>
        <Page class={`pb-6 ${narrow() ? "" : "flex-row items-start gap-6"}`}>
          <If when={!narrow() || !preset()}><Shelves /></If>
          <If when={!narrow() || preset()}>
            <View class={narrow() ? "" : "min-w-0 max-w-200 flex-1"}>
              <If when={preset() === "site"} else={<Each of={[chosen()]} key={(one) => one?.id ?? ""}>{(one) => <If when={one()} else={<Custom />}>{(found) => <Official preset={found()} />}</If>}</Each>}><SiteHome /></If>
            </View>
          </If>
        </Page>
      </If>
    </If>
  );
}

/** 登录窗口和没加进去的清单。换页以后还要在，所以放在渠道页最外面。 */
export function AddOverlays() {
  return (
    <>
      <LoginDialog />
      <Dialog open={!!report()} onClose={() => report.set(null)} title={t("channels.add_result")} footer={<Button text={t("channels.got_it")} variant="primary" onPress={() => report.set(null)} />}>
        <Label text={t("channels.report", { added: report()?.added.length ?? 0, updated: report()?.updated.length ?? 0, rejected: report()?.rejected.length ?? 0 })} />
        <Each of={report()?.rejected ?? []} key={(_, at) => at}>{(one) => <View class="flex-row gap-2"><StateMark icon="bad" tone="red" text={t("channels.item_n", { n: one()[0] })} /><Label wrap grow text={say(one()[1])} /></View>}</Each>
        <Each of={report()?.notes ?? []} key={(_, at) => at}>{(one) => <Label wrap tone="muted" text={say(one()[1])} />}</Each>
      </Dialog>
    </>
  );
}
