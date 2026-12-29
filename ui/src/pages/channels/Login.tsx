import { t } from "nsh/i18n";
import { openUrl, signal, View } from "nsh";
import { cancelLogin, deviceLogin, Failure, finishLogin, loginStatus, type LoginStatus, type Said, say, startLogin, why } from "../../api";
import { go } from "../../shell/routes";
import * as T from "../../text";
import { Button, copyText, Dialog, Field, Label, StateMark, TextField, toast, complain } from "../../ui";
import { busy, discard, load, run } from "./state";

/** 正在进行的登录。fresh 是为它新建的渠道，没登成就一起收走。 */
const now = signal<{ channel: number; kind: "codex" | "claude"; fresh: boolean; status: LoginStatus } | null>(null);
const pasted = signal("");
const trouble = signal("");

export function follow(channel: number, kind: "codex" | "claude", status: LoginStatus, fresh: boolean) {
  pasted.set("");
  trouble.set("");
  now.set({ channel, kind, status, fresh });
  void watch(status.ticket);
}
export const loginTo = (channel: number, kind: "codex" | "claude") => run("login", async () => follow(channel, kind, await startLogin(channel, kind), false));

async function settle(status: LoginStatus) {
  const mine = now();
  if (!mine) return;
  if (status.state !== "done") return now.set({ ...mine, status: { ...status, ticket: mine.status.ticket } });
  now.set(null);
  await load();
  toast({ get text() { return t("channels.signed_in"); }, tone: "green" });
  go("channels", String(mine.channel));
}
async function watch(ticket: string) {
  while (now()?.status.ticket === ticket && now()!.status.state === "waiting") {
    await new Promise((done) => setTimeout(done, 1500));
    if (now()?.status.ticket !== ticket) return;
    try {
      const got = await loginStatus(ticket);
      if (now()?.status.ticket !== ticket) return;
      trouble.set("");
      await settle({ ...got, ticket });
    } catch (error) {
      trouble.set(t("channels.progress_failed", { why: why(error) }));
      if (error instanceof Failure && error.status === 404) return;
    }
  }
}
async function stop() {
  const mine = now();
  now.set(null);
  if (!mine) return;
  try {
    if (mine.status.state === "waiting") await cancelLogin(mine.status.ticket);
    if (mine.fresh) await discard(mine.channel);
  } catch (error) {
    complain(error);
  }
  await load();
}
const open = async (url: string) => {
  try {
    if (!(await openUrl(url)).opened) throw new Error(t("channels.no_browser"));
  } catch (error) {
    toast({ text: t("channels.open_yourself", { why: why(error) }), tone: "red" });
  }
};

/** 从粘进来的内容里认出 Claude 的 settings.json：env 里的地址和令牌。别的内容原样返回空。管理密钥直接拒收。 */
export function fromSettings(text: string): { base_url?: string; keys?: string } {
  let env: Record<string, unknown> | undefined;
  try {
    env = (JSON.parse(text) as { env?: Record<string, unknown> } | null)?.env;
  } catch {
    // 不是 JSON，就是一行一把的密钥，往下按原文处理。
  }
  const value = (name: string) => { const found = env?.[name]; return typeof found === "string" ? found.trim() : ""; };
  // 几样都有时，先后和 Claude Code 一样：code.claude.com/docs/en/authentication 的 Authentication precedence。
  const keys = value("ANTHROPIC_AUTH_TOKEN") || value("ANTHROPIC_API_KEY") || value("CLAUDE_CODE_OAUTH_TOKEN");
  if (/^\s*sk-ant-admin/m.test(keys || text)) throw new Error(t("channels.admin_key"));
  return keys ? { keys, base_url: value("ANTHROPIC_BASE_URL") || undefined } : {};
}

export function LoginDialog() {
  const waiting = () => { const status = now()?.status; return status?.state === "waiting" ? status : null; };
  const again = () => run("login", async () => { const mine = now()!; follow(mine.channel, mine.kind, await startLogin(mine.channel, mine.kind), mine.fresh); });
  return (
    <Dialog open={!!now()} onClose={stop} title={t("channels.sign_in", { name: now()?.kind === "claude" ? "Claude" : "ChatGPT" })}>
      <If when={waiting()} else={<><StateMark icon="bad" tone="red" text={t("channels.sign_failed")} /><Label wrap text={now()?.status.state === "failed" ? say((now()!.status as { reason: Said }).reason) : ""} /><Button text={t("channels.restart")} variant="primary" busy={busy().login} onPress={again} /></>}>
        {(status) => (
          <>
            <Label wrap text={t(status().code ? "channels.device_hint" : "channels.browser_hint")} />
            <If when={status().code}><View class="flex-row items-center gap-2"><Label mono text={status().code ?? ""} /><Button text={t("channels.copy_code")} icon="copy" onPress={async () => { if (await copyText(status().code ?? "")) toast(t("channels.code_copied")); }} /></View></If>
            <If when={now()?.kind === "codex" && !status().code}><View class="flex-row"><Button text={t("channels.use_device")} busy={busy().device} onPress={() => run("device", async () => settle(await deviceLogin(status().ticket)))} /></View></If>
            <View class="flex-row flex-wrap items-center gap-2"><Button text={t("channels.open_page")} icon="external" variant="primary" onPress={() => open(status().url)} /><Button text={t("channels.copy_link")} icon="copy" onPress={async () => { if (await copyText(status().url)) toast(t("channels.link_copied")); }} /></View>
            <View class="flex-row items-center gap-2"><StateMark icon="spin" tone="blue" text={t("channels.waiting")} /><Label size="xs" tone="muted" text={t("channels.valid_until", { time: T.clock(status().expires_at_ms).slice(0, 5) })} /></View>
            <If when={status().note || (!status().listening && !status().code)}><Label wrap tone="yellow" text={say(status().note) || t("channels.paste_hint")} /></If>
            <If when={trouble()}><Label wrap tone="red" text={trouble()} /></If>
            <If when={!status().code}><Field label={t("channels.no_return")} help={t("channels.paste_url")}><View class="flex-row gap-2"><TextField mono class="flex-1" label={t("channels.last_url")} placeholder="http://localhost:…" value={pasted()} onChange={pasted.set} /><Button text={t("channels.submit")} busy={busy().callback} disabled={!pasted().trim()} onPress={() => run("callback", async () => settle(await finishLogin(status().ticket, pasted().trim())))} /></View></Field></If>
          </>
        )}
      </If>
    </Dialog>
  );
}
