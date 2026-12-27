const chain = model => model.tier.map(tier => tier.targets.map(target => (channelOf(target.upstream)?.name || t('渠道 {0}', target.upstream)) + ' / ' + target.model).join(t('、')));

const mv = { tab: 'on', folded: new Set(), open: '', rule: '', hits: null, wrong: '', timer: 0 };
const mvRedraw = change => () => { change(); draw(); };
const channelName = id => channelOf(id)?.name || t('渠道 {0}', id);
// 停用的也留在“在用”里，开关显示关着，好再打开。
const inUse = one => one.members.length > 0;

// 和网关归类时一样清理名字：正则比的是清理后的写法。
function cleaned(model) {
  const untag = text => text.replace(/^(\s*(\[[^\]]*\]|【[^】]*】))+/, '');
  return untag(untag(model).split('/').pop()).trim().toLowerCase().replace(/(\d)p(?=\d)/g, '$1-')
    .replace(/[-._:@\s]+/g, '-').replace(/^-|-$/g, '').replace(/(-free)+$/, '').replace(/^(claude.*?)(-(free|thinking))+$/, '$1');
}
// 解析器只给英文句子。认得的几类换成直白的说法，不认得的原样给出。
const RULE_FAULTS = [
  [/open group without closing|expected closing '\)'/, () => t('少了右括号 )。')],
  [/closing '\)' without matching/, () => t('多了一个右括号 )，前面没有对应的左括号。')],
  [/unclosed character class|no(n-empty character class has no)? closing bracket/, () => t('方括号 [ 没有闭合。')],
  [/repetition operator must be applied/, () => t('* + ? { } 前面没有可以重复的内容。')],
  [/unclosed counted repetition|that is unclosed|expected closing brace/, () => t('花括号 { } 没有写完整。')],
  [/min bigger than its max/, () => t('花括号里的最少次数比最多次数大。')],
  [/decimal number/, () => t('花括号里要填数字。')],
  [/escape sequence/, () => t('反斜杠 \\ 后面的写法不认识。')],
  [/invalid range in character class/, () => t('方括号里的范围写反了。')],
  [/look-around|backreferences/, () => t('不支持前后查找和反向引用。')],
];
async function previewNames(pattern) {
  try {
    return (await api('POST', 'names/preview', { pattern })).models;
  } catch (error) {
    const known = error.status === 400 && RULE_FAULTS.find(([sign]) => sign.test(error.message));
    if (known) error.message = t('正则写错了：') + known[1]();
    throw error;
  }
}

// 改一项名字配置，给撤销。原来没改过的，撤销就是删掉回到默认。
// 这里不调 run：调用它的开关和按钮已经用 'name' + 名字 占着 run，再套一层同名的会被丢掉。
async function setName(name, leaf, value, before, text) {
  const set = next => configure({ [at('name', name, leaf)]: next });
  await set(value);
  // 撤销时那一行可能已经不在眼前，出错另外弹出来。
  toast(text, 'ok', () => run('name' + name, () => set(before).catch(error => {
    toast(explain(error), 'warn');
    throw error;
  }), t('已撤销')));
}

function vendorSwitch(vendor, list) {
  const on = list.every(one => one.enabled);
  const key = 'vendor' + vendor;
  return toggle(on, t('{0} 全部开关', vendor), key, async value => {
    const changed = list.filter(one => one.enabled !== value);
    const set = enabled => configure(Object.fromEntries(changed.map(one => [at('name', one.official, 'enabled'), enabled])));
    await set(value ? null : false);
    toast(t('已保存'), 'ok', () => run(key, () => set(value ? false : null), t('已撤销')));
  });
}

function priceText(price) {
  // 价表的形状见 assets/prices.json：in、out 是标准价，more 是其余的档。
  if (!price || typeof price.in !== 'number') return h('span.sub', t('没有价格'));
  const marks = [price.more?.some(row => row.over) && t('长上下文加价'), price.more?.some(row => row.week) && t('有低谷价')].filter(Boolean);
  const kept = price.kept && [' ', badge(t('沿用旧价'), 'warn', t('从 {0} 起价表里没有它了，按最后一次的价算', price.kept))];
  return h('span.num', { title: t('每百万词元，输入 / 输出') }, money(price.in) + ' / ' + money(price.out), marks.map(mark => [' ', badge(mark, 'calm')]), kept);
}

