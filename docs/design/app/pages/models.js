
const { h } = E;
const st = { q: '', tab: 'all', open: new Set(), folded: new Set(), picked: new Set(), draft: {}, tests: {}, loading: false, priceBusy: false, priceFail: false, pulls: 0 };
const VENDORS = { openai: 'OpenAI', anthropic: 'Anthropic', gemini: 'Google', deepseek: 'DeepSeek', kimi: 'Moonshot', zhipu: '智谱', qwen: 'Qwen', other: '其他' };
// 中转站常见的怪名字：原型里补几个，和渠道报上来的一起归类。
const ODD = ['[官转]claude-opus-5-6-thinking', 'openai/gpt-5.4', 'GPT-5.4-2026-03-05', 'vendor/deepseek-v3.2-free', '【特价】gemini-3-flash', 'kimi-k3@latest', 'my-own-finetune-v2-with-a-very-long-name-that-never-ends-20261228-preview'];

const esc = s => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&').replace(/(\\\.|-)/g, '[.\\-]');
const defaultRule = id => '^(\\[[^\\]]*\\]|【[^】]*】)?(.*/)?' + esc(id) + '(-thinking|-free|-\\d{4}-?\\d{2}-?\\d{2}|@latest)?$';
const models = () => E.store.get('models') || [];
// 名字尾部的强度后缀。只有去掉后缀是已知模型才拆，qwen4-max、kimi-k2-thinking 这类真名不动。
const cfg = () => E.store.get('settings') || {};
E.splitEffort = (name, raw) => {
  if (cfg().autoEffort === false || (!raw && (cfg().noSplit || []).includes(name))) return null;
  const hit = /^(.+)-(minimal|low|medium|high|xhigh|max)$/.exec(name);
  return hit && models().some(one => one.id === hit[1]) ? { base: hit[1], effort: hit[2] } : null;
};
const RANK = ['minimal', 'low', 'medium', 'high', 'xhigh', 'max'];
E.effortPills = names => names.map(name => ({ name, ...E.splitEffort(name) })).sort((a, b) => RANK.indexOf(a.effort) - RANK.indexOf(b.effort)).map(one =>
  h('span.md-eff', E.tip(h('span', one.effort), one.name), E.iconButton({ icon: 'close', label: '不拆分 ' + one.name, kind: 'ghost', size: 'sm', onclick: () => E.toast(one.name + ' 按完整名字处理', { undo: E.store.update('settings', { noSplit: [...(cfg().noSplit || []), one.name] }) }) })));
const ruleOf = m => m.rule || defaultRule(m.id);
function compile(rule) {
  try { return { re: new RegExp(rule, 'i') }; } catch (e) { return { error: '正则写错了，检查括号和反斜杠' }; }
}
// 渠道里出现过的全部名字 -> 提供它的渠道。
function rawNames() {
  const out = new Map();
  const add = (name, id) => { if (!name) return; if (!out.has(name)) out.set(name, new Set()); if (id != null) out.get(name).add(id); };
  const channels = E.store.get('channels') || [];
  for (const c of channels) {
    (c.models || []).forEach(n => add(n, c.id));
    (c.map || []).forEach(x => add(x.to, c.id));
    (c.site?.groups || []).forEach(g => (g.models || []).forEach(n => add(n, c.id)));
  }
  const relay = channels.filter(c => c.kind === 'site' || c.kind === 'key');
  ODD.forEach((n, i) => add(n, relay[i % (relay.length || 1)]?.id));
  return out;
}
function matcher(names) {
  const rules = models().map(m => ({ m, ...compile(ruleOf(m)) }));
  const by = new Map(models().map(m => [m.id, []]));
  const stray = [];
  for (const name of names.keys()) {
    const split = E.splitEffort(name);
    if (split) { by.get(split.base).push(name); continue; }
    const hit = rules.find(r => r.m.id === name) || rules.find(r => r.re?.test(name));
    if (hit) by.get(hit.m.id).push(name); else stray.push(name);
  }
  return { by, stray };
}
const channelsFor = (list, names) => [...new Set(list.flatMap(n => [...names.get(n) || []]))].map(id => E.data.channel(id)).filter(Boolean);

// 模型名里有点号，不能拼进 'models.<id>' 路径。
const setRule = (id, rule) => E.store.update('models', list => list.map(m => m.id === id ? { ...m, rule } : m));

