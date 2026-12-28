const h=E.h, S=()=>E.store.get('settings')||{}, list=p=>E.store.get(p)||[];
const SECTIONS=[['keys','接入密钥'],['listen','监听'],['defaults','渠道默认值'],['data','数据'],['app','程序'],['about','关于和更新']];
/* 旧地址里的分类名 */
const ALIAS={general:'listen'};
const set=(patch,text)=>{const undo=E.store.update('settings',patch); if(text)E.toast(text,{undo:()=>{undo();E.refresh();}});};
const row=(label,help,...ctl)=>h('div.st-row',h('div.st-txt',h('b',label),help&&h('span.sub',help)),h('div.st-ctl',ctl));
const card=(...rows)=>h('section.card',rows);
const sw=(key,label,help,def=true,extra)=>row(label,help,extra,E.switch({on:S()[key]??def,label,onchange:on=>{set({[key]:on},label+(on?'已开':'已关'));E.refresh();}}));
const num=(key,label,unit,min,max,scale=1)=>{const now=()=>Math.round((S()[key]||0)/scale);const box=E.input({type:'number',label,unit,width:120,value:now(),onchange:v=>{const n=Number(v);if(!Number.isFinite(n)||n<min||n>max){E.toast(label+'要在 '+min+'–'+max+' 之间',{tone:'red'});box.set(now());return;}set({[key]:Math.round(n)*scale},'已改'+label);}});return box;};
const text=(key,label,re,bad,width=240)=>{const box=E.input({label,value:S()[key]||'',width,mono:true,placeholder:'https://',onchange:v=>{v=String(v).trim();if(v&&!re.test(v)){E.toast(bad,{tone:'red'});box.set(S()[key]||'');return;}set({[key]:v},v?label+'已保存':label+'已清空');}});return box;};
function listen(){const s=S(),lan=s.host==='0.0.0.0',url='http://192.168.1.23:'+(s.port||8417);
  return card(
    row('访问范围',lan?'同一 Wi-Fi 下的设备可以打开，仍需接入密钥':'只有这台电脑能访问',E.segmented({label:'访问范围',value:lan?'0.0.0.0':'127.0.0.1',options:[{value:'127.0.0.1',text:'仅本机'},{value:'0.0.0.0',text:'局域网'}],onchange:v=>{set({host:v},v==='0.0.0.0'?'局域网可以访问了':'已改回仅本机');E.refresh();}})),
    lan&&row('手机访问地址',null,h('code',url),E.copy(url,'复制手机地址')),
    row('端口','改后客户端里的地址也要跟着改',num('port','端口','',1,65535)));}
function program(){const s=S();
  return card(sw('autostart','开机启动',null,false),
    row('主题',null,E.segmented({label:'主题',value:s.theme||'auto',options:[{value:'light',text:'浅色'},{value:'dark',text:'深色'},{value:'auto',text:'跟随系统'}],onchange:v=>{E.theme(v);set({theme:v});}})),
    row('语言',null,E.select({label:'语言',value:s.lang||'zh',width:240,options:[{value:'zh',text:'简体中文'},{value:'en',text:'English'}],onchange:v=>set({lang:v},v==='en'?'已记下 English，原型文案仍是中文':'语言：简体中文')})));}
