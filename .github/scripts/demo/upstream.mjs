import { createHash } from 'node:crypto';

const json=(res,s,o,headers={})=>{res.writeHead(s,{'content-type':'application/json',...headers});res.end(JSON.stringify(o));};
const win=(used,secs,reset)=>{const now=Math.floor(Date.now()/1000);const w={used_percent:used,limit_window_seconds:secs};
 if(reset==='future')w.reset_at=now+(secs===18000?7200:259200);if(reset==='past')w.reset_at=now-3600;return w;};
const siteState = {expired:false};
let rejectedAccount;
const groups = Array.from({length:24}, (_, i) =>
  ['aurora','cedar','delta','harbor','meridian','pacific','ridge','summit'][i % 8] + '-' +
  ['production','research','batch'][Math.floor(i / 8)]);
// 加分组要看的几种：trellis 能读明文、还有没导的；meridian 只让网页会话读明文，且有几百个没建密钥的分组。
const extra = ['lagoon-production','lagoon-research','harbor-overflow'];
const pool = Array.from({length:646}, (_, i) => 'pool-' + String(i+1).padStart(3,'0'));
function siteTokens(name, list) {
  // 站点只给打过码的密钥；网关靠它认出粘贴来的是哪一把。
  const token = (group, i, more) => ({group, id:i+1, key:'demo-'+name+'-serv**********ice-'+(i+1), name:(group || 'ungrouped')+' service', status:1, ...more});
  const own = name==='trellis' ? [...list, ...extra] : name==='meridian' ? groups.slice(0,3) : list;
  const odd = name==='trellis' || name==='meridian' ? [['archive-retired',{status:2}], ['',{}]] : [];
  return [...own.map((group,i)=>token(group,i)), ...odd.map(([group,more],i)=>token(group,own.length+i,more))];
}
const siteGroups = (name, list) => name==='trellis' ? [...list, ...extra, 'archive-retired', 'lagoon-batch', 'ridge-overflow'] :
  name==='meridian' ? [...groups.slice(0,3), 'archive-retired', ...pool] : list;
