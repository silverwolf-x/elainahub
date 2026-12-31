import { effect, openUrl, Scroll, signal, Text, untracked, View, windowSize } from "nsh";
import { Button as Base } from "nsh/base";
import { availableLocales, t } from "nsh/i18n";
import { call, say, useLanguage } from "../api";
import { go } from "../shell/routes";
import * as T from "../text";
import { Button, Card, complain, Confirm, CopyButton, EditField, Empty, Icon, type IconName, Page, Segmented, Select } from "../ui";
import { RING, WASH } from "../ui/tokens";
import { STRATEGY } from "./channels/cells";
import { Access } from "./settings/Access";
import { act, ask, follow, load, phone, problem, put, restarting, save, state, update } from "./settings/api";
import { Amounts, Either, Flag, Names, Row, timeoutLabel, timeouts, Typed } from "./settings/Row";
import { Storage } from "./settings/Storage";

const unlimited = (unit: (n: number) => string) => (n: number) => n ? unit(n) : t("channels.unlimited");
const mib = unlimited((n) => n + " MiB");
/** 0 是关闭。 */
const orOff = (unit: (n: number) => string) => (n: number) => (n ? unit(n) : t("settings.turned_off"));

function Network() {
  const cut = () => state()!.listen.lastIndexOf(":");
  const host = () => state()!.listen.slice(0, cut());
  const port = () => state()!.listen.slice(cut() + 1);
  const listen = (next: string) => put("/server/listen", next, state()!.listen, t("settings.listen_address"));
  const local = () => host() === "127.0.0.1";
  const addresses = () => phone()?.addresses ?? [];
  const reach = () => (local() ? t("settings.local_only") : addresses().length ? t("settings.lan_use", { list: T.list(addresses().map((ip) => ip + ":" + port())) }) : say(phone()?.error) || t("settings.no_lan"));
  const same = () => state()!.address === state()!.listen;
  const token = (title: string, text: string, action: string, method: "POST" | "DELETE", done: string) => ask.set({ title, text, action, run: () => act(() => call(method, "phone"), done) });
  return (
    <Card flush>
      <Row title={t("settings.scope")} note={reach()}>
        <Segmented label={t("settings.scope")} value={local() ? "local" : "lan"} options={[{ value: "local", text: t("settings.this_pc") }, { value: "lan", text: t("settings.lan") }]} onChange={(value) => void listen((value === "local" ? "127.0.0.1:" : "0.0.0.0:") + port())} />
      </Row>
      <Row title={t("settings.port")} note={same() ? t("settings.port_note") : t("settings.mismatch", { address: state()!.address })} tone={same() ? "muted" : "yellow"}>
        <EditField number required class="w-32" label={t("settings.port")} value={port()} onSave={(value) => void listen(host() + ":" + value)} />
      </Row>
      <Row title={t("settings.phone")} note={phone()?.key ? t("settings.phone_set") : t("settings.phone_unset")}>
        <View class="flex-row items-center gap-2">
          <If when={phone()?.key} else={<Button size="sm" text={t("settings.generate")} onPress={() => void act(() => call("POST", "phone"), t("settings.phone_made"))} />}>
            {(key) => (
              <>
                <CopyButton label={t("settings.copy_phone")} text={() => key()} />
                <Button size="sm" text={t("settings.rotate")} onPress={() => token(t("settings.rotate_phone"), t("settings.rotate_phone_warn"), t("settings.rotate"), "POST", t("settings.phone_made"))} />
                <Button size="sm" variant="danger" text={t("settings.revoke")} onPress={() => token(t("settings.revoke_phone"), t("settings.revoke_warn"), t("settings.revoke"), "DELETE", t("settings.revoked"))} />
              </>
            )}
          </If>
        </View>
      </Row>
      <Row title={t("settings.proxy")} note={t("settings.proxy_note")}><Typed label={t("settings.proxy")} placeholder="http://127.0.0.1:7890" value={state()!.proxy} onSave={(value) => put("/server/proxy", value, state()!.proxy, t("settings.proxy"))} /></Row>
    </Card>
  );
}

