import { announce, cleanup, signal, Text, View } from "nsh";
import { t } from "nsh/i18n";
import { adopt, Failure, getSession, locked, openSignIn, type Session, signIn, useLanguage, why } from "../api";
import { Button, Card, Field, TextField } from "../ui";
import { here } from "./routes";

/** 地址里带来的一次性票没换成。 */
export const spent = signal(false);

const Note = (props: { text: string }) => <Text class="text-sm text-muted-foreground">{props.text}</Text>;

export function SignIn() {
  const info = signal<Session | undefined>(undefined);
  const down = signal("");
  const manual = signal(false);
  const text = signal("");
  const busy = signal(false);
  const wrong = signal("");
  const refused = signal("");
  const opened = signal(false);
  let timer: ReturnType<typeof setInterval> | undefined;
  const stop = () => clearInterval(timer);
  cleanup(stop);

  const load = async () => {
    busy.set(true);
    down.set("");
    try {
      const got = await getSession();
      useLanguage(got.language);
      info.set(got);
    } catch (error) {
      down.set(why(error));
      announce(down());
    }
    busy.set(false);
  };
  void load();

  /** 新开的页面登录后这一页跟着进去。只看 60 秒。 */
  const watch = () => {
    stop();
    let left = 60;
    timer = setInterval(() => {
      if (--left <= 0) stop();
      adopt().catch((error) => { stop(); refused.set(why(error)); announce(refused()); });
    }, 1000);
  };
  const open = async () => {
    if (busy()) return;
    busy.set(true);
    refused.set("");
    opened.set(false);
    watch();
    try {
      await openSignIn(here());
      opened.set(true);
      announce(t("shell.opened"));
    } catch (error) {
      refused.set(why(error));
      announce(refused());
    }
    busy.set(false);
  };
  const submit = async () => {
    const token = text().trim().replace(/^.*#t=/, "");
    if (!token || busy()) return;
    busy.set(true);
    wrong.set("");
    try {
      await signIn(token);
    } catch (error) {
      wrong.set(error instanceof Failure && error.status === 403 ? t("shell.token_refused") : why(error));
      announce(wrong());
    }
    busy.set(false);
  };
  const tokenForm = (help: string, main: boolean) => (
    <View class="gap-3">
      <Note text={help} />
      <Field label={t("shell.token")} error={wrong() || null}>
        <TextField secret label={t("shell.token")} placeholder={t("shell.token_hint")} value={text()} invalid={!!wrong()} onChange={(value) => text.set(value)} onSubmit={submit} />
      </Field>
      <Button text={t("shell.sign_in")} variant={main ? "primary" : "secondary"} busy={busy()} disabled={!text().trim()} onPress={submit} />
    </View>
  );

  return (
    <View class="flex-1 items-center justify-center bg-background p-4">
      <Card title={t("shell.title")} class="w-96 max-w-full">
        <If when={locked()}><Note text={t("shell.expired")} /></If>
        <If when={spent()}><Note text={t("shell.link_spent")} /></If>
        <If when={!info() && !down()}><Note text={t("shell.checking")} /></If>
        <If when={down()}>
          <Text class="text-sm text-destructive">{down()}</Text>
          <Button text={t("shell.retry")} variant="primary" busy={busy()} onPress={load} />
        </If>
        <If when={info()}>{(got) => (
          <If when={got().tray} else={tokenForm(got().local ? t("shell.token_terminal") : t("shell.token_phone"), true)}>
            <Note text={t("shell.open_note")} />
            <Button text={t("shell.open")} icon="external" variant="primary" busy={busy()} onPress={open} />
            <If when={opened()}><Note text={t("shell.opened")} /></If>
            <If when={refused()}><Text class="text-sm text-destructive">{refused()}</Text></If>
            <If when={manual()} else={<Button text={t("shell.use_token")} variant="ghost" onPress={() => manual.set(true)} />}>
              {tokenForm(t("shell.token_terminal_tray"), false)}
            </If>
          </If>
        )}</If>
      </Card>
    </View>
  );
}
