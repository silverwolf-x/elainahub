// 把外壳、数据和 pages/ 里的每一页拼成一个能双击打开的文件。
// node build.mjs            写工作区的 tmp/elainahub.html（不进 git）
// node build.mjs --only=requests   只带这一页，写 tmp/.out-requests.html，几个人同时改时用
import { readFileSync, writeFileSync, readdirSync, existsSync, mkdirSync } from 'node:fs';
import vm from 'node:vm';
const here = new URL('.', import.meta.url);
const read = name => readFileSync(new URL(name, here), 'utf8');
const only = process.argv.find(one => one.startsWith('--only='))?.slice(7);
const pages = (existsSync(new URL('pages/', here)) ? readdirSync(new URL('pages/', here)) : []).sort()
  .filter(name => !only || name.replace(/\.(js|css)$/, '') === only);
let bad = 0;
const script = (name, code) => {
  try {
    new vm.Script(code, { filename: name });
  } catch (error) {
    bad++;
    console.error('语法错误 ' + error.stack.split('\n').slice(0, 4).join('\n'));
  }
  return '<script data-file="' + name + '">' + code.replace(/<\/(script)/gi, '<\\/$1').replace(/<!--/g, '<\\!--') + '\n</script>';
};
const style = (name, code) => '<style data-file="' + name + '">' + code.replace(/<\/(style)/gi, '<\\/$1') + '\n</style>';
const css = ['shell.css', ...pages.filter(name => name.endsWith('.css')).map(name => 'pages/' + name)];
const js = pages.filter(name => name.endsWith('.js')).map(name => 'pages/' + name);
const html = ['<!doctype html>', '<html lang="zh-CN">', '<head>', '<meta charset="utf-8">', '<meta name="viewport" content="width=device-width,initial-scale=1">', '<title>elainahub</title>', '<link rel="icon" href="data:,">',
  ...css.map(name => style(name, read(name))), '</head>', '<body>', script('shell.js', read('shell.js')), script('data.js', read('data.js')),
  ...js.map(name => script(name, '(() => {\n' + read(name) + '\n})();')), script('start', 'E.start();'), '</body>', '</html>'].join('\n');
const dir = new URL('../../../tmp/', here);
mkdirSync(dir, { recursive: true });
const out = new URL(only ? '.out-' + only + '.html' : 'elainahub.html', dir);
writeFileSync(out, html);
console.log(decodeURIComponent(out.pathname.slice(1)) + '  ' + (html.length / 1024).toFixed(0) + ' KB  页面：' + (js.join(' ') || '没有'));
process.exitCode = bad ? 1 : 0;
