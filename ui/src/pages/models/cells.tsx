import { t } from "nsh/i18n";
import { Text, View } from "nsh";
import type { PriceEntry, Rate } from "../../api";
import * as T from "../../text";
import { Amount, Label, Pill, type PillSpec } from "../../ui";

const VENDORS: Record<string, string> = { openai: "OpenAI", anthropic: "Anthropic", gemini: "Google", google: "Google", deepseek: "DeepSeek", moonshot: "Moonshot", moonshotai: "Moonshot", kimi: "Moonshot", get zhipu() { return t("brand.zhipu"); }, get zai() { return t("brand.zhipu"); }, qwen: "Qwen", xai: "xAI", mistral: "Mistral" };
export const vendorName = (id: string) => VENDORS[id] ?? (id || t("common.other"));

/** 每次搜索的美元价。 */
export const perCall = (usd: number | undefined) => (usd === undefined ? "–" : `$${usd}`);

export const KEYS = [["in", "common.input"], ["read", "common.cache_read"], ["write", "common.cache_write"], ["out", "common.output"]] as const;

/** 分时段的价比基本价低时，显示空闲时段。 */
export const rateName = (rate: Rate, base?: Rate) =>
  [rate.tier && rate.tier !== "standard" ? rate.tier : "", rate.over ? `>${T.contextK(rate.over)}` : "", rate.week ? t(base && rate.in < base.in ? "models.off_peak" : "models.peak") : "", rate.from ? t("models.since", { date: rate.from.slice(0, 10) }) : ""].filter(Boolean).join(" ") || t("models.standard");

const line = (rate: Rate) => KEYS.map(([key, name]) => `${t(name)} ${rate[key] === undefined ? "–" : `$${rate[key]}`}`).join(" · ");

/** 不止一个价时的提示，两个价都写在悬停里，细数在抽屉里。 */
export function marks(price: PriceEntry | undefined): PillSpec[] {
  if (!price) return [];
  const out: PillSpec[] = [];
  const long = price.more?.find((one) => one.over && (!one.tier || one.tier === "standard") && !one.week && !one.from);
  if (long?.over) out.push({ text: `>${T.contextK(long.over)}`, tip: `${t("models.up_to", { n: T.tokens(long.over), prices: line(price) })}\n${t("models.over", { n: T.tokens(long.over), prices: line(long) })}` });
  const week = price.more?.find((one) => one.week);
  if (week) {
    const baseName = week.in === price.in ? t("models.usual") : t(week.in < price.in ? "models.peak" : "models.off_peak");
    out.push({ text: t("models.time_pricing"), tip: `${baseName} ${line(price)}\n${rateName(week, price)} ${line(week)}` });
  }
  if (price.kept) out.push({ text: t("models.old"), tip: t("models.old_tip", { date: price.kept }) });
  return out;
}

/** 四个价格，宽度固定，上下行对齐。 */
export function Prices(props: { rate: Rate | undefined }) {
  return (
    <Each of={KEYS} key={(one) => one[0]}>
      {(one) => <View class="w-20 items-end md:w-24"><Amount kind="price" digits={3} value={props.rate?.[one()[0]]} /></View>}
    </Each>
  );
}
export function PriceHeads(props: { first: string }) {
  return (
    <>
      <Text class="min-w-0 flex-1 text-xs text-muted-foreground">{props.first}</Text>
      <View class="flex-row">
        <Each of={KEYS} key={(one) => one[0]}>{(one) => <View class="w-20 items-end md:w-24"><Label size="xs" tone="muted" text={t(one()[1])} tip={t("models.price_note")} /></View>}</Each>
      </View>
    </>
  );
}
export const Marks = (props: { list: PillSpec[] }) => <Each of={props.list} key={(one) => one.text}>{(one) => <Pill text={one().text} tone={one().tone} tip={one().tip} />}</Each>;
