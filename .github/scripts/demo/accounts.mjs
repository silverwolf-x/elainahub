import { readFileSync } from 'node:fs';
import { setTimeout as sleep } from 'node:timers/promises';

export async function seedAccounts({ F, admin, set, fail, request }) {
  const api = (path, body) => admin(body === undefined ? 'GET' : 'POST', '/api/' + path, body);
  const model = 'atlas-instruct-70b';
  const retired = 'atlas-instruct-34b-2025-02';
  const names = {
    official: 'OpenAI Codex · Northstar Engineering',
    client: 'OpenAI Codex · Bring Your Own Session',
    api: 'Cedar Inference · North America Research and Production Failover for Multilingual Document Intelligence',
    disabled: 'Harbor AI · Legacy Batch Inference',
    failed: 'Cobalt Inference · Singapore Disaster Recovery',
    checking: 'Willow AI · London Preview',
    cloud: 'AWS Bedrock · US East Research',
  };
  const emails = ['maya.chen','oliver.reed','sofia.patel','noah.kim','amelia.ross','liam.nguyen',
    'isabella.rivera','ethan.wright','ava.morgan','lucas.park'].map(local => local + '@example.com');
  const optional = async (label, action) => {
    try { return await action(); }
    catch (error) { fail(label, error); }
  };
  const fake = async path => {
    const response = await request(F + path, {signal: AbortSignal.timeout(3000)});
    if (!response.ok) throw new Error('fake ' + path + ' HTTP ' + response.status);
    await response.json();
  };
  const channel = async (name, slug, fields = {}, models = [model]) => {
    const prefix = F + '/' + slug + '/v1';
    return (await api('upstreams', {name, base_url: prefix, proxy:'direct', allow_private:true,
      ...(models && {discovery:{base_url:prefix, vendor:'other', models, quota:[], latency_ms:null, checked_at_ms:Date.now(),
        endpoints:[{protocol:'responses', status:'yes', prefix, reason:{key:'detect.manual',args:{}}}]} }),
      ...fields})).id;
  };
  const ids = {};
  ids.api = await channel(names.api, 'cedar', {keys:[
    'demo-cedar-cash,Research prepaid', 'demo-cedar-low,Staging prepaid',
    'demo-cedar-empty,Batch prepaid', 'demo-cedar-unlimited,Enterprise contract',
  ].join('\n')}, [model, retired, 'atlas-embedding-multilingual-v2']);
  ids.official = await channel(names.official, 'northstar', {channel:'codex'});
  const expires = new Date(Date.now()+30*86400e3).toISOString();
  const report = await api('upstreams/'+ids.official+'/import', {content:emails.map((email, index) => JSON.stringify({
    type:'codex', access_token:'northstar-'+index, refresh_token:'refresh-northstar-'+index, expired:expires,
    account_id:'northstar-engineering-'+index, email, plan_type:'plus',
  }))});
  if (report.added.length !== emails.length) throw new Error('Codex import count: '+report.added.length);
  ids.client = await channel(names.client, 'workbench', {preset:'codex',login:'client'});
  ids.disabled = await channel(names.disabled, 'harbor', {key:'demo-harbor-archive', enabled:false}, ['harbor-summarizer-v1']);
  ids.failed = await channel(names.failed, 'cobalt', {key:'demo-cobalt-revoked'},null);

  ids.cloud = await optional('云厂商预设', async () => (await api('upstreams',{name:names.cloud,preset:'bedrock',login:'api_key',
    key:'demo-bedrock-research',proxy:'http://127.0.0.1:9',enabled:false})).id);
  const cedar = (await api('state')).channels.find(c=>c.id===ids.api);
  await set({
    '/client/default/codex_profile':'cli/latest',
    '/feature/codex-fidelity/cli_history':'1.2.0,1.1.0',
    ['upstream.'+ids.api+'.aliases']:{'atlas-instruct-latest':model},
    ['name.'+retired+'.enabled']:false,
    ['upstream.'+ids.api+'.account.'+cedar.accounts[0].id+'.headers']:{'OpenAI-Organization':'org-demo-cedar-research-0001'},
    ['upstream.'+ids.disabled+'.models']:['harbor-summarizer-v1','harbor-classifier-v1'],
    ['upstream.'+ids.official+'.account.'+report.added[6]+'.enabled']:false,
    ['upstream.'+ids.official+'.endpoints']:{responses:F+'/northstar/v1'},

  });
  const quota = id => api('accounts/'+id+'/quota',{});
  const quotaWork = Promise.all([...report.added, ...cedar.accounts.map(a=>a.id)].map(async (id,index)=>{
    try { await quota(id); }
    catch (error) {
      if (![7,8].includes(index) || !error.message.endsWith('HTTP 502')) fail('额度或余额 '+index,error);
      else console.log('模拟账号额度拒绝 '+emails[index]);
    }
  }));

  const guardWork = (async () => {
    // 一次命中的可疑账号、确认降智的账号、检查正常的账号。
    for (const index of [0,1,2,1]) {
      await optional('防降智 '+emails[index],()=>api('plugins/codex-guard/action/check',{account:report.added[index],methods:['top_p']}));
      await sleep(1100);
    }
  })();
  const trialWork = optional('隐藏提示词及指纹',()=>api('try',{channel_id:ids.api,account_id:cedar.accounts[0].id,model,hidden:true}));
  const siteWork = (async () => {
    for (const [slug, name, count] of [['trellis','Trellis AI · Shared Research',24],['redwood','Redwood AI · Expired Session',2],['meridian','Meridian AI · Provisioning',1]]) {
      const result = await optional(name,()=>api('sites/import',{base_url:F+'/'+slug,secret:'demo-session-'+slug,tokens:Array.from({length:count},(_,i)=>i+1)}));
      if (!result?.id) fail(name);
      if (result?.id) {
        await set({['site.'+result.id+'.name']:name});
        if(slug==='redwood'){
          await fake('/_rich/expire');
          try { await api('sites/'+result.id+'/sync',{}); }
          catch (error) {
            if (!error.message.endsWith('HTTP 502')) throw error;
            console.log('模拟站点会话过期 '+name);
          }
        }
      }
    }
    const result=await optional('Juniper AI · Key Import',()=>api('sites/import',{base_url:F+'/juniper',keys:'demo-juniper-archive,Archive service'}));
    if(result?.id) {
      await set({['site.'+result.id+'.name']:'Juniper AI · Key Import'});
      const site = (await api('sites')).items.find(s=>s.id===result.id);
      const [group] = Object.values(site?.groups ?? {});
      if (site?.enabled && group !== undefined) {
        // 换地址后，后台检测会重新探测这个分组并发布 check。
        await set({['upstream.'+group+'.proxy']:'direct',
          ['upstream.'+group+'.base_url']:F+'/juniper/revoked'});
      }
    }
  })();
  await Promise.all([quotaWork,guardWork,trialWork,siteWork]);
  const fingerprints = await optional('模型指纹',async()=>{
    const prompts = await api('plugins/model-fingerprint/action/prompts',{});
    const sample=Array.from({length:280},(_,i)=>[17,27,42,73,137,211,271,317][(i*11)%8]).join(',');
    const action = (account, model) => api('plugins/model-fingerprint/action/score',{
      channel:ids.api,account,model,seed:prompts.seed,texts:[sample,sample,sample],
    });
    const reference=await action(cedar.accounts[0].id,model);
    const top=reference.top.map(([name])=>name);
    const bank=readFileSync(new URL('../../../plugins/model-fingerprint/models.txt',import.meta.url),'utf8').trim().split(/\r?\n/);
    await action(cedar.accounts[0].id,top[0]);
    await action(cedar.accounts[1].id,bank.find(name=>!top.includes(name)));
    return api('plugins/model-fingerprint/view/1');
  });
  ids.checking = await channel(names.checking,'willow',{key:'demo-willow-preview'},null);
  const [state, sites] = await Promise.all([api('state'), api('sites')]);
  const channelById = id => state.channels.find(c => c.id === id);
  const official = channelById(ids.official);
  const cedarAccounts = channelById(ids.api)?.accounts ?? [];
  const pace = official?.accounts.find(a=>a.email===emails[4]);
  const window = pace?.windows?.find(w=>w.label==='5h');
  const even = window ? Math.max(0, 1-(window.reset_at_ms-Date.now())/18000000)*1000 : 0;
  const checks = [
    ['Codex 邮箱账号', emails.every(email => official?.accounts.some(a => a.email === email))],
    ['禁用账号', official?.accounts.some(a => a.email === emails[6] && !a.enabled)],
    ['渠道关闭', channelById(ids.disabled)?.enabled === false],
    ['客户端登录渠道', Boolean(channelById(ids.client))],
    ['云厂商预设', Boolean(channelById(ids.cloud))],
    ['渠道检测失败', channelById(ids.failed)?.check?.state === 'failed'],
    ['渠道检测中', channelById(ids.checking)?.check?.state === 'running'],
    ['四种账户余额', cedarAccounts.length === 4 && cedarAccounts.every(a => a.balance != null)],
    ['Codex 登录失效', official?.accounts.some(a => a.email === emails[7] && a.status?.state === 'needs_login')],
    ['Codex 账号封禁', official?.accounts.some(a => a.email === emails[8] && a.status?.state === 'restricted')],
    ['Codex 配额', official?.accounts.filter(a => a.windows?.length).length >= 7],
    ['站点分组导入', sites.items.some(s => s.name === 'Trellis AI · Shared Research' && Object.keys(s.groups ?? {}).length === 24)],
    ['过期站点', sites.items.some(s => s.name === 'Redwood AI · Expired Session' && Boolean(s.why))],
    ['站点密钥导入', sites.items.some(s => s.name === 'Juniper AI · Key Import')],
    ['站点分组检测失败', sites.items.some(s => s.name === 'Juniper AI · Key Import' && s.enabled &&
      Object.values(s.groups ?? {}).some(id => {
        const channel = channelById(id);
        return channel?.enabled && channel.check?.state === 'failed' && channel.check.reason?.key === 'detect.key_invalid';
      }))],
    ['额度用得偏快', pace?.status?.state==='ready' && window?.reset_at_ms>Date.now() &&
      window.used_permille-even>=100 && window.used_permille>=1.25*even],
    ['模型指纹', Boolean(fingerprints?.rows?.length)],
  ];
  for (const [name, ok] of checks) if (!ok) fail(name);
  return ids;
}