const Forward = () => (
  <>
    <Card title={t("settings.picking")} flush>
      <Row title={t("settings.default_strategy")} note={t("settings.default_strategy_note")}>
        <Select class="w-40" label={t("settings.default_strategy")} value={state()!.strategy} options={STRATEGY.map((one) => ({ value: one.value, text: one.text }))} onChange={(value) => { if (value) void put("/server/strategy", value, state()!.strategy, t("settings.default_strategy")); }} />
      </Row>
      <Flag path="/server/sticky" value={state()!.sticky} title={t("settings.default_sticky")} note={t("settings.default_sticky_note")} />
      <Amounts path="/server/sticky_minutes" value={state()!.sticky_minutes} title={t("settings.sticky")} note={t("settings.sticky_note")} max={1440} options={[0, 15, 30, 60, 240, 1440]} unit={orOff((n) => t("settings.minutes", { n }))} />
      <Amounts path="/server/quota_percent" value={state()!.quota_percent} title={t("settings.quota_limit")} note={t("settings.quota_limit_note")} max={100} options={[0, 80, 90, 95, 100]} unit={orOff((n) => n + "%")} />
      <Amounts path="/server/wait_timeout" value={state()!.wait_timeout} title={t("settings.wait_timeout")} note={t("settings.wait_timeout_note")} options={[0, 5, 30, 60, 120]} unit={unlimited((n) => t("settings.seconds", { n }))} />
    </Card>
    <Card title={t("settings.failing")} flush>
      <Amounts path="/server/max_tries" value={state()!.max_tries} title={t("settings.max_tries")} note={t("settings.max_tries_note")} options={[0, 1, 2, 4, 10]} unit={unlimited((n) => t("settings.attempts_n", { n }))} />
      <Amounts path="/server/max_same_channel_retries" value={state()!.max_same_channel_retries} title={t("settings.max_same_channel_retries")} note={t("settings.max_same_channel_retries_note")} options={[0, 1, 2, 3, 5, 10]} unit={orOff((n) => t("settings.attempts_n", { n }))} />
      <Amounts path="/server/retry_delay_ms" value={state()!.retry_delay_ms} title={t("settings.retry_delay")} note={t("settings.retry_delay_note")} options={[0, 500, 1000, 5000, 15000, 30000]} unit={T.duration} />
      <Amounts path="/server/first_timeout" value={state()!.first_timeout} title={t("settings.first_timeout")} note={t("settings.first_timeout_note")} options={timeouts.first_timeout} unit={timeoutLabel} />
      <Amounts path="/server/stream_timeout" value={state()!.stream_timeout} title={t("settings.stream_timeout")} note={t("settings.stream_timeout_note")} options={timeouts.stream_timeout} unit={timeoutLabel} />
      <Flag path="/server/retry_empty" value={state()!.retry_empty} title={t("settings.retry_empty")} note={t("settings.retry_empty_note")} />
      <Flag path="/server/retry_search" value={state()!.retry_search} title={t("settings.retry_search")} note={t("settings.retry_search_note")} />
    </Card>
    <Card title={t("settings.stream_timing")} flush>
      <Amounts path="/server/stream_header_after" value={state()!.stream_header_after} title={t("settings.stream_header_after")} note={t("settings.stream_header_after_note")} options={[0, 30, 60, 120, 300]} unit={timeoutLabel} />
      <Amounts path="/server/stream_keepalive" value={state()!.stream_keepalive} title={t("settings.stream_keepalive")} note={t("settings.stream_keepalive_note")} options={[0, 15, 30, 60, 120]} unit={timeoutLabel} />
      <Amounts path="/server/stream_preamble_idle" value={state()!.stream_preamble_idle} title={t("settings.stream_preamble_idle")} note={t("settings.stream_preamble_idle_note")} options={timeouts.first_timeout} unit={timeoutLabel} />
      <Amounts path="/server/stream_progress_timeout" value={state()!.stream_progress_timeout} title={t("settings.stream_progress_timeout")} note={t("settings.stream_progress_timeout_note")} options={timeouts.first_timeout} unit={timeoutLabel} />
    </Card>
    <Card title={t("settings.official_requests")} flush>
      <Text class="px-4 py-2 text-xs text-muted-foreground">{t("settings.conversion_path")}</Text>
      <Flag path="/server/claude_adaptation" value={state()!.claude_adaptation} title={t("settings.claude_adaptation")} note={t("settings.claude_adaptation_note")} />
      <Flag path="/server/codex_adaptation" value={state()!.codex_adaptation} title={t("settings.codex_adaptation")} note={t("settings.codex_adaptation_note")} />
    </Card>
    <Card title={t("settings.codex_client")} flush>
      <Flag path="/server/require_codex_client" value={state()!.require_codex_client} title={t("settings.require_codex_client")} note={t("settings.require_codex_client_note")} />
      <Row title={t("settings.min_codex_desktop_version")} note={t("settings.min_codex_desktop_version_note")}>
        <Typed label={t("settings.min_codex_desktop_version")} placeholder={t("settings.turned_off")} value={state()!.min_codex_desktop_version} onSave={(value) => put("/server/min_codex_desktop_version", value, state()!.min_codex_desktop_version, t("settings.min_codex_desktop_version"))} />
      </Row>
      <Row title={t("settings.min_codex_cli_version")} note={t("settings.min_codex_cli_version_note")}>
        <Typed label={t("settings.min_codex_cli_version")} placeholder={t("settings.turned_off")} value={state()!.min_codex_cli_version} onSave={(value) => put("/server/min_codex_cli_version", value, state()!.min_codex_cli_version, t("settings.min_codex_cli_version"))} />
      </Row>
    </Card>
  </>
);

