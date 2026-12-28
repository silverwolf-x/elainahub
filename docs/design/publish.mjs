// 把关键文档和界面稿发布到主仓库根目录「看这里」（不进 git）。重跑即刷新。用法: node docs/design/publish.mjs
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { execFileSync } from 'node:child_process';

const HERE = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
// 在工作区里跑，也发布到主仓库的根目录
const ROOT = path.dirname(path.resolve(HERE, execFileSync('git', ['-C', HERE, 'rev-parse', '--git-common-dir'], { encoding: 'utf8' }).trim()));
const OUT = path.join(ROOT, '看这里');
const REL = path.relative(ROOT, HERE).replaceAll('\\', '/');
const WT = REL ? REL + '/' : '';
const NOTES = WT + 'docs/design/notes/';
const ENTRY = '打开我.html';

const d = (src, name, title, say) => ({ src, name, title, say });
const MAIN = [
  d(NOTES + 'decide.md', '定下的事', '定下的事', '你同意了哪些做法，代价是什么'),
  d(WT + 'docs/plans/90-refactor.md', '代码审查性能和编译', '代码审查、性能和编译', '哪里写得差，为什么编得慢，怎么改'),
  d(WT + 'docs/plans/93-one-ui.md', '一套NSH界面的方案', '一套 NSH 界面的方案', '能不能只用一套界面'),
  d(NOTES + 'nsh-proto.md', 'NSH实物验证结果', 'NSH 实物验证结果', '动手做出来行不行'),
  d(NOTES + 'plugins.md', '插件清单', '插件清单，哪些可删', '每个插件干什么，删不删'),
  d(NOTES + 'websocket.md', 'WebSocket归类调研', 'WebSocket 归类调研', 'WebSocket 请求算哪一类'),
  d(WT + 'docs/plans/91-backend-backlog.md', '后端待办', '后端待办', '界面背后还缺哪些功能'),
  d(WT + 'docs/plans/92-nsh.md', 'NSH官方做法对照', 'NSH 官方做法对照', '我们用得和官方差在哪'),
];
// 调研笔记: 表里有的用表里的名字，新增的笔记用它的一级标题
const NOTE_NAMES = {
  auth: ['渠道地址和认证调研', '渠道的地址、调度和认证怎么做'], board: ['看板调研', '看板放什么'], icons: ['图标调研', '图标怎么选'],
  import: ['站点导入调研', '整个站点怎么导进来'], login: ['官方账号接入调研', '官方账号怎么接入和设置'], ratio: ['倍率调研', '倍率怎么算'],
  requests: ['请求页调研', '请求页放什么'], settings: ['渠道设置调研', '渠道设置放哪些项'], update: ['更新调研', '软件怎么更新'],
};
const PROJECT = [
  d(WT + 'README.md', '项目说明', '项目说明', '这是什么，怎么用'),
  d(WT + 'PLAN.md', '总计划', '总计划', '要做什么，按什么顺序'),
  d(WT + 'docs/architecture.md', '架构', '架构', '程序怎么分层'),
  d(WT + 'docs/features.md', '功能清单', '功能清单', '有哪些功能'),
  d(WT + 'docs/ci.md', '编译和发布', '编译和发布', '线上怎么编，怎么发版'),
];

// 只有「文件不存在」算还在写，其他读取错误直接抛出
function stat(rel) {
  try { return fs.statSync(path.join(ROOT, rel)); }
  catch (e) { if (e.code === 'ENOENT') return null; throw e; }
}
const read = rel => fs.readFileSync(path.join(ROOT, rel), 'utf8').replace(/^\u{FEFF}/u, '').replace(/\r\n?/g, '\n');

const SECRET = /(sk-[A-Za-z0-9_-]{20,}|eyJ[A-Za-z0-9_-]{20,}\.[A-Za-z0-9_-]{10,}|gh[pousr]_[A-Za-z0-9]{30,}|AIza[0-9A-Za-z_-]{35}|-----BEGIN [A-Z ]*PRIVATE KEY-----)/;
function checkSecret(text, rel) {
  if (SECRET.test(text)) throw new Error('疑似密钥，停止发布: ' + rel);
}

const esc = s => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');
const href = name => encodeURI(name);
const CJK = '[\\u{3000}-\\u{9fff}\\u{ff00}-\\u{ffef}]';
const CJK_END = new RegExp(CJK + '$', 'u');
const CJK_START = new RegExp('^' + CJK, 'u');

