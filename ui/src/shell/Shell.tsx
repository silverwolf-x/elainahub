import { colorScheme, setColorScheme, signal, Storage, Text, View, windowSize } from "nsh";
import { Button as Base } from "nsh/base";
import { adminToken, locked, restore, signIn } from "../api";
import { Board, Channels, Models, Plugins, Requests, Settings } from "../pages";
import { Button, Card, Field, Icon, IconButton, TextField, toast, Toaster } from "../ui";
import { RING, WASH } from "../ui/tokens";
import { go, PAGES, route, takeToken } from "./routes";

const ready = signal(false);
const fail = (error: unknown) => toast({ text: `浏览器没存下来，下次要重来：${error instanceof Error ? error.message : String(error)}`, tone: "red" });
const enter = (token: string) => signIn(token).catch(fail);

async function boot() {
  const given = takeToken();
  try {
    const theme = await Storage.getItem("theme");
    if (theme === "light" || theme === "dark") setColorScheme(theme);
    if (given) await signIn(given);
    else await restore();
  } catch (error) {
    fail(error);
  }
  ready.set(true);
}
void boot();

function flip() {
  const next = colorScheme() === "dark" ? "light" : "dark";
  Storage.setItem("theme", next).catch(fail);
  setColorScheme(next);
}
const narrow = () => windowSize().width < 760;

function Links() {
  return (
    <Each of={PAGES} key={(one) => one.id}>
      {(one) => {
        const on = () => route().page === one().id;
        return (
          <Base role="link" selected={on()} accessibilityLabel={one().title} onPress={() => go(one().id)}
            class={`${narrow() ? "h-11.5 flex-1 items-center justify-center gap-0.5" : "h-8.5 flex-row items-center gap-2.5 px-2.5"} rounded-(--radius) ${on() ? "bg-brand-soft" : "hover:bg-accent"} ${WASH} ${RING}`}>
            <Icon name={one().icon} tone={on() ? "brand" : "muted"} />
            <Text class={`${narrow() ? "text-xs" : "text-sm"} ${on() ? "font-semibold text-brand" : "text-foreground"}`}>{one().title}</Text>
          </Base>
        );
      }}
    </Each>
  );
}

function SignIn() {
  const text = signal("");
  const submit = () => { const token = text().trim().replace(/^.*#t=/, ""); if (token) enter(token); };
  return (
    <View class="flex-1 items-center justify-center bg-background p-4">
      <Card title="elainahub" class="w-96 max-w-full">
        <Text class="text-sm text-muted-foreground">输入口令，管理这台电脑上的网关。</Text>
        <Field label="口令" error={locked() ? "口令不对，或者已经失效。" : null}>
          <TextField secret label="口令" placeholder="口令或整条链接" value={text()} onChange={(value) => text.set(value)} onSubmit={submit} />
        </Field>
        <Button text="登录" variant="primary" disabled={!text().trim()} onPress={submit} />
      </Card>
    </View>
  );
}

export function Shell() {
  const at = (id: string) => route().page === id;
  return (
    <View class="flex-1 bg-background font-sans">
      <If when={adminToken() && !locked()} else={<If when={ready()}><SignIn /></If>}>
        <View class={narrow() ? "flex-1" : "flex-1 flex-row"}>
          <If when={!narrow()}>
            <View role="navigation" accessibilityLabel="主导航" class="w-50 gap-0.5 border-r border-border bg-card px-2.5 pb-3">
              <View class="h-14 flex-row items-center gap-2.5 px-2">
                <View class="size-6 items-center justify-center rounded-(--radius) bg-primary"><Text class="font-semibold text-primary-foreground">e</Text></View>
                <Text class="text-sm font-semibold text-foreground">elainahub</Text>
              </View>
              <Links />
            </View>
          </If>
          <View class="min-h-0 min-w-0 flex-1">
            <View class="h-14 flex-row items-center gap-3 border-b border-border bg-card px-5">
              <Text role="header" accessibilityLevel={1} class="flex-1 text-xl font-semibold text-foreground">{PAGES.find((one) => one.id === route().page)!.title}</Text>
              <IconButton size="md" icon={colorScheme() === "dark" ? "sun" : "moon"} label={colorScheme() === "dark" ? "换成浅色" : "换成深色"} onPress={flip} />
            </View>
            <View class={`min-h-0 flex-1 gap-3 ${narrow() ? "p-3" : "px-5 pb-6 pt-3.5"}`}>
              <If when={at("board")}><Board /></If>
              <If when={at("requests")}><Requests /></If>
              <If when={at("channels")}><Channels /></If>
              <If when={at("models")}><Models /></If>
              <If when={at("plugins")}><Plugins /></If>
              <If when={at("settings")}><Settings /></If>
            </View>
          </View>
          <If when={narrow()}><View role="navigation" accessibilityLabel="主导航" class="flex-row border-t border-border bg-card p-1"><Links /></View></If>
        </View>
      </If>
      <Toaster />
    </View>
  );
}
