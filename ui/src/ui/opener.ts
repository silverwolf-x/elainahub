import { cleanup, effect, type ViewRef } from "nsh";

let from: ViewRef | undefined;
/** 按下 button 时做 run。鼠标按下不给焦点，框架关掉弹层时就不知道还给谁，这里记住。 */
export function pressed(button: ViewRef | undefined, run: (() => void) | undefined) {
  from = button;
  run?.();
  setTimeout(() => { if (from === button) from = undefined; });
}
/** 对话框、抽屉关掉以后，焦点回到打开它的按钮。整页换走时按钮也没了，不还。 */
export function giveBack(open: () => boolean) {
  let gone = false;
  cleanup(() => { gone = true; });
  effect(() => {
    if (!open()) return;
    const button = from;
    cleanup(() => setTimeout(() => { if (!gone) button?.focus(); }));
  });
}