function setOn(ids, on) {
  const undo = E.store.update('models', list => list.map(m => ids.includes(m.id) ? { ...m, on } : m));
  E.toast((on ? '已启用 ' : '已停用 ') + ids.length + ' 个模型', { undo });
}

// 长上下文和低谷价：数据里没有就按厂商惯例补出来展示。
function tiers(m) {
  const p = m.price;
  if (!p) return [];
  const times = (a, b) => ({ input: p.input * a, cacheRead: p.cacheRead * a, cacheWrite: p.cacheWrite && p.cacheWrite * a, output: p.output * b });
  const rows = [['标准', p]];
  if (m.long) rows.push(['>' + E.fmt.tokens(m.long.over), m.long]);
  else if (m.provider === 'openai' && m.context > 272000) rows.push(['>272K', times(2, 1.5)]);
  else if (m.provider === 'anthropic' && m.context > 200000) rows.push(['>200K', times(2, 1.5)]);
  if (m.peak || m.provider === 'deepseek') rows.push(['低谷', m.peak || times(.5, .5)]);
  return rows;
}
// 整页价格用同一个小数位数（2 到 4 位，取数据里最长的），小数点才能上下对齐。时间 O(模型数)，数据不换就用缓存。
const places = v => v == null ? 0 : (String(+v.toFixed(4)).split('.')[1] || '').length;
// 输入、缓存读、缓存写、输出各算各的位数；col 不同，整数槽也各自收紧。
const KEYS = ['input', 'cacheRead', 'cacheWrite', 'output'];
let seen = null, digits = {};
function price(v, key, col = 'md-') {
  const models = E.store.get('models') || [];
  if (seen !== models) { seen = models; digits = Object.fromEntries(KEYS.map(one => [one, Math.min(4, Math.max(2, ...models.map(m => places(m.price?.[one]))))])); digits.all = Math.min(4, Math.max(2, ...models.flatMap(m => tiers(m).flatMap(([, p]) => KEYS.map(one => places(p[one])))))); }
  return E.amount('price', v || null, { digits: digits[key], col: col + key, trim: true });
}
function marks(m) {
  return tiers(m).slice(1).map(([name]) => name === '低谷' ? E.pill({ text: '峰谷价', icon: 'time', tone: 'blue', tip: '有低谷时段价' }) : E.pill({ text: name.slice(1), icon: 'input', tone: 'yel', tip: '输入超过 ' + name.slice(1) + ' 按长上下文价' }));
}

function detail(m, names, hits, redraw) {
  const saved = ruleOf(m);
  const draft = st.draft[m.id] ?? saved;
  const out = h('div.bd', { 'aria-live': 'polite' });
  const error = h('div.md-err', { role: 'alert' });
  let save;
  const preview = text => {
    const c = compile(text);
    error.textContent = c.error || (!text.trim() ? '规则不能为空' : '');
    const next = c.re && text.trim() ? [...names.keys()].filter(n => n === m.id || E.splitEffort(n)?.base === m.id || c.re.test(n)) : hits;
    const now = new Set(hits), after = new Set(next);
    const all = [...new Set([...hits, ...next])];
    out.replaceChildren(...(all.length ? all.slice(0, 20).map(n => E.pill({ text: (!now.has(n) ? '+ ' : !after.has(n) ? '− ' : '') + n, tone: !now.has(n) ? 'grn' : !after.has(n) ? 'red' : '' })) : [h('span.sub', '没有匹配到任何名字')]), ...(all.length > 20 ? [h('span.sub', '还有 ' + (all.length - 20) + ' 个')] : []));
    if (save) save.disabled = Boolean(error.textContent) || text === saved;
  };
  const commit = () => {
    const text = st.draft[m.id];
    if (text == null || text === saved || !text.trim() || compile(text).error) return;
    delete st.draft[m.id];
    E.toast('已保存规则', { undo: setRule(m.id, text) });
  };
  const input = E.input({ value: draft, mono: true, label: m.id + ' 的匹配规则', oninput: v => { st.draft[m.id] = String(v ?? ''); preview(st.draft[m.id]); } });
  input.classList.add('grow');
  input.addEventListener('keydown', e => { if (e.key === 'Enter') commit(); if (e.key === 'Escape') { delete st.draft[m.id]; redraw(); } });
  save = E.button({ text: '保存', kind: 'primary', size: 'sm', onclick: commit });
  const reset = E.button({ text: '恢复默认', icon: 'undo', size: 'sm', disabled: !m.rule && st.draft[m.id] == null, onclick: () => {
    delete st.draft[m.id];
    if (!m.rule) return redraw();
    E.toast('已恢复默认规则', { undo: setRule(m.id, null) });
  } });
  preview(draft);
  const rows = tiers(m);
  const serving = channelsFor(hits, names);
  return h('div.md-detail',
    rows.length ? h('div.md-scroll', h('table.md-price', h('thead', h('tr', ['档位', '输入', '缓存读', '缓存写', '输出'].map(x => h('th', x)))),
      h('tbody', rows.map(([name, p]) => h('tr', h('th', name), [p.input, p.cacheRead, p.cacheWrite, p.output].map(v => h('td', price(v, 'all', 'md-tier-'))))))))
      : h('div.sub', E.icon('warn'), ' LiteLLM 里没有这个模型，花费记为 —'),
    h('div.md-label', '名字规则', h('span.sub', '匹配到的名字按这个模型计价')),
    h('div.row.md-rule', input, save, reset), error, out,
    h('div.md-label', '渠道'),
    serving.length ? h('div.md-chs', serving.map(c => {
      const key = m.id + '/' + c.id;
      const res = h('span.sub', st.tests[key] || '');
      return h('div.md-ch', h('button.md-link', { type: 'button', onclick: () => E.go('channels', c.id) }, E.provider(c.provider), h('span.cut', c.name)),
        !c.on && E.pill({ text: '渠道已停用' }), h('span.grow'), res,
        E.button({ text: '测试', icon: 'test', size: 'sm', tip: '发一次真实请求，会计费', onclick: () => new Promise(done => setTimeout(() => {
          st.tests[key] = c.on ? '可用 · ' + E.fmt.ms(400 + (c.id * 137) % 900) : '渠道已停用';
          res.textContent = st.tests[key];
          done();
        }, 500)) }));
    })) : h('div.sub', '还没有渠道提供'));
}

