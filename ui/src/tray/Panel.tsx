import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button as Base } from "nsh/base";
import { adminToken, call, configure, Failure, listen, listRequests, locked, online, type Row, type Stats } from "../api";
import { count, duration, money, percent, tokens, until } from "../text";
import { Bar, Button, Card, CopyButton, Icon, IconButton, Label, type StatItem, Stats as Numbers, StateMark, toast, Toaster } from "../ui";
import { RING, WASH } from "../ui/tokens";

// 字段照 GET /api/state，只写面板用到的。
interface Quota { label: string; used_permille: number; reset_at_ms: number }
interface Account {
  id: number; label: string; enabled: boolean; inflight: number;
  status: { state: string; reason?: string }; windows: Quota[];
  balance: { left: number | null; currency: string; low: boolean; unlimited: boolean } | null;
}
interface Channel { id: number; name: string; enabled: boolean; accounts: Account[] }
interface State {
  channels: Channel[];
  clients: { id: string; enabled: boolean; usable: boolean }[];
  banners: { level: string; message_zh: string }[];
  plugins: { id: string; enabled: boolean; stopped: string }[];
}
interface Guard { account_id: number; state: string; still_used: boolean }
interface Shown { state: State; guard: Guard[]; recent: Row[]; stats: Stats }

const SLOTS = 3;
/** 额度用掉这么多就提醒，千分之几。 */
const NEARLY_USED = 900;
const url = process.env.ELAINAHUB_URL ?? "";
const say = (error: unknown) => (error instanceof Error ? error.message : String(error));
const shown = signal<Shown | null>(null);
const problem = signal("");

/** 口令只放内存。api.ts 的 redeem 会存盘，这里不能用。 */
async function enter() {
  configure(url);
  const { token } = await call<{ token: string }>("POST", "session", { ticket: process.env.ELAINAHUB_TICKET ?? "" }, "");
  adminToken.set(token);
}

async function load() {
  const midnight = new Date().setHours(0, 0, 0, 0);
  const [state, recent, today] = await Promise.all([
    call<State>("GET", "state"),
    listRequests({ limit: 5 }),
    listRequests({ limit: 1, since: midnight, stats: "1" }),
  ]);
  const watched = state.plugins.some((one) => one.id === "codex-guard" && one.enabled && !one.stopped);
  const guard = watched ? (await call<{ items: Guard[] }>("GET", "guard")).items : [];
  if (!today.stats) throw new Failure("服务器没有给出今天的合计。", "bad_json", 200);
  shown.set({ state, guard, recent: recent.items, stats: today.stats });
}

/** 有变化才取，一秒最多一次。取的时候又变了，取完再取一次。 */
function follow() {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let busy = false;
  let again = false;
  const run = async () => {
    timer = undefined;
    if (busy) { again = true; return; }
    busy = true;
    try {
      await load();
      problem.set("");
    } catch (error) {
      problem.set(say(error));
    }
    busy = false;
    if (again) { again = false; later(); }
  };
  const later = () => { timer ??= setTimeout(() => void run(), shown() ? 1000 : 0); };
  later(); // 推送没连上也要有数据
  const stop = listen(later);
  return () => { clearTimeout(timer); stop(); };
}

/** 交给主程序做：打开浏览器，或者整个退出。 */
const act = (action: { open: number | null } | "quit") => call("POST", "panel", action).catch((error) => toast({ text: say(error), tone: "red" }));

const live = (state: State) => state.channels.filter((one) => one.enabled);
const accounts = (state: State) => live(state).flatMap((channel) => channel.accounts.map((account) => ({ channel, account })));
const current = (quota: Quota) => !quota.reset_at_ms || quota.reset_at_ms > Date.now();

