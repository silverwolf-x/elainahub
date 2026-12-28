import { t } from "nsh/i18n";
import { signal, View } from "nsh";
import { type Account, type Channel, fingerprint, rediscover, say, why } from "../../api";
import { Button, Confirm, Label } from "../../ui";
import { load } from "./state";

/** 一次测完模型指纹和隐藏提示词。按下先说清发几次请求。 */
export function FullTest(props: { channel: Channel; account?: Account }) {
  const asking = signal(false);
  const step = signal(0);
  const lines = signal<string[]>([]);
  const add = (line: string) => lines.update((all) => [...all, line]);
  const start = async () => {
    asking.set(false);
    lines.set([]);
    step.set(1);
    let account = props.account?.id;
    let model: string | undefined;
    // 指纹插件关着或没测成时，隐藏提示词照测。
    try {
      const got = await fingerprint(props.channel.id, account);
      ({ account, model } = got);
      add(got.top.length ? t("channels.fp_result", { model: got.model, valid: got.valid, top: got.top.map(([id, score]) => `${id} ${score.toFixed(2)}`).join(", ") }) : t("channels.fp_none", { model: got.model }));
      if (got.error) add(say(got.error));
    } catch (error) {
      add(why(error));
    }
    step.set(2);
    try {
      const after = await rediscover(props.channel.id, true, account, model);
      const check = after.hidden.filter((one) => one.account === (account ?? one.account) && one.model === (model ?? one.model)).at(-1);
      if (check) add([say(check.say), check.error && say(check.error)].filter(Boolean).join(" · "));
      await load();
    } catch (error) {
      add(why(error));
    }
    step.set(0);
  };
  return (
    <View class="gap-2">
      <Button text={t("common.test")} icon="test" busy={step() > 0} onPress={() => asking.set(true)} />
      <Confirm open={asking()} onClose={() => asking.set(false)} title={t("common.test")} text={t("channels.fp_confirm")} action={t("common.test")} onConfirm={start} />
      <If when={step() > 0}><Label size="xs" tone="muted" text={step() === 1 ? t("channels.fp_step1") : t("channels.fp_step2")} /></If>
      <Each of={lines()} key={(one) => one}>{(one) => <Label wrap text={one()} />}</Each>
    </View>
  );
}
