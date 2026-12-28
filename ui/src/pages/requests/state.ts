import { t } from "nsh/i18n";
import { batch, computed, signal } from "nsh";
import { listRequests, type RequestQuery, type Row, type Stats } from "../../api";
import { route, setQuery } from "../../shell/routes";
import * as T from "../../text";
import { toast } from "../../ui";

const SPANS = [{ value: "today", get text() { return t("requests.today"); } }, { value: "week", get text() { return t("requests.week"); } }, { value: "month", get text() { return t("requests.month"); } }, { value: "all", get text() { return t("requests.all"); } }];
/** 能点来筛的类别，名字就是接口的参数名。 */
export const KINDS = ["model", "channel", "account", "client", "effort", "protocol", "stream", "result", "class", "key", "unpriced"] as const;
export type Kind = (typeof KINDS)[number];
const PAGE = 100;

/** 筛选条件只有一份，就在地址里。 */
export const query = computed(() => (route().page === "requests" ? route().query : {}));
export const session = () => query().session;
export const active = () => KINDS.filter((kind) => query()[kind]);
export function toggle(kind: Kind, value: string) {
  setQuery({ ...query(), [kind]: query()[kind] === value ? "" : value });
}
let before: Record<string, string> = {};
/** 只看一场对话；再点一次回到原来的筛选。 */
export function openSession(id: string) {
  if (session() === id) return leaveSession();
  if (!session()) before = query();
  setQuery({ session: id });
}
export const leaveSession = () => setQuery(before);
export const clear = () => setQuery({ range: query().range ?? "", since: query().since ?? "", until: query().until ?? "", session: session() ?? "" });

/** 地址里带 since（看板点某一天）时多出一档，写那天的日期。 */
export const ranges = () => (query().since ? [...SPANS, { value: "day", text: T.date(Number(query().since)) }] : SPANS);
export const range = () => (query().since ? "day" : query().range || "today");
export function pickRange(value: string) {
  if (value !== "day") setQuery({ ...query(), range: value, since: "", until: "" });
}

export const all = signal<Row[]>([]);
export const stats = signal<Stats | null>(null);
export const phase = signal<"loading" | "ready" | "failed">("loading");
export const problem = signal("");
export const more = signal(false);
export const paging = signal(false);
export const auto = signal(true);
/** 有人在看下面的行或开着抽屉时，新来的先不插，免得行跳走。mark 是停住时最上面那条。 */
export const mark = signal<number | null>(null);
export const rows = computed(() => { const top = mark(); return top === null ? all() : all().filter((row) => row.id <= top); });
export const waiting = () => all().length - rows().length;
export const top = signal(0);

function params(): RequestQuery {
  const { range, since, until, ...rest } = query();
  if (rest.session) return rest; // 看一场对话时，时间不挡它的早先几轮
  if (since) return { ...rest, since: Number(since), until: until ? Number(until) : undefined };
  if (range === "all") return rest;
  const days = { week: 7, month: 30 }[range as string];
  return { ...rest, since: days ? Date.now() - days * 864e5 : new Date().setHours(0, 0, 0, 0) };
}
let turn = 0;
/** 条件变了：重新取第一页和合计。 */
export async function reload() {
  const mine = ++turn;
  if (phase() === "failed") phase.set("loading");
  try {
    const page = await listRequests({ ...params(), limit: PAGE, stats: "1" });
    if (mine !== turn) return;
    batch(() => { all.set(page.items); stats.set(page.stats ?? null); more.set(page.items.length === PAGE); mark.set(null); phase.set("ready"); top.update((n) => n + 1); });
  } catch (error) {
    if (mine !== turn) return;
    batch(() => { phase.set("failed"); problem.set(error instanceof Error ? error.message : String(error)); });
  }
}
let due: ReturnType<typeof setTimeout> | undefined;
let last = 0;
/** 有新请求：半秒内只取一次，由服务器筛和算。断线重连也走这里，漏掉的一起补上。 */
export function refresh() {
  if (due !== undefined || phase() !== "ready") return;
  due = setTimeout(async () => {
    due = undefined;
    last = Date.now();
    const mine = turn;
    try {
      const page = await listRequests({ ...params(), limit: PAGE, stats: "1" });
      if (mine !== turn) return;
      const end = page.items.at(-1)?.id ?? 0;
      const full = page.items.length === PAGE;
      // 和手上的接不上，说明漏了不止一页：从头来，往下翻再取。
      const joins = all().some((row) => row.id >= end);
      batch(() => {
        all.set(full && joins ? page.items.concat(all().filter((row) => row.id < end)) : page.items);
        if (!full || !joins) more.set(full);
        stats.set(page.stats ?? null);
      });
    } catch (error) {
      console.warn("refresh", error); // 断线另有提示，连上会再取
    }
  }, Math.max(50, last + 500 - Date.now()));
}
export async function older() {
  const end = all().at(-1)?.id;
  if (paging() || !more() || end === undefined) return;
  const mine = turn;
  paging.set(true);
  try {
    const page = await listRequests({ ...params(), limit: PAGE, before: end });
    if (mine === turn) batch(() => { all.update((list) => list.concat(page.items)); more.set(page.items.length === PAGE); });
  } catch (error) {
    toast({ text: t("requests.older_failed", { why: error instanceof Error ? error.message : String(error) }), tone: "red", action: { get text() { return t("common.retry"); }, onPress: older } });
  }
  paging.set(false);
}

export type Part = "top" | "tries" | "cost" | "head";
export const opened = signal<{ id: number; part: Part } | null>(null);
export const open = (id: number, part: Part = "top") => opened.set({ id, part });