function openRule(one) {
  clearTimeout(mv.timer);
  mv.open = mv.open === one.official ? '' : one.official;
  mv.rule = mv.from = one.pattern;
  mv.hits = null;
  mv.wrong = '';
  draw();
  if (mv.open) ruleHits(one.official, one.pattern);
}
async function ruleHits(official, pattern) {
  let hits = null, wrong = '';
  try {
    hits = await previewNames(pattern);
  } catch (error) {
    wrong = error.status === 404 ? t('这个版本的网关还不能预览。') : explain(error);
  }
  if (mv.open !== official || mv.rule !== pattern) return;
  mv.hits = hits;
  mv.wrong = wrong;
  draw();
}

function modelDetail(one) {
  const key = 'name' + one.official;
  // 网关里的规则变了（保存、恢复默认、归到、撤销），输入框跟着换成现在生效的那条。
  if (one.pattern !== mv.from) {
    mv.rule = mv.from = one.pattern;
    mv.hits = null;
    mv.wrong = '';
    ruleHits(one.official, one.pattern);
  }
  const before = new Set(one.members.map(member => member.model));
  const after = mv.hits && new Set(mv.hits);
  const gained = mv.hits ? mv.hits.filter(name => !before.has(name)) : [];
  const lost = after ? [...before].filter(name => !after.has(name)) : [];
  const old = one.changed ? one.pattern : null;
  return h('div.models-detail.tight', { key: 'detail' },
    h('div.row', h('input.grow.mono', { 'aria-label': t('匹配规则（正则）'), value: mv.rule, spellcheck: 'false', oninput: event => {
      const rule = mv.rule = event.target.value;
      mv.hits = null;
      clearTimeout(mv.timer);
      mv.timer = setTimeout(() => ruleHits(one.official, rule), 300);
      draw();
    } }),
    action(t('保存'), key, async () => {
      await previewNames(mv.rule);
      await setName(one.official, 'pattern', mv.rule, old, t('已保存'));
    }, { kind: 'primary', disabled: mv.rule === one.pattern || Boolean(mv.wrong) }),
    one.changed && action(t('恢复默认'), key, () => setName(one.official, 'pattern', null, old, t('已恢复默认')))),
    mv.wrong && h('div.err', { role: 'alert' }, mv.wrong),
    (gained.length > 0 || lost.length > 0) && h('div.chips', { 'aria-live': 'polite' },
      head('gained', gained).map(name => badge('+ ' + name)), head('lost', lost).map(name => badge('− ' + name, 'bad')), more('gained', gained), more('lost', lost)),
    !one.members.length && h('p.dim', t('还没有渠道有它。')),
    head('members' + one.official, one.members).map(member => {
      const tried = 'try' + member.channel_id + member.model;
      return h('div.row', { key: tried }, h('span.grow.wrap', member.model, h('span.sub', ' ' + channelName(member.channel_id))),
        mv[tried], action(t('测试'), tried, async () => {
          mv[tried] = null;
          const got = await api('POST', 'try', { channel_id: member.channel_id, model: member.model });
          mv[tried] = got.error ? h('span.err.wrap', got.error) : h('span.sub', t('可用，{0} 毫秒', got.duration_ms));
        }, { title: t('发一次真实请求，会计费') }), trouble(tried));
    }),
    more('members' + one.official, one.members));
}

function officialRow(one, price) {
  const key = 'name' + one.official;
  const channels = new Set(one.members.map(member => member.channel_id)).size;
  return h('div.models-item', { key: one.official },
    h('div.models-row',
      h('button.plain.wrap', { 'aria-expanded': String(mv.open === one.official), onclick: () => openRule(one) }, one.official),
      priceText(price),
      h('span.sub', t('{0} 个渠道', channels)),
      toggle(one.enabled, one.official, key, value => setName(one.official, 'enabled', value ? null : false, value ? false : null, t('已保存')))),
    trouble(key),
    mv.open === one.official && modelDetail(one));
}

function strayRow(one, names) {
  const key = 'name' + one.model;
  return h('div.models-item', { key: one.model },
    h('div.models-row.stray',
      h('span.wrap', one.model),
      h('span.sub.cut', one.channel_ids.slice(0, 3).map(channelName).join(t('、')) + (one.channel_ids.length > 3 ? ' +' + (one.channel_ids.length - 3) : '')),
      h('input', { list: 'officials', placeholder: t('归到…'), 'aria-label': t('把 {0} 归到', one.model), disabled: busy(key), onchange: event => {
        const target = names.find(name => name.official === event.target.value.trim());
        if (!target) return;
        event.target.value = '';
        const name = cleaned(one.model);
        const pattern = '(?:' + target.pattern + ')|' + name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
        run(key, async () => {
          if (!(await previewNames(pattern)).includes(one.model)) throw new Error(t('没能归进去，请点开那个模型改规则。'));
          await setName(target.official, 'pattern', pattern, target.changed ? target.pattern : null, t('已归到 {0}', target.official));
        });
      } }),
      toggle(one.enabled, one.model, key, value => setName(one.model, 'enabled', value ? null : false, value ? false : null, t('已保存')))),
    trouble(key));
}

