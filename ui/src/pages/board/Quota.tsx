import { t } from "nsh/i18n";
import { computed, Scroll, Text, View } from "nsh";
import * as T from "../../text";
import { go } from "../../shell/routes";
import { Brands, Button, Card, Empty, Label, Mini, PressArea, tip } from "../../ui";
import { brandsOf, gaugeOf, Level, usable, windowName, windowsOf, windowTone } from "../channels/cells";
import { channels } from "../channels/state";

/** 一行一个渠道，用得最多的在前。算法和渠道页一样：各账号已用的平均。 */
export const quotas = computed(() => channels().filter((one) => one.enabled).flatMap((channel) => {
  const windows = windowsOf(channel.accounts).flatMap((label) => { const now = gaugeOf(channel.accounts, label); return now ? [{ label, now }] : []; });
  return windows.length ? [{ id: channel.id, channel, windows, peak: Math.max(...windows.map((one) => one.now.used)) }] : [];
}).sort((a, b) => b.peak - a.peak));

export function Quota() {
  return (
    <Card title={t("common.quota")} icon="quota" flush actions={<Label size="xs" tone="muted" text={t("board.used")} />}>
      <Scroll class="h-81">
        <If when={quotas().length} else={<Empty icon="account" title={t("board.no_accounts")}><Button text={t("channels.add")} onPress={() => go("channels", "new")} /></Empty>}>
          <Each of={quotas()} key={(one) => one.id}>
            {(one) => (
              <PressArea accessibilityLabel={one().channel.name} onPress={() => go("channels", String(one().id))} class="w-full flex-row items-center gap-3 border-b border-line px-4 py-2 hover:bg-accent active:bg-muted focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring">
                <View class="min-w-0 flex-1 gap-0.5">
                  <View class="flex-row items-center gap-2"><Brands names={brandsOf(one().channel)} size="sm" /><Label strong text={one().channel.name} tip={one().channel.name} /></View>
                  <View class="h-4 flex-row items-center gap-2 pl-7">
                    <Mini icon="account" text={`${usable(one().channel.accounts).length}/${one().channel.accounts.length}`} tip={t("channels.accounts_of", { usable: usable(one().channel.accounts).length, total: one().channel.accounts.length })} />
                    <If when={one().channel.accounts.length === 1}><Label size="xs" tone="muted" text={T.accountName(one().channel.accounts[0])} /></If>
                  </View>
                </View>
                <View class="w-53 shrink-0">
                  <Each of={one().windows.slice(0, 3)} key={(window) => window.label}>
                    {(window) => (
                      <View tooltip={tip(window().now.tip)} class="h-4.5 flex-row items-center gap-2">
                        <Text class="truncate w-10 text-xs text-muted-foreground">{windowName(window().label)}</Text>
                        <View class="flex-1"><Level value={window().now.used / 1000} tone={windowTone(window().now.used)} /></View>
                        <Text class={`w-9 text-right text-xs tabular-nums ${{ red: "text-destructive", yellow: "text-warning", default: "text-foreground" }[windowTone(window().now.used)]}`}>{T.percent(window().now.used / 1000)}</Text>
                        <View class="w-11"><If when={window().now.reset > Date.now()}><Mini icon="refresh" text={T.brief(window().now.reset - Date.now())} tip={t("channels.resets", { when: T.until(window().now.reset) })} /></If></View>
                      </View>
                    )}
                  </Each>
                </View>
              </PressArea>
            )}
          </Each>
        </If>
      </Scroll>
    </Card>
  );
}
