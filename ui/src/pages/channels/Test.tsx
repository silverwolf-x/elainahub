import { t } from "nsh/i18n";
import { signal, View } from "nsh";
import { type Account, type Channel, fingerprint, rediscover, say, why } from "../../api";
import { Button, Label } from "../../ui";
import { load, testable } from "./state";

/** 按渠道 c3 或账号 a5 放，离开页面再回来还看得到。step 是正在测第几步，0 是测完了。 */
const runs = signal<Record<string, { step: number; lines: string[] }>>({});
export const testing = (id: string) => (runs()[id]?.step ?? 0) > 0;
export const tested = (id: string) => id in runs();

/** 一次测完模型指纹和隐藏提示词。 */
export async function fullTest(channel: Channel, only?: Account) {
  const id = only ? `a${only.id}` : `c${channel.id}`;
  if (testing(id)) return;
  const lines: string[] = [];
  const put = (step: number) => runs.update((all) => ({ ...all, [id]: { step, lines: [...lines] } }));
  put(1);
  let account = (only ?? testable(channel))?.id;
  let model: string | undefined;
  // 指纹插件关着或没测成时，隐藏提示词照测。
  try {
    const got = await fingerprint(channel.id, account);
    ({ account, model } = got);
    lines.push(got.top.length ? t("channels.fp_result", { model: got.model, valid: got.valid, top: got.top.map(([name, score]) => `${name} ${score.toFixed(2)}`).join(", ") }) : t("channels.fp_none", { model: got.model }));
    if (got.error) lines.push(say(got.error));
  } catch (error) {
    lines.push(why(error));
  }
  put(2);
  try {
    const after = await rediscover(channel.id, true, account, model);
    const check = after.hidden.filter((one) => one.account === (account ?? one.account) && one.model === (model ?? one.model)).at(-1);
    if (check) lines.push([say(check.say), check.error && say(check.error)].filter(Boolean).join(" · "));
    await load();
  } catch (error) {
    lines.push(why(error));
  }
  put(0);
}

/** 按下就测，提示里写明发几次请求。 */
export function FullTest(props: { channel: Channel; account?: Account }) {
  const id = () => (props.account ? `a${props.account.id}` : `c${props.channel.id}`);
  return <Button text={t("common.test")} icon="test" variant="primary" busy={testing(id())} tip={t("channels.fp_tip")} onPress={() => void fullTest(props.channel, props.account)} />;
}

/** 没测也占一行：按下“测试”时进度行填进来，下面不跳。 */
export function TestResult(props: { id: string }) {
  return (
    <View class="min-h-4 gap-1">
      <If when={runs()[props.id]}>{(run) => (
        <>
          <Each of={run().lines} key={(one) => one}>{(one) => <Label wrap text={one()} />}</Each>
          <If when={run().step > 0}><Label size="xs" tone="muted" text={run().step === 1 ? t("channels.fp_step1") : t("channels.fp_step2")} /></If>
        </>
      )}</If>
    </View>
  );
}
