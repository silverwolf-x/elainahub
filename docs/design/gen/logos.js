const fs=require('fs');const R=process.argv[2];const I=R+'/ref/lobe/package/icons/';
const list={openai:['OpenAI','openai'],codex:['Codex','codex-color'],anthropic:['Claude','claude-color'],anthropicco:['Anthropic','anthropic'],claudecode:['Claude Code','claudecode-color'],gemini:['Gemini','gemini-color'],deepseek:['DeepSeek','deepseek-color'],kimi:['Kimi','kimi-color'],moonshot:['Moonshot','moonshot'],zhipu:['智谱','zhipu-color'],qwen:['Qwen','qwen-color'],openrouter:['OpenRouter','openrouter'],ollama:['Ollama','ollama'],vllm:['vLLM','vllm-color'],siliconflow:['硅基流动','siliconcloud-color'],antigravity:['Antigravity','antigravity-color'],newapi:['New API','newapi-color'],xai:['Grok','grok'],minimax:['MiniMax','minimax-color'],doubao:['豆包','doubao-color'],cherrystudio:['Cherry Studio','cherrystudio-color'],openwebui:['Open WebUI','openwebui'],sub2api:['sub2api',R+'/../ref/sub2api/frontend/public/logo.svg']};
const TAGS=['svg','title','desc','path','defs','linearGradient','radialGradient','stop','g','rect','circle','ellipse','polygon','mask','clipPath','filter','feFlood','feBlend','feGaussianBlur','feOffset','feColorMatrix','feComposite','feMerge','feMergeNode','feDropShadow'];
const ATTR=/^(viewBox|d|fill|fill-rule|fill-opacity|clip-rule|id|x|y|x1|x2|y1|y2|cx|cy|r|rx|ry|width|height|offset|stop-color|stop-opacity|gradientUnits|gradientTransform|transform|points|stroke|stroke-width|stroke-linecap|stroke-linejoin|opacity|stroke-opacity|mask|clip-path|maskUnits|clipPathUnits|filter|filterUnits|stdDeviation|in|in2|result|mode|flood-opacity|flood-color|color-interpolation-filters|values|type|operator|dx|dy|mask-type)$/;
const out={},dropped=new Set();
for(const [k,[title,f]] of Object.entries(list)){const src=fs.readFileSync(f.includes('/')?f:I+f+'.svg','utf8').replace(/<!--[\s\S]*?-->/g,'');
 if(/<script|\son\w+=|href=|url\((?!#)/i.test(src))throw new Error('unsafe '+f);
 const root={c:[]},stack=[root];let skip=0,vb;
 for(const m of src.matchAll(/<(\/?)([a-zA-Z]+)([^>]*?)(\/?)>/g)){const [,close,tag,raw,self]=m;if(!TAGS.includes(tag))throw new Error('tag '+tag+' in '+f);
  if(tag==='title'||tag==='desc')continue;if(close){stack.pop();continue;}
  const a={};for(const x of raw.matchAll(/([\w:-]+)="([^"]*)"/g)){if(ATTR.test(x[1]))a[x[1]]=x[2].replace(/\s+/g,' ');else dropped.add(x[1]);}
  if(tag==='svg'){vb=a.viewBox;if(a['fill-rule'])root.rule=a['fill-rule'];}else{const node=[tag,a,[]];stack.at(-1).c?stack.at(-1).c.push(node):stack.at(-1)[2].push(node);if(!self)stack.push(node);continue;}
  if(!self)stack.push(root);}
 out[k]=[title,vb,root.c,root.rule||'nonzero'];}
const p=R+'/app/shell.js';let s=fs.readFileSync(p,'utf8');const a=s.indexOf('const LOGOS = {'),b=s.indexOf('// ---- 开始 ----');if(a<0||b<a)throw new Error('anchor');
const code=`// 品牌图标：@lobehub/icons-static-svg（MIT），sub2api 用它自己的 logo。由 docs/design/gen/logos.js 生成。
const LOGOS = ${JSON.stringify(out)};
let logoSeq = 0;
// 渐变按 id 引用，同一页出现多次时每份用自己的 id。
const logoSvg = key => { const [, box, nodes, rule] = LOGOS[key], n = '-' + ++logoSeq;
  const draw = ([tag, attrs, kids]) => { const a = {}; for (const [k, v] of Object.entries(attrs)) a[k] = k === 'id' ? v + n : v.replace(/url\\(#([^)]+)\\)/, 'url(#$1' + n + ')'); return h(tag === 'svg' ? 'g' : tag, a, kids.map(draw)); };
  return h('svg.mark', { viewBox: box, fill: 'currentColor', 'fill-rule': rule, 'aria-hidden': 'true' }, nodes.map(draw)); };
// 认不出的中转站用名字首字：provider 写成 'other:名字'。
const logoTile = (key, title, size, a11y) => h('span.logo2', { class: size, title, ...a11y }, LOGOS[key] ? logoSvg(key) : key === 'site' ? icon('site') : h('b', (title || '?').slice(0, 1)));
E.provider = (name, size = '') => { const [key, own] = String(name || 'other').split(':'); const title = LOGOS[key]?.[0] || own || (key === 'site' ? '站点' : '自定义'); return logoTile(key, title, size, { role: 'img', 'aria-label': title }); };
const CLIENTS = { 'codex-cli': 'codex', 'claude-code': 'claudecode', 'cherry-studio': 'cherrystudio', 'open-webui': 'openwebui' };
E.client = (name, only) => {
  if (!name) return null;
  return h('span.client', { title: '客户端：' + name }, logoTile(CLIENTS[name] || 'other:' + name, name, 'xs', only ? { role: 'img', 'aria-label': name } : { 'aria-hidden': 'true' }), !only && h('span.cut', name));
};

`;
fs.writeFileSync(p,s.slice(0,a)+code.replace("logoTile(CLIENTS[name] || 'other:' + name, name","logoTile(CLIENTS[name] || 'other', name")+s.slice(b));
console.log('dropped attrs',[...dropped].join(),'bytes',JSON.stringify(out).length);