const own=test=>{const n=list('channels').filter(test).length;return n?h('button.st-own',{type:'button',onclick:()=>E.go('channels')},n+' 个渠道单独设置'):null;};
const sub=t=>h('h3.st-h3',t);
function defaults(){const s=S(),sticky=s.sticky!==false;
  return card(
    sub('网络'),
    row('代理','http、https、socks5',own(c=>c.proxy),text('proxy','代理地址',/^(https?|socks5):[/][/][^ /]+/,'代理要以 http://、https:// 或 socks5:// 开头'),E.switch({on:!!s.proxyOn,label:'启用代理',onchange:on=>set({proxyOn:on},on?'代理已启用':'已改为直连')})),
    sub('超时与重试'),
    row('首字超时','0 为不限',num('timeoutFirst','首字超时','秒',0,3600)),
    row('静默超时','两段输出的最长间隔，0 为不限',num('timeoutIdle','静默超时','秒',0,3600)),
    row('重试次数','不含首次',num('retries','重试次数','次',0,10)),
    sw('autoDisable','自动停用异常账号','密钥失效或额度用完'),
    sub('调度'),
    row('默认策略','同一优先级的账号怎么挑',E.segmented({label:'默认策略',value:s.rotation||'round',options:[{value:'round',text:'轮询'},{value:'random',text:'随机'},{value:'quota',text:'余量优先'},{value:'idle',text:'最少并发'}],onchange:v=>set({rotation:v},'默认策略已改')})),
    sw('sticky','粘性会话','同一会话固定用同一账号',true,own(c=>c.sticky!==undefined&&c.sticky!==sticky)),
    sticky&&row('粘性时长','闲置这么久后放开',num('stickyMin','粘性时长','分钟',1,1440)),
    sub('默认测试'),
    sw('testFingerprint','模型指纹','核对是不是声称的模型'),
    sw('testHidden','隐藏提示词','查上游多塞的输入 token'));}
const newKey=()=>'el-'+Array.from({length:32},()=>'abcdefghjkmnpqrstuvwxyz23456789'[Math.floor(Math.random()*31)]).join('');
function createKey(){const name=E.input({label:'名称',placeholder:'例如 laptop',width:'100%'}),field=E.field({label:'名称',help:'用来区分是哪台设备或客户端',control:name});
  const make=()=>{const v=String(name.val||'').trim();if(!v)return field.error('请填名称');if(list('keys').some(k=>k.name===v))return field.error('已经有同名密钥');const key={id:'k'+Date.now(),name:v,key:newKey(),on:true,models:[],rpm:0,daily:0};const undo=E.store.insert('keys',key);d.close();E.copyText(key.key).then(ok=>E.toast('已创建 '+v+(ok?' 并复制密钥':'，在列表里查看密钥'),{undo}));};
  const d=E.dialog({title:'新建接入密钥',body:field,width:420,foot:[E.button({text:'取消',onclick:()=>d.close()}),E.button({text:'创建并复制',kind:'primary',onclick:make})]});
  name.input.addEventListener('keydown',e=>e.key==='Enter'&&make());name.input.focus();}
function limits(k){const save=p=>E.store.update('keys.'+k.id,p);
  const name=E.input({label:'名称',value:k.name,width:'100%',onchange:v=>v.trim()?save({name:v.trim()}):name.set(k.name)});
  const n=(key,label,help,unit)=>E.field({label,help,control:E.input({type:'number',label,unit,value:k[key]||0,onchange:v=>save({[key]:Math.max(0,+v||0)})})});
  E.drawer({title:'限制 · '+k.name,body:h('div.col.st-form',E.field({label:'名称',control:name}),
    E.field({label:'可用模型',help:'不选就是全部',control:E.select({label:'可用模型',multi:true,search:true,placeholder:'全部模型',value:k.models||[],options:list('models').map(m=>({value:m.id,text:m.id})),width:'100%',onchange:v=>save({models:v})})}),
    n('rpm','RPM 上限','每分钟最多请求数，0 为不限'),n('daily','每日额度','按官方价算的美元，0 为不限','$'))});}