// 点“立即同步”的回话：结果和时间写在按钮旁，不弹提示。
async function syncPrices() {
  let text, bad = true;
  try {
    const before = JSON.stringify((await api('GET', 'prices')).models);
    const got = await api('POST', 'prices/refresh');
    if (got.error) text = t('价格没有更新，继续用原来的：{0}', said({ zh: got.error, en: got.error_en }));
    else if (!got.fetched_ms) text = t('网上还没有价表，继续用内置价格。');
    else {
      bad = false;
      const same = JSON.stringify((await api('GET', 'prices')).models) === before;
      const held = got.held?.length || 0;
      if (held) text = same ? t('{0} 个模型的新价先扣下了，等你确认。', held) : t('价格已更新。另有 {0} 个模型的新价先扣下了，等你确认。', held);
      else text = same ? t('没有新内容，价格已是最新。') : t('价格已更新。');
    }
  } catch (error) {
    text = t('价格同步失败：{0}', explain(error));
  }
  mv.synced = { text, bad, at: Date.now() };
  reload('prices');
}

function priceLine() {
  const entry = get('prices', 60000);
  const data = entry.data;
  const failed = entry.error || said({ zh: data?.error, en: data?.error_en });
  const done = mv.synced;
  return h('div.row', { key: 'synced' },
    done ? h('span.grow.wrap', { class: done.bad ? 'err' : 'sub', role: done.bad ? 'alert' : 'status' }, done.text + ' · ' + moment(done.at))
      : failed ? h('span.err.grow.wrap', { role: 'alert' }, t('价格没有更新，继续用原来的：{0}', failed))
        : h('span.sub.grow', data?.fetched_ms ? t('价格同步于 {0}', moment(data.fetched_ms)) : data?.updated ? t('用的是内置价格，{0}', data.updated) : entry.busy ? t('正在读取…') : t('还没有价格')),
    action(t('立即同步'), 'prices', syncPrices, { kind: 'quiet' }));
}

const PRICE_FIELDS = { in: () => t('输入价'), out: () => t('输出价'), read: () => t('缓存读价'), write: () => t('缓存写价'), write_1h: () => t('1 小时缓存写价'), row: () => t('整档价格'), over: () => t('长上下文的门槛') };
function priceChange(one) {
  const show = value => value === null ? t('没有') : one.field === 'over' ? String(value) : money(value);
  const where = [one.tier, one.over > 0 && one.field !== 'over' && t('输入超过 {0}', one.over), one.week && t('低谷时段')].filter(Boolean).join(' ');
  return (where ? where + ' ' : '') + PRICE_FIELDS[one.field]() + ' ' + show(one.old) + ' → ' + show(one.new);
}

// 新价可疑的型号先用旧价，用户看过再决定。
function heldPrices() {
  const held = get('prices').data?.held || [];
  if (!held.length) return null;
  const accept = names => async () => {
    await api('POST', 'prices/accept', { models: names });
    reload('prices');
  };
  return h('div.box.pad.stack', { key: 'held' },
    h('div.row', h('span.grow.wrap', t('{0} 个模型的新价不像真的，没有采用。核对官网后再用新价。', held.length)),
      held.length > 1 && action(t('全部用新价'), 'held', accept(held.map(one => one.name)), { ok: t('已换成新价') })),
    head('held', held).map(one => h('div.row', { key: one.name },
      h('span.grow.wrap', one.name, ' ', h('span.sub', one.known ? t('仍按旧价算') : t('新模型，暂不计价')),
        h('div.sub.wrap', one.changes.slice(0, 4).map(priceChange).join(t('；'))),
        one.changes.length > 4 && h('details.sub.wrap', h('summary.hit', '+' + (one.changes.length - 4)),
          one.changes.slice(4).map(priceChange).join(t('；')))),
      action(t('用新价'), 'held' + one.name, accept([one.name]), { ok: t('已换成新价') }),
      trouble('held' + one.name))),
    more('held', held), trouble('held'));
}

