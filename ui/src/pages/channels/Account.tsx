import { signal, View } from "nsh";
import { type Account, accountAction, type Channel, deleteAccount, exportAccount } from "../../api";
import * as T from "../../text";
import { Button, Confirm, CopyButton, Drawer, EditField, Field, Label, Section, StateMark, Switch, TextField, toast } from "../../ui";
import { KIND, Left, nameOf, Outcome, stateOf, Window } from "./cells";
import { loginTo } from "./Login";
import { busy, load, run, save, test, tests } from "./state";

/** 开着抽屉的账号。 */
export const opened = signal<number | null>(null);

function Fact(props: { name: string; text: string; tone?: "red" }) {
  return <If when={props.text}><View class="min-h-6 flex-row items-start gap-3"><View class="w-20"><Label size="xs" tone="muted" text={props.name} /></View><Label wrap grow tone={props.tone} text={props.text} /></View></If>;
}
export function AccountDrawer(props: { channel: Channel }) {
  const asking = signal<"" | "delete" | "credit">("");
  const secret = signal("");
  let last: Account | undefined;
  // 关上的动画里还要画，留住最后那个。
  const now = () => (last = props.channel.accounts.find((one) => one.id === opened()) ?? last);
  const set = (name: string, value: unknown, text: string, undoable = true) => save([{ channel: props.channel.id, account: now()!.id, name, value }], text, undoable);
  const act = (action: "reset" | "refresh" | "usage" | "balance" | "reset-credit", text: string) => run(action, async () => { const got = await accountAction(now()!.id, action); await load(); toast(got.message || text); });
  const signedIn = (one: Account) => one.kind === "codex" || one.kind === "claude";
  const close = () => { opened.set(null); secret.set(""); };
  const remove = async () => {
    const one = now()!;
    if (await run("deleteAccount", () => deleteAccount(one.id))) { asking.set(""); close(); await load(); toast(`已删除 ${nameOf(one)}`); }
  };
  return (
    <>
      <Drawer open={opened() !== null && props.channel.accounts.some((one) => one.id === opened())} onClose={close} title={now() ? nameOf(now()!) : "账号"} note="改完马上保存"
        footer={<><Button text="删除" icon="trash" variant="danger" onPress={() => asking.set("delete")} /><View class="flex-1" /><If when={now()?.kind !== "client_login"}><Button text="测试" icon="test" variant="primary" busy={!!now() && tests()[`a${now()!.id}`] === null} onPress={() => test(`a${now()!.id}`, props.channel, now())} /></If></>}>
        <If when={now()}>{(one) => (
          <>
            <Outcome result={tests()[`a${one().id}`]} />
            <Section title="状态" actions={<Switch label="启用" text="启用" on={one().enabled} onChange={(on) => void set("enabled", on, on ? "已启用" : "已停用")} />}>
              <View class="flex-row items-center gap-2"><StateMark icon={stateOf(one()).icon} tone={stateOf(one()).tone} text={stateOf(one()).text} /><Label grow tone="muted" wrap text={stateOf(one()).note} />
                <If when={["cooling", "restricted", "needs_login"].includes(one().status.state) || one().limited.length}><Button size="sm" text="马上再试" busy={busy().reset} onPress={() => act("reset", "可以再用了")} /></If></View>
              <Fact name="类型" text={[KIND[one().kind], one().plan].filter(Boolean).join(" · ")} /><Fact name="邮箱" text={one().email} />
              <Fact name="上次用" text={one().last_used_ms > 0 ? T.ago(one().last_used_ms) : "还没用过"} /><Fact name="上次的错" tone="red" text={one().last_error} />
            </Section>
            <If when={one().kind !== "client_login"}>
              <Section title={signedIn(one()) ? "额度" : "余额"} actions={<Button size="sm" variant="ghost" icon="refresh" text="查一次" busy={busy().usage || busy().balance} onPress={() => act(signedIn(one()) ? "usage" : "balance", "已更新")} />}>
                <Each of={one().windows} key={(window) => window.label}>{(window) => <Window reset one={window()} />}</Each>
                <If when={signedIn(one())} else={<View class="flex-row items-center gap-2"><Left balance={one().balance} int={1} /><Label size="xs" tone="muted" grow wrap text={one().balance?.error ?? (one().balance?.checked_ms ? `${T.ago(one().balance!.checked_ms)}查的` : "还没查过")} /></View>}>
                  <If when={!one().windows.length}><Label tone="muted" text={one().usage_error || "还没查过"} /></If>
                  <If when={one().reset_credits?.available}>{(count) => <View class="flex-row items-center gap-2"><Label grow text={`额度重置券 ${count()} 张`} /><Button size="sm" text="用一张" busy={busy()["reset-credit"]} onPress={() => asking.set("credit")} /></View>}</If>
                </If>
              </Section>
            </If>
            <Section title="登录和密钥">
              <If when={one().kind === "api_key"}><Field label="换一把密钥" help={one().key_tail ? `现在的以 ${one().key_tail} 结尾。原文不会再显示。` : "原文不会再显示。"}><View class="flex-row gap-2"><TextField secret class="flex-1" label="新的密钥" placeholder="粘贴新的密钥" value={secret()} onChange={secret.set} /><Button text="换上" disabled={!secret().trim()} onPress={async () => { const key = secret().trim(); secret.set(""); if (await set("secret", key, "密钥已换", false)) await load(); }} /></View></Field></If>
              <If when={signedIn(one())}>
                <Label size="xs" tone="muted" wrap text={one().token_expires_at_ms ? (one().token_expires_at_ms! > Date.now() ? `令牌 ${T.until(one().token_expires_at_ms!)}到期，到时自动刷新。` : "令牌已到期，下次请求时刷新。") : "长期令牌，不用刷新。"} />
                <View class="flex-row flex-wrap items-center gap-2"><Button size="sm" icon="login" text="重新登录" onPress={() => { const kind = one().kind as "codex" | "claude"; close(); void loginTo(props.channel.id, kind); }} /><Button size="sm" icon="refresh" text="刷新令牌" busy={busy().refresh} onPress={() => act("refresh", "令牌已刷新")} />
                  <CopyButton label="复制登录内容，里面有令牌，别发给别人" text={() => exportAccount(one().id)} /></View>
              </If>
              <If when={one().kind === "client_login"}><Label tone="muted" wrap text="用客户端自己带来的登录，网关不保存。" /></If>
            </Section>
            <Section title="设置">
              <Field row label="名称"><EditField class="w-60" label="名称" value={one().label} placeholder={nameOf(one())} onSave={(value) => void set("label", value, "名称已改")} /></Field>
              <Field row label="备注"><EditField class="w-60" label="备注" value={one().note} onSave={(value) => void set("note", value, "备注已改")} /></Field>
              <Field row label="优先级" help={props.channel.strategy === "priority" ? "数字小的先用。" : "渠道选“按优先级”时才看它。"}><EditField number class="w-28" label="优先级" value={String(one().priority)} onSave={(value) => void set("priority", Number(value), "优先级已改")} /></Field>
              <Field row label="同时最多" help="0 是不限。"><EditField number class="w-28" unit="个" label="同时最多几个请求" value={String(one().concurrency)} onSave={(value) => void set("concurrency", Number(value), "上限已改")} /></Field>
              <Field row label="每分钟最多" help="0 是不限。"><EditField number class="w-28" unit="次" label="每分钟最多几次" value={String(one().rpm)} onSave={(value) => void set("rpm", Number(value), "上限已改")} /></Field>
              <Field row label="代理" help="空着用渠道的，direct 是不走代理。"><EditField mono class="w-60" label="代理" placeholder="用渠道的" value={one().proxy} onSave={(value) => void set("proxy", value, "代理已改")} /></Field>
            </Section>
          </>
        )}</If>
      </Drawer>
      <Confirm open={asking() === "delete"} onClose={() => asking.set("")} danger busy={busy().deleteAccount} title="删除账号" action="删除" text={`${now() ? nameOf(now()!) : ""} 的密钥或登录一起删，找不回来。`} onConfirm={remove} />
      <Confirm open={asking() === "credit"} onClose={() => asking.set("")} title="用一张重置券" action="用一张" text="马上把额度清零，用掉就收不回来。" onConfirm={() => { asking.set(""); void act("reset-credit", "额度已重置"); }} />
    </>
  );
}
