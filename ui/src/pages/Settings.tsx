import type { TranslationKey } from "nsh/i18n";
import { effect, openUrl, signal, untracked, View, windowSize } from "nsh";
import { availableLocales, t } from "nsh/i18n";
import { call, type ClientKey, getModels, pointer, say, type StoragePart, useLanguage } from "../api";
import * as T from "../text";
import { Button, Card, Checkbox, complain, Confirm, CopyButton, copyText, Dialog, EditField, Empty, IconButton, Label, SearchField, Segmented, Select, Switch, TextField, toast } from "../ui";
import { STRATEGY } from "./channels/cells";
import { act, backups, disk, load, parts, phone, problem, save, state, update } from "./settings/api";
import { Row } from "./settings/Row";

const narrow = () => windowSize().width < 760;
const port = () => state()!.listen.slice(state()!.listen.lastIndexOf(":") + 1);
const wide = () => !/^(127\.|localhost|\[::1\])/.test(state()!.listen);
const size = (bytes: number) => (bytes >= 1 << 30 ? (bytes / (1 << 30)).toFixed(2) + " GB" : (bytes / (1 << 20)).toFixed(1) + " MB");
const when = (at: number) => T.date(at) + " " + T.clock(at);

interface Ask { title: string; text: string; action: string; run: () => Promise<unknown> }
const ask = signal<Ask | null>(null);

function Edit(props: { label: string; value: string; placeholder?: string; onSave: (value: string) => unknown }) {
  return <EditField mono class={narrow() ? "w-48" : "w-72"} label={props.label} placeholder={props.placeholder} value={props.value} onSave={(value) => void props.onSave(value)} />;
}