// Markdown -> HTML。时间 O(文本长度 × 嵌套层数)，空间 O(文本长度)
function convert(md, resolve) {
  const toc = [], seen = new Map();
  function inline(s) {
    const keep = [];
    const hold = h => '\x01' + (keep.push(h) - 1) + '\x01';
    s = s.replace(/(`+)([\s\S]*?[^`])\1(?!`)/g, (_, t, c) => hold('<code>' + esc(c.replace(/^ (.*) $/, '$1')) + '</code>'));
    s = s.replace(/!?\[((?:[^\[\]]|\[[^\]]*\])*)\]\(((?:[^()\s]|\([^()\s]*\))+)(?:\s+"[^"]*")?\)/g, (_, label, url) => {
      const to = resolve(url);
      return to ? hold('<a href="' + esc(to) + '">') + label + hold('</a>') : label;
    });
    s = s.replace(/<(https?:\/\/[^>\s]+)>/g, (_, u) => hold('<a href="' + esc(u) + '">' + esc(u) + '</a>'));
    s = s.replace(/<br\s*\/?>/g, () => hold('<br>'));
    s = s.replace(/\\([\\`*_{}\[\]()#+\-.!|<>])/g, (_, c) => hold(esc(c)));
    s = esc(s)
      .replace(/\*\*(?=\S)([\s\S]*?\S)\*\*/g, '<strong>$1</strong>')
      .replace(/(^|[^*])\*(?=[^\s*])([^*]*[^\s*])\*(?!\*)/g, '$1<em>$2</em>')
      .replace(/~~([^~]+)~~/g, '<del>$1</del>');
    for (let again = true; again;) {
      again = false;
      s = s.replace(/\x01(\d+)\x01/g, (_, i) => { again = true; return keep[i]; });
    }
    return s;
  }
  const ITEM = /^( *)([-*+]|\d+[.)])( +|$)(.*)$/;
  const FENCE = /^( *)(`{3,}|~{3,})\s*(\S*)/;
  const RULE = /^ {0,3}([-*_])( *\1){2,} *$/;
  const HEAD = /^ {0,3}(#{1,6}) +(.*?)(?: +#+)? *$/;
  const SEP = /^ *\|? *:?-+:? *(\| *:?-+:? *)*\|? *$/;
  const cells = l => l.trim().replace(/^\|/, '').replace(/(?<!\\)\|$/, '').split(/(?<!\\)\|/).map(c => c.trim().replace(/\\\|/g, '|'));
  const starts = (l, next) => ITEM.test(l) || FENCE.test(l) || RULE.test(l) || HEAD.test(l) || /^ {0,3}>/.test(l) || (l.includes('|') && next !== undefined && next.includes('|') && SEP.test(next));

  function blocks(lines, tight) {
    let out = '';
    for (let i = 0; i < lines.length;) {
      const line = lines[i];
      let m;
      if (!line.trim()) { i++; continue; }
      if (/^ *<!--/.test(line)) { while (i < lines.length && !lines[i].includes('-->')) i++; i++; continue; }
      if ((m = line.match(FENCE))) {
        const [, pad, mark] = m, body = [];
        for (i++; i < lines.length && !(lines[i].trim().startsWith(mark) && /^[`~]+$/.test(lines[i].trim())); i++)
          body.push(lines[i].replace(new RegExp('^ {0,' + pad.length + '}'), ''));
        i++;
        out += '<pre><code>' + esc(body.join('\n')) + '</code></pre>';
      } else if ((m = line.match(HEAD))) {
        const level = m[1].length, html = inline(m[2]);
        let id = m[2].replace(/\[([^\]]*)\]\([^)]*\)/g, '$1').toLowerCase().replace(/[^\p{L}\p{N}\s_-]/gu, '').trim().replace(/\s/g, '-') || 'h';
        const n = seen.get(id) || 0;
        seen.set(id, n + 1);
        if (n) id += '-' + n;
        if (level === 2 || level === 3) toc.push({ level, id, html: html.replace(/<\/?a[^>]*>/g, '') });
        out += '<h' + level + ' id="' + esc(id) + '">' + html + '</h' + level + '>';
        i++;
      } else if (RULE.test(line)) { out += '<hr>'; i++; }
      else if (/^ {0,3}>/.test(line)) {
        const body = [];
        while (i < lines.length && lines[i].trim() && (/^ {0,3}>/.test(lines[i]) || !starts(lines[i], lines[i + 1]))) body.push(lines[i++].replace(/^ {0,3}> ?/, ''));
        out += '<blockquote>' + blocks(body) + '</blockquote>';
      } else if (line.includes('|') && i + 1 < lines.length && lines[i + 1].includes('|') && SEP.test(lines[i + 1])) {
        const head = cells(line);
        let rows = '';
        for (i += 2; i < lines.length && lines[i].trim() && lines[i].includes('|'); i++) {
          const row = cells(lines[i]);
          rows += '<tr>' + head.map((_, k) => '<td>' + inline(row[k] || '') + '</td>').join('') + '</tr>';
        }
        out += '<div class="tw"><table><thead><tr>' + head.map(c => '<th>' + inline(c) + '</th>').join('') + '</tr></thead><tbody>' + rows + '</tbody></table></div>';
      } else if ((m = line.match(ITEM))) {
        const indent = m[1].length, ordered = /\d/.test(m[2]), start = parseInt(m[2], 10);
        let items = '';
        while (i < lines.length && (m = lines[i].match(ITEM)) && m[1].length === indent && /\d/.test(m[2]) === ordered) {
          const width = indent + m[2].length + Math.max(1, m[3].length), body = [m[4]];
          for (i++; i < lines.length; i++) {
            const l = lines[i], pad = l.length - l.trimStart().length;
            if (!l.trim()) {
              const nx = lines.slice(i + 1).find(x => x.trim());
              if (nx !== undefined && nx.length - nx.trimStart().length > indent) { body.push(''); continue; }
              break;
            }
            if (pad > indent) body.push(l.slice(Math.min(pad, width)));
            else if (!starts(l, lines[i + 1]) && body[body.length - 1] !== '') body.push(l);
            else break;
          }
          items += '<li>' + blocks(body, true) + '</li>';
          while (i < lines.length && !lines[i].trim() && ITEM.test(lines[i + 1] || '')) i++;
        }
        out += ordered ? '<ol start="' + start + '">' + items + '</ol>' : '<ul>' + items + '</ul>';
      } else {
        const body = [line];
        for (i++; i < lines.length && lines[i].trim() && !starts(lines[i], lines[i + 1]); i++) body.push(lines[i]);
        // 中文换行不加空格
        const text = body.map(x => x.trim()).reduce((a, b) => a + (CJK_END.test(a) || CJK_START.test(b) ? '' : ' ') + b);
        out += tight ? inline(text) : '<p>' + inline(text) + '</p>';
      }
    }
    return out;
  }
  return { html: blocks(md.split('\n')), toc };
}