async function pickLanguage(next: string | null) {
  if (!next) return;
  const before = state()!.language;
  useLanguage(next);
  if (!(await save({ "/language": next }, undefined, t("channels.setting_saved", { name: t("settings.language") })))) useLanguage(before);
}
const Program = () => (
  <Card flush>
    <Row title={t("settings.language")}><Select class="w-32" label={t("settings.language")} value={state()!.language} options={availableLocales().map((code) => ({ value: code, text: t("language.name", { locale: code }) }))} onChange={(next) => void pickLanguage(next)} /></Row>
    <Flag path="/window/close_to_tray" value={state()!.close_to_tray} title={t("settings.tray")} note={t("settings.tray_note")} />
  </Card>
);

const busy = signal("");
async function check() {
  busy.set("check");
  await act(() => call("POST", "update/check"));
  busy.set("");
}
const install = () => ask.set({
  title: t("settings.install_update"), text: t("settings.install_warn"), action: t("settings.install"),
  run: () => act(async () => { void follow((await call<{ ticket: string | null }>("POST", "update/install")).ticket); }),
});
/** 正在更新时说到哪一步，没在更新是空的。 */
const doing = () => {
  const step = update()?.step;
  if (restarting()) return t("settings.restarting");
  if (step?.name === "downloading") return t("settings.downloading", { percent: step.total ? Math.floor((step.done * 100) / step.total) : 0 });
  return step?.name === "waiting" ? t("settings.draining") : step ? t("settings.installing") : "";
};
const REPO = "https://github.com/silverwolf-x/elainahub";
function Updates() {
  const visit = () => openUrl(REPO).then(({ opened }) => { if (!opened) throw new Error(t("channels.no_browser")); }).catch(complain);
  const found = () => {
    const u = update();
    if (!u) return t("settings.reading");
    if (doing()) return doing();
    // 之前查到过版本时，error 是这次没查成的原因，接在结果后面说。
    if (u.error && !u.latest) return say(u.error);
    const result = u.newer ? (u.installed ? t("settings.newer", { version: u.latest ?? "" }) : t("settings.newer_portable", { version: u.latest ?? "" }))
      : u.checked_ms ? t("settings.latest", { when: T.ago(u.checked_ms) }) : t("settings.never_checked");
    return u.error ? result + " · " + say(u.error) : result;
  };
  const failed = () => !doing() && !!update()?.error && !update()?.latest;
  return (
    <Card flush>
      <Row title={"elainahub " + state()!.version} note={found()} tone={failed() ? "red" : update()?.newer ? "yellow" : "muted"}>
        <View class="flex-row items-center gap-2">
          <If when={update()?.newer && update()?.url}><CopyButton label={t("settings.copy_release")} text={() => update()!.url!} /></If>
          <If when={update()?.newer && update()?.installed}><Button size="sm" variant="primary" text={t("settings.install_restart")} busy={!!doing()} onPress={install} /></If>
          <Button size="sm" icon="refresh" text={t("settings.check_update")} busy={busy() === "check"} onPress={check} />
          <Button size="sm" icon="external" text="GitHub" tip={REPO} onPress={() => void visit()} />
        </View>
      </Row>
      <If when={update()}>
        {(now) => (
          <>
            <Either path="/update/channel" value={now().channel} title={t("settings.channel")} note={t("settings.channel_note")} options={[{ value: "release", text: t("settings.stable") }, { value: "prerelease", text: t("settings.preview") }]} />
            <Flag path="/update/auto" value={now().auto} title={t("settings.auto_check")} note={t("settings.auto_note")} />
          </>
        )}
      </If>
    </Card>
  );
}