const quotas = [
  [0,35,'past','future'],[35,79,'unknown','future'],[79,80,'future','future'],
  [80,89,'future','future'],[82,90,'future','future'],[90,100,'future','past'],
  [35,80,'future','future'],[0,35,'future','future'],[0,35,'future','future'],[100,90,'future','future'],
];
let sequence = 0;
function richRoute(req, res, path, token, body) {
  if(path==='/_rich/expire'){siteState.expired=true;return json(res,200,{}),true;}
  if(path==='/codex/usage' && ['northstar-7','northstar-8'].includes(token))
    return json(res,401,{error:{code:token.endsWith('8')?'account_deactivated':'token_invalidated',message:'Session unavailable'}}),true;
  if(path.startsWith('/cobalt/'))
    return json(res,401,{error:{code:'invalid_api_key',message:'Invalid API key'}}),true;
  if(path.startsWith('/willow/') && path.endsWith('/models')){
    const timer=setTimeout(()=>json(res,503,{error:{message:'Maintenance window'}}),15000);
    res.once('close',()=>clearTimeout(timer));
    return true;
  }
  if(path==='/cedar/api/status') return json(res,200,{success:true,data:{quota_per_unit:500000}}),true;
  if(path.endsWith('/api/usage/token/')){
    const cash={'demo-cedar-cash':147.82,'demo-cedar-low':0.26,'demo-cedar-empty':0};
    const left=cash[token]??80;
    return json(res,200,{data:{total_available:left*500000,total_granted:200*500000,total_used:(200-left)*500000,
      unlimited_quota:token==='demo-cedar-unlimited'}}),true;
  }
  if(path.endsWith('/api/log/token'))
    return json(res,200,{data:[{type:2,other:JSON.stringify({group_ratio:token.endsWith('low')?1.75:0.8})}]}),true;
  const site=/^\/(trellis|redwood|juniper|meridian)(\/.*)$/.exec(path);
  if(!site) return false;
  const [,name,route]=site;
  if(name==='juniper'&&route.startsWith('/revoked/'))
    return json(res,401,{error:{code:'invalid_api_key',message:'Invalid API key'}}),true;
  const list=name==='trellis'?groups:groups.slice(0,2);
  const ok=data=>json(res,200,{success:true,data});
  if(route==='/api/status') return ok({quota_per_unit:500000}),true;
  if(name==='redwood'&&siteState.expired&&route.startsWith('/api/'))
    return json(res,401,{success:false,message:'Access token expired'}),true;
  if(route==='/api/user/self') return ok({group:list[0],quota:18945200,used_quota:1350000}),true;
  if(route==='/api/user/self/groups') return ok(Object.fromEntries(siteGroups(name,list).map((g,i)=>[g,{ratio:[0.6,1,1.25,2.4][i%4]}]))),true;
  if(route==='/api/token/') { const items=siteTokens(name,list); return ok({total:items.length,items}),true; }
  if(name==='meridian'&&(route==='/api/token/batch/keys'||/^\/api\/token\/\d+\/key$/.test(route)))
    return json(res,403,{success:false,code:'BROWSER_SESSION_REQUIRED',message:'Browser session required'}),true;
  if(route==='/api/token/batch/keys') return ok({keys:Object.fromEntries(JSON.parse(body).ids.map(i=>[i,'demo-'+name+'-service-'+i]))}),true;
  if(route==='/api/user/models'){
    const group=new URL(req.url,'http://localhost').searchParams.get('group');
    if(group==='summit-batch') return json(res,503,{success:false,message:'Model catalog temporarily unavailable'}),true;
    return ok(['trellis-dialogue-70b','trellis-embed-multilingual-v3']),true;
  }
  if(route==='/v1/models') return json(res,200,{object:'list',data:(name==='juniper'?['gpt-5.4']:['juniper-document-32b','trellis-dialogue-70b']).map(id=>({id}))}),true;
  return false;
}
function rich(req,res,path,body,token){
  const match=/^\/(?:demo\/(responses|chat|messages|gemini)|northstar|codex|cedar)\/v1\//.exec(path);
  if(!match)return false;
  const protocol=match[1] ?? 'responses';
  if(path.endsWith('/videos')||req.method==='GET'){json(res,200,{id:'video_demo_atlas_2026',object:'video',status:'completed',progress:100});return true;}
  const j=JSON.parse(body);
  const text=JSON.stringify(j.input??j.messages??j.contents??j.commands??'');
  const scenario=/\[demo:([\w-]+)\]/.exec(text)?.[1]??(['northstar-0','northstar-1'].includes(token)?'guard-top-p':'normal');
  const model=j.model??decodeURIComponent(path.match(/models\/([^:]+)/)?.[1]??'gemini-2.5-flash');
  if (scenario==='account-switch' && (rejectedAccount ??= token)===token ||
      protocol==='messages' && ['fast-limit','partial-limit'].includes(scenario)) {
    const error={type:'rate_limit_error',message:'Demo per-account limit'};
    return json(res,429,{...(protocol==='messages'&&{type:'error'}),error},{'retry-after':'120'}),true;
  }
  const regionalRetry=scenario==='regional-retry';
  if(regionalRetry && path.includes('/responses/v1/') && token.startsWith('demo-retry-primary')){
    const timer=setTimeout(()=>json(res,503,{error:{message:'Regional endpoint temporarily unavailable'}}),300);
    res.once('close',()=>clearTimeout(timer));
    return true;
  }
  const status=Number(/^http-(\d+)$/.exec(scenario)?.[1]??0);
  if(path.endsWith('/alpha/search')){
    if(scenario==='search-failed')json(res,400,{error:{type:'api_error',code:'demo_search_failed',message:'Demo search rejected'}});
    else json(res,200,{output:'Demo search results',results:[]});
    return true;
  }
  if(status){json(res,status,{error:{type:'api_error',code:'demo_upstream_'+status,message:'Demo incident at the regional inference endpoint'}});return true;}
  const replyText='The settlement report reconciles 48 invoices across three regions.';
  const item=scenario==='tool-only'?{type:'function_call',id:'fc_atlas',call_id:'call_atlas',name:'lookup_invoice',arguments:'{"region":"taipei"}',status:'completed'}:
    {type:'message',id:'msg_atlas',role:'assistant',status:'completed',content:[{type:'output_text',text:replyText,annotations:[]}]};
  const guard=['guard-top-p','guard-safety','guard-model','guard-combined','guard-combined-fast'].includes(scenario);
  const safety=['guard-safety','guard-combined','guard-combined-fast'].includes(scenario);
  const reported=['guard-model','guard-combined','guard-combined-fast'].includes(scenario)?'gpt-6.3-astra-mini':model;
  const inputTokens=scenario==='long-context'?320000:1850;
  const usage=scenario==='missing-usage'?undefined:scenario==='partial-usage'?{input_tokens:inputTokens}:
    {input_tokens:inputTokens,output_tokens:420,total_tokens:inputTokens+420,input_tokens_details:{cached_tokens:1250},output_tokens_details:{reasoning_tokens:['slow','fast-rate'].includes(scenario)?0:96}};
  const tier={ 'tier-fast':'fast','tier-surprise':'fast','tier-priority':'priority','tier-default':'default','guard-combined-fast':'default','tier-downgrade':'default','tier-upgrade':'priority','tier-flex':'flex' }[scenario];
  const answer={id:'resp_'+sequence,object:'response',status:scenario==='incomplete'?'incomplete':'completed',
    created_at:Math.floor(Date.now()/1000),model:reported,top_p:guard&&['guard-top-p','guard-combined','guard-combined-fast'].includes(scenario)?0.98:1,
    service_tier:tier,output:scenario==='empty'?[]:scenario==='web-search'?[{type:'web_search_call',id:'ws_atlas',status:'completed',action:{type:'search'}},item]:[item],usage};
  if(safety)res.setHeader('x-codex-safety-buffering-enabled','false');
  if(protocol==='chat'){
    json(res,200,{id:'chatcmpl_'+sequence,object:'chat.completion',created:answer.created_at,model,
      choices:[{index:0,message:{role:'assistant',content:replyText},finish_reason:'stop'}],
      usage:{prompt_tokens:1850,completion_tokens:420,total_tokens:2270}});return true;
  }
  if(protocol==='messages'){
    json(res,200,{id:'msg_'+sequence,type:'message',role:'assistant',model,content:[{type:'text',text:replyText}],
      stop_reason:'end_turn',stop_sequence:null,usage:{input_tokens:625,output_tokens:420,cache_read_input_tokens:1024,
        cache_creation_input_tokens:512,cache_creation:{ephemeral_5m_input_tokens:320,ephemeral_1h_input_tokens:192}}});return true;
  }
  if(protocol==='gemini'){
    json(res,200,{modelVersion:model,candidates:[{content:{role:'model',parts:[{text:replyText}]},finishReason:'STOP',index:0}],
      usageMetadata:{promptTokenCount:1850,candidatesTokenCount:420,totalTokenCount:2270,cachedContentTokenCount:1250}});return true;
  }
  if(!j.stream){
    if(regionalRetry){
      const timer=setTimeout(()=>json(res,200,answer),1500);
      res.once('close',()=>clearTimeout(timer));
    }else json(res,200,answer);
    return true;
  }
  res.writeHead(200,{'content-type':'text/event-stream'});
  const ev=(type,o)=>res.write('event: '+type+'\ndata: '+JSON.stringify({type,...o})+'\n\n');
  ev('response.created',{response:{...answer,status:'in_progress',output:[],usage:null}});
  const delta=text=>ev('response.output_text.delta',{item_id:item.id,output_index:0,content_index:0,delta:text});
  const timers=[];
  if(scenario==='pending'||scenario==='cancel'){
    delta('Reconciling the settlement report');
    const beat=setInterval(()=>delta('…'),2000);
    res.once('close',()=>clearInterval(beat));
    return true;
  }
  if(scenario==='tool-only'){
    timers.push(setTimeout(()=>ev('response.function_call_arguments.delta',{item_id:item.id,output_index:0,delta:'{"region":'}),5));
    timers.push(setTimeout(()=>ev('response.function_call_arguments.delta',{item_id:item.id,output_index:0,delta:'"taipei"}'}),145));
  }else if(scenario==='thinking-first'){
    timers.push(setTimeout(()=>ev('response.reasoning_summary_text.delta',{item_id:'rs_atlas',output_index:0,summary_index:0,delta:'Comparing regional totals'}),5));
    timers.push(setTimeout(()=>delta('The settlement report '),900));
    timers.push(setTimeout(()=>delta('reconciles 48 invoices.'),1100));
  }else if(scenario!=='empty'){
    timers.push(setTimeout(()=>delta('The settlement report '),scenario==='slow'?2300:5));
    timers.push(setTimeout(()=>delta('reconciles 48 invoices.'),scenario==='slow'?5300:145));
  }
  timers.push(setTimeout(()=>{
    if(scenario!=='empty')ev('response.output_item.done',{output_index:0,item});
    if(!['incomplete','partial-usage'].includes(scenario))ev('response.completed',{response:answer});
    res.end();
  },scenario==='slow'?5400:scenario==='thinking-first'?1200:regionalRetry?1500:text.includes('[demo-live]')?1200:180));
  res.once('close',()=>timers.forEach(clearTimeout));
  return true;
}

