import { openUrl, signal, View } from "nsh";
import { cancelLogin, deleteChannel, Failure, finishLogin, loginStatus, type LoginStatus, startLogin } from "../../api";
import { go } from "../../shell/routes";
import * as T from "../../text";
import { Button, copyText, Dialog, Field, Label, StateMark, TextField, toast } from "../../ui";
import { busy, complain, load, run, say } from "./state";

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
  toast({ text: "登录好了", tone: "green" });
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
      trouble.set(`查不到登录进度：${say(error)}`);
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
    if (mine.fresh) await deleteChannel(mine.channel);
  } catch (error) {
    complain(error);
  }
  await load();
}
const open = async (url: string) => {
  try {
    if (!(await openUrl(url)).opened) throw new Error("浏览器没有打开");
  } catch (error) {
    toast({ text: `${say(error)}，请复制链接自己打开`, tone: "red" });
  }
};

export function LoginDialog() {
  const waiting = () => { const status = now()?.status; return status?.state === "waiting" ? status : null; };
  const again = () => run("login", async () => { const mine = now()!; follow(mine.channel, mine.kind, await startLogin(mine.channel, mine.kind), mine.fresh); });
  return (
    <Dialog open={!!now()} onClose={stop} title={now()?.kind === "claude" ? "登录 Claude" : "登录 ChatGPT"}>
      <If when={waiting()} else={<><StateMark icon="bad" tone="red" text="没有登录成" /><Label wrap text={now()?.status.state === "failed" ? (now()!.status as { reason: string }).reason : ""} /><Button text="重新开始" variant="primary" busy={busy().login} onPress={again} /></>}>
        {(status) => (
          <>
            <Label wrap text="在浏览器里打开登录页，登录完会自动回到这里。" />
            <View class="flex-row flex-wrap items-center gap-2"><Button text="打开登录页" icon="external" variant="primary" onPress={() => open(status().url)} /><Button text="复制链接" icon="copy" onPress={async () => { if (await copyText(status().url)) toast("链接已复制"); }} /></View>
            <View class="flex-row items-center gap-2"><StateMark icon="spin" tone="blue" text="正在等你登录" /><Label size="xs" tone="muted" text={`${T.clock(status().expires_at_ms).slice(0, 5)} 前有效`} /></View>
            <If when={status().note || !status().listening}><Label wrap tone="yellow" text={status().note || "登录后不会自动回来，请把浏览器最后的网址粘到下面。"} /></If>
            <If when={trouble()}><Label wrap tone="red" text={trouble()} /></If>
            <Field label="没有自动回来？" help="把浏览器最后停住的网址粘到这里。"><View class="flex-row gap-2"><TextField mono class="flex-1" label="最后的网址" placeholder="http://localhost:…" value={pasted()} onChange={pasted.set} /><Button text="提交" busy={busy().callback} disabled={!pasted().trim()} onPress={() => run("callback", async () => settle(await finishLogin(status().ticket, pasted().trim())))} /></View></Field>
          </>
        )}
      </If>
    </Dialog>
  );
}
