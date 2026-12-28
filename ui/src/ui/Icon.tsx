import { Image, token } from "nsh";
import { BRANDS, type BrandName } from "./brands";
import { ICONS, type IconName } from "./icons";
import { TINT, type Tone } from "./tokens";

export type { BrandName, IconName };

const made = new Map<IconName, string>();
const uri = (svg: string) => "data:image/svg+xml," + encodeURIComponent(svg);
function source(name: IconName) {
  let src = made.get(name);
  if (!src) {
    src = uri(`<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="${ICONS[name]}"/></svg>`);
    made.set(name, src);
  }
  return src;
}

const SIZE = { xs: "size-3", sm: "size-3.5", md: "size-4", lg: "size-6" };

/** 图标。有 label 才读给读屏软件；spin 自己会转，减少动效时不转。 */
export function Icon(props: { name: IconName; size?: keyof typeof SIZE; tone?: Tone; label?: string; class?: string }) {
  return (
    <Image
      src={source(props.name)}
      accessibilityLabel={props.label}
      accessibilityElementsHidden={!props.label}
      class={`shrink-0 ${SIZE[props.size ?? "md"]} ${TINT[props.tone ?? "default"]} ${props.name === "spin" ? "animate-spin motion-reduce:animate-none" : ""} ${props.class ?? ""}`}
    />
  );
}

/** 品牌图标本身，颜色跟着深浅色走。 */
export function BrandMark(props: { name: BrandName; class?: string }) {
  // 单色部分写的是 currentColor，图片里没有文字颜色可跟，换成主题的颜色。
  const src = () => uri(BRANDS[props.name].svg.replaceAll("currentColor", token("foreground").slice(0, 7)));
  return <Image src={src()} accessibilityElementsHidden class={`shrink-0 ${props.class ?? "size-4"}`} />;
}
