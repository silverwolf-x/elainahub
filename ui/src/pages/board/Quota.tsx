import { Scroll, Text, View } from "nsh";
import * as T from "../../text";
import { go } from "../../shell/routes";
import { Bar, Brand, Button, Card, Empty, Tap } from "../../ui";
import { accounts } from "./data";

export const signedOut = () => accounts().filter((one) => one.account.enabled && one.account.status.state === "needs_login");
export const openAccount = (channel: number, account: number) => go("channels", String(channel), "accounts", String(account));
const nameOf = (one: { label: string; email: string; id: number }) => one.label || one.email || `账号 ${one.id}`;

export function Quota() {
  const list = () => accounts().filter((one) => one.account.kind === "codex" || one.account.kind === "claude");
  return (
    <Card title="额度" flush>
      <Scroll class="h-80">
        <If when={list().length} else={<Empty icon="account" title="还没有订阅账号"><Button text="去添加" onPress={() => go("channels")} /></Empty>}>
          <Each of={list()} key={(one) => one.account.id}>
            {(one) => (
              <Tap label="看这个账号" onPress={() => openAccount(one().channel, one().account.id)}>
                <View class="w-full gap-1 border-b border-line px-4 py-2">
                  <View class="flex-row items-center gap-1.5"><Brand name={one().account.kind === "claude" ? "anthropic" : "openai"} size="sm" /><Text class="truncate text-sm text-card-foreground">{nameOf(one().account)}</Text></View>
                  <If when={one().account.windows.length} else={<Text class="text-xs text-muted-foreground">上游还没有报额度</Text>}>
                    <Each of={one().account.windows} key={(w) => w.label}>
                      {(w) => (
                        <View class="h-4.5 flex-row items-center gap-2">
                          <Text class="truncate w-8 text-xs text-muted-foreground">{w().label}</Text>
                          <View class="min-w-0 flex-1"><Bar label={`${w().label} 已用`} value={w().used_permille / 1000} tone={w().used_permille >= 1000 ? "red" : w().used_permille >= 800 ? "yellow" : "default"} /></View>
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
