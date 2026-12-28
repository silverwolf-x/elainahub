import { t } from "nsh/i18n";
import { type JSX, Text, View } from "nsh";
import type { PriceEntry, Rate } from "../../api";
import * as T from "../../text";
import { Amount, Label, Pill, type PillSpec } from "../../ui";

const VENDORS: Record<string, string> = { openai: "OpenAI", anthropic: "Anthropic", gemini: "Google", google: "Google", deepseek: "DeepSeek", moonshot: "Moonshot", kimi: "Moonshot", get zhipu() { return t("brand.zhipu"); }, get zai() { return t("brand.zhipu"); }, qwen: "Qwen", xai: "xAI", mistral: "Mistral" };
export const vendorName = (id: string) => VENDORS[id] ?? (id || t("plugins.group_other"));

export const KEYS = [["in", "common.input"], ["read", "common.cache_read"], ["write", "common.cache_write"], ["out", "common.output"]] as const;

/** 分时段的价比基本价低就是低谷价。 */
export const rateName = (rate: Rate, base?: Rate) =>
  [rate.tier && rate.tier !== "standard" ? rate.tier : "", rate.over ? `>${Math.round(rate.over / 1000)}K` : "", rate.week ? t(base && rate.in < base.in ? "models.off_peak" : "models.peak") : "", rate.from ? t("models.since", { date: rate.from.slice(0, 10) }) : ""].filter(Boolean).join(" ") || t("models.standard");

const line = (rate: Rate) => KEYS.map(([key, name]) => `${t(name)} ${rate[key] === undefined ? "–" : `$${rate[key]}`}`).join(" · ");

/** 列表里只提示有别的价，细数在抽屉里。 */
export function marks(price: PriceEntry | undefined): PillSpec[] {
  if (!price) return [];
  const out: PillSpec[] = [];
  const long = price.more?.find((one) => one.over && (!one.tier || one.tier === "standard") && !one.week && !one.from);
  if (long?.over) out.push({ text: `${Math.round(long.over / 1000)}K`, tip: `${t("models.up_to", { n: T.tokens(long.over), prices: line(price) })}\n${t("models.over", { n: T.tokens(long.over), prices: line(long) })}` });
  if (price.more?.some((one) => one.week)) out.push({ get text() { return t("models.peak"); }, get tip() { return t("models.peak_tip"); } });
  if (price.kept) out.push({ get text() { return t("models.old"); }, tip: t("models.old_tip", { date: price.kept }) });
  return out;
}

/** 四个价格，宽度固定，上下行对齐。 */
export function Prices(props: { rate: Rate | undefined; int: number }) {
  return (
    <Each of={KEYS} key={(one) => one[0]}>
      {(one) => <View class="w-20 items-end md:w-24"><Amount kind="price" digits={3} int={props.int} value={props.rate?.[one()[0]]} /></View>}
    </Each>
  );
}
export function PriceHeads(props: { first: string; marks?: boolean; children?: JSX.Element }) {
  return (
    <>
      <Text class="min-w-0 flex-1 text-xs text-muted-foreground">{props.first}</Text>
      {props.children}
      <If when={props.marks}><View class="w-28" /></If>
      <View class="flex-row">
        <Each of={KEYS} key={(one) => one[0]}>{(one) => <View class="w-20 items-end md:w-24"><Label size="xs" tone="muted" text={t(one()[1])} tip={t("models.price_note")} /></View>}</Each>
      </View>
    </>
  );
}
export const Marks = (props: { list: PillSpec[] }) => <Each of={props.list} key={(one) => one.text}>{(one) => <Pill text={one().text} tone={one().tone} tip={one().tip} />}</Each>;
