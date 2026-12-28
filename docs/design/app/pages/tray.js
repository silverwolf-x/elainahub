
const h=E.h, S=()=>E.store.get('settings')||{}, L=p=>E.store.get(p)||[];
const ui={light:{open:true,view:'main',more:false},dark:{open:true,view:'main',more:false}};
const set=(patch,text)=>{const undo=E.store.update('settings',patch);if(text)E.toast(text,{undo});};
const elapsed=at=>E.amount('time',Math.max(0,Date.now()-at));
let repaint=()=>{};
const host_top=mode=>document.querySelectorAll('.tr-'+mode+' .tr-body,.tr-'+mode+' .tr-chans').forEach(n=>{n.scrollTop=0;});
function sw(mode,key,on,label,onchange){const n=E.switch({on,label,onchange});n.dataset.key=mode+'-'+key;return n;}
const line=(...c)=>h('div.tr-line',c);
function main(){const reqs=L('requests'),chans=L('channels'),days=L('days').slice(-20),today=days[days.length-1],st=E.data.stats(reqs),running=reqs.filter(r=>r.state==='run'),max=Math.max(1,...days.map(d=>d.cost));
  const quota=chans.flatMap(c=>(c.accounts||[]).filter(a=>a.quota&&a.on&&c.on).map(a=>({c,a}))).slice(0,3),money=chans.filter(c=>c.balance).slice(0,3),bad=reqs.find(r=>r.state==='error');
  // 每块的行数固定，没有内容的格子留空，数据变化不挪位置。
  const slots=(n,list,draw)=>Array.from({length:n},(_,i)=>i<list.length?draw(list[i]):h('div.tr-line.tr-empty'));
  const meter=(tag,pct,at)=>h('span.tr-meter',tag,E.bar(pct,pct>=90?'red':pct>=70?'yel':''),h('b',E.amount('percent',pct,{col:'tr-quota'})),h('span.dim',at?E.amount('until',at):''));
  return [h('div.tr-box.tr-stats',[['今天',E.amount('money',st.cost,{int:0}),''],['请求',E.fmt.num(st.count),''],['缓存率',E.amount('percent',st.cacheRate,{int:0}),E.level.cache(st.cacheRate)],['首字',E.amount('time',st.firstMs,{int:0}),E.level.firstToken(st.firstMs)]].map(([k,v,c])=>h('div',h('span.dim',k),h('b',{class:c},v))),
     h('div.tr-spark',{'aria-label':'近 20 天花费',role:'img'},days.map(d=>h('i',{title:d.date+' '+E.fmt.money(d.cost),style:{height:Math.max(2,d.cost/max*28)+'px'}})))),
   h('div.tr-box.tr-run',running.length?h('button.tr-title.dim',{type:'button',dataset:{key:'run-all'},onclick:()=>E.go('requests')},'进行中 '+running.length,E.icon('next')):h('span.dim','进行中'),!running.length?h('div.tr-none.dim','现在没有请求'):slots(2,running,r=>h('button.tr-line',{type:'button',onclick:()=>E.go('requests',r.id)},E.spinner(),h('span.cut.grow',r.model),h('span.tr-face',E.protocol(r.protocol)),h('span.tr-time',{dataset:{at:r.at}},elapsed(r.at))))),
   h('div.tr-box',h('span.dim','额度已用 · 多久后重置'),Array.from({length:3},(_,i)=>{const q=quota[i];return h('div.tr-quota',q&&[h('div.tr-line',{title:q.a.name+' · '+q.c.name},E.provider(q.c.provider),h('span.cut.tr-acc',q.a.name),h('span.cut.tr-chn.dim',q.c.name)),h('div.row',meter('5h',q.a.quota.h5,q.a.quota.h5At),meter('7d',q.a.quota.d7,q.a.quota.d7At))]);})),
   h('div.tr-box',h('span.dim','余额'),slots(3,money,c=>line(E.provider(c.provider),h('span.cut.grow',c.name),h('b',E.amount('money',Number(c.balance.value),{col:'tr-balance',sign:c.balance.currency==='CNY'?'¥':'$'}))))),
   bad?h('button.tr-line.tr-alert',{type:'button',onclick:()=>E.go('requests',bad.id)},E.icon('warn'),h('span.cut.grow',(E.data.channel(bad.channel)?.name||'渠道')+' · '+(bad.error?.title||bad.code)),h('span',E.fmt.ago(bad.at))):h('div.tr-line.tr-alert.ok',E.icon('ok'),'没有异常')];}