function keys(){const url='http://127.0.0.1:'+(S().port||8417);
  return E.view(['keys','requests','settings.port'],()=>{const ks=list('keys'),reqs=list('requests');
    return card(
     row('网关地址','OpenAI 类客户端用带 /v1 的',...[url,url+'/v1'].map((a,i)=>h('span.st-addr',h('code',a),E.copy(a,i?'复制 OpenAI 地址':'复制地址')))),
     h('div.st-row',h('b.grow','密钥 '+ks.length),E.button({text:'新建',icon:'plus',kind:'primary',size:'sm',onclick:createKey})),
     ks.length?ks.map(k=>h('div.st-key',
       h('div.st-kname',h('b.cut',{title:k.name},k.name),h('span.row',E.pill({text:k.models?.length?k.models.length+' 个模型':'全部模型'}),k.rpm?E.pill({text:k.rpm+' RPM',tone:'blue'}):null,k.daily?E.pill({text:'$'+k.daily+'/天',tone:'yel'}):null,h('span.sub',reqs.filter(r=>r.key===k.id).length+' 次请求'))),
       h('div.st-ksec',secret(k)),
       h('div.row',E.switch({on:k.on,label:'启用 '+k.name,onchange:on=>E.store.update('keys.'+k.id,{on})}),E.iconButton({icon:'edit',label:'限制 '+k.name,onclick:()=>limits(E.store.get('keys.'+k.id))}),E.iconButton({icon:'trash',label:'删除 '+k.name,onclick:()=>E.toast('已删除 '+k.name,{undo:E.store.remove('keys',k.id)})}))))
     :E.empty({icon:'key',title:'还没有接入密钥',text:'客户端要带密钥才能调用网关'}));});}
const shown=new Set();
/* 外壳的 E.secret 会无限递归，这里自己画：默认遮住，可显示、复制 */
function secret(k){const code=h('code.cut.grow'),eye=E.iconButton({icon:'eye',label:'显示 '+k.name+' 的密钥',size:'sm',onclick:()=>{shown.has(k.id)?shown.delete(k.id):shown.add(k.id);paintKey();}});const paintKey=()=>{const on=shown.has(k.id);code.textContent=on?k.key:E.fmt.mask(k.key);code.classList.toggle('st-open',on);eye.replaceChildren(E.icon(on?'eyeoff':'eye'));};paintKey();return h('div.row',code,eye,E.copy(k.key,'复制 '+k.name+' 的密钥'));}
function save(name,body,type){const url=URL.createObjectURL(new Blob([body],{type}));h('a',{href:url,download:name}).click();setTimeout(()=>URL.revokeObjectURL(url),1000);E.toast('已导出 '+name);}
// 占用是原型里的样例数（MB）。清理后可撤销。
const PARTS=[['records','请求记录',186,'#0072B2','requests'],['headers','请求头',74,'#E69F00','headers'],['bodies','请求正文',512,'#CC79A7','headers'],['logs','日志',38,'#007a5a','info'],['cache','价格与图标缓存',6,'#56B4E9','cost'],['backup','备份',143,'#8a8a94','export']];
const KEEP={records:['retention',30,[7,30,90,0]],headers:['keepHeaders',7,[1,7,30,0]],bodies:['keepBodies',3,[1,3,7,0]],logs:['keepLogs',7,[3,7,30,0]],backup:['keepBackups',30,[7,30,90,0]]};
const mb=n=>n>=1000?(n/1000).toFixed(2)+' GB':n+' MB';
function storage(){return E.view('settings',()=>{const s=S(),used=Object.fromEntries(PARTS.map(([id,,n])=>[id,s.usage?.[id]??n])),total=PARTS.reduce((t,[id])=>t+used[id],0),folder=s.folder||'D:\\elainahub\\data';
  const clean=(id,label)=>{const freed=used[id];const undo=E.store.update('settings',{usage:{...used,[id]:0}});E.toast('已清理'+label+'，腾出 '+mb(freed),{undo});};
  const keep=(id,label)=>{const k=KEEP[id];if(!k)return h('span.dim.st-keep','自动更新');const [key,def,days]=k;return E.select({label:label+'保留时间',width:110,value:String(s[key]??def),options:days.map(d=>({value:String(d),text:d?d+' 天':'一直保留'})),onchange:v=>set({[key]:Number(v)},label+'保留时间已改')});};
  return h('div',h('div.st-row',h('b.grow','储存占用'),h('b.num',mb(total))),
    h('div.st-bar',{role:'img','aria-label':PARTS.map(([id,t])=>t+' '+mb(used[id])).join('，')},PARTS.map(([id,t,,c])=>h('i',{title:t+' '+mb(used[id]),style:{width:(total?used[id]/total*100:0)+'%',background:c}}))),
    h('div.st-sub',h('code',folder),E.copy(folder,'复制数据目录')),
    PARTS.map(([id,t,,c])=>h('div.st-part',h('i.st-dot',{style:{background:c}}),h('div.st-name',h('b.cut',t),id==='bodies'&&E.tip(E.switch({on:s.keepBody??true,label:'记录请求内容',text:'记录请求内容',onchange:on=>set({keepBody:on},'记录请求内容'+(on?'已开':'已关'))}),'关掉后只记用量')),h('span.num',mb(used[id])),keep(id,t),E.button({text:'清理',size:'sm',disabled:!used[id],onclick:()=>clean(id,t)}))));});}
