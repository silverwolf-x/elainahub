import { t } from "nsh/i18n";
import { computed, Scroll, View, windowSize } from "nsh";
import * as T from "../../text";
import { go } from "../../shell/routes";
import { Brands, Button, Card, Empty, Label, Mini, PressArea } from "../../ui";
import { accountQuota, balances, brandsOf, Money, quotaTip, SIGN, windowName, Windows } from "../channels/cells";
import { channels, load, phase, problem } from "../channels/state";

export const quotas = computed(() => channels().filter((one) => one.enabled).flatMap((channel) => {
  const accounts = channel.accounts.filter((one) => one.windows.length);
  if (!accounts.length) return [];
  let peak = 0;
  let fast: ReturnType<typeof accountQuota>[number] | undefined;
  for (const account of accounts) {
    for (const window of accountQuota(account)) {
      peak = Math.max(peak, window.used);
      if (window.fast && (!fast || window.ahead > fast.ahead)) fast = window;
    }
  }
  return [{ id: channel.id, channel, accounts, peak, fast }];
}).sort((a, b) => b.peak - a.peak));

const ROW = "w-full border-b border-line px-4 hover:bg-accent active:bg-muted focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring";

export function Quota() {
  return (
    <Card title={quotas().length || !balances().length ? t("channels.quota_used") : t("common.balance")} icon="quota" flush actions={<If when={!quotas().length && balances().length}><Label size="xs" tone="muted" text={t("board.left")} /></If>}>
      <Scroll class={windowSize().width < 1100 ? "max-h-81" : "h-81"}>
        <If when={phase() !== "failed"} else={<Empty icon="warn" title={t("channels.load_failed")} text={problem()}><Button text={t("common.retry")} icon="refresh" onPress={load} /></Empty>}>
        <If when={phase() === "ready"} else={<View class="gap-4 p-4"><Each of={[1, 2, 3]} key={(one) => one}>{() => <View class="h-10 rounded-md bg-muted" />}</Each></View>}>
        <If when={quotas().length || balances().length} else={<Empty icon="account" title={t("board.no_accounts")}><Button text={t("channels.add")} onPress={() => go("channels", "new")} /></Empty>}>
          <Each of={quotas()} key={(one) => one.id}>
            {(one) => (
              <PressArea accessibilityLabel={one().channel.name} onPress={() => go("channels", String(one().id))} class={`${ROW} py-2`}>
                <View class="h-5 flex-row items-center gap-2">
                  <Brands names={brandsOf(one().channel)} size="sm" /><Label strong text={one().channel.name} tip={one().channel.name} />
                  <View class="flex-1" />
                  <If when={one().fast}>{(window) => <Mini icon="speed" tone="yellow" text={t("board.quota_fast", { account: T.accountName(window().account), name: windowName(window().label) })} tip={quotaTip(window())} />}</If>
                </View>
                <View class="gap-1 pl-6">
                  <Each of={one().accounts} key={(account) => account.id}>
                    {(account) => <View><Label size="xs" tone="muted" text={T.accountName(account())} /><Windows account={account()} /></View>}
                  </Each>
                </View>
              </PressArea>
            )}
          </Each>
          <If when={quotas().length && balances().length}><View class="h-8 flex-row items-center justify-between border-b border-line bg-head px-4"><Label size="xs" strong text={t("common.balance")} /><Label size="xs" tone="muted" text={t("board.left")} /></View></If>
          <Each of={balances()} key={(one) => `${one.id} ${one.purse.currency}`}>
            {(one) => (
              <PressArea accessibilityLabel={one().name} onPress={() => go("channels", String(one().id))} class={`${ROW} h-9 flex-row items-center gap-2`}>
                <Brands names={one().brands} size="sm" /><Label grow text={one().name} />
                <If when={one().purse.low}><Mini icon="warn" tone="yellow" text={t("channels.mark_low")} tip={t("channels.mark_low")} /></If>
                <Money strong sign={SIGN[one().purse.currency] ?? `${one().purse.currency} `} value={one().purse.left} tone={one().purse.low ? "yellow" : undefined} />
              </PressArea>
            )}
          </Each>
        </If></If></If>
      </Scroll>
    </Card>
  );
}