/** 一把密钥能用哪些模型。"*" 是全部；后端也认以 * 结尾的前缀。 */
const picking = signal<{ id: string; chosen: string[] } | null>(null);
const catalog = signal<string[]>([]);
const sought = signal("");
const copy = async (text: string) => { if (await copyText(text)) toast(t("settings.copied", { text })); };
const limit = (models: string[]) => (models.includes("*") ? t("settings.all_models") : models.length ? t("settings.models_n", { n: models.length }) : t("settings.no_models"));
async function pickModels(client: ClientKey) {
  sought.set("");
  try {
    const all = await getModels();
    catalog.set([...new Set([...all.names.map((n) => n.official), ...all.unnamed.map((u) => u.model), ...client.models.filter((m) => m !== "*")])].sort());
    picking.set({ id: client.id, chosen: client.models });
  } catch (error) {
    toast({ text: String(error instanceof Error ? error.message : error), tone: "red" });
  }
}
function Models() {
  const chosen = () => picking()?.chosen ?? [];
  const all = () => chosen().includes("*");
  const choose = (next: string[]) => picking.set({ id: picking()!.id, chosen: next });
  const commit = async () => {
    const { id, chosen: next } = picking()!;
    const before = state()!.clients.find((c) => c.id === id)!.models;
    const at = pointer("client", id, "models");
    picking.set(null);
    await save({ [at]: next }, { [at]: before });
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

const clientName = signal("");
async function addClient() {
  const id = clientName().trim();
  if (!id) return;
  await act(async () => { await call("POST", "clients", { id, models: ["*"], role: "inference" }); clientName.set(""); }, t("settings.created", { id }));
}
const keyOf = async (id: string) => (await call<{ key: string }>("GET", `clients/${encodeURIComponent(id)}/key`)).key;
function Key(props: { client: ClientKey }) {
  const one = () => props.client;
  return (
    <Row title={one().id} tone={one().usable ? "muted" : "red"} note={one().usable ? `…${one().key_tail}${one().role === "detector" ? t("settings.for_detect") : ""}` : t("settings.unreadable")}>
      <View class="flex-row flex-wrap items-center gap-2">
        <Button size="sm" text={limit(one().models)} onPress={() => void pickModels(one())} />
        <Switch label={t("common.enable_name", { name: one().id })} on={one().enabled} onChange={(on) => void save({ [pointer("client", one().id, "enabled")]: on }, { [pointer("client", one().id, "enabled")]: !on }, on ? t("common.enabled") : t("common.disabled"))} />
        <CopyButton label={t("settings.copy_key_of", { id: one().id })} text={() => keyOf(one().id)} />
        <Button size="sm" text={t("settings.rotate")} onPress={() => { const id = one().id; ask.set({ title: t("settings.rotate_key"), text: t("settings.rotate_warn", { id }), action: t("settings.regenerate"), run: () => act(() => call("POST", `clients/${encodeURIComponent(id)}/key`), t("settings.rotated")) }); }} />
        <IconButton icon="close" tone="red" label={t("settings.delete_of", { id: one().id })} onPress={() => { const id = one().id; ask.set({ title: t("settings.delete_key"), text: t("settings.delete_warn", { id }), action: t("common.delete"), run: () => act(() => call("DELETE", `clients/${encodeURIComponent(id)}`), t("settings.deleted", { id })) }); }} />
      </View>
    </Row>
  );
}

function Keys() {
  const url = () => "http://" + state()!.address.replace("0.0.0.0", "127.0.0.1");
  return (
    <Card title={t("settings.keys")} icon="key" flush>
      <Row title={t("settings.gateway_url")} note={t("settings.v1_note")}>
        <View class="items-end gap-1.5">
          <View class="flex-row items-center gap-2"><Label mono text={url()} /><View class="w-24 items-start"><Button size="sm" icon="copy" text={t("common.copy")} onPress={() => void copy(url())} /></View></View>
          <View class="flex-row items-center gap-2"><Label mono text={url() + "/v1"} /><View class="w-24 items-start"><Button size="sm" icon="copy" text={t("common.copy")} onPress={() => void copy(url() + "/v1")} /></View></View>
        </View>
      </Row>
      <Each of={state()!.clients} key={(one) => one.id}>{(one) => <Key client={one()} />}</Each>
      <Row title={t("settings.new_key")} note={state()!.clients.length ? t("settings.name_hint") : t("settings.no_keys")}>
        <View class="flex-row items-center gap-2"><TextField class="w-48" label={t("settings.key_name")} placeholder={t("settings.name")} value={clientName()} onChange={clientName.set} onSubmit={addClient} /><Button size="sm" text={t("settings.create")} disabled={!clientName().trim()} onPress={addClient} /></View>
      </Row>
    </Card>
  );
}

function setWide(on: boolean) {
  const before = state()!.listen;
  void save({ "/server/listen": (on ? "0.0.0.0:" : "127.0.0.1:") + port() }, { "/server/listen": before });
}
function Network() {
  const addresses = () => phone()?.addresses ?? [];
  return (
    <Card title={t("settings.network")} icon="address" flush>
      <Row title={t("settings.listen")} note={state()!.address === state()!.listen ? t("settings.in_use", { address: state()!.address }) : t("settings.mismatch", { address: state()!.address })} tone={state()!.address === state()!.listen ? "muted" : "yellow"}>
        <Edit label={t("settings.listen")} value={state()!.listen} onSave={(value) => save({ "/server/listen": value }, { "/server/listen": state()!.listen })} />
      </Row>
      <Row title={t("settings.lan")} note={wide() ? (addresses().length ? t("settings.lan_use", { list: T.list(addresses().map((ip) => ip + ":" + port())) }) : say(phone()?.error) || t("settings.no_lan")) : t("settings.local_only")}>
        <Switch label={t("settings.lan")} on={wide()} onChange={setWide} />
      </Row>
      <Row title={t("settings.hosts")} note={t("settings.hosts_note")}>
        <Edit label={t("settings.hosts")} placeholder="192.168.1.5" value={state()!.allowed_hosts.join(", ")} onSave={(value) => save({ "/server/allowed_hosts": value.split(/[,，\s]+/).filter(Boolean) }, { "/server/allowed_hosts": state()!.allowed_hosts })} />
      </Row>
      <Row title={t("settings.phone")} note={phone()?.key ? t("settings.phone_set") : t("settings.phone_unset")}>
        <View class="flex-row items-center gap-2">
          <If when={phone()?.key}>{(key) => <><CopyButton label={t("settings.copy_phone")} text={() => key()} /><Button size="sm" variant="danger" text={t("settings.revoke")} onPress={() => ask.set({ title: t("settings.revoke_phone"), text: t("settings.revoke_warn"), action: t("settings.revoke"), run: () => act(() => call("DELETE", "phone"), t("settings.revoked")) })} /></>}</If>
          <Button size="sm" text={phone()?.key ? t("settings.rotate") : t("settings.generate")} onPress={() => { const run = () => act(() => call("POST", "phone"), t("settings.phone_made")); if (phone()?.key) ask.set({ title: t("settings.rotate_phone"), text: t("settings.rotate_phone_warn"), action: t("settings.rotate"), run }); else void run(); }} />
        </View>
      </Row>
      <Row title={t("settings.proxy")} note={t("settings.proxy_note")}>
        <Edit label={t("settings.proxy")} placeholder="http://127.0.0.1:7890" value={state()!.proxy} onSave={(value) => save({ "/server/proxy": value }, { "/server/proxy": state()!.proxy })} />
      </Row>
    </Card>
  );
}

/** 0 是关闭。 */
function Limit(props: { field: "sticky_minutes" | "quota_percent"; title: string; note: string; options: number[]; unit: (n: number) => string }) {
  const now = () => state()![props.field];
  const options = () => [...new Set([0, ...props.options, now()])].sort((a, b) => a - b).map((n) => ({ value: String(n), text: n ? props.unit(n) : t("settings.turned_off") }));
  const pick = (value: string | null) => { if (value) void save({ ["/server/" + props.field]: Number(value) }, { ["/server/" + props.field]: now() }); };
  return <Row title={props.title} note={props.note}><Select class="w-32" label={props.title} value={String(now())} options={options()} onChange={pick} /></Row>;
}
function Routing() {
  return (
    <Card title={t("settings.routing")} icon="rotation" flush>
      <Row title={t("settings.default_strategy")} note={t("settings.default_strategy_note")}>
        <Select class="w-32" label={t("settings.default_strategy")} value={state()!.strategy} options={STRATEGY.map((one) => ({ value: one.value, text: one.text }))} onChange={(value) => { if (value) void save({ "/server/strategy": value }, { "/server/strategy": state()!.strategy }); }} />
      </Row>
      <Row title={t("settings.default_sticky")} note={t("settings.default_sticky_note")}>
        <Switch label={t("settings.default_sticky")} on={state()!.sticky} onChange={(on) => void save({ "/server/sticky": on }, { "/server/sticky": !on })} />
      </Row>
      <Row title={t("settings.max_tries")} note={t("settings.max_tries_note")}>
        <Select class="w-32" label={t("settings.max_tries")} value={String(state()!.max_tries)} options={[...new Set([1, 2, 3, 4, 6, 10, state()!.max_tries])].sort((a, b) => a - b).map((n) => ({ value: String(n), text: String(n) }))} onChange={(value) => { if (value) void save({ "/server/max_tries": Number(value) }, { "/server/max_tries": state()!.max_tries }); }} />
      </Row>
      <Limit field="sticky_minutes" title={t("settings.sticky")} note={t("settings.sticky_note")} options={[15, 30, 60, 240, 1440]} unit={(n) => t("settings.minutes", { n })} />
      <Limit field="quota_percent" title={t("settings.quota_limit")} note={t("settings.quota_limit_note")} options={[80, 90, 95, 100]} unit={(n) => n + "%"} />
      <Row title={t("settings.first_timeout")} note={t("settings.first_timeout_note")}>
        <Select class="w-32" label={t("settings.first_timeout")} value={String(state()!.first_timeout)} options={[...new Set([30, 60, 120, 240, state()!.first_timeout])].sort((a, b) => a - b).map((n) => ({ value: String(n), text: t("settings.seconds", { n }) }))} onChange={(value) => { if (value) void save({ "/server/first_timeout": Number(value) }, { "/server/first_timeout": state()!.first_timeout }); }} />
      </Row>
      <Row title={t("settings.stream_timeout")} note={t("settings.stream_timeout_note")}>
        <Select class="w-32" label={t("settings.stream_timeout")} value={String(state()!.stream_timeout)} options={[...new Set([60, 180, 300, 600, 900, state()!.stream_timeout])].sort((a, b) => a - b).map((n) => ({ value: String(n), text: t("settings.seconds", { n }) }))} onChange={(value) => { if (value) void save({ "/server/stream_timeout": Number(value) }, { "/server/stream_timeout": state()!.stream_timeout }); }} />
      </Row>
      <Row title={t("settings.retry_empty")} note={t("settings.retry_empty_note")}>
        <Switch label={t("settings.retry_empty")} on={state()!.retry_empty} onChange={(on) => void save({ "/server/retry_empty": on }, { "/server/retry_empty": !on })} />
      </Row>
    </Card>
  );
}

const days = (n: number) => t("settings.days", { n });
const DAYS = [7, 30, 90, 180, 365];
const LIMITS = [128, 512, 1024, 4096, 10240];
function Keep(props: { field: "detail_days" | "finding_days" | "max_mb"; title: string; note: string; options: number[]; unit: (n: number) => string }) {
  const now = () => state()!.storage[props.field];
  const options = () => [...new Set([...props.options, now()])].sort((a, b) => a - b).map((n) => ({ value: String(n), text: props.unit(n) }));
  const pick = (value: string | null) => {
    if (!value) return;
    const before = now();
    const path = "/storage/" + props.field;
    // 调小会删掉旧数据，删了回不来。
    if (Number(value) < before) ask.set({ title: t("settings.shrink_of", { name: props.title }), text: t("settings.shrink_warn", { from: props.unit(before), to: props.unit(Number(value)) }), action: t("settings.shrink"), run: () => save({ [path]: Number(value) }) });
    else void save({ [path]: Number(value) }, { [path]: before });
  };
  return <Row title={props.title} note={props.note}><Select class="w-32" label={props.title} value={String(now())} options={options()} onChange={pick} /></Row>;
}
/** 请求头保存哪些、留多久。 */
function Headers() {
  const now = () => state()!.headers;
  const set = (field: keyof ReturnType<typeof now>, value: unknown) => void save({ ["/headers/" + field]: value }, { ["/headers/" + field]: now()[field] });
  const unknown = (field: "unknown_response" | "unknown_request") => (
    <Row title={t(`settings.${field}`)} note={t(`settings.${field}_note`)}><Select class="w-32" label={t(`settings.${field}`)} value={now()[field]} options={[{ value: "value", text: t("settings.header_value") }, { value: "length", text: t("settings.header_length") }]} onChange={(value) => { if (value) set(field, value); }} /></Row>
  );
  return (
    <>
      <Row title={t("settings.headers_on")} note={t("settings.headers_on_note")}><Switch label={t("settings.headers_on")} on={now().enabled} onChange={(on) => set("enabled", on)} /></Row>
      <Row title={t("settings.headers_days")} note={t("settings.headers_days_note")}><Select class="w-32" label={t("settings.headers_days")} value={String(now().keep_days)} options={[...new Set([...DAYS, now().keep_days])].sort((a, b) => a - b).map((n) => ({ value: String(n), text: days(n) }))} onChange={(value) => { if (value) set("keep_days", Number(value)); }} /></Row>
      {unknown("unknown_response")}
      {unknown("unknown_request")}
      <Row title={t("settings.headers_record")} note={t("settings.headers_record_note")}><Edit label={t("settings.headers_record")} value={now().record.join(", ")} onSave={(value) => set("record", value.split(/[,，\s]+/).filter(Boolean))} /></Row>
    </>
  );
}
function Storage() {
  return (
    <Card title={t("settings.storage")} icon="cache" flush>
      <Row title={disk() ? t("settings.used", { used: size(disk()!.disk_bytes), limit: size(disk()!.limit_bytes) }) : t("settings.reading_usage")} note={say(disk()?.error) || (disk()?.oldest_ms ? t("settings.oldest", { date: T.date(disk()!.oldest_ms) }) : t("settings.no_detail"))} tone={disk()?.error ? "red" : "muted"}>
        <Button size="sm" text={t("settings.clean_now")} onPress={() => ask.set({ title: t("settings.clean_now"), text: t("settings.clean_warn"), action: t("settings.clean"), run: () => act(() => call("POST", "storage/clean"), t("settings.clean_started")) })} />
      </Row>
      <Row title={t("settings.data_dir")} note={state()!.data_dir}><CopyButton label={t("settings.copy_data_dir")} text={() => state()!.data_dir} /></Row>
      <Each of={parts()} key={(one) => one.kind}>{(one) => <Part part={one()} />}</Each>
      <Keep field="detail_days" title={t("settings.keep_detail")} note={t("settings.keep_detail_note")} options={DAYS} unit={days} />
      <Keep field="finding_days" title={t("settings.keep_finding")} note={t("settings.keep_finding_note")} options={DAYS} unit={days} />
      <Keep field="max_mb" title={t("settings.max_db")} note={t("settings.max_db_note")} options={LIMITS} unit={(n) => n + " MB"} />
      <Headers />
    </Card>
  );
}

const PARTS = ["requests", "headers", "bodies", "logs", "backups", "config_backups", "prices", "free"];
const CLEARS = ["requests", "headers", "logs", "backups", "prices"];
const partName = (kind: string) => (PARTS.includes(kind) ? t(`settings.part_${kind}` as TranslationKey) : kind);
function Part(props: { part: StoragePart }) {
  const kind = () => props.part.kind;
  return (
    <Row title={partName(kind())} note={size(props.part.bytes)}>
      <If when={CLEARS.includes(kind())}><Button size="sm" text={t("settings.clean")} onPress={() => { const k = kind(); ask.set({ title: t("settings.clean_of", { name: partName(k) }), text: t(`settings.clear_${k}` as TranslationKey), action: t("settings.clean"), run: () => act(() => call("POST", "storage/clean/" + k), t("settings.cleaned")) }); }} /></If>
    </Row>
  );
}

const allBackups = signal(false);
function Backups() {
  const list = () => [...(backups() ?? [])].sort((a, b) => b.n - a.n);
  return (
    <Card title={t("settings.backups")} icon="undo" flush>
      <If when={list().length} else={<Row title={backups() ? t("settings.no_backups") : t("settings.reading_backups")} note={t("settings.backup_note")} />}>
        <Each of={allBackups() ? list() : list().slice(0, 5)} key={(one) => one.n}>
          {(one) => (
            <Row title={when(one().n)} note={(one().bytes / 1024).toFixed(1) + " KB"}>
              <Button size="sm" text={t("settings.restore")} onPress={() => { const n = one().n; ask.set({ title: t("settings.restore_config"), text: t("settings.restore_warn", { time: when(n) }), action: t("settings.restore"), run: () => act(() => call("POST", `config/backups/${n}/restore`), t("settings.restored")) }); }} />
            </Row>
          )}
        </Each>
      </If>
      <If when={list().length > 5}><Row title={t("settings.backup_count", { n: list().length })}><Button size="sm" variant="ghost" text={allBackups() ? t("settings.recent_5") : t("settings.show_all")} onPress={() => allBackups.update((on) => !on)} /></Row></If>
    </Card>
  );
}

const busy = signal("");
async function check() {
  busy.set("check");
  await act(() => call("POST", "update/check"));
  busy.set("");
}
const REPO = "https://github.com/silverwolf-x/elainahub";
function About() {
  const visit = () => openUrl(REPO).then(({ opened }) => { if (!opened) throw new Error(t("channels.no_browser")); }).catch(complain);
  const found = () => {
    const u = update();
    if (!u) return t("settings.reading");
    // 查到了版本时，error 只是某个来源没通，接在结果后面说。
    if (u.error && !u.latest) return say(u.error);
    const result = u.newer ? (u.installed ? t("settings.newer", { version: u.latest ?? "" }) : t("settings.newer_portable", { version: u.latest ?? "" }))
      : u.checked_ms ? t("settings.latest", { when: T.ago(u.checked_ms) }) : t("settings.never_checked");
    return u.error ? result + " · " + say(u.error) : result;
  };
  const failed = () => !!update()?.error && !update()?.latest;
  return (
    <Card title={t("settings.about")} icon="info" flush>
      <Row title={"elainahub " + state()!.version} note={found()} tone={failed() ? "red" : update()?.newer ? "yellow" : "muted"}>
        <View class="flex-row items-center gap-2">
          <If when={update()?.newer && update()?.url}><CopyButton label={t("settings.copy_release")} text={() => update()!.url!} /></If>
          <If when={update()?.newer && update()?.installed}><Button size="sm" variant="primary" text={t("settings.install_restart")} onPress={() => ask.set({ title: t("settings.install_update"), text: t("settings.install_warn"), action: t("settings.install"), run: () => act(() => call("POST", "update/install"), t("settings.installing")) })} /></If>
          <Button size="sm" icon="refresh" text={t("settings.check_update")} busy={busy() === "check"} onPress={check} />
          <Button size="sm" icon="external" text="GitHub" tip={REPO} onPress={() => void visit()} />
        </View>
      </Row>
      <Row title={t("settings.tray")} note={t("settings.tray_note")}>
        <Switch label={t("settings.tray")} on={state()!.close_to_tray} onChange={(on) => void save({ "/window/close_to_tray": on }, { "/window/close_to_tray": !on })} />
      </Row>
      <If when={update()}>
        <Row title={t("settings.channel")} note={t("settings.channel_note")}>
          <Segmented label={t("settings.channel")} value={update()!.channel} options={[{ value: "release", text: t("settings.stable") }, { value: "prerelease", text: t("settings.preview") }]} onChange={(value) => void save({ "/update/channel": value }, { "/update/channel": update()!.channel })} />
        </Row>
        <Row title={t("settings.auto_check")} note={t("settings.auto_note")}>
          <Switch label={t("settings.auto_check")} on={update()!.auto} onChange={(on) => void save({ "/update/auto": on }, { "/update/auto": !on })} />
        </Row>
      </If>
    </Card>
  );
}

async function pickLanguage(next: string | null) {
  if (!next) return;
  const before = state()!.language;
  useLanguage(next);
  if (!(await save({ "/language": next }))) useLanguage(before);
}
function Language() {
  const options = () => availableLocales().map((code) => ({ value: code, text: t("language.name", { locale: code }) }));
  return (
    <Card flush>
      <Row title={t("settings.language")}><Select class="w-32" label={t("settings.language")} value={state()!.language} options={options()} onChange={(next) => void pickLanguage(next)} /></Row>
    </Card>
  );
}

export function Settings() {
  const busyAsk = signal(false);
  effect(() => untracked(() => void load()));
  const confirm = async () => { busyAsk.set(true); await ask()?.run(); busyAsk.set(false); ask.set(null); };
  return (
    <If when={state()} else={<If when={problem()} else={<Empty icon="spin" title={t("settings.loading")} />}><Empty icon="warn" title={t("settings.load_failed")} text={problem()}><Button text={t("common.retry")} icon="refresh" variant="primary" onPress={load} /></Empty></If>}>
      <View class="w-full max-w-200 gap-3 self-center">
        <Language />
        <Keys />
        <Models />
        <Network />
        <Routing />
        <Storage />
        <Backups />
        <About />
      </View>
      <Confirm open={!!ask()} onClose={() => ask.set(null)} title={ask()?.title ?? ""} text={ask()?.text ?? ""} action={ask()?.action ?? ""} danger busy={busyAsk()} onConfirm={confirm} />
    </If>
  );
}
