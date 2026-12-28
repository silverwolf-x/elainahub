import { Picker, Scroll, signal, View, windowSize } from "nsh";
import { addClientLogin, addKeys, type Channel, createChannel, deleteChannel, discover, type Discovery, importAccounts, type ImportReport, type Preset } from "../../api";
import { go } from "../../shell/routes";
import * as T from "../../text";
import { Brand, Button, Card, Dialog, Field, IconButton, Label, PressArea, Protocols, StateMark, TextField, toast } from "../../ui";
import { follow, LoginDialog, loginTo } from "./Login";
import { busy, channels, load, place, presets, run, say } from "./state";

const narrow = () => windowSize().width < 760;
const URL_LIKE = /https?:\/\/[^\s"'`,;<>{}]+/;
/** 从随手粘的一段里认出地址和密钥：裸文字、环境变量、JSON 都行。时间 O(文字长)。 */
export function parsePaste(text: string) {
  const full = URL_LIKE.exec(text)?.[0] ?? "";
  const rest = text.replace(new RegExp(URL_LIKE, "g"), " ");
  let found: string[] = rest.match(/\bsk-[A-Za-z0-9_-]{6,}/g) ?? [];
  if (!found.length) found = [...rest.matchAll(/(?:key|token)["']?\s*[:=]\s*["']?([^\s"',;{}]{8,})/gi)].map((one) => one[1]);
  if (!found.length) found = rest.split(/[\s"',;{}=:]+/).filter((word) => /^(?=.*\d)[A-Za-z0-9_.-]{20,}$/.test(word) && !/\.[a-z]{2,}$/i.test(word));
  const bare = full || (/\b(?:localhost|\d{1,3}(?:\.\d{1,3}){3}|(?:[a-z0-9-]+\.)+[a-z]{2,})(?::\d+)?(?:\/[^\s"',;]*)?/i.exec(rest)?.[0] ?? "");
  return { url: found.includes(bare) ? "" : bare, keys: [...new Set(found)].join("\n") };
}
/** 补上 http 或 https，去掉粘进来的接口路径，后端只收完整的地址。本机和内网用 http。 */
export function withScheme(text: string) {
  const url = text.trim().replace(/^(https?):?\/*/i, (_, scheme: string) => scheme.toLowerCase() + "://").replace(/\/(chat\/completions|completions|responses|messages(\/count_tokens)?|embeddings|models)\/*$/i, "");
  if (!url || /^https?:\/\//.test(url)) return url;
  return (/^(localhost|127\.|0\.0\.0\.0|10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.|[^/]*\.local\b|[^./]+:\d)/i.test(url) ? "http://" : "https://") + url;
}
const report = signal<ImportReport | null>(null);
/** 加完以后：都成了说一句，有没成的列出来。 */
async function settle(channel: number, got: ImportReport) {
  await load();
  if (got.rejected.length || got.notes.length) report.set(got);
  else toast({ text: got.updated.length ? `加了 ${got.added.length} 个，更新了 ${got.updated.length} 个` : `加了 ${got.added.length} 个账号`, tone: "green" });
  if (got.added.length || got.updated.length) go("channels", String(channel));
}
/** 换渠道种类就清空，免得把这家的密钥交给那家。 */
const keys = signal("");
const url = signal("");
const look = signal<{ url: string; found?: Discovery; wrong?: string } | null>(null);

function Tile(props: { name: string; note: string; brand: string; on: boolean; onPress: () => void }) {
  return (
    <PressArea accessibilityLabel={props.name} selected={props.on} onPress={() => props.onPress()} class={`flex-row items-center gap-2.5 rounded-(--radius) border px-2.5 py-1.5 transition-colors duration-[120ms] focus-visible:outline-2 focus-visible:outline-ring ${narrow() ? "w-[48%]" : ""} ${props.on ? "border-brand bg-brand-soft" : "border-border bg-card hover:border-edge hover:bg-accent"}`}>
      <Brand name={props.brand} title={props.name} /><View class="min-w-0 flex-1"><Label strong text={props.name} /><Label size="xs" tone="muted" text={props.note} /></View>
    </PressArea>
  );
}
const note = (preset: Preset) => (preset.logins.includes("oauth") ? (preset.logins.includes("api_key") ? "账号登录、API key" : "账号登录") : "API key");
const BRAND: Record<string, string> = { codex: "openai", moonshot: "kimi" };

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
    try { look.set({ url: at, found: await discover(at, keys().trim().split("\n")[0].split(/[,，\t]/)[0].trim()) }); } catch (error) { look.set({ url: at, wrong: say(error) }); }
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
    <Card title="填地址和密钥" icon="address">
      <Field label="地址" help={url().trim() ? `会用 ${withScheme(url())}` : "随便怎么写都行：少 https、多 /v1、带路径都认得。地址和密钥一起粘进来会自动分开。"}><TextField mono clearable label="地址" placeholder="api.example.com" value={url()} onChange={(text) => take(text, url.set)} /></Field>
      <Field label="密钥" help="一行一把，可以写成 密钥,名称。"><TextField mono multiline label="密钥" placeholder="sk-…" value={keys()} onChange={(text) => take(text, keys.set)} /></Field>
      <If when={look()}>{(got) => (
        <View class="gap-2 rounded-(--radius) bg-muted px-3 py-2.5">
          <If when={got().found} else={<><StateMark icon="bad" tone="red" text="连不通" /><Label wrap text={got().wrong ?? ""} /></>}>{(found) => (
            <><View class="flex-row items-center gap-2"><StateMark icon="ok" tone="green" text="能用" /><Label size="xs" tone="muted" grow text={[`${found().models.length} 个模型`, found().latency_ms != null && `连过去 ${T.duration(found().latency_ms!)}`, ...found().quota.map((one) => `${one.label} ${one.value}`)].filter(Boolean).join(" · ")} /></View>
              <View class="-ml-1.75"><Protocols compact={narrow()} list={found().endpoints.filter((one) => one.status === "yes").map((one) => one.protocol)} /></View>
              <Label size="xs" tone="muted" wrap text={found().models.slice(0, 12).join("、") + (found().models.length > 12 ? " 等" : "")} /></>
          )}</If>
        </View>
      )}</If>
      <View class="flex-row flex-wrap justify-end gap-2"><Button text="先看看能不能用" icon="test" busy={busy().discover} disabled={!ready()} onPress={check} /><Button text="添加" icon="plus" variant="primary" busy={busy().add} disabled={!ready()} onPress={add} /></View>
    </Card>
  );
}

/** 官方的一家：登录和密钥并排。target 是往已有的渠道里加。 */
function Official(props: { preset: Preset; target?: Channel }) {
  const kind = () => (props.preset.id === "anthropic" ? "claude" : "codex") as "claude" | "codex";
  const has = (way: string) => props.preset.logins.some((one) => one === way);
  const who = () => (kind() === "claude" ? "Claude" : "ChatGPT");
  const half = () => (narrow() ? "w-full" : "min-w-0 flex-1");
  const login = () => props.target ? loginTo(props.target.id, kind()) : run("login", async () => { const made = await createChannel({ preset: props.preset.id, login: "oauth" }); await load(); if (made.login) follow(made.id, kind(), made.login, true); });
  /** 网页的文件选择框；取消就什么都不做。 */
  const pickFile = () => run("file", async () => {
    const [picked] = await Picker.pickFiles({ filters: [{ name: "JSON", extensions: ["json"] }], maxSize: 1 << 20 });
    if (!picked) return;
    if (!picked.file) throw new Error("文件太大，不像登录文件");
    await bring({ content: await picked.file.text() }, "文件里没有找到登录");
  });
  const local = () => run("local", () => bring({ local: kind() }, "这台电脑上没有找到登录"));
  const bring = async (from: Parameters<typeof importAccounts>[1], none: string) => {
    const id = props.target?.id ?? (await createChannel({ channel: props.preset.id, name: props.preset.name, base_url: props.preset.base_url })).id;
    try {
      const got = await importAccounts(id, from);
      if (!got.added.length && !got.updated.length) throw new Error(got.rejected[0]?.[1] ?? none);
      await settle(id, got);
    } catch (error) {
      if (!props.target) { await deleteChannel(id); await load(); }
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
    const file = /^[[{]/.test(text);
    if (props.target) await settle(props.target.id, file ? await importAccounts(props.target.id, { content: text }) : await addKeys(props.target.id, text));
    else {
      const made = await createChannel({ preset: props.preset.id, login: text.startsWith("sk-ant-oat") ? "setup_token" : "api_key", keys: text });
      await settle(made.id, made.accounts);
    }
    keys.set("");
  });
  return (
    <View class={narrow() ? "gap-3" : "flex-row gap-3"}>
      <If when={has("oauth")}>
        <Card title="用账号登录" icon="login" class={half()}>
          <Label wrap tone="muted" text={`有 ${who()} 订阅就选这个。可以登录多个账号，能看到剩余额度。`} />
          <View class="flex-row"><Button text={`登录 ${who()}`} icon="login" variant="primary" busy={busy().login} onPress={login} /></View>
          <View class="flex-row"><Button text="读这台电脑上的登录" icon="import" busy={busy().local} onPress={local} /></View>
          <View class="flex-row"><Button text="选登录文件" icon="import" busy={busy().file} onPress={pickFile} /></View>
          <Label wrap size="xs" tone="muted" text="读进来以后由网关刷新，原来的客户端可能要重新登录。两边都要用就选上面的登录。" />
          <If when={has("client") && !props.target?.accounts.some((one) => one.kind === "client_login")}><View class="flex-row"><Button text="用客户端自己的登录" icon="client" busy={busy().client} onPress={client} /></View><Label wrap size="xs" tone="muted" text="客户端带什么登录就用什么，网关不保存。" /></If>
          <Label wrap size="xs" tone="yellow" text="把订阅账号放进网关可能违反服务商条款，账号可能被封。" />
        </Card>
      </If>
      <If when={has("api_key") || props.target}>
        <Card title={has("api_key") ? "用 API key" : "粘贴登录内容"} icon="key" class={half()}>
          <Field label={has("api_key") ? "密钥" : "登录内容"} help={(has("setup_token") ? "也收 claude setup-token 生成的长期令牌。" : "") + (props.target ? "一行一把，或者粘登录文件的整段内容。" : "一行一把，可以写成 密钥,名称。")}><TextField mono multiline label="密钥" placeholder={props.preset.id === "anthropic" ? "sk-ant-…" : "sk-…"} value={keys()} onChange={keys.set} /></Field>
          <View class="flex-row justify-end"><Button text="添加" icon="plus" variant={has("oauth") ? "secondary" : "primary"} busy={busy().add} disabled={!keys().trim()} onPress={add} /></View>
        </Card>
      </If>
    </View>
  );
}

export function Add(props: { target?: Channel }) {
  keys.set("");
  const chosen = () => { const now = place(); return now.at === "new" ? presets().find((one) => one.id === now.preset) : undefined; };
  // 没有预设的渠道只收密钥。
  const owner = (): Preset => presets().find((one) => one.id === props.target?.preset) ?? { id: "", name: "", base_url: "", allow_private: false, logins: ["api_key"] };
  const pick = (id: string) => { keys.set(""); go("channels", ...(id ? ["new", id] : ["new"])); };
  return (
    <>
      <View class="flex-row items-center gap-2"><IconButton icon="back" size="md" label="回去" onPress={() => (props.target ? go("channels", String(props.target.id)) : go("channels"))} /><Label size="base" strong grow text={props.target ? `给 ${props.target.name} 添加账号` : "添加渠道"} /></View>
      <Scroll class="min-h-0 flex-1" contentClass={`gap-3 pb-6 ${narrow() || props.target ? "" : "flex-row items-start"}`}>
        <If when={!props.target} else={<Official preset={owner()} target={props.target} />}>
          <View class={narrow() ? "flex-row flex-wrap gap-2" : "w-56 gap-1.5"}>
            <Tile name="自己填地址" note="中转站、本机、别的服务" brand="site" on={!chosen()} onPress={() => pick("")} />
            <Each of={presets().filter((one) => one.base_url)} key={(one) => one.id}>{(one) => <Tile name={one().name} note={note(one())} brand={BRAND[one().id] ?? one().id} on={chosen()?.id === one().id} onPress={() => pick(one().id)} />}</Each>
          </View>
          <View class={narrow() ? "" : "min-w-0 flex-1"}><If when={chosen()} else={<Custom />}>{(preset) => <Official preset={preset()} />}</If></View>
        </If>
      </Scroll>
    </>
  );
}

/** 登录窗口和没加进去的清单。换页以后还要在，所以放在渠道页最外面。 */
export function AddOverlays() {
  return (
    <>
      <LoginDialog />
      <Dialog open={!!report()} onClose={() => report.set(null)} title="添加结果" footer={<Button text="知道了" variant="primary" onPress={() => report.set(null)} />}>
        <Label text={`加了 ${report()?.added.length ?? 0} 个，更新了 ${report()?.updated.length ?? 0} 个，没加进去 ${report()?.rejected.length ?? 0} 个。`} />
        <Each of={report()?.rejected ?? []} key={(_, at) => at}>{(one) => <View class="flex-row gap-2"><StateMark icon="bad" tone="red" text={`第 ${one()[0]} 个`} /><Label wrap grow text={one()[1]} /></View>}</Each>
        <Each of={report()?.notes ?? []} key={(_, at) => at}>{(one) => <Label wrap tone="muted" text={one()[1]} />}</Each>
      </Dialog>
    </>
  );
}