function layerPanel() {
  openPanel({
    title: () => t('高级：一个名字排几层渠道'),
    body: () => h('div.stack',
      state.models.map(model => h('div.row', { key: model.name },
        h('div.grow', h('button.plain.wrap', { onclick: () => modelDialog(model) }, model.name), h('div.sub.wrap', chain(model).join(' → '))),
        iconButton('trash', t('删除模型'), () => undoable('layers', t('已删除'),
          () => configure({ [at('model', model.name)]: null }), () => configure({ [at('model', model.name)]: { tier: model.tier } }))))),
      !state.models.length && h('p.dim', t('还没有自建的模型')),
      trouble('layers'),
      h('div', h('button', { onclick: () => modelDialog() }, t('新建模型')))),
  });
}

function modelsPage() {
  const names = state.names || [];
  const stray = state.unnamed || [];
  const needle = (typed('find', 'models') || '').trim().toLowerCase();
  const prices = new Map(Object.entries(get('prices').data?.models || {}));
  const fits = one => !needle || (one.official || one.model).toLowerCase().includes(needle) || one.members?.some(member => member.model.toLowerCase().includes(needle));
  const list = mv.tab === 'stray' ? stray.filter(fits) : names.filter(one => (mv.tab === 'all' || inUse(one) || mv.open === one.official) && fits(one));
  const groups = new Map();
  if (mv.tab !== 'stray') for (const one of list) (groups.get(one.vendor) || groups.set(one.vendor, []).get(one.vendor)).push(one);
  const empty = needle ? t('没有名字里带「{0}」的模型。', needle) : mv.tab === 'stray' ? t('没有没归类的名字。') : t('渠道还没有报告任何模型。');
  return h('div.stack',
    h('div.bar', h('h1.grow', t('模型')), h('button.quiet', { onclick: layerPanel }, t('高级'))),
    h('div.bar',
      h('input.grow', { type: 'search', placeholder: t('找模型'), 'aria-label': t('找模型'), value: typed('find', 'models') || '', oninput: event => type('find', 'models', event.target.value) }),
      segmented(t('看哪些'), [['on', t('在用')], ['all', t('全部')], ['stray', t('没归类') + (stray.length ? ' ' + stray.length : '')]], mv.tab, value => mvRedraw(() => { mv.tab = value; })())),
    priceLine(),
    heldPrices(),
    !state.names ? h('p.dim', { key: 'old' }, t('这个版本的网关还不会归类模型名。'))
      : !list.length && !needle && mv.tab !== 'stray' && stray.length ? h('div.row', { key: 'unsorted' },
        h('span.dim', t('这里没有归了类的模型，有 {0} 个名字没归类。', stray.length)),
        h('button', { onclick: mvRedraw(() => { mv.tab = 'stray'; }) }, t('去看没归类')))
      : !list.length ? h('p.dim', { key: 'none' }, empty)
        : mv.tab === 'stray' ? h('div.box', { key: 'stray' }, paged('stray', list, one => strayRow(one, names)), h('datalist', { id: 'officials' }, names.map(one => h('option', { value: one.official }))))
          : [...groups].map(([vendor, group]) => {
            const open = needle || !mv.folded.has(vendor);
            return h('div.box', { key: 'vendor' + vendor },
              h('div.models-vendor',
                h('button.plain', { 'aria-expanded': String(Boolean(open)), onclick: mvRedraw(() => { mv.folded.has(vendor) ? mv.folded.delete(vendor) : mv.folded.add(vendor); }) }, (open ? '▾ ' : '▸ ') + (vendor || t('其他')) + ' · ' + group.length),
                vendorSwitch(vendor, names.filter(one => one.vendor === vendor))),
              trouble('vendor' + vendor),
              open && paged('names' + vendor, group, one => officialRow(one, prices.get(one.official)), 50));
          }));
}

