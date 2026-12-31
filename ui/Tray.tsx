// 托盘面板，打包成 tray/elainahub-tray.exe。主程序点图标时启动它，窗口一关它就退出。图标、菜单、通知在 src/shell.rs。
import { mount } from "nsh";
import { displays, Window } from "nsh/desktop";
import { Panel } from "./src/tray/Panel";

const SIZE = { width: 380, height: 676 };
const GAP = 8;

/** 贴着托盘图标，留在那块屏幕的工作区里。任务栏可以在四边。屏幕放不下就缩。 */
function place() {
  const [x = 0, y = 0] = (process.env.ELAINAHUB_AT ?? "").split(",").map(Number);
  const all = displays();
  const area = (all.find(({ bounds: b }) => x >= b.origin.x && x < b.origin.x + b.size.width && y >= b.origin.y && y < b.origin.y + b.size.height) ?? all[0])?.visibleBounds;
  if (!area) return { size: SIZE, at: { x, y } };
  const size = { width: Math.min(SIZE.width, area.size.width - 2 * GAP), height: Math.min(SIZE.height, area.size.height - 2 * GAP) };
  const fit = (want: number, from: number, room: number, length: number) => Math.max(from + GAP, Math.min(want - length / 2, from + room - GAP - length));
  return { size, at: { x: fit(x, area.origin.x, area.size.width, size.width), y: fit(y, area.origin.y, area.size.height, size.height) } };
}
const { size, at } = place();

mount(() => <Window id="panel" kind="popup" title="elainahub" defaultSize={size} defaultPosition={at}><Panel /></Window>);