function row(m, names, hits, redraw) {
  const open = st.open.has(m.id);
  const p = m.price;
  const serving = channelsFor(hits, names);
  const cell = (name, key) => h('span.md-p', { 'data-l': name }, price(p[key], key));
  return h('div.md-item', { class: m.on ? '' : 'md-off' },
    h('div.md-row',
      E.checkbox({ on: st.picked.has(m.id), label: '选择 ' + m.id, onchange: v => { v ? st.picked.add(m.id) : st.picked.delete(m.id); redraw(); } }),
      h('span.md-first', h('button.md-name', { type: 'button', 'data-key': 'open-' + m.id, 'aria-expanded': String(open), title: m.id, onclick: () => { open ? st.open.delete(m.id) : st.open.add(m.id); redraw(); } },
        E.icon(open ? 'down' : 'next'), h('span.cut', m.id), m.rule && E.pill({ text: '自定规则', tone: 'purple' })),
        hits.some(n => E.splitEffort(n)) && h('span.md-split', E.effortPills(hits.filter(n => E.splitEffort(n))))),
      h('span.md-marks', marks(m)),
      p ? [cell('输入', 'input'), cell('缓存读', 'cacheRead'), cell('缓存写', 'cacheWrite'), cell('输出', 'output')] : h('span.md-p.md-free', E.pill({ text: '无价格', tone: 'yel' })),
      h('span.md-serve', serving.length ? serving.slice(0, 4).map(c => E.tip(h('button.md-link', { type: 'button', 'aria-label': c.name, onclick: () => E.go('channels', c.id) }, E.provider(c.provider)), c.name)) : h('span.sub', '无渠道'),
        serving.length > 4 && h('span.sub', '+' + (serving.length - 4))),
      E.switch({ on: m.on, label: '启用 ' + m.id, onchange: v => setOn([m.id], v) })),
    open && detail(m, names, hits, redraw));
}

