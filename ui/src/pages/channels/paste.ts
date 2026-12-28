const URL_LIKE = /https?:\/\/[^\s"'`,;<>{}]+/;
/** 从随手粘的一段里认出地址和密钥：裸文字、环境变量、JSON 都行。时间 O(文字长)。 */
export function parsePaste(text: string) {
  const full = URL_LIKE.exec(text)?.[0] ?? "";
  const rest = text.replace(new RegExp(URL_LIKE, "g"), " ");
  let found: string[] = rest.match(/\bsk-[A-Za-z0-9_-]{6,}/g) ?? [];
  if (!found.length) found = [...rest.matchAll(/(?:key|token)["']?\s*[:=]\s*["']?([^\s"',;{}]{8,})/gi)].map((one) => one[1]);
  if (!found.length) found = rest.split(/[\s"',;{}=:]+/).filter((word) => /^(?=.*\d)[A-Za-z0-9_.-]{20,}$/.test(word) && !/\.[a-z]{2,}$/i.test(word));
  const bare = full || (/\b(?:localhost|\d{1,3}(?:\.\d{1,3}){3}|(?:[a-z0-9-]+\.)+[a-z]{2,})(?::\d+)?(?:\/[^\s"',;]*)?/i.exec(rest)?.[0] ?? "");
  return { url: found.includes(bare) ? "" : bare, keys: [...new Set(found)].join("\n") };
}
/** 补上 http 或 https，去掉粘进来的接口路径，后端只收完整的地址。本机和内网用 http。 */
export function withScheme(text: string) {
  const url = text.trim().replace(/^(https?):?\/*/i, (_, scheme: string) => scheme.toLowerCase() + "://").replace(/\/(chat\/completions|completions|responses|messages(\/count_tokens)?|embeddings|models)\/*$/i, "");
  if (!url || /^https?:\/\//.test(url)) return url;
  return (/^(localhost|127\.|0\.0\.0\.0|10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.|[^/]*\.local\b|[^./]+:\d)/i.test(url) ? "http://" : "https://") + url;
}
