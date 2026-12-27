const chain = model => model.tier.map(tier => tier.targets.map(target => (channelOf(target.upstream)?.name || t('渠道 {0}', target.upstream)) + ' / ' + target.model).join(t('、')));

function offered() {
  const all = new Map();
  for (const channel of state.channels) {
    if (!channel.enabled) continue;
    for (const model of [...Object.keys(channel.aliases), ...channel.discovery.models]) {
      const owners = all.get(model) || all.set(model, new Set()).get(model);
      owners.add(channel);
    }
  }
  return all;
}

function modelsPage() {
  const add = h('button.primary', { onclick: () => modelDialog() }, t('新建模型'));
  const needle = (typed('find', 'models') || '').toLowerCase();
  const own = [...offered()].filter(([name]) => name.toLowerCase().includes(needle)).sort(([a], [b]) => a < b ? -1 : 1);
  return h('div.stack',
    h('div.bar', h('h1', t('模型')), add),
    h('p.dim', t('一个名字可以排几层上游。第一层用不了，自动换下一层。同一层按权重分。')),
    state.models.length ? h('div.box.scroll', h('table', h('thead', h('tr', h('th', t('名字')), h('th', t('先后')), h('th'))),
      h('tbody', paged('models', state.models, model => h('tr', { key: model.name },
        h('td', h('button.plain.wrap', { onclick: () => modelDialog(model) }, model.name)),
        h('td.wrap', model.tier.length ? h('ol', { style: 'margin:0;padding-left:18px' }, chain(model).map(line => h('li', line))) : h('span.err', t('没有上游，用不了'))),
        h('td.r', h('button', { onclick: () => modelDialog(model) }, t('编辑')))))))) : nothing(t('还没有自建的模型'), t('不建也能用：下面这些是渠道自己有的。想让一个名字有备用，就建一个。'), add),
    h('section.tight', { key: 'offered' },
      h('div.bar', h('h2', t('渠道自己有的模型')), h('input', { type: 'search', placeholder: t('找模型'), 'aria-label': t('找模型'), value: typed('find', 'models') || '', oninput: event => type('find', 'models', event.target.value) })),
      own.length ? h('div.box.scroll', h('table', h('thead', h('tr', h('th', t('名字')), h('th', t('哪些渠道有')), h('th'))),
        h('tbody', head('offered', own).map(([name, owners]) => h('tr', { key: name }, h('td.wrap', name), h('td.wrap', [...owners].map(channel => channel.name).join(t('、'))),
          h('td.r', !state.models.some(model => model.name === name) && h('button', { onclick: () => modelDialog({ name, tier: [...owners].map(channel => ({ targets: [{ upstream: channel.id, model: channel.aliases[name] || name, weight: 1 }] })) }, true) }, t('排先后')))))))) : h('p.dim', needle ? t('没有名字里带「{0}」的模型。', needle) : t('渠道还没有报告任何模型。')),
      more('offered', own)));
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
    h('div.foot', !fresh && remover(t('删除模型'), key, t('删除「{0}」。渠道自己有的模型不受影响。', old.name), () => configure({ [at('model', old.name)]: null }), () => closeDialog(dialog)),
      h('button.primary', { disabled: busy(key) || !state.channels.length }, busy(key) ? t('正在保存…') : t('保存')))),
  });
}
