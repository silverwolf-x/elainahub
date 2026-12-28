const h=E.h, all=()=>E.store.get('plugins')||[];
const GROUPS=[['route','选路与重试','rotation'],['proto','协议与客户端','client'],['cost','计费与额度','cost'],['check','检测','test'],['log','记录与通知','requests'],['dev','开发样例','plugins']];
const ADVICE={keep:['留','grn'],merge:['并进主程序','blue'],drop:['可删','red']};
/* 设置项照抄各插件的 plugin.toml */
const SETTINGS={'ft-affinity':[['minutes','闲置多少分钟后忘掉账号',60]],'ft-quota-window':[['percent','用到百分之几就先用别的账号',95]],
  'ft-scene':[['main','主对话用的模型（空 = 不换）',''],['subagent','子代理用的模型',''],['workflow','工作流代理用的模型',''],['compaction','压缩对话用的模型','']],
  'codex-guard':[['auto','有可疑信号时自动检测',true],['first','第一轮方法','audio',[['audio','音频'],['top_p','top_p'],['both','两种都测']]]],
  'ft-model-check':[['aliases','别名：发出的模型 → 上游可能回的名字','']],'cache-check':[['gap_min','两次请求最多隔几分钟算连续',5],['min_input','输入至少多少 token 才算可缓存',2048]],
  'ft-anchor':[['model','测哪个模型（空 = 最常用的）',''],['protocol','走哪个接口','auto',[['auto','平时用的'],['responses','Responses'],['chat','Chat'],['messages','Messages'],['gemini','Gemini']]]],'replay':[['per_day','24 小时最多重发几次',20]],
  'ft-key-budget':[['day_requests','每天次数上限',''],['day_cost','每天美元上限',''],['month_requests','每月次数上限',''],['month_cost','每月美元上限','']],
  'bill-check':[['every_min','同一账号至少隔几分钟查一次',15],['idle_hours','没请求时每几小时查一次（0 = 不查）',0],['per_day','每天最多查几次',200]],
  'ft-bodies':[['max_mb','最多占多少 MiB',256]],'ft-headers':[['keep_days','保留多少天',14]],
  notify:[['all_failed','渠道全部失败时通知',true],['key_invalid','密钥失效或余额不足时通知',true],['model_changed','模型被换时通知',false]],sample:[['tag','发给上游的 x-sample 头','hello']]};
let query='',advice='all',state='all';

function configure(id){const p=E.store.get('plugins.'+id);
  const fields=SETTINGS[id].map(([k,label,def,opts])=>{const v=p.config?.[k]??def,save=x=>E.store.update('plugins.'+id,{config:{...E.store.get('plugins.'+id).config,[k]:x}});
    return opts?E.field({label,control:E.select({label,value:v,options:opts.map(([value,text])=>({value,text})),onchange:save})}):typeof def==='boolean'?E.field({label,row:true,control:E.switch({on:v,label,onchange:save})})
      :E.field({label,control:E.input({label,type:typeof def==='number'?'number':'text',value:v,width:'100%',onchange:save})});});
  const d=E.drawer({title:p.name,body:h('div.col.pl-form',fields),foot:[E.button({text:'完成',kind:'primary',onclick:()=>d.close()})]});}

function row(p){const [word,tone]=ADVICE[p.advice];
  return h('article.pl-row',{class:(p.on?'':'off')+(p.planned?' planned':''),dataset:{key:p.id}},
    h('div.pl-name',h('span.pl-ic',E.icon(p.icon)),h('div',h('b.pl-title.cut',p.name),h('span.pl-sub',!p.planned&&h('span.pl-src',p.builtin?'内置':'外部'),h('span.dim.mono.cut',p.id)))),
    h('div.pl-use',p.use,p.where&&h('span.dim.pl-where',E.icon('eye','在哪看'),p.where)),
    h('div.pl-off',h('span.pl-label','关掉'),p.off),
    h('div.pl-marks',p.planned?E.pill({text:'计划中',tone:'yel',icon:'duration'}):[
      p.watch?E.pill({text:'只看',icon:'eye',tip:'不改请求，也不影响选路'}):E.pill({text:'会改请求',tone:'purple',icon:'edit',tip:'会改请求或影响选路'}),
      p.paid&&E.pill({text:'会花钱',tone:'yel',icon:'cost',tip:'会自己发请求或重试，上游照收费'})]),
    h('div.pl-adv',p.planned?null:[E.pill({text:word,tone}),h('span.dim',p.why)]),
    /* 三个固定槽位：开关、设置、删除。没有的也占位，整页竖着对齐。内置插件不能删，只能关。 */
    h('div.pl-act',h('span.pl-slot.sw',!p.planned&&E.switch({on:p.on,label:'启用 '+p.name,onchange:on=>E.toast((on?'已启用 ':'已停用 ')+p.name,{undo:E.store.update('plugins.'+p.id,{on})})})),
      h('span.pl-slot.set',!p.planned&&SETTINGS[p.id]&&E.iconButton({icon:'settings',label:'设置 '+p.name,onclick:()=>configure(p.id)})),
      h('span.pl-slot.del',!p.planned&&!p.builtin&&E.iconButton({icon:'trash',label:'删除 '+p.name,onclick:()=>E.toast('已删除 '+p.name,{undo:E.store.remove('plugins',p.id)})}))));}

function list(){
  const rows=all().filter(p=>(advice==='all'||(!p.planned&&p.advice===advice))&&(state==='all'||(!p.planned&&(state==='on')===p.on))&&(p.name+p.id+p.use+p.off).toLowerCase().includes(query.trim().toLowerCase()));
  if(!rows.length)return E.empty({icon:'search',title:'没有符合的插件'});
  /* 整页一张表、一行表头；分组只是表里的一条细行。 */
  return h('div.card.pl-table',h('div.pl-row.pl-head',['插件','用处','关掉会怎样','特点','建议','开关'].map(x=>h('div',x))),
    GROUPS.map(([g,title,icon])=>{const part=rows.filter(p=>p.group===g);
      return part.length?h('section.pl-group',h('h2.pl-h',E.icon(icon),title,h('span.dim',String(part.length))),part.map(row)):null;}));}

E.page({id:'plugins',title:'插件',icon:'plugins',nav:true,order:5,render(root){
  const host=h('div'),paint=()=>host.replaceChildren(E.view('plugins',list));
  const count=a=>all().filter(p=>!p.planned&&p.advice===a).length;
  /* 删掉或撤销后，建议上的个数要跟着变。 */
  const adviceBar=E.view('plugins',()=>E.segmented({label:'建议',value:advice,options:[{value:'all',text:'全部建议'},...Object.entries(ADVICE).map(([value,[text]])=>({value,text:text+' '+count(value)}))],onchange:v=>{advice=v;paint();}}));
  root.append(E.header({title:'插件'}),h('div.page.pl-page',h('div.row.pl-bar',
    E.input({label:'搜索插件',placeholder:'搜索插件',icon:'search',value:query,width:220,clear:true,oninput:v=>{query=v;paint();}}),
    adviceBar,
    E.segmented({label:'状态',value:state,options:[{value:'all',text:'全部'},{value:'on',text:'已启用'},{value:'off',text:'已停用'}],onchange:v=>{state=v;paint();}})),host));paint();}});
