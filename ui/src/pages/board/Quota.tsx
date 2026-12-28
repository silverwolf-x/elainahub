import { t } from "nsh/i18n";
import { Scroll, Text, View } from "nsh";
import * as T from "../../text";
import { go } from "../../shell/routes";
import { Bar, Brand, Button, Card, Empty, Tap } from "../../ui";
import { accounts } from "./data";

export const signedOut = () => accounts().filter((one) => one.account.enabled && one.account.status.state === "needs_login");
export const openAccount = (channel: number, account: number) => go("channels", String(channel), "accounts", String(account));
const nameOf = (one: { label: string; email: string; id: number }) => one.label || one.email || t("board.account_n", { id: one.id });

export function Quota() {
  const list = () => accounts().filter((one) => one.account.kind === "codex" || one.account.kind === "claude");
  return (
    <Card title={t("common.quota")} flush>
      <Scroll class="h-80">
        <If when={list().length} else={<Empty icon="account" title={t("board.no_accounts")}><Button text={t("board.go_add")} onPress={() => go("channels")} /></Empty>}>
          <Each of={list()} key={(one) => one.account.id}>
            {(one) => (
              <Tap label={t("board.see_account")} onPress={() => openAccount(one().channel, one().account.id)}>
                <View class="w-full gap-1 border-b border-line px-4 py-2">
                  <View class="flex-row items-center gap-1.5"><Brand name={one().account.kind === "claude" ? "anthropic" : "openai"} size="sm" /><Text class="truncate text-sm text-card-foreground">{nameOf(one().account)}</Text></View>
                  <If when={one().account.windows.length} else={<Text class="text-xs text-muted-foreground">{t("board.no_quota")}</Text>}>
                    <Each of={one().account.windows} key={(w) => w.label}>
                      {(w) => (
                        <View class="h-4.5 flex-row items-center gap-2">
                          <Text class="truncate w-8 text-xs text-muted-foreground">{w().label}</Text>
                          <View class="min-w-0 flex-1"><Bar label={t("board.used", { name: w().label })} value={w().used_permille / 1000} tone={w().used_permille >= 1000 ? "red" : w().used_permille >= 800 ? "yellow" : "default"} /></View>
                          <Text class="w-10 text-right text-xs tabular-nums text-foreground">{T.percent(w().used_permille / 1000)}</Text>
                          <Text class="truncate w-20 text-right text-xs text-muted-foreground">{w().reset_at_ms ? T.until(w().reset_at_ms) : "–"}</Text>
                        </View>
                      )}
                    </Each>
                  </If>
                </View>
              </Tap>
            )}
          </Each>
        </If>
      </Scroll>
    </Card>
  );
}