function data(){
  return card(storage(),
    row('导出请求记录','CSV，不含内容和密钥',E.button({text:'导出 CSV',onclick:()=>save('requests.csv',String.fromCharCode(0xfeff)+['时间,模型,状态,花费USD',...list('requests').map(r=>[new Date(r.at).toISOString(),'"'+String(r.model).replace(/"/g,'""')+'"',r.code??r.state,r.cost?.total??''].join(','))].join(String.fromCharCode(10)),'text/csv')})),
    row('导出配置','渠道和设置，不含密钥和令牌',E.button({text:'导出 JSON',onclick:()=>save('elainahub.json',JSON.stringify({settings:S(),channels:list('channels').map(({accounts,...c})=>c)},null,2),'application/json')})));}
/* 检查更新：状态放在模块里，换页回来还在 */
const up={scene:'new',channel:'stable',rows:[],checking:false,best:null,dl:null,run:0,fail:false};
let paint=()=>{};
const newer=(a,b)=>a.localeCompare(b,undefined,{numeric:true})>0;
const reset=()=>{up.run++;Object.assign(up,{rows:[],best:null,dl:null,checking:false,fail:false});};
function check(){reset();const run=up.run,s=S(),cur=s.version||'0.1.1',latest=up.channel==='pre'?'0.3.0-beta.1':(s.latest&&newer(s.latest,cur)?s.latest:'0.2.0'),via=s.proxyOn&&s.proxy?'代理':'直连';
  const names=[['github.com 发布清单',via],['gh-proxy.com','直连'],['gh.monlor.com','直连'],['ghfast.top','直连'],['GitHub API',via],...(s.mirror?[[s.mirror.replace('https://',''),'直连']]:[])];
  const plan={new:[[350,cur],[620,latest],[1500,latest],[2600,latest],[1900,latest],[1100,latest]],latest:[[640,cur],[480,cur],[1300,cur],[2100,cur],[900,cur],[1200,cur]],partial:[[8000],[1400,cur],[8000],[3200,latest],[8000],[8000]],fail:[[8000],[900,0,'回了 403'],[8000],[1200,0,'连不上'],[2000,0,'签名不对'],[8000]]}[up.scene];
  up.checking=true;up.rows=names.map(([name,via])=>({name,via,state:'wait'}));
  up.rows.forEach((r,i)=>{const [ms,ver,err]=plan[i];setTimeout(()=>{if(run!==up.run)return;Object.assign(r,{ms,ver,state:ver?'ok':'bad',err:err||'超时'});if(ver&&(!up.best||newer(ver,up.best.version)))up.best={version:ver,from:r.name,ms};if(up.rows.every(x=>x.state!=='wait')){up.checking=false;up.fail=!up.best;}paint();},ms);});
  paint();}
function pump(d){const t=setInterval(()=>{if(up.dl!==d||d.state!=='run')return clearInterval(t);d.at=Math.min(100,d.at+4);if(d.at===100){d.state='verify';setTimeout(()=>{d.state='ready';paint();},900);}paint();},200);
  /* 离开页面也继续下载 */ }
function updater(){const s=S(),cur=s.version||'0.1.1',b=up.best,d=up.dl,has=b&&newer(b.version,cur),done=up.rows.filter(r=>r.state!=='wait').length;
  return h('div.col.st-up',
   row('当前版本 '+cur,null,E.button({text:'项目主页',icon:'external',kind:'ghost',onclick:()=>E.toast('原型不访问外网：github.com/silverwolf-x/elainahub')}),E.button({text:up.checking?'检查中 '+done+'/'+up.rows.length:'检查更新',icon:'refresh',kind:'primary',disabled:up.checking,onclick:check})),
   has&&h('div.st-new',h('div.row',E.pill({text:'新版本 '+b.version,tone:'accent',icon:'update'}),E.pill({text:'来自 '+b.from}),h('span.dim',E.fmt.ms(b.ms))),
     h('ul',(up.channel==='pre'?['预发布：WebSocket 上游','可能不稳定']:['任务栏面板可直接开关渠道','检查更新改为多来源同时查询','修复长会话缓存读写统计']).map(t=>h('li',t))),
     d&&E.bar(d.at,d.state==='ready'?'grn':'accent'),
     d&&h('div.row',h('span.grow.dim',d.state==='ready'?'18.4 MB 已下载 · '+d.from:d.state==='verify'?'正在核对 sha256 和签名':(d.at*0.184).toFixed(1)+' / 18.4 MB · '+d.from+(d.state==='pause'?' · 已暂停':'')),d.state==='ready'&&E.pill({text:'签名和校验通过',tone:'grn',icon:'ok'})),
     h('div.row',!d&&E.button({text:'下载',icon:'down',kind:'primary',onclick:()=>{up.dl={at:0,state:'run',from:b.from};pump(up.dl);paint();}}),
      d&&(d.state==='run'||d.state==='pause')&&E.button({text:d.state==='run'?'暂停':'继续',icon:d.state==='run'?'pause':'play',onclick:()=>{d.state=d.state==='run'?'pause':'run';if(d.state==='run')pump(d);paint();}}),
      d&&d.state!=='ready'&&E.button({text:'取消',icon:'close',kind:'ghost',onclick:()=>{up.dl=null;paint();}}),
      d&&d.state==='ready'&&E.button({text:'安装并重启网关',kind:'primary',onclick:()=>{const undo=E.store.update('settings',{version:b.version});reset();paint();E.toast('已更新到 '+b.version,{undo:()=>{undo();paint();}});}}))),
   !has&&b&&h('div.st-sub',up.checking?E.spinner():E.pill({text:'已是最新',tone:'grn',icon:'ok'}),h('span.dim',up.checking?'暂时是最新，还在等其它来源':'来自 '+b.from+' · '+E.fmt.ms(b.ms))),
   up.fail&&h('div.st-fail',h('div.row',E.icon('warn'),h('b','所有来源都没查到')),h('span','看下面每一项的原因。开代理，或填一个自己的镜像再试。'),
     h('div.row',E.button({text:s.proxyOn?'代理设置':'启用代理并重试',icon:'proxy',onclick:()=>{if(s.proxyOn)return jump('defaults');set({proxyOn:true,proxy:s.proxy||'http://127.0.0.1:7890'},'已启用代理');up.scene='new';check();}}),E.button({text:'填镜像地址',icon:'edit',onclick:()=>{document.querySelector('input[aria-label="自定义镜像"]')?.focus();}}))),
   up.rows.length>0&&h('div.st-srcs',up.rows.map(r=>h('div.st-src',r.state==='wait'?E.spinner():E.icon(r.state==='ok'?'ok':'bad'),h('span.cut.grow',{title:r.name},r.name),E.pill({text:r.via,tone:r.via==='代理'?'purple':''}),h('span.st-ver',r.state==='ok'?r.ver:r.state==='bad'?r.err:'查询中'),h('span.st-ms.dim',r.ms?E.fmt.ms(r.ms):'')))));}
function about(){const host=h('div');
  paint=()=>{const f=host.contains(document.activeElement)&&document.activeElement.textContent;host.replaceChildren(updater());if(f)[...host.querySelectorAll('button')].find(x=>x.textContent===f)?.focus();};
  paint();
  return card(host,
    row('更新通道',null,E.segmented({label:'更新通道',value:up.channel,options:[{value:'stable',text:'正式版'},{value:'pre',text:'预发布'}],onchange:v=>{up.channel=v;reset();paint();}})),
    sw('autoCheck','自动检查','启动后查一次，之后每天一次'),
    row('自定义镜像','GitHub 加速地址',text('mirror','自定义镜像',/^https:[/][/][^ ]+[.][^ ]+/,'镜像地址要以 https:// 开头')));}
const demo=()=>h('div.st-demo',h('span.sub','原型演示（正式版没有）：下次检查的结果'),E.segmented({label:'演示场景',value:up.scene,options:[{value:'new',text:'有更新'},{value:'latest',text:'已是最新'},{value:'partial',text:'部分超时'},{value:'fail',text:'全部失败'}],onchange:v=>{up.scene=v;}}));
const VIEWS={keys,listen,defaults,data,app:program,about};
let jump=()=>{},jumped='';
E.page({id:'settings',title:'设置',icon:'settings',nav:true,order:7,render(root,params){
  const links=SECTIONS.map(([id,t])=>h('button',{type:'button','data-key':'st-'+id,onclick:()=>jump(id)},t));
  const nav=h('nav.st-toc',{'aria-label':'设置目录'},links);
  const parts=SECTIONS.map(([id,t])=>h('section.st-sec',{id:'st-'+id,'aria-label':t},h('h2',t),VIEWS[id]()));
  const top=E.header({title:'设置'});
  root.append(top,h('div.page.st-page',nav,h('div.st-main',parts,demo())));
  const main=root,narrow=matchMedia('(max-width: 760px)');let pinned='';
  const edge=()=>main.getBoundingClientRect().top+top.offsetHeight+(narrow.matches?nav.offsetHeight:0);
  const mark=()=>{let at=0;parts.forEach((p,i)=>{if(p.getBoundingClientRect().top<=edge()+80)at=i;});
    if(main.scrollTop+main.clientHeight>=main.scrollHeight-4&&main.scrollTop>0)at=parts.length-1;
    if(pinned)at=SECTIONS.findIndex(x=>x[0]===pinned);
    links.forEach((a,i)=>{if(i===at)a.setAttribute('aria-current','true');else a.removeAttribute('aria-current');});
    const a=links[at];if(narrow.matches)nav.scrollLeft=a.offsetLeft-(nav.clientWidth-a.offsetWidth)/2;};
  const place=()=>{nav.style.top=top.offsetHeight+'px';mark();};
  jump=id=>{const i=SECTIONS.findIndex(x=>x[0]===id);if(i<0)return;pinned=id;place();main.scrollTop+=parts[i].getBoundingClientRect().top-edge()-8;mark();};
  const free=()=>{pinned='';};
  const gestures=['wheel','touchstart','pointerdown','keydown'];
  main.addEventListener('scroll',mark,{passive:true});gestures.forEach(n=>main.addEventListener(n,free,{passive:true}));addEventListener('resize',place);
  const want=ALIAS[params?.[0]]||params?.[0],key=(history.state?.visit||'')+'/'+want;
  requestAnimationFrame(()=>{place();if(want&&key!==jumped){jumped=key;jump(want);}});
  return()=>{paint=()=>{};jump=()=>{};main.removeEventListener('scroll',mark);gestures.forEach(n=>main.removeEventListener(n,free));removeEventListener('resize',place);};}});