/** 要留意的账号，最急的在前。 */
function attention({ state, guard }: Shown) {
  const found: { key: number; rank: number; name: string; why: string }[] = [];
  for (const { channel, account } of accounts(state)) {
    const { status, balance } = account;
    if (status.state === "disabled") continue;
    const dull = guard.find((one) => one.account_id === account.id && one.state === "degraded");
    const fullest = account.windows.filter(current).sort((a, b) => b.used_permille - a.used_permille)[0];
    const hit: [number, string] | undefined =
      status.state === "needs_login" ? [0, "要重新登录"]
      : status.state === "restricted" ? [1, `被上游限制：${status.reason ?? ""}`]
      : dull ? [2, dull.still_used ? "Codex 降智，没有别的账号，仍在用" : "Codex 降智，先用别的账号"]
      : fullest && fullest.used_permille >= NEARLY_USED ? [3, `${fullest.label} 额度已用 ${percent(fullest.used_permille / 1000)}`]
      : balance?.low ? [4, "余额不足"]
      : undefined;
    if (hit) found.push({ key: account.id, rank: hit[0], name: `${channel.name} · ${account.label}`, why: hit[1] });
  }
  return found.sort((a, b) => a.rank - b.rank).slice(0, SLOTS);
}

function today({ stats }: Shown): StatItem[] {
  const note = (text: string, tone: "muted" | "red" = "muted") => <Label text={text} size="xs" tone={tone} />;
  const { usage } = stats;
  return [
    { key: "cost", label: "今日花费", icon: "cost", value: !stats.count ? "—" : stats.cost_usd == null ? "未定价" : money(stats.cost_usd), note: note(stats.cost_unknown ? `${count(stats.cost_unknown)} 个没有价格` : "") },
    { key: "count", label: "请求", icon: "requests", value: count(stats.count), note: note(stats.failed ? `失败 ${count(stats.failed)}` : "没有失败", stats.failed ? "red" : "muted") },
    { key: "tokens", label: "词元", icon: "input", value: tokens(usage.input + usage.cache_read + usage.cache_write + usage.output), note: note(stats.cache_rate == null ? "" : `缓存 ${percent(stats.cache_rate)}`) },
    { key: "first", label: "首字", icon: "output", value: stats.ttft_ms == null ? "—" : duration(stats.ttft_ms) },
  ];
}

const running = ({ state }: Shown) => live(state).filter((one) => one.accounts.some((account) => account.inflight > 0)).map((one) => one.name).join("、");
const quotas = ({ state }: Shown) => accounts(state).filter(({ account }) => account.windows.length).slice(0, SLOTS);
const balances = ({ state }: Shown) => accounts(state).filter(({ account }) => account.balance?.left != null && !account.balance.unlimited).slice(0, SLOTS);
const level = (permille: number) => (permille >= NEARLY_USED ? "red" : permille >= 700 ? "yellow" : "default");
const sign = (currency: string) => (currency === "CNY" ? "¥" : currency === "USD" ? "$" : `${currency} `);

function Recent(props: { row: Row }) {
  const ok = () => props.row.result === "ok";
  const title = () => `${props.row.client || props.row.plugin || "网关"} → ${props.row.channel || "没有选出渠道"}`;
  return (
    <Base accessibilityLabel={`打开请求 ${title()}`} onPress={() => void act({ open: props.row.id })} class={`gap-0.5 rounded-md px-2 py-1 hover:bg-accent ${WASH} ${RING}`}>
      <Label text={title()} tone={ok() ? "default" : "red"} />
      <View class="flex-row gap-2">
        <Label text={props.row.model} size="xs" tone="muted" grow />
        <Label text={`${props.row.cost_usd == null ? "未定价" : money(props.row.cost_usd)} · ${duration(props.row.duration_ms)}`} size="xs" tone="muted" />
      </View>
    </Base>
  );
}