export function upgrade(req, socket, head, stop) {
  if (req.url !== '/demo/responses/v1/responses' || !req.headers['sec-websocket-key']) return socket.destroy();
  const accept = createHash('sha1').update(req.headers['sec-websocket-key']+'258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
  socket.write('HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: '+accept+'\r\n\r\n');
  const close = () => socket.destroy();
  stop.addEventListener('abort', close, {once:true});
  socket.once('close', () => stop.removeEventListener('abort', close));
  socket.on('error', error => console.error('演示 WebSocket', error.message));
  // 网关会在一条连接上接连发多个请求，每一帧都要应答。
  let pending = Buffer.alloc(0);
  const timers = new Set();
  socket.once('close', () => timers.forEach(clearTimeout));
  const write = (opcode, bytes) => {
    const header=bytes.length<126?Buffer.from([0x80|opcode,bytes.length]):Buffer.from([0x80|opcode,126,bytes.length>>8,bytes.length&255]);
    socket.write(Buffer.concat([header,bytes]));
  };
  const send = event => write(1, Buffer.from(JSON.stringify(event)));
  function reply(payload) {
    const {type,model}=JSON.parse(payload);
    if (type!=='response.create') throw new Error('预期 response.create');
    const item={id:'msg_demo',type:'message',role:'assistant',status:'completed',
      content:[{type:'output_text',text:'Settlement confirmed.',annotations:[]}]};
    const response={id:'resp_demo_ws',object:'response',model,created_at:Math.floor(Date.now()/1000),
      status:'completed',output:[item],usage:{input_tokens:1200,output_tokens:40,total_tokens:1240}};
    send({type:'response.created',response:{...response,status:'in_progress',output:[],usage:null}});
    send({type:'response.output_text.delta',item_id:item.id,output_index:0,content_index:0,delta:item.content[0].text});
    const complete = () => send({type:'response.completed',response});
    if (!payload.includes('[demo-live]')) return complete();
    const timer = setTimeout(() => { timers.delete(timer); complete(); }, 1200);
    timers.add(timer);
  }
  function read(chunk) {
    pending = Buffer.concat([pending,chunk]);
    while (pending.length>=2) {
      const opcode = pending[0]&15, short = pending[1]&127;
      if (!(pending[0]&128) || !(pending[1]&128) || short===127) return close();
      const offset = short===126 ? 4 : 2;
      if (pending.length<offset+4) return;
      const size = offset===4 ? pending.readUInt16BE(2) : short;
      if (pending.length<offset+4+size) return;
      const payload = pending.subarray(offset+4,offset+4+size);
      for (let i=0;i<size;i++) payload[i]^=pending[offset+(i%4)];
      pending = pending.subarray(offset+4+size);
      if (opcode===8) return close();
      if (opcode===9) write(10, payload);
      else if (opcode===1) {
        try { reply(payload); }
        catch (error) {
          console.error('演示 WebSocket',error.message);
          return close();
        }
      }
    }
  }
  socket.on('data', read);
  if (head.length) read(head);
}

// 详情里要看到的几类头，值全是编的：公开说明、编号、长到会截断的策略、会遮住的凭据。
const HEADERS={'x-robots-tag':'none','strict-transport-security':'max-age=31536000; includeSubDomains',vary:'Accept-Encoding',
  'server-timing':'demo;dur=12','cf-cache-status':'DYNAMIC','anthropic-thinking-prefix-mismatch':'false',
  'anthropic-organization-id':'demo-organization-01','anthropic-workspace-id':'demo-workspace-01',
  traceresponse:'00-00000000000000000000000000000d00-000000000000d001-00',
  'content-security-policy':"default-src 'self'; img-src "+Array.from({length:60},(_,i)=>'https://img'+i+'.example.com').join(' '),
  'set-cookie':'demo=not-a-real-cookie'};

export async function handle(req, res) {
  for (const [name,value] of Object.entries(HEADERS)) res.setHeader(name,value);
  const chunks = [];
  for await (const chunk of req) chunks.push(chunk);
  const body = Buffer.concat(chunks).toString();
  const path = req.url.split('?')[0];
  const token = (req.headers.authorization || '').replace(/^Bearer /, '');
  sequence++;
  if (richRoute(req,res,path,token,body)) return;
  if (path === '/codex/token') {
    const refresh = body.startsWith('{') ? JSON.parse(body).refresh_token : new URLSearchParams(body).get('refresh_token');
    return json(res,400,{error:refresh==='refresh-northstar-8'?'account_deactivated':'invalid_grant'});
  }
  if (path === '/codex/usage') {
    const plan = quotas[/^northstar-(\d+)$/.exec(token)?.[1]];
    if (!plan) return json(res,401,{error:{code:'token_expired'}});
    const [short, long, shortReset, longReset] = plan;
    return json(res,200,{plan_type:'plus',rate_limit:{primary_window:win(short,18000,shortReset),secondary_window:win(long,604800,longReset)}});
  }
  if (path === '/codex/subscriptions') return json(res,200,{});
  if (path === '/codex/rate-limit-reset-credits') return json(res,200,{available_count:0,credits:[]});
  if (!rich(req,res,path,body,token)) json(res,404,{error:{message:'Demo route missing: '+path}});
}