const CSS = ':root{color-scheme:light dark;--bg:light-dark(#f7f7f8,#131315);--card:light-dark(#fff,#1c1c1f);--line:light-dark(#e4e4e7,#34343a);--text:light-dark(#1c1c1f,#ececef);--dim:light-dark(#62626b,#a2a2ac);--well:light-dark(#ededf0,#2b2b30);--accent:light-dark(#a94f22,#e08a58);--soft:light-dark(#fdf4ee,#33231a)}'
  + '*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--text);font:15px/1.7 system-ui,"Segoe UI","Microsoft YaHei",sans-serif;overflow-wrap:anywhere}a{color:var(--accent);text-decoration:none}a:hover{text-decoration:underline}'
  + 'h1{font-size:24px;line-height:1.35}h2{font-size:19px;margin-top:32px}h3{font-size:16px;margin-top:24px}hr{border:0;border-top:1px solid var(--line)}'
  + 'code{font-family:Consolas,monospace;font-size:.9em;background:var(--well);border-radius:4px;padding:1px 4px}pre{background:var(--well);border-radius:7px;padding:12px;overflow-x:auto;overflow-wrap:normal}pre code{padding:0}'
  + 'blockquote{margin:12px 0;padding:2px 14px;border-left:3px solid var(--accent);color:var(--dim)}ul,ol{padding-left:22px}'
  + '.tw{overflow-x:auto;margin:12px 0}table{border-collapse:collapse;width:100%;font-size:13.5px;line-height:1.55}th,td{border:1px solid var(--line);padding:5px 8px;text-align:left;vertical-align:top}th{background:var(--well)}td{background:var(--card)}'
  + '@media(max-width:700px){.tw table{width:max-content;max-width:none}th,td{max-width:70vw;min-width:4.5em}}';
const DOC_CSS = '.wrap{display:flex;gap:28px;max-width:1240px;margin:0 auto;padding:20px}main{flex:1;min-width:0;max-width:940px}.back{display:inline-block;margin-bottom:8px}.when{color:var(--dim);font-size:13px}'
  + 'nav{width:240px;flex:none;position:sticky;top:20px;align-self:flex-start;max-height:calc(100vh - 40px);overflow:auto;font-size:13px;line-height:1.5}nav a{display:block;padding:3px 0;color:var(--dim)}nav a.l3{padding-left:14px}@media(max-width:900px){nav{display:none}.wrap{padding:14px}}';
const HOME_CSS = 'main{max-width:920px;margin:0 auto;padding:28px 18px 48px}.grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(270px,1fr));gap:10px}'
  + '.card{display:block;background:var(--card);border:1px solid var(--line);border-radius:10px;padding:12px 14px;color:var(--text)}a.card:hover{border-color:var(--accent);text-decoration:none}.card b{display:block}.card span{display:block;color:var(--dim);font-size:13px}.card time{color:var(--dim);font-size:12px}'
  + '.big{background:var(--soft);border-color:var(--accent);padding:24px;margin-bottom:18px}.big b{font-size:26px;color:var(--accent)}.wait{border-style:dashed;opacity:.65}.card .pill{display:inline-block;background:var(--well);border-radius:99px;padding:0 9px;font-size:12px}';

