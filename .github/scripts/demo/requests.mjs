import { DatabaseSync } from 'node:sqlite';
import { join } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';

const day = 86400000;
const protocols = ['responses','chat','messages','gemini'];
const models = ['gpt-5.4','gpt-4.1','claude-sonnet-4-6','gemini-2.5-flash'];
const channels = ['Northstar Inference · Taipei','Atlas Compute · Tokyo','Harbor AI · Singapore','Meridian Cloud · Sydney'];
const longModel = 'northstar-ledger-reconciliation-document-intelligence-enterprise-multilingual-context-2026-12-15';

export async function seedRequests({F,G,request,admin,set,fail,data,stop,token}, accounts) {
  const checks = [];
  const clientKey = (await admin('GET','/api/clients/default/key')).key;
  function record(name, model, options, expected, scenario = 'normal') {
    checks.push({name,model,options,expected,scenario});
  }
  async function send(model, scenario, options = {}) {
    const { protocol = 'responses', stream = false, extra = {}, kind, signal, demoLive } = options;
    const prompt = '[demo:'+scenario+']'+(demoLive?' [demo-live]':'')+' Summarize December invoice reconciliation for finance.';
    const message = [{role:'user',content:prompt}];
    const paths = {responses:'/v1/responses',chat:'/v1/chat/completions',messages:'/v1/messages',
      gemini:'/v1beta/models/'+encodeURIComponent(model)+':generateContent',search:'/v1/alpha/search'};
    const bodies = {responses:{model,input:prompt,stream},chat:{model,messages:message,stream},
      messages:{model,messages:message,max_tokens:1024,stream},gemini:{contents:[{role:'user',parts:[{text:prompt}]}]},
      search:{id:'demo-search-0001',model,commands:{search_query:[{q:prompt}]}}};
    const res = await request(G+paths[protocol],{method:'POST',signal:signal??AbortSignal.timeout(8500),
      headers:{authorization:'Bearer '+clientKey,'content-type':'application/json','session-id':'demo-session-0001',
        'x-client-request-id':'demo-client-request-0001','x-session-affinity':'demo-affinity-01',
        ...(kind?{'x-claude-code-request-class':kind}:{})},
      body:JSON.stringify({...bodies[protocol],...extra})});
    await res.arrayBuffer();
    return res.status;
  }
  record('成功','atlas-settlement',{stream:true},r=>r.result==='ok'&&r.stream);
  record('非流式','atlas-invoice-review',{},r=>r.result==='ok'&&!r.stream);
  record('取消','atlas-client-cancel',{stream:true},r=>r.result==='canceled'&&r.cost_state==='partial','cancel');
  record('空回复','atlas-empty-ledger',{stream:true},r=>r.result==='empty','empty');
  record('没写完','atlas-interrupted-export',{stream:true},r=>r.result==='incomplete','incomplete');
  record('长模型名',longModel,{},r=>r.model===longModel&&r.result==='ok');
  record('别名改名','atlas-finance-assistant',{},r=>r.upstream_model==='gpt-5.4');
  record('缓存读与推理 token','atlas-audit-summary',{},r=>r.usage.cache_read>0&&r.usage.reasoning>0);
  record('缓存写 5 分钟和 1 小时','harbor-contract-review',{protocol:'messages'},r=>r.usage.cache_write>r.usage.cache_write_1h&&r.usage.cache_write_1h>0);
  record('长上下文加价','atlas-long-context',{stream:true,upstreamModel:'gpt-5.4'},r=>
    r.result==='ok'&&r.upstream_model==='gpt-5.4'&&r.usage.input+r.usage.cache_read===320000&&
    r.cost_over===272000&&r.cost_usd>0,'long-context');
  record('DeepSeek 分时计价','deepseek-flash',{stream:true,upstreamModel:'deepseek-flash'},r=>{
    const beijing = new Date(r.time_ms+8*3600000);
    const weekday = beijing.getUTCDay(), hour = beijing.getUTCHours();
    const peak = weekday>=1&&weekday<=5&&(hour>=9&&hour<12||hour>=14&&hour<18);
    return r.result==='ok'&&r.upstream_model==='deepseek-flash'&&r.cost_usd>0&&(!r.cost_peak||peak);
  });
  record('慢首字与生成速率','atlas-quarterly-reconciliation',{stream:true},r=>r.ttft_ms>=2000&&r.gen_ms-r.ttft_ms>=2500,'slow');
  record('快首字与生成速率','atlas-live-settlement',{stream:true},r=>r.ttft_ms<200&&r.gen_ms>0,'fast-rate');
  record('思考先于正文','atlas-variance-analysis',{stream:true},r=>r.result==='ok'&&r.ttft_ms<800&&r.duration_ms>=900,'thinking-first');
  record('只有工具调用','atlas-ledger-lookup',{stream:true},r=>r.result==='ok'&&r.ttft_ms!==null,'tool-only');
  for(const [scenario,sent,used] of [['fast','fast','fast'],['downgrade','priority','default'],
    ['upgrade','default','priority'],['flex','flex','flex'],['unreported','priority',null]]){
    record('服务档位 '+sent+' → '+(used??'未回报'),'atlas-service-'+scenario,
      {extra:{service_tier:sent}},r=>r.tier===sent&&(used===null?!r.tier_used:r.tier_used===used),'tier-'+scenario);
  }
  for(const [name,model,sent,used,scenario,status] of [
    ['要 fast 给 fast','invoice-settlement-copilot','fast','fast','tier-fast',200],
    ['要 fast 给 default','receivables-reconciliation','fast','default','tier-downgrade',200],
    ['要 fast 没回报','vendor-ledger-audit','fast',null,'tier-unreported',200],
    ['没要 fast 却给 fast','invoice-anomaly-review',null,'fast','tier-surprise',200],
    ['要 priority 给 priority','quarter-end-close','priority','priority','tier-priority',200],
    ['要 priority 给 default','payment-exception-triage','priority','default','tier-downgrade',200],
    ['flex','historical-receipts-index','flex','flex','tier-flex',200],
    ['都是 default','monthly-ledger-summary','default','default','tier-default',200],
    ['防降智信号、fast 未给、返回模型不同','treasury-risk-analysis','fast','default','guard-combined-fast',200],
    ['要 fast 但报错','wire-transfer-validation','fast',null,'http-529',529],
  ]){
    record(name,model,{stream:scenario==='guard-combined-fast',extra:sent?{service_tier:sent}:{}},
      r=>(sent===null?!r.tier||r.tier==='default':r.tier===sent) &&
        (used===null?!r.tier_used:r.tier_used===used) &&
        (status===200?r.result==='ok':r.status===status&&r.result==='error') &&
        (scenario!=='guard-combined-fast'||r.model_mismatch),scenario);
    checks.at(-1).showcase=true;
  }
  for(const effort of ['none','minimal','low','medium','high','xhigh','max']){
    record('推理 '+effort,'atlas-reasoning-'+effort,{extra:{reasoning:{effort}}},r=>r.effort===effort);
  }
  // gpt-4.1 不收推理强度，转换时去掉。
  record('推理强度没带','atlas-reasoning-unsent',{target:'chat',extra:{reasoning:{effort:'high'}}},r=>r.effort==='high'&&r.effort_sent==='');
  for(const kind of ['main','subagent','auxiliary','workflow','compaction']){
    record(kind,'atlas-ledger-'+kind,{kind},r=>r.class===kind&&(kind!=='compaction'||!!r.compact));
  }
  record('压缩失败','atlas-ledger-compaction-failed',{kind:'compaction'},r=>r.compact?.failed===true,'http-400');
  record('对话里搜索','atlas-ledger-web-search',{},r=>r.search?.count===1&&!r.search.failed,'web-search');
  record('独立搜索','atlas-ledger-search',{protocol:'search',target:'chat'},r=>r.search?.failed===false);
  record('搜索失败','atlas-ledger-search-failed',{protocol:'search',target:'chat'},r=>r.search?.failed===true&&JSON.stringify(r.error).includes('Demo search rejected'),'search-failed');
  for(const [scenario,field] of [['model','model'],['top-p','top_p'],['safety','safety'],['combined','combined']]){
    record('防降智 '+field,'atlas-integrity-'+scenario,{stream:true},r=>r.result==='ok','guard-'+scenario);
  }
  for(const [scenario,expected] of [['normal','ok'],['unlisted','unpriced'],['missing-usage','partial']]){
    record('费用 '+expected,'atlas-billing-'+scenario,{},r=>r.cost_state===expected,scenario);
  }
  for(const protocol of protocols)for(const [i,target] of protocols.entries())if(protocol!==target){
    record(protocol+' → '+target,'regional-'+target+'-for-'+protocol,{protocol,target},
      r=>r.result==='ok'&&r.protocol===protocol&&r.upstream_protocol===target);
  }
  const codes=[400,401,403,404,429,500,502,503,529];
  for(const status of codes)record('HTTP '+status,'atlas-incident-'+status,{},r=>r.result==='error'&&r.status===status,'http-'+status);
  // 失败请求留存的正文是一行 JSON，约 10 万字节，中间没有能换行的空格。
  record('超长单行请求内容','atlas-ledger-archive',{extra:{input:'[demo:http-400]'+
    Array.from({length:1600},(_,i)=>JSON.stringify({invoice:'INV-2026-'+(10000+i),region:'taipei',amount:i*17.25})).join(',')}},
    r=>r.result==='error'&&r.status===400,'http-400');
  for (const [name,model,scenario,options,expected] of [
    ['重试两次以上、换渠道后成功','invoice-close-failover','regional-retry',{},r=>r.result==='ok'&&r.attempts>=3],
    ['同渠道换账号','atlas-account-switch','account-switch',{},r=>r.result==='ok'&&r.attempts===2],
    ['上游走 WebSocket','atlas-websocket','normal',{stream:true},r=>r.result==='ok'&&r.upstream_ws===true],
    ['快速档受限','harbor-fast-limit','fast-limit',{extra:{service_tier:'fast'}},r=>r.status===429],
    ['部分受限','harbor-partial-limit','partial-limit',{},r=>r.status===429],
    ['部分计价 gpt-4.1 flex','atlas-flex-billing','tier-flex',{extra:{service_tier:'flex'}},r=>r.result==='ok'&&r.cost_state==='partial'],
    ['邮箱登录账号','engineering-ledger-review','normal',{stream:true},r=>r.result==='ok'&&String(r.account).includes('@example.com')],
  ]) {
    record(name,model,options,expected,scenario);
    checks.at(-1).special = true;
  }
  record('已关闭','atlas-retired-ledger',{},r=>r.result==='off'&&r.status===404);
  checks.at(-1).special = true;
  // 实测模型后缀和跨协议转换都未将 low 改写为 high，暂不登记该情况。
  record('费用关闭','atlas-billing-disabled',{},r=>r.cost_state==='off');
  checks.at(-1).special = true;
  record('费用 unknown','atlas-video-storyboard',{},r=>!r.task_query&&r.result==='ok'&&r.cost_state==='unknown');
  checks.at(-1).special = true;
  record('任务查询','atlas-video-storyboard',{},r=>r.task_query&&r.result==='ok');
  checks.at(-1).special = true;
  await set({'update.auto':false,'server.max_tries':1,
    'server.retry_delay_ms':0,'server.sticky':false});
  const plugins=(await admin('GET','/api/plugins')).items;
  for(const id of ['codex-guard','cost'])if(!plugins.find(p=>p.id===id)?.enabled){
    try { await admin('POST','/api/plugins/'+id+'/enable',{}); } catch(error) { fail(id, error); }
  }
  const safeFailures = new Set(['http-400','http-404','cancel','empty']);
  const incidents = checks.filter(c=>c.scenario==='incomplete' ||
    c.scenario.startsWith('http-') && !safeFailures.has(c.scenario));
  const isolated = new Set(incidents);
  for(const [i,protocol] of protocols.entries()){
    const prefix=F+'/demo/'+protocol+'/v1';
    const aliases={};
    for(const check of checks){
      const target=check.options.target ?? check.options.protocol ?? 'responses';
      if(target===protocol&&!check.special&&!isolated.has(check))aliases[check.model]=check.options.upstreamModel??
        (check.scenario.startsWith('guard-')?'gpt-6.3-astra':check.scenario==='unlisted'?'atlas-legal-embedding-preview':models[i]);
    }
    if(i===0) {
      for(const m of ['atlas-close-review','atlas-tax-review','atlas-payout-review','atlas-billing-disabled'])aliases[m]=models[i];
    }
    if (protocol==='chat') aliases['atlas-video-storyboard']='sora-2';
    const capability={base_url:prefix,vendor:'other',models:[...new Set([models[i],...Object.values(aliases)])],quota:[],
      latency_ms:null,checked_at_ms:0,endpoints:[{protocol,status:'yes',prefix,reason:{key:'detect.manual',args:{}}}]};
    const id=(await admin('POST','/api/upstreams',{name:channels[i],base_url:prefix,key:'demo-regional-'+protocol,
      proxy:'direct',allow_private:true,discovery:capability})).id;
    await set({['upstream.'+id+'.aliases']:aliases,['upstream.'+id+'.endpoints']:{[protocol]:prefix}});
  }
  // 每个会触发冷却的样例独占账号和选路，连其他启动样例也不共用。
  const incidentRoutes = {};
  for (const {name,model} of incidents) {
    const upstream = await addSpecial('Northstar Inference · '+name,'demo-'+model,'gpt-5.4');
    incidentRoutes['model.'+model] = {targets:[{upstream,model:'gpt-5.4'}]};
  }
  await set(incidentRoutes);
  async function exercise(check){
    const {model,scenario,options}=check;
    try {
      const signal=scenario==='cancel'?AbortSignal.timeout(360):undefined;
      return await send(model,scenario,{...options,signal});
    } catch(error) {
      if(scenario==='cancel'&&error.name==='TimeoutError')return;
      fail(check.name, error);
    }
  }
  await Promise.all(checks.filter(c=>!c.special&&!c.showcase&&!c.scenario.startsWith('http-')).map(exercise));
  await admin('POST','/api/plugins/cost/disable',{}).then(async()=>{
    await exercise(checks.find(c=>c.model==='atlas-billing-disabled'));
    await sleep(350);
    await admin('POST','/api/plugins/cost/enable',{});
  }).catch(error=>fail('费用关闭', error));
  try {
    const headers={authorization:'Bearer '+clientKey,'content-type':'application/json'};
    const create=await request(G+'/v1/videos',{method:'POST',headers,
      body:JSON.stringify({model:'atlas-video-storyboard',prompt:'Taipei ferry terminal at sunrise',seconds:'4'}),
      signal:AbortSignal.timeout(2500)});
    const job=await create.json();
    if(!create.ok||!job.id)throw new Error('创建任务 HTTP '+create.status+' '+JSON.stringify(job));
    const query=await request(G+'/v1/videos/'+encodeURIComponent(job.id),{headers,signal:AbortSignal.timeout(2500)});
    await query.arrayBuffer();
    if (!query.ok) throw new Error('查询任务 HTTP '+query.status);
  }catch(error){fail('任务查询', error);}
  await Promise.all(checks.filter(c=>!c.special&&c.scenario.startsWith('http-')).map(exercise));
  async function addSpecial(name, keys, model, protocol = 'responses', websocket = false) {
    const prefix = F+'/demo/'+protocol+'/v1';
    const {id}=await admin('POST','/api/upstreams',{name,base_url:prefix,keys,proxy:'direct',allow_private:true,
      discovery:{base_url:prefix,vendor:'other',models:[model,...(protocol==='messages'?['claude-sonnet-4-5']:[])],
        ...(protocol==='messages'&&{messages_web_search:{prefix,models:{[model]:true}}}),
        quota:[],latency_ms:null,checked_at_ms:0,
        endpoints:[{protocol,status:'yes',prefix,reason:{key:'detect.manual',args:{}}}]}});
    if (websocket) await set({['upstream.'+id+'.websocket']:true});
    return id;
  }
  const primary=await addSpecial('Atlas Compute · Tokyo primary pool','demo-retry-primary-1,Tokyo production\ndemo-retry-primary-2,Tokyo warm standby','gpt-5.4');
  const tierChannel=await addSpecial('Northstar Inference · Service tiers','demo-tiers,Finance gateway','gpt-5.4');
  const fallback=await addSpecial('Atlas Compute · Osaka failover','demo-retry-fallback,Osaka production','gpt-5.4');
  const accountSwitch=await addSpecial('Atlas Compute · Account failover','demo-switch-a,Primary\ndemo-switch-b,Standby','gpt-5.4');
  const websocket=await addSpecial('Atlas Compute · WebSocket','demo-ws,Streaming gateway','gpt-5.4','responses',true);
  const fastLimit=await addSpecial('Harbor AI · Fast tier cooldown','demo-fast-limit,Priority account','claude-sonnet-4-6','messages');
  const partialLimit=await addSpecial('Harbor AI · Model cooldown','demo-partial-limit,Research account','claude-sonnet-4-6','messages');
  await set({['upstream.'+partialLimit+'.web_search']:{messages:{prefix:F+'/demo/messages/v1',models:{'claude-sonnet-4-5':false}}}});
  const flex=await addSpecial('Atlas Compute · Flex billing','demo-flex,Deferred jobs','gpt-4.1');
  await set({
    ...Object.fromEntries(checks.filter(c=>c.showcase&&!isolated.has(c)).map(c=>['model.'+c.model,{targets:[{upstream:tierChannel,model:c.scenario==='guard-combined-fast'?'gpt-6.3-astra':'gpt-5.4'}]}])),
    'model.invoice-close-failover':{targets:[{upstream:primary,model:'gpt-5.4'},{upstream:fallback,model:'gpt-5.4'}]},
    'model.atlas-account-switch':{targets:[{upstream:accountSwitch,model:'gpt-5.4'}]},
    'model.atlas-websocket':{targets:[{upstream:websocket,model:'gpt-5.4'}]},
    'model.harbor-fast-limit':{targets:[{upstream:fastLimit,model:'claude-sonnet-4-6'}]},
    'model.harbor-partial-limit':{targets:[{upstream:partialLimit,model:'claude-sonnet-4-6'}]},
    'model.atlas-flex-billing':{targets:[{upstream:flex,model:'gpt-4.1'}]},
    'model.engineering-ledger-review':{targets:[{upstream:accounts.official,model:'gpt-5.4'}]},
    'name.atlas-retired-ledger.enabled':false,
    'server.max_tries':4,'server.max_same_channel_retries':2
  });

  for (const check of checks.filter(c=>c.special && !['atlas-billing-disabled','atlas-video-storyboard'].includes(c.model))) await exercise(check);
  const standard = await send('harbor-fast-limit','normal');
  const state = await admin('GET','/api/state');
  const limits = id => state.channels.find(c=>c.id===id)?.accounts[0]?.limited ?? [];
  if (standard!==200 || !limits(fastLimit).length || !limits(fastLimit).every(l=>l.what.key.startsWith('login.limit_fast'))) fail('快速档受限');
  if (!limits(partialLimit).some(l=>!l.what.key.startsWith('login.limit_fast'))) fail('部分受限');
  await set({'server.max_tries':1});
  await Promise.all(checks.filter(c=>c.showcase).map(exercise));
  await sleep(650, undefined, {signal:stop});

  const page = (await admin('GET','/api/requests?limit=100')).items;
  const rowsByModel = new Map();
  const successful = [];
  const unusual = [];
  for (const row of page) {
    const rows = rowsByModel.get(row.model) ?? [];
    rows.push(row);
    rowsByModel.set(row.model, rows);
  }
  for (const check of checks) {
    try {
      const row = rowsByModel.get(check.model)?.find(check.expected);
      if (!row) { fail(check.name); continue; }
      if (safeFailures.has(check.scenario)) unusual.push(check);
      else if (row.result==='ok' && (!check.special ||
        ['atlas-websocket','atlas-flex-billing','engineering-ledger-review'].includes(check.model))) successful.push(check);
      if (check.scenario==='account-switch') {
        const {tries} = await admin('GET','/api/requests/'+row.id);
        if (tries?.[0]?.status!==429 || tries?.[1]?.status!==200) fail(check.name);
      }
      if (!check.scenario.startsWith('guard-')) continue;
      const view = JSON.stringify(await admin('GET','/api/plugins/codex-guard/view/0?subject='+row.id));
      const variant = check.scenario.slice(6);
      const ok = variant === 'model' ? row.model_mismatch :
        variant.startsWith('combined') ? row.model_mismatch && view.includes('top_p') && view.includes('safety') :
        view.includes(variant === 'top-p' ? 'top_p' : 'safety');
      if (!ok) fail(check.name);
    } catch (error) { fail(check.name, error); }
  }

  try {
    const samples = protocols.map(p=>page.find(r=>r.result==='ok'&&r.upstream_protocol===p&&r.model!=='deepseek-flash')).filter(Boolean);
    if (!samples.length) throw new Error('缺少成功请求样本');
    writeHistory(join(data,'telemetry.db'), samples);
    const from = '&from_ms=' + (Date.now()-30*day);
    const [next,totals,hours,models,channels] = await Promise.all([
      admin('GET','/api/requests?limit=20&offset=100'), admin('GET','/api/requests/totals'),
      ...['hour','model','upstream'].map(by=>admin('GET','/api/usage?by='+by+from)),
    ]);
    const days = new Set(hours.items.map(slot=>new Date(Number(slot.key)).toISOString().slice(0,10))).size;
    if (days!==30 || !next.items.length || !models.items.length || !channels.items.length) fail('30 天历史及排行榜');
    console.log('请求 '+totals.count+' 条，历史 '+days+' 天，验证 '+checks.length+' 种请求');
  } catch (error) { fail('30 天历史及排行榜',error); }

  const startup = new AbortController();
  const pendingModels = ['atlas-close-review','atlas-tax-review','atlas-payout-review'];
  const startupRequests = pendingModels.map(model =>
    send(model,'pending',{stream:true,signal:startup.signal}).catch(error=>{
      if (!stop.aborted && !startup.signal.aborted) { fail('进行中 '+model,error); process.exitCode=1; }
    }));
  try {
    const live = await request(G+'/api/live',{headers:{'x-elaina-admin':token},signal:AbortSignal.timeout(2000)});
    if (!live.ok) throw new Error('HTTP '+live.status);
    const reader = live.body.getReader();
    let events = '';
    try {
      while (!pendingModels.every(model=>events.includes(model)) && events.length < 200000) {
        const chunk = await reader.read();
        if (chunk.done) break;
        events += new TextDecoder().decode(chunk.value);
      }
    } finally { await reader.cancel(); }
    for (const model of pendingModels)
      if (!events.includes(model)) fail('进行中 '+model);
  } catch (error) { fail('进行中请求',error); }

  return async function runLiveRequests() {
    startup.abort();
    await Promise.all(startupRequests);
    if (!successful.length || !unusual.length) throw new Error('缺少已验证的实时请求样例');
    const pending = new Set();
    try {
      while (!stop.aborted) {
        await sleep(1500 + Math.random() * 6500, undefined, {signal:stop});
        if (pending.size >= 3) continue;
        const pool = Math.random() < 0.18 ? unusual : successful;
        const {name, model, scenario, options} = pool[Math.floor(Math.random() * pool.length)];
        const timeout = AbortSignal.timeout(scenario === 'cancel' ? 1200 : 8500);
        const task = send(model, scenario, {...options, demoLive:true, signal:timeout}).then(status => {
          const expected = scenario.startsWith('http-') ? Number(scenario.slice(5)) : 200;
          if (status!==expected) throw new Error('HTTP '+status+'，预期 '+expected);
        }).catch(error => {
          if (!stop.aborted && !(scenario === 'cancel' && timeout.aborted)) console.error('演示实时请求 '+name, error);
        }).finally(() => pending.delete(task));
        pending.add(task);
      }
    } catch (error) {
      if (!stop.aborted) throw error;
    } finally {
      await Promise.all(pending);
    }
  };
}