let serial = 0;
function modelDialog(old, fresh = !old) {
  const key = 'model';
  ops.delete(key);
  const blank = () => ({ id: ++serial, upstream: state.channels[0]?.id, model: '', weight: 1 });
  const draft = {
    name: old?.name || '',
    tiers: old ? old.tier.map(tier => ({ id: ++serial, targets: tier.targets.map(target => ({ id: ++serial, ...target })) })) : [{ id: ++serial, targets: [blank()] }],
  };
  const change = work => () => {
    work();
    draw();
  };
  const move = (from, into) => {
    if (into < 0 || into >= draft.tiers.length) return;
    draft.tiers.splice(into, 0, ...draft.tiers.splice(from, 1));
    draw();
  };
  const save = async () => {
    const name = draft.name.trim();
    if (!name) throw new Error(t('先起个名字。'));
    if (!fresh && JSON.stringify(state.models.find(model => model.name === old.name)?.tier) !== JSON.stringify(old.tier)) throw new Error(t('「{0}」在别处改过或删掉了，这次没有保存。关掉这个窗口再打开，在新的上面改。', old.name));
    if (state.models.some(model => model.name === name) && (fresh || name !== old.name)) throw new Error(t('已经有叫 {0} 的模型了。', name));
    const tier = draft.tiers.filter(one => one.targets.length).map(one => ({ targets: one.targets.map(({ upstream, model, weight }) => ({ upstream: Number(upstream), model: model.trim() || name, weight: Number(weight) })) }));
    if (!tier.length) throw new Error(t('至少要有一个上游。'));
    if (tier.some(one => one.targets.some(target => !Number.isInteger(target.weight) || target.weight < 0 || target.weight > 65535))) throw new Error(t('权重要填 0 到 65535 的整数。'));
    const set = fresh || name !== old.name ? { [at('model', name)]: { tier } } : { [at('model', name, 'tier')]: tier };
    if (!fresh && name !== old.name) set[at('model', old.name)] = null;
    const sent = JSON.stringify(draft);
    await configure(set);
    toast(t('已保存'));
    if (JSON.stringify(draft) === sent) return closeDialog(dialog);
    // 保存期间又改了：窗口留着，接着改刚存下的那一份。
    old = state.models.find(model => model.name === name) || { name, tier };
    fresh = false;
  };
  const target = (tier, one) => h('div.target', { key: one.id },
    h('span', { 'aria-hidden': 'true' }, '·'),
    h('select', { 'aria-label': t('渠道'), value: one.upstream, onchange: event => change(() => { one.upstream = Number(event.target.value); })() }, state.channels.map(channel => h('option', { value: channel.id }, channel.name))),
    h('input', { 'aria-label': t('上游的模型'), placeholder: draft.name || t('上游的模型'), value: one.model, list: 'has-' + one.upstream, spellcheck: 'false', oninput: event => change(() => { one.model = event.target.value; })() }),
    h('input', { 'aria-label': t('权重'), title: t('权重'), type: 'number', min: 0, max: 65535, value: one.weight, oninput: event => change(() => { one.weight = event.target.value; })() }),
    h('button', { type: 'button', 'aria-label': t('删掉这个上游'), onclick: change(() => { tier.targets.splice(tier.targets.indexOf(one), 1); }) }, '✕'));
  const grip = arranger(move);
  const dialog = openDialog({
    title: () => fresh ? t('新建模型') : t('编辑 {0}', old.name),
    big: true,
    body: () => h('form.stack', { onsubmit: event => {
      event.preventDefault();
      run(key, save);
    } },
    field(t('名字，客户端写它。可以用 gpt-* 这样的通配'), h('input', { value: draft.name, autofocus: !draft.name, required: true, spellcheck: 'false', oninput: event => change(() => { draft.name = event.target.value; })() })),
    h('div.stack', draft.tiers.map((tier, i) => h('div.tier', { key: tier.id, 'data-drag': 'true' },
      h('div.row', grip(i), h('b.grow', t('第 {0} 层', i + 1)), h('button', { type: 'button', onclick: change(() => { tier.targets.push(blank()); }) }, t('加一个并列的')),
        h('button', { type: 'button', 'aria-label': t('删掉这一层'), onclick: change(() => { draft.tiers.splice(draft.tiers.indexOf(tier), 1); }) }, '✕')),
      tier.targets.length ? tier.targets.map(one => target(tier, one)) : h('p.dim', t('这一层是空的，保存时会去掉。'))))),
    h('div', h('button', { type: 'button', onclick: change(() => { draft.tiers.push({ id: ++serial, targets: [blank()] }); }) }, t('加一层备用'))),
    [...new Set(draft.tiers.flatMap(tier => tier.targets.map(one => one.upstream)))].map(id => h('datalist', { key: 'has-' + id, id: 'has-' + id }, (channelOf(id)?.discovery.models || []).slice(0, 500).map(model => h('option', { value: model })))),
    trouble(key),
    h('div.foot',
      h('button.primary', { disabled: busy(key) || !state.channels.length }, busy(key) ? t('正在保存…') : t('保存')))),
  });
}
