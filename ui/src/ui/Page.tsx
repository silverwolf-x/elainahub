import { type JSX, Scroll, windowSize } from "nsh";

/** 整页滚的内容。一直滚到窗口底边，外壳留的下边距挪进内容里，不会在半路切断。 */
export const Page = (props: { class?: string; children?: JSX.Element }) => (
  <Scroll class={`min-h-0 flex-1 ${windowSize().width < 760 ? "-mb-3" : "-mb-5"}`} contentClass={`gap-3 ${props.class ?? "pb-5"}`}>{props.children}</Scroll>
);
/** 页面内容多宽：窗口减去侧栏 192 和两边的页边，窄屏没有侧栏。 */
export const pageWidth = () => windowSize().width - (windowSize().width < 760 ? 24 : 240);
