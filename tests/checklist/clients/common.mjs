// 几个适配器都要的东西，协议特有的留在各自文件里。
export const API = { messages: ["anthropic-messages", ""], responses: ["openai-responses", "/v1"], chat: ["openai-completions", "/v1"], gemini: ["google-generative-ai", "/v1beta"] };
export const WINDOW = 200_000;
export const SLEEP = process.platform === "win32" ? "Start-Sleep -Seconds 20" : "sleep 20";

// DSH 和 Pi 的自定义提供商里的一个模型。
export const modelEntry = (format, id, extra) => ({ id, contextWindow: WINDOW, maxTokens: 8192, input: ["text", "image"], ...extra,
  ...(format === "messages" && id.startsWith("claude") && { compat: { forceAdaptiveThinking: true } }) });

export const pictures = (images) => images.map((i) => ({ type: "image", mimeType: "image/png", data: i.data.toString("base64") }));
export const plain = (content) => content.map((c) => c.text ?? "[" + c.type + "]").join("");
export const numbered = (tasks) => tasks.map((task, i) => i + 1 + ". " + task).join("\n");
// 手动压缩这一轮只关心压缩完成的通知。
export const silent = (compacted) => ({ text() {}, thought() {}, tool() {}, toolEnd() {}, declined() {}, compacted });

// 一轮对话：begin 记下回调、清掉上一轮内容，适配器收到结束消息时调 done。
export function turns() {
  const now = {};
  now.begin = (on, go) => new Promise((done, reject) => {
    Object.assign(now, { on, done, final: "", error: undefined });
    go()?.catch(reject);
  });
  return now;
}

// 一问一答的等待表。给了 late 的才限时 30 秒，它返回的内容附在报错里。
export function requests(send, name, { envelope, late } = {}) {
  const waiting = new Map();
  let next = 0;
  const ask = (key, message) => new Promise((resolve) => { waiting.set(key, resolve); send(message); });
  const answer = (key, reply) => { waiting.get(key)?.(reply); waiting.delete(key); };
  const call = (method, params) => new Promise((resolve, reject) => {
    const id = ++next, timer = late && setTimeout(() => reject(new Error(name + " " + method + " 30 秒没回应：" + late())), 30_000);
    ask(id, { ...envelope, id, method, params }).then((m) => {
      clearTimeout(timer);
      m.error ? reject(new Error(name + " " + method + "：" + JSON.stringify(m.error).slice(0, 400))) : resolve(m.result);
    }, reject);
  });
  return { ask, answer, call };
}