// 从 request、request_info、attempt 复制样本，并给 usage_hourly 写对应的小时汇总。
function writeHistory(dbPath, samples) {
  const db = new DatabaseSync(dbPath,{timeout:3000});
  try {
    db.exec('BEGIN IMMEDIATE; CREATE TEMP TABLE demo_history (old INTEGER, id INTEGER PRIMARY KEY)');
    const put=db.prepare('INSERT INTO demo_history VALUES (?,?)');
    const midnight=Math.floor(Date.now()/day)*day;
    for(let d=1;d<30;d++)for(let n=0;n<9+(d*13)%12;n++){
      const date=midnight-d*day+(2+(n*7+d)%19)*3600000+(12+n*2)*60000;
      put.run(samples[(d+n)%samples.length].id,date*1024+n);
    }
    for(const [table,key] of [['request','id'],['request_info','id'],['attempt','request_id']]){
      const fields=db.prepare('PRAGMA table_info('+table+')').all().map(c=>c.name);
      if (!fields.includes(key)) throw new Error(table+' 缺少 '+key);
      const select=fields.map(c=>c===key?'h.id':'t."'+c+'"').join(',');
      db.exec('INSERT INTO '+table+' SELECT '+select+' FROM '+table+' t JOIN demo_history h ON t.'+key+'=h.old');
    }
    db.exec(`INSERT INTO usage_hourly
      SELECT (r.id >> 10)/3600000, r.channel_id,r.account_id,r.model,r.key,r.protocol,0,
      count(*),0,sum(r.cost_state=2),sum(r.in_uncached),sum(r.in_cache_read),sum(r.in_cache_write),
      sum(r.in_cache_write_1h),sum(r.out_tokens),sum(r.out_reasoning),coalesce(sum(r.ttft_ms),0),count(r.ttft_ms),
      0,0,coalesce(sum(r.cost_nano),0)
      FROM request r JOIN demo_history h ON h.id=r.id GROUP BY 1,2,3,4,5,6;
      COMMIT`);
  } catch (error) {
    throw new Error('演示历史库结构或写入不匹配 '+dbPath+' '+error.message,{cause:error});
  } finally { db.close(); }
}
