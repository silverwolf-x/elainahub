import { effect, signal, untracked, View, windowSize } from "nsh";
import { call, type ClientKey, getModels, pointer, type StoragePart } from "../api";
import * as T from "../text";
import { Button, Card, Checkbox, Confirm, CopyButton, copyText, Dialog, EditField, Empty, IconButton, Label, SearchField, Segmented, Select, Switch, TextField, toast } from "../ui";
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
const copy = async (text: string) => { if (await copyText(text)) toast("已复制 " + text); };
const limit = (models: string[]) => (models.includes("*") ? "全部模型" : models.length ? models.length + " 个模型" : "不能用任何模型");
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
    <Dialog open={!!picking()} onClose={() => picking.set(null)} title={(picking()?.id ?? "") + " 能用的模型"}
      footer={<><Button text="取消" onPress={() => picking.set(null)} /><Button text="保存" variant="primary" onPress={commit} /></>}>
      <Checkbox label="全部模型" text="全部模型" on={all()} onChange={(on) => choose(on ? ["*"] : [])} />
      <If when={!all()}>
        <SearchField label="搜索模型" placeholder="搜索模型" value={sought()} onChange={sought.set} />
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
  await act(async () => { await call("POST", "clients", { id, models: ["*"], role: "inference" }); clientName.set(""); }, "已新建 " + id);
}
const keyOf = async (id: string) => (await call<{ key: string }>("GET", `clients/${encodeURIComponent(id)}/key`)).key;
function Key(props: { client: ClientKey }) {
  const one = () => props.client;
  return (
    <Row title={one().id} tone={one().usable ? "muted" : "red"} note={one().usable ? `…${one().key_tail}${one().role === "detector" ? "，检测用" : ""}` : "这把密钥解不开，请重新生成"}>
      <View class="flex-row flex-wrap items-center gap-2">
        <Button size="sm" text={limit(one().models)} onPress={() => void pickModels(one())} />
        <Switch label={"启用 " + one().id} on={one().enabled} onChange={(on) => void save({ [pointer("client", one().id, "enabled")]: on }, { [pointer("client", one().id, "enabled")]: !on }, on ? "已启用" : "已停用")} />
        <CopyButton label={"复制 " + one().id + " 的密钥"} text={() => keyOf(one().id)} />
        <Button size="sm" text="换一把" onPress={() => { const id = one().id; ask.set({ title: "重新生成密钥", text: `${id} 现在的密钥马上失效，用它的客户端要换成新的。`, action: "重新生成", run: () => act(() => call("POST", `clients/${encodeURIComponent(id)}/key`), "已生成新密钥") }); }} />
        <IconButton icon="close" tone="red" label={"删除 " + one().id} onPress={() => { const id = one().id; ask.set({ title: "删除密钥", text: `删掉 ${id}。密钥找不回来。`, action: "删除", run: () => act(() => call("DELETE", `clients/${encodeURIComponent(id)}`), "已删除 " + id) }); }} />
      </View>
    </Row>
  );
}

function Keys() {
  const url = () => "http://" + state()!.address.replace("0.0.0.0", "127.0.0.1");
  return (
    <Card title="访问密钥" icon="key" flush>
      <Row title="网关地址" note="OpenAI 类客户端用带 /v1 的">
        <View class="items-end gap-1.5">
          <View class="flex-row items-center gap-2"><Label mono text={url()} /><View class="w-24 items-start"><Button size="sm" icon="copy" text="复制" onPress={() => void copy(url())} /></View></View>
          <View class="flex-row items-center gap-2"><Label mono text={url() + "/v1"} /><View class="w-24 items-start"><Button size="sm" icon="copy" text="复制 /v1" onPress={() => void copy(url() + "/v1")} /></View></View>
        </View>
      </Row>
      <Each of={state()!.clients} key={(one) => one.id}>{(one) => <Key client={one()} />}</Each>
      <Row title="新建密钥" note={state()!.clients.length ? "起个名字，比如用它的客户端" : "还没有密钥，客户端要带密钥才能调用网关"}>
        <View class="flex-row items-center gap-2"><TextField class="w-48" label="密钥名字" placeholder="名字" value={clientName()} onChange={clientName.set} onSubmit={addClient} /><Button size="sm" text="新建" disabled={!clientName().trim()} onPress={addClient} /></View>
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
    <Card title="网络" icon="address" flush>
      <Row title="监听地址" note={state()!.address === state()!.listen ? "正在使用 " + state()!.address : `实际在 ${state()!.address}：改了还没重启，或端口被占`} tone={state()!.address === state()!.listen ? "muted" : "yellow"}>
        <Edit label="监听地址" value={state()!.listen} onSave={(value) => save({ "/server/listen": value }, { "/server/listen": state()!.listen })} />
      </Row>
      <Row title="局域网访问" note={wide() ? (addresses().length ? "同一网络的设备用 " + addresses().map((ip) => ip + ":" + port()).join("、") : phone()?.error || "没有找到局域网地址") : "现在只有这台电脑能连"}>
        <Switch label="局域网访问" on={wide()} onChange={setWide} />
      </Row>
      <Row title="允许的访问地址" note="用别的地址或域名打开管理页时填，多个用逗号隔开">
        <Edit label="允许的访问地址" placeholder="192.168.1.5" value={state()!.allowed_hosts.join(", ")} onSave={(value) => save({ "/server/allowed_hosts": value.split(/[,，\s]+/).filter(Boolean) }, { "/server/allowed_hosts": state()!.allowed_hosts })} />
      </Row>
      <Row title="手机管理口令" note={phone()?.key ? "已生成。拿到它的人能改所有设置" : "默认没有。生成后手机可以登录这个管理页"}>
        <View class="flex-row items-center gap-2">
          <If when={phone()?.key}>{(key) => <><CopyButton label="复制手机口令" text={() => key()} /><Button size="sm" variant="danger" text="作废" onPress={() => ask.set({ title: "作废手机口令", text: "用这个口令登录的手机会马上退出。", action: "作废", run: () => act(() => call("DELETE", "phone"), "已作废") })} /></>}</If>
          <Button size="sm" text={phone()?.key ? "换一把" : "生成"} onPress={() => { const run = () => act(() => call("POST", "phone"), "已生成手机口令"); if (phone()?.key) ask.set({ title: "换一把手机口令", text: "原来的口令马上失效。", action: "换一把", run }); else void run(); }} />
        </View>
      </Row>
      <Row title="总代理" note="渠道和账号可以单独设。留空是不用代理">
        <Edit label="总代理" placeholder="http://127.0.0.1:7890" value={state()!.proxy} onSave={(value) => save({ "/server/proxy": value }, { "/server/proxy": state()!.proxy })} />
      </Row>
    </Card>
  );
}