function Body(props: { data: Shown }) {
  return (
    <>
      <Numbers items={today(props.data)} columns={2} />
      <Card>
        <View class="flex-row items-center gap-2">
          <Icon name={running(props.data) ? "spin" : "ok"} size="sm" tone={running(props.data) ? "blue" : "muted"} />
          <Label text={running(props.data) ? `进行中：${running(props.data)}` : "现在没有请求"} tone={running(props.data) ? "default" : "muted"} grow />
        </View>
      </Card>
      <If when={attention(props.data).length}>
        <Card title="要留意" icon="warn">
          <Each of={attention(props.data)} key={(one) => one.key}>
            {(one) => <View class="flex-row gap-2"><Label text={one().name} grow tip={one().name} /><Label text={one().why} tone="yellow" tip={one().why} /></View>}
          </Each>
        </Card>
      </If>
      <If when={quotas(props.data).length}>
        <Card title="额度已用">
          <Each of={quotas(props.data)} key={(one) => one.account.id}>
            {(one) => (
              <View class="gap-1">
                <Label text={`${one().account.label} · ${one().channel.name}`} />
                <Each of={one().account.windows.filter(current).slice(0, 2)} key={(quota) => quota.label}>
                  {(quota) => (
                    <View class="flex-row items-center gap-2">
                      <Label text={quota().label} size="xs" tone="muted" />
                      <Bar value={quota().used_permille / 1000} label={quota().label} tone={level(quota().used_permille)} />
                      <Label text={percent(quota().used_permille / 1000)} size="xs" />
                      <Label text={quota().reset_at_ms ? until(quota().reset_at_ms) : ""} size="xs" tone="muted" />
                    </View>
                  )}
                </Each>
              </View>
            )}
          </Each>
        </Card>
      </If>
      <If when={balances(props.data).length}>
        <Card title="余额" icon="balance">
          <Each of={balances(props.data)} key={(one) => one.account.id}>
            {(one) => <View class="flex-row gap-2"><Label text={`${one().channel.name} · ${one().account.label}`} grow /><Label strong text={sign(one().account.balance!.currency) + one().account.balance!.left!.toFixed(2)} /></View>}
          </Each>
        </Card>
      </If>
      <If when={props.data.recent.length} else={<Card><Label text="还没有请求。把客户端接到网关，发一句话，这里就会出现。" tone="muted" wrap /></Card>}>
        <View class="shrink-0"><Each of={props.data.recent} key={(row) => row.id}>{(row) => <Recent row={row()} />}</Each></View>
      </If>
    </>
  );
}

/** 第一把能用的客户端密钥，按下时才取。 */
async function key() {
  const client = shown()?.state.clients.find((one) => one.enabled && one.usable);
  if (!client) throw new Error("没有可用的密钥");
  return (await call<{ key: string }>("GET", `clients/${encodeURIComponent(client.id)}/key`)).key;
}

export function Panel() {
  let stop = () => {};
  enter().then(() => { stop = follow(); }, (error) => problem.set(say(error)));
  cleanup(() => stop());
  const trouble = () => problem() || (locked() ? "口令失效了，请关掉面板重新打开。" : !online() ? "和主程序的连接断了，正在重连。" : shown()?.state.banners.find((one) => one.level === "error")?.message_zh) || "";
  return (
    <View class="flex-1 gap-2 bg-background p-3">
      <View class="gap-1">
        <View class="flex-row items-center gap-2">
          <Text class="text-base font-bold text-foreground">elainahub</Text>
          <If when={shown() || trouble()}><StateMark text={trouble() ? "有问题" : "运行中"} icon={trouble() ? "bad" : "ok"} tone={trouble() ? "red" : "green"} /></If>
        </View>
        <If when={trouble()}><Label text={trouble()} tone="red" wrap /></If>
      </View>
      <Scroll class="min-h-0 flex-1">
        <View class="gap-2">
          <If when={shown()} else={<Label text={problem() ? "" : "正在读取…"} tone="muted" />}>{(data) => <Body data={data()} />}</If>
        </View>
      </Scroll>
      <View class="flex-row items-center gap-1">
        <Button text="打开管理页" icon="external" variant="primary" size="sm" onPress={() => void act({ open: null })} />
        <View class="flex-1" />
        <Label text="地址" size="xs" tone="muted" />
        <CopyButton text={url} label="复制地址" />
        <Label text="密钥" size="xs" tone="muted" />
        <CopyButton text={key} label="复制密钥" />
        <IconButton icon="power" label="退出" onPress={() => void act("quit")} />
      </View>
      <Toaster />
    </View>
  );
}
