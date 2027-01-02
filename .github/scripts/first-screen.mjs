// 首页先画出页面框架，不等脚本。用法：node first-screen.mjs <打包好的网页目录>，在 ui/ 里跑。
// 颜色取 theme.json，尺寸从界面代码里读，读不到就报错停下。
import fs from 'node:fs';
import path from 'node:path';
import { sha256 } from './artifacts.mjs';
import { readUiEntry, variants, writeVariants } from './ui-entry.mjs';

const out = process.argv[2];
const read = (file) => fs.readFileSync(file, 'utf8');
const find = (text, what) => text.match(what) ?? (() => { throw new Error('首屏框架：没找到 ' + what); })();
const shell = read('src/shell/Shell.tsx'), board = read('src/pages/Board.tsx'), theme = JSON.parse(read('theme.json')).cssVars;
/** 界面代码里的一格是 4px。 */
const px = (text, what) => find(text, what).slice(1).map((n) => n * 4 + 'px');

const [side, sideX] = px(shell, /"w-(\d+) px-(\d+)"/), [rail, railX] = px(shell, /`w-(\d+) \$\{tablet\(\) \? "px-([\d.]+)"/);
const [top, logoX] = px(shell, /`h-(\d+) flex-row items-center \$\{compact\(\) \? "justify-center" : "gap-2\.5 px-(\d+)"\}/);
const [logo] = px(shell, /class="size-(\d+) items-center/);
const [railItem, item, itemX] = px(shell, /tablet\(\) \? "h-([\d.]+)" : "h-([\d.]+)"\} items-center \$\{compact\(\) \? "justify-center" : "flex-row gap-2\.5 px-([\d.]+)"/);
const [thinX, thinTop, wideX, wideBottom, wideTop] = px(shell, /"p-(\d+) pt-(\d+)" : "px-(\d+) pb-(\d+) pt-(\d+)"/);
const [first, , second, , third] = px(board, /block\("h-(\d+)"\)\} right=\{block\("h-(\d+)"\)\} \/><Pair left=\{block\("h-(\d+)"\)\} right=\{block\("h-(\d+)"\)\} \/>\{block\("h-(\d+)"\)/);
const [, narrow] = find(shell, /width < (\d+)/), [, tablet] = find(shell, /tablet = .*width < (\d+)/), [, stacked] = find(board, /stacked = .*< (\d+)/);
const pages = read('src/shell/routes.ts').match(/\{ id: "\w+", icon:/g).length;

const colors = (mode) => ['background', 'card', 'border', 'muted', 'primary'].map((name) => `--${name}:${theme[mode][name]}`).join(';');
const css = `
#frame { display: none; ${colors('light')}; position: fixed; inset: 0; background: var(--background); }
@media (prefers-color-scheme: dark) { #frame { ${colors('dark')}; } }
/* 应用画出第一个控件，或者加载失败，框架就让开。 */
body:not(:has(#app [role], #status.failed)) #frame { display: flex; }
#frame * { box-sizing: border-box; }
#frame nav { display: flex; flex-direction: column; width: ${side}; padding: 0 ${sideX}; }
#frame b { display: block; width: ${logo}; height: ${logo}; margin: calc((${top} - ${logo}) / 2) ${logoX}; border-radius: ${theme.theme.radius}; background: var(--primary); }
#frame i { display: block; height: ${item}; margin-top: 2px; padding: ${itemX}; background: var(--muted) content-box; }
#frame main { flex: 1; display: grid; grid: ${first} ${second} ${third} / 3fr 2fr; gap: 12px; padding: calc(${top} + ${wideTop}) ${wideX} ${wideBottom}; position: relative; }
#frame main::before { content: ""; position: absolute; left: ${wideX}; top: calc((${top} - 20px) / 2); width: 60px; height: 20px; background: var(--muted); }
#frame div { border: 1px solid var(--border); border-radius: ${theme.theme['radius-lg']}; background: var(--card); }
#frame main :last-child { grid-column: 1 / -1; }
/* 平板宽度默认收成图标栏。 */
@media (max-width: ${tablet - 0.02}px) {
  #frame nav { width: ${rail}; padding: 0 ${railX}; }
  #frame b { margin-inline: auto; }
  #frame i { height: ${railItem}; }
}
@media (max-width: ${stacked - 0.02}px) { #frame main { grid: ${first} ${first} ${second} ${second} ${third} / 1fr; } }
@media (max-width: ${narrow - 0.02}px) {
  #frame nav { display: none; }
  #frame main { padding: calc(${top} + ${thinTop}) ${thinX} ${thinX}; }
  #frame main::before { left: ${thinX}; }
}
`;
const html = `<div id="frame" aria-hidden="true"><nav><b></b>${'<i></i>'.repeat(pages)}</nav><main>${'<div></div>'.repeat(5)}</main></div>\n`;

const index = read(path.join(out, 'index.html'));
const { stylesheet, link } = readUiEntry(index);
const style = read(path.join(out, stylesheet)) + css;
// 样式文件会被浏览器一直缓存，内容变了名字也要变。
const name = `nsh-page.${sha256(style).slice(0, 10)}.css`;
find(index, /<noscript>/);
const page = index.replace(link.tag, link.tag.replace(`href="${link.href}"`, `href="/${name}"`))
  .replace('<noscript>', html + '<noscript>');
// NSH 的 index.html 引用按内容命名的资源。摘要在加入自身的 meta 前计算。
const digest = sha256(page);
find(page, /<head>/);
for (const file of variants(stylesheet)) fs.rmSync(path.join(out, file), { force: true });
writeVariants(out, name, style);
writeVariants(out, 'index.html', page.replace('<head>', `<head><meta name="elainahub-ui-digest" content="${digest}">`));
fs.writeFileSync(path.join(out, 'digest.txt'), digest + '\n');