const DAYS = [7, 30, 90, 180, 365];
const LIMITS = [128, 512, 1024, 4096, 10240];
function Keep(props: { field: "detail_days" | "finding_days" | "max_mb"; title: string; note: string; options: number[]; unit: string }) {
  const now = () => state()!.storage[props.field];
  const options = () => [...new Set([...props.options, now()])].sort((a, b) => a - b).map((n) => ({ value: String(n), text: n + props.unit }));
  const pick = (value: string | null) => {
    if (!value) return;
    const before = now();
    const path = "/storage/" + props.field;
    // 调小会删掉旧数据，删了回不来。
    if (Number(value) < before) ask.set({ title: props.title + "改小", text: `从 ${before}${props.unit} 改成 ${value}${props.unit}，超出的旧记录会删掉，找不回来。`, action: "改小", run: () => save({ [path]: Number(value) }) });
    else void save({ [path]: Number(value) }, { [path]: before });
  };
  return <Row title={props.title} note={props.note}><Select class="w-32" label={props.title} value={String(now())} options={options()} onChange={pick} /></Row>;
}
function Storage() {
  return (
    <Card title="存储" icon="cache" flush>
      <Row title={disk() ? `已用 ${size(disk()!.disk_bytes)}，上限 ${size(disk()!.limit_bytes)}` : "正在读取占用"} note={disk()?.error || (disk()?.oldest_ms ? "最早的明细：" + T.date(disk()!.oldest_ms) : "还没有请求明细")} tone={disk()?.error ? "red" : "muted"}>
        <Button size="sm" text="现在清理" onPress={() => ask.set({ title: "现在清理", text: "按下面的期限和上限删掉旧记录，删了找不回来。", action: "清理", run: () => act(() => call("POST", "storage/clean"), "已开始清理") })} />
      </Row>
      <Row title="数据目录" note={state()!.data_dir}><CopyButton label="复制数据目录" text={() => state()!.data_dir} /></Row>
      <Each of={parts()} key={(one) => one.kind}>{(one) => <Part part={one()} />}</Each>
      <Keep field="detail_days" title="请求明细保留" note="超过的自动删，小时汇总不删" options={DAYS} unit=" 天" />
      <Keep field="finding_days" title="检测结论保留" note="超过的自动删" options={DAYS} unit=" 天" />
      <Keep field="max_mb" title="数据库上限" note="超了先删最旧的正文、头和明细" options={LIMITS} unit=" MB" />
    </Card>
  );
}

const PARTS: Record<string, string> = { requests: "请求记录和汇总", headers: "请求头和响应头", bodies: "失败请求的正文", logs: "日志", backups: "旧数据库备份", config_backups: "配置备份", prices: "价表缓存", free: "空闲空间" };
const CLEARS: Record<string, string> = { requests: "删掉全部请求明细和请求头，小时汇总不删", headers: "删掉全部请求头和响应头", logs: "删掉旧日志，正在写的不删", backups: "删掉旧的数据库备份", prices: "删掉下载过的价表" };
function Part(props: { part: StoragePart }) {
  const kind = () => props.part.kind;
  return (
    <Row title={PARTS[kind()] ?? kind()} note={size(props.part.bytes)}>
      <If when={CLEARS[kind()]}>{(text) => <Button size="sm" text="清理" onPress={() => { const k = kind(); ask.set({ title: "清理" + PARTS[k], text: text() + "。删了找不回来。", action: "清理", run: () => act(() => call("POST", "storage/clean/" + k), "已清理") }); }} />}</If>
    </Row>
  );
}

