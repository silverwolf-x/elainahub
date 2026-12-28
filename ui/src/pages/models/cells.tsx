import { Text, View } from "nsh";
import type { PriceEntry, Rate } from "../../api";
import * as T from "../../text";
import { Amount, Label, Pill, type PillSpec } from "../../ui";

const VENDORS: Record<string, string> = { openai: "OpenAI", anthropic: "Anthropic", gemini: "Google", google: "Google", deepseek: "DeepSeek", moonshot: "Moonshot", kimi: "Moonshot", zhipu: "智谱", zai: "智谱", qwen: "Qwen", xai: "xAI", mistral: "Mistral" };
export const vendorName = (id: string) => VENDORS[id] ?? (id || "其他");

export const KEYS = [["in", "输入"], ["read", "缓存读"], ["write", "缓存写"], ["out", "输出"]] as const;

export const rateName = (rate: Rate) =>
  [rate.tier && rate.tier !== "standard" ? rate.tier : "", rate.over ? `>${Math.round(rate.over / 1000)}K` : "", rate.week ? "分时段" : "", rate.from ? `${rate.from.slice(0, 10)} 起` : ""].filter(Boolean).join(" ") || "标准";

const line = (rate: Rate) => KEYS.map(([key, name]) => `${name} ${rate[key] === undefined ? "–" : `$${rate[key]}`}`).join(" · ");

/** 列表里只提示有别的价，细数在抽屉里。 */
export function marks(price: PriceEntry | undefined): PillSpec[] {
  if (!price) return [];
  const out: PillSpec[] = [];
  const long = price.more?.find((one) => one.over && (!one.tier || one.tier === "standard") && !one.week && !one.from);
  if (long?.over) out.push({ text: `${Math.round(long.over / 1000)}K`, tip: `输入不超过 ${T.tokens(long.over)}：${line(price)}\n超过 ${T.tokens(long.over)}：${line(long)}` });
  if (price.more?.some((one) => one.week)) out.push({ text: "峰谷价", tip: "按时段分高低价" });
  if (price.kept) out.push({ text: "旧价", tip: `从 ${price.kept} 起价表里没有它了，按最后一次的价算` });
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
export function PriceHeads(props: { first: string; marks?: boolean }) {
  return (
    <>
      <Text class="min-w-0 flex-1 text-xs text-muted-foreground">{props.first}</Text>
      <If when={props.marks}><View class="w-28" /></If>
      <View class="flex-row">
        <Each of={KEYS} key={(one) => one[0]}>{(one) => <View class="w-20 items-end md:w-24"><Label size="xs" tone="muted" text={one()[1]} tip="官方价，美元每百万 token" /></View>}</Each>
      </View>
    </>
  );
}
export const Marks = (props: { list: PillSpec[] }) => <Each of={props.list} key={(one) => one.text}>{(one) => <Pill text={one().text} tone={one().tone} tip={one().tip} />}</Each>;
