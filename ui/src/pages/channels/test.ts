import { t } from "nsh/i18n";
import { signal } from "nsh";
import { type Account, type Channel, Failure, fingerprint, type Fingerprint, say, type Verdict, why } from "../../api";
import * as T from "../../text";
import { type IconName, toast, type Tone } from "../../ui";
import { load, loadPrints, refusedKey } from "./state";

/** 一次测试。got 和 error 都空着就是正在测。 */
export interface Run { got?: Fingerprint; error?: string }
/** 按渠道 c3、账号 a5 或模型 m3/gpt-5 放，离开页面再回来还看得到。 */
const runs = signal<Record<string, Run>>({});
export const runOf = (key: string): Run | undefined => runs()[key];
export const testing = (key: string) => { const run = runOf(key); return !!run && !run.got && !run.error; };
export const keyOf = (channel: number, account?: number, model?: string) => (model ? `m${channel}/${model}` : account ? `a${account}` : `c${channel}`);
/** 客户端登录只在客户端请求时能用，网关自己发不了。 */
export const testable = (channel: Channel) => channel.accounts.some((one) => one.enabled && one.kind !== "client_login");

/** 渠道里一个模型都没有时，网关只说缺少模型名。为什么没有，页面已经知道，先说它。 */
function untested(channel: Channel, account: Account | undefined, error: unknown) {
  if (!(error instanceof Failure && error.said?.key === "error.model_missing")) return why(error);
  const reason = channel.check?.reason ?? (account ? [account] : channel.accounts).map(refusedKey).find(Boolean);
  return reason ? t("channels.no_model_why", { why: say(reason) }) : t("channels.not_read");
}

/** 测试只有模型指纹这一种。没写账号和模型时网关挑能用的账号和最便宜的模型。 */
async function one(channel: Channel, account: Account | undefined, model: string, hidden: boolean): Promise<Run> {
  const key = keyOf(channel.id, account?.id, model);
  const put = (run: Run) => { runs.update((all) => ({ ...all, [key]: run })); return run; };
  put({});
  try {
    const got = await fingerprint(channel.id, account?.id, model, hidden);
    return put(got.valid ? { got } : { got, error: say(got.error) });
  } catch (error) {
    return put({ error: untested(channel, account, error) });
  }
}
export async function test(channel: Channel, account?: Account, model = "") {
  if (testing(keyOf(channel.id, account?.id, model))) return;
  await one(channel, account, model, true);
  await Promise.all([loadPrints(), load()]);
}
/** 一批一起测，同时 4 个，不量隐藏提示词。结论写在各行，没测成的点名。 */
export async function testAll(list: { channel: Channel; account?: Account }[]) {
  const waiting = list.filter(({ channel, account }) => (account ? account.kind !== "client_login" : testable(channel)) && !testing(keyOf(channel.id, account?.id)));
  const bad: string[] = [];
  let first = "";
  const work = async () => {
    for (let next = waiting.shift(); next; next = waiting.shift()) {
      const { error } = await one(next.channel, next.account, "", false);
      if (error) { first ||= error; bad.push(next.account ? T.accountName(next.account) : next.channel.name); }
    }
  };
  const n = waiting.length;
  await Promise.all([work(), work(), work(), work()]);
  await loadPrints();
  toast(bad.length ? { text: t("channels.tests_failed", { names: T.list(bad), why: first }), tone: "red" } : t("channels.tests_done", { n }));
}

/** 结论怎么画、怎么说。 */
export const VERDICT: Record<Verdict, { icon: IconName; tone: Tone; readonly word: string; text: (model: string, first: string) => string }> = {
  match: { icon: "ok", tone: "green", get word() { return t("channels.word_match"); }, text: (model) => t("channels.fp_match", { model }) },
  mismatch: { icon: "bad", tone: "red", get word() { return t("channels.word_mismatch"); }, text: (model, first) => t("channels.fp_mismatch", { model, first }) },
  unknown: { icon: "info", tone: "muted", get word() { return t("channels.word_unknown"); }, text: (model, first) => t("channels.fp_unknown", { model, first }) },
  "": { icon: "info", tone: "muted", get word() { return t("channels.word_none"); }, text: (model) => t("channels.fp_none", { model }) },
};