const allBackups = signal(false);
function Backups() {
  const list = () => [...(backups() ?? [])].sort((a, b) => b.n - a.n);
  return (
    <Card title="备份和恢复" icon="undo" flush>
      <If when={list().length} else={<Row title={backups() ? "还没有备份" : "正在读取备份"} note="改设置时会自动留一份配置" />}>
        <Each of={allBackups() ? list() : list().slice(0, 5)} key={(one) => one.n}>
          {(one) => (
            <Row title={when(one().n)} note={(one().bytes / 1024).toFixed(1) + " KB"}>
              <Button size="sm" text="恢复" onPress={() => { const n = one().n; ask.set({ title: "恢复配置", text: `换回 ${when(n)} 的配置，现在的渠道和设置会被替换。`, action: "恢复", run: () => act(() => call("POST", `config/backups/${n}/restore`), "已恢复") }); }} />
            </Row>
          )}
        </Each>
      </If>
      <If when={list().length > 5}><Row title={`共 ${list().length} 份`}><Button size="sm" variant="ghost" text={allBackups() ? "只看最近 5 份" : "全部列出"} onPress={() => allBackups.update((on) => !on)} /></Row></If>
    </Card>
  );
}

const busy = signal("");
async function check() {
  busy.set("check");
  await act(() => call("POST", "update/check"));
  busy.set("");
}
function About() {
  const found = () => {
    const u = update();
    if (!u) return "正在读取";
    if (u.error) return u.error;
    if (u.newer) return "有新版本 " + u.latest + (u.installed ? "" : "。便携版请到发布页下载");
    return u.checked_ms ? "已是最新，" + T.ago(u.checked_ms) + "检查过" : "还没检查过";
  };
  return (
    <Card title="关于和更新" icon="info" flush>
      <Row title={"elainahub " + state()!.version} note={found()} tone={update()?.error ? "red" : update()?.newer ? "yellow" : "muted"}>
        <View class="flex-row items-center gap-2">
          <If when={update()?.newer && update()?.url}><CopyButton label="复制发布页地址" text={() => update()!.url!} /></If>
          <If when={update()?.newer && update()?.installed}><Button size="sm" variant="primary" text="安装并重启" onPress={() => ask.set({ title: "安装更新", text: "网关会退出并重启，正在进行的请求会断开。", action: "安装", run: () => act(() => call("POST", "update/install"), "开始安装") })} /></If>
          <Button size="sm" icon="refresh" text="检查更新" busy={busy() === "check"} onPress={check} />
        </View>
      </Row>
      <Row title="关窗口后留在托盘" note="网关继续转发请求">
        <Switch label="关窗口后留在托盘" on={state()!.close_to_tray} onChange={(on) => void save({ "/window/close_to_tray": on }, { "/window/close_to_tray": !on })} />
      </Row>
      <If when={update()}>
        <Row title="更新渠道" note="预览版更早拿到新功能，也可能不稳定">
          <Segmented label="更新渠道" value={update()!.channel} options={[{ value: "release", text: "正式版" }, { value: "prerelease", text: "预览版" }]} onChange={(value) => void save({ "/update/channel": value }, { "/update/channel": update()!.channel })} />
        </Row>
        <Row title="自动检查更新" note="启动后和每 24 小时查一次">
          <Switch label="自动检查更新" on={update()!.auto} onChange={(on) => void save({ "/update/auto": on }, { "/update/auto": !on })} />
        </Row>
      </If>
    </Card>
  );
}

export function Settings() {
  const busyAsk = signal(false);
  effect(() => untracked(() => void load()));
  const confirm = async () => { busyAsk.set(true); await ask()?.run(); busyAsk.set(false); ask.set(null); };
  return (
    <If when={state()} else={<If when={problem()} else={<Empty icon="spin" title="正在读取设置" />}><Empty icon="warn" title="读不到设置" text={problem()}><Button text="重试" icon="refresh" variant="primary" onPress={load} /></Empty></If>}>
      <View class="w-full max-w-200 gap-3 self-center">
        <Keys />
        <Models />
        <Network />
        <Storage />
        <Backups />
        <About />
      </View>
      <Confirm open={!!ask()} onClose={() => ask.set(null)} title={ask()?.title ?? ""} text={ask()?.text ?? ""} action={ask()?.action ?? ""} danger busy={busyAsk()} onConfirm={confirm} />
    </If>
  );
}
