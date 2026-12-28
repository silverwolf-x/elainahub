import { cleanup, colorScheme, effect, type JSX, Scroll, setColorScheme, signal, Storage, Text, View, windowSize } from "nsh";
import { Button as Base } from "nsh/base";
import { t } from "nsh/i18n";
import { adminToken, followLanguage, locked, redeem, restore, signIn, why } from "../api";
import { followPlugins } from "../pages/plugins/data";
import { Board, Channels, Models, Plugins, Requests, Settings } from "../pages";
import { RequestsHead } from "../pages/Requests";
import { BoardHead } from "../pages/Board";
import { ModelsHead } from "../pages/Models";
import { ChannelsHead } from "../pages/Channels";
import { Button, Card, Field, Icon, IconButton, TextField, toast, Toaster } from "../ui";
import { RING, WASH } from "../ui/tokens";
import { Banners } from "./Banners";
import { go, login, PAGES, route, takeLogin } from "./routes";

const ready = signal(false);
const fail = (error: unknown) => toast({ text: t("shell.not_saved", { why: why(error) }), tone: "red" });

async function boot() {
  try {
    const theme = await Storage.getItem("theme");
    if (theme === "light" || theme === "dark") setColorScheme(theme);
    await restore();
  } catch (error) {
    fail(error);
  }
  await enter();
  ready.set(true);
}
void boot();

/** 地址里带来的登录。换不成就留着原来的口令：点了旧链接时本来可能就进得去。 */
async function enter() {
  const given = takeLogin();
  if (!given) return;
  try {
    await (given.kind === "o" ? redeem(given.value) : signIn(given.value));
  } catch (error) {
    toast({ text: why(error), tone: "red" });
  }
}

function flip() {
  const next = colorScheme() === "dark" ? "light" : "dark";
  Storage.setItem("theme", next).catch(fail);
  setColorScheme(next);
}
const narrow = () => windowSize().width < 760;

/** 顶栏右边各页的主操作（时间范围、刷新、添加）。页面导出一个 XxxHead，在这里登记一行。 */
const HEADS: Partial<Record<string, () => JSX.Element>> = { board: BoardHead, requests: RequestsHead, channels: ChannelsHead, models: ModelsHead };

/** 不是表格的页整页滚。每次切进来都是新的滚动容器，所以从顶部开始；表格页自己滚，不套这一层。 */
const scrolled = (children: JSX.Element) => <Scroll class="min-h-0 flex-1" contentClass="gap-3">{children}</Scroll>;

function Links() {
  return (
    <Each of={PAGES} key={(one) => one.id}>
      {(one) => {
        const on = () => route().page === one().id;
        return (
          <Base role="link" selected={on()} accessibilityLabel={t(`nav.${one().id}`)} onPress={() => go(one().id)}
            class={`${narrow() ? "h-11.5 flex-1 items-center justify-center gap-0.5" : "h-8.5 flex-row items-center gap-2.5 px-2.5"} rounded-(--radius) ${on() ? "bg-brand-soft" : "hover:bg-accent"} ${WASH} ${RING}`}>
            <Icon name={one().icon} tone={on() ? "brand" : "muted"} />
            <Text class={`${narrow() ? "text-xs" : "text-sm"} ${on() ? "font-semibold text-brand" : "text-foreground"}`}>{t(`nav.${one().id}`)}</Text>
          </Base>
        );
      }}
    </Each>
  );
}

function SignIn() {
  const text = signal("");
  const busy = signal(false);
  const wrong = signal("");
  const submit = async () => {
    const token = text().trim().replace(/^.*#t=/, "");
    if (!token || busy()) return;
    busy.set(true);
    wrong.set("");
    try {
      await signIn(token);
    } catch (error) {
      wrong.set(why(error));
    }
    busy.set(false);
  };
  return (
    <View class="flex-1 items-center justify-center bg-background p-4">
      <Card title="elainahub" class="w-96 max-w-full">
        <Text class="text-sm text-muted-foreground">{t("shell.intro")}</Text>
        <Field label={t("shell.token")} error={wrong() || (locked() ? t("shell.wrong_token") : null)}>
          <TextField secret label={t("shell.token")} placeholder={t("shell.token_hint")} value={text()} onChange={(value) => text.set(value)} onSubmit={submit} />
        </Field>
        <Button text={t("shell.sign_in")} variant="primary" busy={busy()} disabled={!text().trim()} onPress={submit} />
      </Card>
    </View>
  );
}

export function Shell() {
  const at = (id: string) => route().page === id;
  effect(() => { if (ready() && login()) void enter(); });
  cleanup(followLanguage());
  cleanup(followPlugins());
  return (
    <View class="flex-1 bg-background font-sans">
      <If when={adminToken() && !locked()} else={<If when={ready()}><SignIn /></If>}>
        <View class={narrow() ? "flex-1" : "flex-1 flex-row"}>
          <If when={!narrow()}>
            <View role="navigation" accessibilityLabel={t("shell.nav")} class="w-50 gap-0.5 border-r border-border bg-card px-2.5 pb-3">
              <View class="h-14 flex-row items-center gap-2.5 px-2">
                <View class="size-6 items-center justify-center rounded-(--radius) bg-primary"><Text class="font-semibold text-primary-foreground">e</Text></View>
                <Text class="text-sm font-semibold text-foreground">elainahub</Text>
              </View>
              <Links />
            </View>
          </If>
          <View class="min-h-0 min-w-0 flex-1">
            <View class="h-14 flex-row items-center gap-3 border-b border-border bg-card px-5">
              <Text role="header" accessibilityLevel={1} class="flex-1 text-xl font-semibold text-foreground">{t(`nav.${route().page}`)}</Text>
              <Each of={[route().page]} key={(page) => page}>{(page) => HEADS[page()]?.()}</Each>
              <IconButton size="md" icon={colorScheme() === "dark" ? "sun" : "moon"} label={colorScheme() === "dark" ? t("shell.light") : t("shell.dark")} onPress={flip} />
            </View>
            <View class={`min-h-0 flex-1 gap-3 ${narrow() ? "p-3" : "px-5 pb-6 pt-3.5"}`}>
              <Banners />
              <If when={at("board")}><Board /></If>
              <If when={at("requests")}><Requests /></If>
              <If when={at("channels")}><Channels /></If>
              <If when={at("models")}>{scrolled(<Models />)}</If>
              <If when={at("plugins")}>{scrolled(<Plugins />)}</If>
              <If when={at("settings")}>{scrolled(<Settings />)}</If>
            </View>
          </View>
          <If when={narrow()}><View role="navigation" accessibilityLabel={t("shell.nav")} class="flex-row border-t border-border bg-card p-1"><Links /></View></If>
        </View>
      </If>
      <Toaster />
    </View>
  );
}