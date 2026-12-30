import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { brotliCompressSync, gzipSync } from "node:zlib";

const encodings = [
  ["", (text) => text],
  [".br", brotliCompressSync],
  [".gz", (text) => gzipSync(text, { level: 9 })],
];
export const variants = (file) => encodings.map(([suffix]) => file + suffix);

export function writeVariants(dir, file, text) {
  for (const [suffix, encode] of encodings) {
    writeFileSync(join(dir, file + suffix), encode(text));
  }
}

const origin = "https://bundle.invalid";
function localFile(reference) {
  const url = new URL(reference, origin);
  if (url.origin !== origin) return null;
  const file = decodeURIComponent(url.pathname.slice(1));
  if (/[\\:\0]/.test(file) || file.split("/").some((part) => !part || /[ .]$/.test(part))) {
    throw new Error(`ui/index.html 的资源路径无效：${reference}`);
  }
  return file;
}

function attributes(tag) {
  return Object.fromEntries([...tag.matchAll(/\s+([a-z-]+)="([^"]*)"/g)].map(([, key, value]) => [key, value]));
}

export function readUiEntry(html) {
  const links = [...html.matchAll(/<link\b[^>]*>/g)].map(([tag]) => ({ ...attributes(tag), tag }));
  const styles = links.filter(({ rel }) => rel === "stylesheet");
  const stylesheet = styles.length === 1 && styles[0].href && localFile(styles[0].href);
  if (!stylesheet || !stylesheet.endsWith(".css")) throw new Error("ui/index.html 必须有一个本地首屏样式文件");

  const scripts = [...html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script>/g)]
    .map(([, tag, body]) => ({ ...attributes(tag), body }));
  const payload = scripts.find(({ id, type }) => id === "nsh-app" && type === "application/json");
  if (!payload || !scripts.some(({ type, src }) => type === "module" && src)) {
    throw new Error("ui/index.html 缺少 NSH 启动脚本或 nsh-app 数据");
  }
  const app = JSON.parse(payload.body);
  if (!app?.runtime || !app.wasm || (!app.rust && !app.code)) {
    throw new Error("ui/index.html 的 nsh-app 缺少运行时或入口");
  }
  const references = [
    ...links.map(({ href }) => href),
    ...scripts.map(({ src }) => src),
    app.runtime, app.wasm, app.glue, app.code, app.host,
    ...Object.values(app.assets ?? {}),
    ...Object.values(app.data ?? {}),
    ...Object.values(app.chunks ?? {}),
    ...Object.values(app.sides ?? {}).map(({ url }) => url),
  ];
  // 首屏生成器总是为页面和主样式写出两种压缩副本。
  const files = new Set([...variants("index.html"), ...variants(stylesheet)]);
  for (const reference of references) {
    if (!reference) continue;
    const file = localFile(reference);
    if (file) files.add(file);
  }
  return { stylesheet, link: styles[0], files };
}