const page = (title, css, body) => '<!doctype html><html lang="zh-CN"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><link rel="icon" href="data:,"><title>' + esc(title) + '</title><style>' + CSS + css + '</style></head><body>' + body + '</body></html>';
const when = t => t.toLocaleString('zh-CN', { month: 'numeric', day: 'numeric', hour: '2-digit', minute: '2-digit', hour12: false });

const noteFiles = fs.readdirSync(path.join(ROOT, NOTES)).filter(f => f.endsWith('.md') && !MAIN.some(x => x.src === NOTES + f)).sort();
const notes = noteFiles.map(f => {
  const key = f.slice(0, -3);
  const known = NOTE_NAMES[key];
  const title = known ? known[0] : (read(NOTES + f).match(/^# +(.+)$/m)?.[1] || key);
  return d(NOTES + f, title.replace(/[\\/:*?"<>|#%\d]/g, ''), title, known ? known[1] : '调研笔记');
});

const all = [...MAIN, ...notes, ...PROJECT];
const names = new Set();
for (const x of all) {
  if (names.has(x.name)) throw new Error('输出文件名重复: ' + x.name);
  names.add(x.name);
  x.stat = stat(x.src);
}
// 按仓库里的逻辑路径找已发布文档（工作区的前缀去掉）
const logical = src => src.startsWith(WT) ? src.slice(WT.length) : src;
const published = new Map(all.filter(x => x.stat).map(x => [logical(x.src), x.name + '.html']));

const files = new Map();
for (const x of all) {
  if (!x.stat) continue;
  const md = read(x.src);
  checkSecret(md, x.src);
  const resolve = url => {
    if (/^https?:\/\//i.test(url)) return url;
    const [p, hash] = url.split('#');
    if (!p) return '#' + hash;
    if (p === 'elainahub.html') return href('界面稿.html');
    const to = published.get(path.posix.normalize(path.posix.join(path.posix.dirname(logical(x.src)), p)));
    return to ? href(to) + (hash ? '#' + hash : '') : null;
  };
  const { html, toc } = convert(md, resolve);
  // 页内锚点指向不存在的标题时退回纯文本
  const ids = new Set([...html.matchAll(/ id="([^"]*)"/g)].map(m => m[1]));
  const body = html.replace(/<a href="#([^"]*)">([\s\S]*?)<\/a>/g, (a, id, label) => ids.has(id) ? a : label);
  const nav = '<nav>' + toc.map(t => '<a class="l' + t.level + '" href="#' + esc(t.id) + '">' + t.html + '</a>').join('') + '</nav>';
  files.set(x.name + '.html', page(x.title, DOC_CSS, '<div class="wrap">' + nav + '<main><a class="back" href="' + href(ENTRY) + '">← 回到入口</a><div class="when">更新于 ' + when(x.stat.mtime) + '</div>' + body + '</main></div>'));
}

const UI = WT + 'tmp/elainahub.html';
const ui = stat(UI);
if (ui) {
  const h = read(UI);
  checkSecret(h, UI);
  files.set('界面稿.html', h);
}

function card(title, say, st, file, big) {
  const cls = 'card' + (big ? ' big' : '');
  const inner = '<b>' + esc(title) + '</b><span>' + esc(say) + '</span>';
  if (!st) { console.warn('警告: 还在写，缺来源: ' + title); return '<div class="' + cls + ' wait">' + inner + '<span class="pill">还在写</span></div>'; }
  return '<a class="' + cls + '" href="' + href(file) + '">' + inner + '<time>' + when(st.mtime) + '</time></a>';
}
const grid = list => '<div class="grid">' + list.map(x => card(x.title, x.say, x.stat, x.name + '.html')).join('') + '</div>';
files.set(ENTRY, page('看这里', HOME_CSS, '<main><h1>看这里</h1>' + card('界面稿', '点开就能点的管理页面', ui, '界面稿.html', true)
  + grid(MAIN) + '<h2>调研笔记</h2>' + grid(notes) + '<h2>项目原有文档</h2>' + grid(PROJECT) + '</main>'));

// 全部生成成功后才动输出目录
fs.mkdirSync(OUT, { recursive: true });
for (const f of fs.readdirSync(OUT)) if (f.endsWith('.html') && !files.has(f)) fs.rmSync(path.join(OUT, f));
for (const [f, data] of files) fs.writeFileSync(path.join(OUT, f), data);
console.log('已发布 ' + files.size + ' 个文件到 ' + path.join(OUT, ENTRY));
