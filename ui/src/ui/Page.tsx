import { type JSX, Scroll, windowSize } from "nsh";

/** 整页滚的内容。一直滚到窗口底边，外壳留的下边距挪进内容里，不会在半路切断。 */
export const Page = (props: { class?: string; children?: JSX.Element }) => (
  <Scroll class={`min-h-0 flex-1 ${windowSize().width < 760 ? "-mb-3" : "-mb-5"}`} contentClass={`gap-3 ${props.class ?? "pb-5"}`}>{props.children}</Scroll>
);