function addDialog() {
  const names = rawNames();
  let touched = false;
  const out = h('div.md-hits', { 'aria-live': 'polite' });
  const preview = () => {
    const c = compile(String(rule.val || ''));
    const hits = c.re && rule.val ? [...names.keys()].filter(n => c.re.test(n)) : [];
    out.replaceChildren(...(c.error ? [h('span.md-err', c.error)] : hits.length ? hits.slice(0, 20).map(n => E.pill({ text: n })) : [h('span.sub', '暂无匹配')]));
  };
  const id = E.input({ label: '官方名', placeholder: 'gpt-6.3-astra', oninput: v => { field.error(''); if (!touched) rule.set(v ? defaultRule(String(v).trim()) : ''); preview(); } });
  const vendor = E.select({ value: 'openai', label: '厂商', options: Object.entries(VENDORS).map(([value, text]) => ({ value, text })) });
  const rule = E.input({ label: '名字规则', mono: true, oninput: () => { touched = true; preview(); } });
  const field = E.field({ label: '官方名', help: '价格按这个名字查 LiteLLM', control: id });
  const submit = () => {
    const name = String(id.val || '').trim();
    if (!name) return field.error('先填名字');
    if (models().some(m => m.id === name)) return field.error('已经有这个模型');
    const c = compile(String(rule.val || ''));
    if (c.error) return preview();
    const undo = E.store.insert('models', { id: name, provider: vendor.val, price: null, context: 0, efforts: [], on: true, rule: String(rule.val) }, 0);
    st.open.add(name);
    dialog.close();
    E.toast('已添加 ' + name, { undo });
  };
  preview();
  const dialog = E.dialog({ title: '添加模型', width: 520, body: h('div.md-form', field, E.field({ label: '厂商', control: vendor }), E.field({ label: '名字规则', help: '正则，不分大小写', control: rule }), out),
    foot: [E.button({ text: '取消', onclick: () => dialog.close() }), E.button({ text: '添加', kind: 'primary', onclick: submit })] });
  id.input.addEventListener('keydown', e => { if (e.key === 'Enter') submit(); });
  id.input.focus();
}

function priceLine(redraw) {
  const at = E.store.get('settings')?.pricesAt || Date.now() - 3 * 36e5;
  const update = () => new Promise(done => {
    st.priceFail = false;
    setTimeout(() => {
      // 原型：第二次点演示失败。
      if (++st.pulls === 2) { st.priceFail = true; redraw(); }
      else { E.store.update('settings', { pricesAt: Date.now() }); E.toast('价格已是最新'); redraw(); }
      done();
    }, 600);
  });
  return h('div.md-source', E.icon('cost'), h('span', 'LiteLLM · 更新于 ' + E.fmt.ago(at)),
    E.button({ text: st.priceFail ? '重试' : '立即更新', icon: 'refresh', size: 'sm', onclick: update }),
    st.priceFail && h('span.md-err', { role: 'alert' }, '更新失败：连接超时，沿用旧价'));
}