function Advanced() {
  const now = () => state()!.headers;
  return (
    <>
      <Card flush>
        <Names path="/server/allowed_hosts" value={state()!.allowed_hosts} title={t("settings.hosts")} note={t("settings.hosts_note")} placeholder="192.168.1.5" />
        <Amounts path="/server/max_body_mb" value={state()!.max_body_mb} title={t("settings.max_body_mb")} note={t("settings.max_body_mb_note")} options={[0, 64, 128, 256]} unit={mib} />
        <Amounts path="/server/max_total_body_mb" value={state()!.max_total_body_mb} title={t("settings.max_total_body_mb")} note={t("settings.max_total_body_mb_note")} options={[0, 128, 256, 512, 1024]} unit={mib} />
      </Card>
      <Card title={t("settings.part_headers")} flush>
        <Flag path="/headers/enabled" value={now().enabled} title={t("settings.headers_on")} />
      </Card>
    </>
  );
}

/** 左边的目录，一次只看一节。地址是 #/settings/名字。 */
const PARTS = [
  { id: "access", icon: "key", view: Access }, { id: "network", icon: "address", view: Network }, { id: "forward", icon: "rotation", view: Forward }, { id: "storage", icon: "disk", view: Storage },
  { id: "program", icon: "client", view: Program }, { id: "updates", icon: "update", view: Updates }, { id: "advanced", icon: "more", view: Advanced },
] as const satisfies readonly { id: string; icon: IconName; view: () => unknown }[];
function Directory(props: { at: string; narrow: boolean }) {
  return (
    <Each of={PARTS} key={(one) => one.id}>
      {(one) => {
        const on = () => one().id === props.at;
        return (
          <Base role="link" selected={on()} accessibilityLabel={t(`settings.${one().id}`)} onPress={() => go("settings", one().id)}
            class={`h-8.5 flex-row items-center gap-2 rounded-(--radius) ${props.narrow ? "px-3" : "px-2.5"} ${on() ? "bg-brand-soft" : "hover:bg-accent active:bg-muted"} ${WASH} ${RING}`}>
            <If when={!props.narrow}><Icon name={one().icon} tone={on() ? "brand" : "muted"} /></If>
            <Text class={`text-sm ${on() ? "font-semibold text-brand" : "text-foreground"}`}>{t(`settings.${one().id}`)}</Text>
            <If when={one().id === "updates" && update()?.newer}><View class="size-2 rounded-full bg-warning" /></If>
          </Base>
        );
      }}
    </Each>
  );
}

/** part 是地址里写的那一节。 */
export function Settings(props: { part?: string }) {
  const busyAsk = signal(false);
  effect(() => untracked(() => void load()));
  const confirm = async () => { busyAsk.set(true); await ask()?.run(); busyAsk.set(false); ask.set(null); };
  const part = () => PARTS.find((one) => one.id === props.part) ?? PARTS[0];
  const narrow = () => windowSize().width < 760;
  return (
    <If when={state()} else={<If when={problem()} else={<Empty icon="spin" title={t("settings.loading")} />}><Empty icon="warn" title={t("settings.load_failed")} text={problem()}><Button text={t("common.retry")} icon="refresh" variant="primary" onPress={load} /></Empty></If>}>
      <View class={`min-h-0 flex-1 ${narrow() ? "gap-2" : "flex-row gap-6"}`}>
        <If when={narrow()} else={<View role="navigation" accessibilityLabel={t("nav.settings")} class="w-36 gap-0.5"><Directory at={part().id} narrow={false} /></View>}>
          <Scroll horizontal class="h-8.5 shrink-0" contentClass="flex-row gap-0.5"><Directory at={part().id} narrow /></Scroll>
        </If>
        <View class="min-h-0 min-w-0 max-w-200 flex-1"><Each of={[part()]} key={(one) => one.id}>{(one) => <Page>{one().view()}</Page>}</Each></View>
      </View>
      <Confirm open={!!ask()} onClose={() => ask.set(null)} title={ask()?.title ?? ""} text={ask()?.text ?? ""} action={ask()?.action ?? ""} danger busy={busyAsk()} onConfirm={confirm} />
    </If>
  );
}