function quick(mode,u){const s=S(),chans=L('channels'),key=L('keys').find(k=>k.on),url='http://127.0.0.1:'+(s.port||8417);
  return [h('div.tr-box',h('span.dim','渠道 '+chans.length),chans.length?h('div.tr-chans',chans.map(c=>line(E.provider(c.provider),h('span.cut.grow',{title:c.name},c.name),sw(mode,'c'+c.id,c.on,c.name,on=>E.toast((on?'已启用 ':'已停用 ')+c.name,{undo:E.store.update('channels.'+c.id,{on})}))))):h('span.dim','还没有渠道')),
   h('div.tr-box',h('span.dim','默认策略'),E.segmented({label:'默认策略',value:s.rotation||'round',options:[{value:'round',text:'轮询'},{value:'random',text:'随机'},{value:'quota',text:'余量优先'},{value:'idle',text:'最少并发'}],onchange:v=>set({rotation:v},'默认策略已改')}),
      line(E.icon('session'),h('span.grow','粘性会话'),sw(mode,'sticky',s.sticky!==false,'粘性会话',on=>set({sticky:on})))),
   h('div.tr-box',line(E.icon('proxy'),h('span.grow','代理'),h('span.dim.cut',s.proxy||'未填写'),sw(mode,'proxy',!!s.proxyOn,'代理',on=>{if(on&&!s.proxy){repaint();return E.toast('先到设置里填代理地址',{action:{text:'去填写',onclick:()=>E.go('settings','defaults')}});}set({proxyOn:on});})),
      line(E.icon('autostart'),h('span.grow','开机启动'),sw(mode,'auto',!!s.autostart,'开机启动',on=>set({autostart:on}))),
      line(E.icon('update'),h('span.grow','版本 '+(s.version||'')),E.button({text:'检查更新',size:'sm',onclick:()=>E.go('settings','about')}))),
   h('div.tr-box',line(E.icon('address'),h('span.grow','地址'),h('span.dim.cut',url),E.copy(url,'复制地址')),
      line(E.icon('key'),h('span.grow','密钥'),key?[h('span.dim',E.fmt.mask(key.key)),E.copy(key.key,'复制密钥')]:h('button.tr-more',{type:'button',onclick:()=>E.go('settings','keys')},'去新建')))];}
function desk(mode){const u=ui[mode],s=S(),on=s.gateway!==false,key=L('keys').find(k=>k.on),m=u.view==='main';
  const panel=u.open&&h('div.tr-panel',{role:'dialog','aria-label':'任务栏面板',onkeydown:e=>{if(e.key==='Escape'){u.open=false;repaint();document.querySelector('[data-key="'+mode+'-icon"]')?.focus();}}},
    h('div.tr-head',h('span.tr-logo','e'),h('b','elainahub'),h('span.tr-dot',{class:on?'on':''}),h('span.grow.dim',on?'运行中':'已停止'),h('span','网关'),sw(mode,'gw',on,'网关',v=>set({gateway:v},v?'网关已启动':'网关已停止，客户端会连不上'))),
    h('div.tr-body',m?main():quick(mode,u)),
    h('div.tr-foot',E.button({text:'打开网页',icon:'external',kind:'primary',size:'sm',onclick:()=>E.go('board')}),E.button({text:m?'快速设置':'返回',icon:m?'settings':'back',size:'sm',onclick:()=>{u.view=m?'quick':'main';repaint();host_top(mode);}}),h('span.grow'),
      m&&E.iconButton({icon:'copy',label:'复制地址',onclick:()=>E.copyText('http://127.0.0.1:'+(s.port||8417))}),m&&E.iconButton({icon:'key',label:'复制密钥',onclick:()=>key?E.copyText(key.key):E.toast('没有可用的密钥')}),
      E.iconButton({icon:'power',label:'退出',onclick:()=>{u.open=false;const undo=E.store.update('settings',{gateway:false});repaint();E.toast('已退出，网关停止',{undo});}})));
  return h('div.tr-desk.tr-'+mode,h('span.tr-mode',mode==='light'?'浅色':'深色'),h('div.tr-area',panel||h('span.dim.tr-hint','点任务栏图标打开')),
    h('div.tr-bar',E.icon('up'),h('button.tr-icon',{type:'button',class:u.open?'on':'',dataset:{key:mode+'-icon'},'aria-label':'elainahub 托盘图标 '+(mode==='light'?'浅色':'深色'),'aria-expanded':String(u.open),onclick:()=>{u.open=!u.open;repaint();}},h('span.tr-logo','e')),h('span.tr-clock',new Date().toTimeString().slice(0,5))));}
E.page({id:'tray',title:'任务栏面板',icon:'tray',nav:true,order:6,render(root){const host=h('div.tr-desks');
  repaint=()=>{const a=document.activeElement,f=a?.closest?.('[data-key]')?.dataset.key,ft=host.contains(a)?a.textContent:'',scrollers='.tr-body,.tr-chans',tops=[...host.querySelectorAll(scrollers)].map(p=>p.scrollTop);
    host.replaceChildren(desk('light'),desk('dark'));host.querySelectorAll(scrollers).forEach((p,i)=>{p.scrollTop=tops[i]||0;});
    const el=f&&host.querySelector('[data-key="'+f+'"]');if(el)(el.matches('button,input')?el:el.querySelector('button,input')||el).focus();else if(ft)[...host.querySelectorAll('button')].find(b=>b.textContent===ft)?.focus();};
  const offs=['settings','channels','keys'].map(p=>E.store.subscribe(p,()=>repaint()));
  // 请求数据攒着，每秒整体刷新一次。
  let dirty=false;offs.push(E.store.subscribe('requests',()=>{dirty=true;}));
  const tick=setInterval(()=>{if(dirty){dirty=false;repaint();}else host.querySelectorAll('.tr-time').forEach(n=>{n.replaceChildren(elapsed(Number(n.dataset.at)));});},1000);
  const started=!E.live.on;if(started)E.live.start();
  const live=E.button({text:'暂停 / 继续模拟请求',icon:'play',size:'sm',onclick:()=>{E.live.on?E.live.stop():E.live.start();E.toast(E.live.on?'模拟请求在跑':'模拟请求已暂停');}});
  root.append(E.header({title:'任务栏面板',actions:[live]}),h('div.page',host));repaint();
  return()=>{offs.forEach(off=>off());clearInterval(tick);if(started)E.live.stop();};}});