E.page({
  id: 'models', title: '模型', icon: 'models', nav: true, order: 4,
  render(root) {
    const bar = h('div.md-bar'), list = h('div.md-list'), foot = h('div');
    const redraw = () => {
      const focus = document.activeElement;
      const key = focus?.dataset?.key || focus?.getAttribute?.('aria-label');
      const names = rawNames();
      const { by, stray } = matcher(names);
      const all = models();
      for (const id of [...st.picked]) if (!all.some(m => m.id === id)) st.picked.delete(id);
      const q = st.q.trim().toLowerCase();
      const fits = m => (!q || m.id.toLowerCase().includes(q) || by.get(m.id).some(n => n.toLowerCase().includes(q))) && (st.tab !== 'on' || m.on) && (st.tab !== 'off' || !m.on);
      const shown = all.filter(fits);
      const loose = stray.filter(n => !q || n.toLowerCase().includes(q));
      const picked = [...st.picked];
      foot.replaceChildren(priceLine(redraw));
      bar.replaceChildren(...(picked.length ? [h('div.md-bulk', h('b', '已选 ' + picked.length),
        E.button({ text: '启用', icon: 'check', size: 'sm', onclick: () => setOn(picked, true) }),
        E.button({ text: '停用', icon: 'pause', size: 'sm', onclick: () => setOn(picked, false) }),
        E.button({ text: '取消选择', size: 'sm', kind: 'ghost', onclick: () => { st.picked.clear(); redraw(); } }))] : []));
      strayCount.textContent = stray.length ? String(stray.length) : '';
      let nodes;
      if (st.loading) nodes = [E.skeleton(6)];
      else if (st.tab === 'stray') {
        nodes = loose.length ? [h('div.card', h('div.hd', h('span.sub', '归到某个模型后，按它的官方价计费')), loose.map(n => h('div.md-stray',
          h('span.md-raw', { title: n }, n),
          (cfg().noSplit || []).includes(n) && E.button({ text: '重新拆分', icon: 'undo', size: 'sm', onclick: () => E.store.update('settings', { noSplit: cfg().noSplit.filter(x => x !== n) }) }),
          h('span.md-serve', channelsFor([n], names).map(c => E.tip(E.provider(c.provider), c.name))),
          E.select({ value: '', label: '把 ' + n + ' 归到', placeholder: '归到…', search: true, width: 200, options: all.map(m => ({ value: m.id, text: m.id })), onchange: id => {
            const m = E.data.model(id);
            if (!m) return;
            const rule = '(?:' + ruleOf(m) + ')|^' + n.replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + '$';
            E.toast('已归到 ' + id, { undo: setRule(id, rule) });
          } }))))] : [E.empty({ icon: 'ok', title: q ? '没有匹配的名字' : '名字都归好了' })];
      } else {
        const groups = new Map();
        for (const m of shown) (groups.get(m.provider) || groups.set(m.provider, []).get(m.provider)).push(m);
        nodes = [...groups].map(([vendor, group]) => {
          const open = q || !st.folded.has(vendor);
          const ids = group.map(m => m.id);
          const n = ids.filter(id => st.picked.has(id)).length;
          return h('section.md-group', h('div.md-vendor',
            E.checkbox({ on: n === ids.length, some: n > 0 && n < ids.length, label: '全选 ' + (VENDORS[vendor] || vendor), onchange: v => { ids.forEach(id => v ? st.picked.add(id) : st.picked.delete(id)); redraw(); } }),
            h('button.md-name', { type: 'button', 'data-key': 'vendor-' + vendor, 'aria-expanded': String(Boolean(open)), onclick: () => { st.folded.has(vendor) ? st.folded.delete(vendor) : st.folded.add(vendor); redraw(); } },
              E.icon(open ? 'down' : 'next'), E.provider(vendor), h('b', VENDORS[vendor] || vendor), h('span.sub', group.length)),
            h('span.grow'),
            E.switch({ on: group.every(m => m.on), label: (VENDORS[vendor] || vendor) + ' 全部开关', onchange: v => setOn(group.filter(m => m.on !== v).map(m => m.id), v) })),
            open && group.map(m => row(m, names, by.get(m.id), redraw)));
        });
        if (nodes.length) nodes = [h('div.card.md-table', h('div.md-row.md-heads', h('span'), h('span.md-first', '模型'), h('span'), ['输入', '缓存读', '缓存写', '输出'].map(x => h('span.md-p', E.tip(h('span', x), '官方价，每 M token'))), h('span', '渠道'), h('span')), nodes)];
        else nodes = [E.empty({ icon: 'models', title: all.length ? '没有匹配的模型' : '还没有模型',
          action: all.length ? E.button({ text: '清除筛选', onclick: () => { st.q = ''; st.tab = 'all'; search.set(''); tabs.set('all'); redraw(); } }) : E.button({ text: '添加模型', kind: 'primary', onclick: addDialog }) })];
      }
      list.replaceChildren(...nodes);
      if (key && !focus.isConnected) [...root.querySelectorAll('[data-key],[aria-label]')].find(x => (x.dataset.key || x.getAttribute('aria-label')) === key)?.focus({ preventScroll: true });
    };
    const search = E.input({ value: st.q, icon: 'search', label: '找模型', placeholder: '找模型或中转名', clear: true, oninput: v => { st.q = String(v ?? ''); redraw(); }, onchange: v => { st.q = String(v ?? ''); redraw(); } });
    search.classList.add('grow');
    const tabs = E.segmented({ value: st.tab, label: '看哪些', options: [{ value: 'all', text: '全部' }, { value: 'on', text: '启用' }, { value: 'off', text: '停用' }, { value: 'stray', text: '未归类' }], onchange: v => { st.tab = v; redraw(); } });
    const strayCount = h('span.md-count');
    [...tabs.querySelectorAll('button')].at(-1).append(strayCount);
    root.append(E.header({ title: '模型', actions: [E.button({ text: '添加模型', icon: 'plus', kind: 'primary', onclick: addDialog })] }),
      h('div.page.md-page', h('div.md-tools', search, tabs), h('div.md-effort', E.switch({ on: cfg().autoEffort !== false, label: '自动拆分强度', text: '自动拆分强度', onchange: v => E.store.update('settings', { autoEffort: v }) }),
        h('span.ad-code', 'gemini-3.6-flash-high'), E.icon('next'), h('span.ad-code', 'gemini-3.6-flash + high'), h('span.grow'), foot), bar, list));
    redraw();
    const offs = ['models', 'channels', 'settings'].map(path => E.store.subscribe(path, redraw));
    return () => offs.forEach(off => off());
  },
});
