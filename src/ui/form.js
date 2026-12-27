const drafts = new Map();
const draftOf = key => drafts.get(key) || drafts.set(key, new Map()).get(key);
const typed = (key, name) => draftOf(key).get(name);
function type(key, name, value) {
  draftOf(key).set(name, value);
  draw();
}
const input = (key, name, props = {}) => h(props.area ? 'textarea' : 'input', { id: key + name, value: typed(key, name) ?? '', autocomplete: 'off', spellcheck: 'false', ...props, area: undefined, oninput: event => type(key, name, event.target.value) });
const choose = (key, name, options, value) => h('select', { id: key + name, value: typed(key, name) ?? value, onchange: event => type(key, name, event.target.value) }, options.map(([id, label]) => h('option', { value: id }, label)));

const shown = {
  int: value => value ?? '',
  num: value => value ?? '',
  text: value => value ?? '',
  list: value => (value || []).join('\n'),
  map: value => Object.entries(value || {}).map(([from, into]) => [from, String(into)]),
};
const parsed = {
  int: number,
  num: number,
  text: draft => draft.trim() || null,
  secret: draft => draft.trim() || undefined,
  list: draft => draft.split(/[\n,，]/).map(line => line.trim()).filter(Boolean),
  map: (draft, spec) => {
    const map = {};
    for (const [from, into] of draft) {
      const name = from.trim();
      if (!name && !into.trim()) continue;
      if (!name || !into.trim()) throw new Error(t('「{0}」有一行只填了一半。请补全或删掉那一行。', spec.label));
      if (name in map) throw new Error(t('「{0}」里 {1} 写了两次。', spec.label, name));
      map[name] = into.trim();
    }
    return map;
  },
};
function number(draft, spec) {
  if (String(draft).trim() === '') return null;
  const value = Number(draft);
  if (!Number.isFinite(value) || (spec.type === 'int' && !Number.isInteger(value))) throw new Error(t('「{0}」要填{1}。', spec.label, spec.type === 'int' ? t('整数') : t('数字')));
  const low = spec.min !== undefined && value < spec.min;
  const high = spec.max !== undefined && value > spec.max;
  if (low || high) throw new Error(t('「{0}」要在 {1} 到 {2} 之间。', spec.label, spec.min ?? '−∞', spec.max ?? '∞'));
  return spec.scale ? Math.round(value * spec.scale) : value;
}

function control(key, spec) {
  const id = key + spec.path;
  const draft = typed(key, spec.path);
  const hint = spec.default !== undefined && spec.default !== null && spec.default !== '' ? t('默认 {0}', Array.isArray(spec.default) ? spec.default.join(t('、')) : typeof spec.default === 'object' ? '' : spec.default) : spec.placeholder;
  if (spec.type === 'bool') {
    const on = draft ?? spec.value ?? false;
    return h('button.switch', { id, role: 'switch', type: 'button', 'aria-checked': String(Boolean(on)), 'aria-label': spec.label, onclick: () => type(key, spec.path, !on) });
  }
  if (spec.type === 'choice') return h('select', { id, value: draft ?? spec.value ?? '', onchange: event => type(key, spec.path, event.target.value) }, spec.choices.map(([value, label]) => h('option', { value }, label)));
  if (spec.type === 'map') {
    const rows = () => typed(key, spec.path) ?? shown.map(spec.value);
    const change = edit => type(key, spec.path, edit(rows()));
    return h('div.pairs', { id }, rows().map((row, i) => h('div.pair', [0, 1].map(side => [side ? '→' : null, h('input', {
      value: row[side], 'aria-label': spec.label + ' ' + (side ? spec.names?.[1] || t('右边') : spec.names?.[0] || t('左边')), placeholder: spec.names?.[side], spellcheck: 'false',
      oninput: event => change(all => all.map((old, j) => j === i ? (side ? [old[0], event.target.value] : [event.target.value, old[1]]) : old)),
    })]), h('button', { type: 'button', 'aria-label': t('删掉这一行'), onclick: () => change(all => all.filter((_, j) => j !== i)) }, '✕'))),
    h('div', h('button', { type: 'button', onclick: () => change(all => [...all, ['', '']]) }, t('加一行'))));
  }
  const props = { id, value: draft ?? shown[spec.type]?.(spec.value) ?? '', placeholder: hint, spellcheck: 'false', autocomplete: 'off', oninput: event => type(key, spec.path, event.target.value) };
  if (spec.type === 'list') return h('textarea', { ...props, rows: 4, style: 'min-height:76px' });
  if (spec.scale && draft === undefined && typeof spec.value === 'number') props.value = spec.value / spec.scale;
  return h('input', { ...props, type: spec.type === 'secret' ? 'password' : spec.type === 'int' || spec.type === 'num' ? 'number' : 'text', step: spec.type === 'num' ? 'any' : undefined });
}

// 点一下就地改。回车或移开就保存，Esc 放弃。没改就不保存。
function inlineEdit(key, label, value, save) {
  const draft = typed(key, 'inline');
  const drop = () => {
    drafts.delete(key);
    draw();
  };
  if (draft === undefined) return h('div.tight', h('button.edit', { type: 'button', title: label, disabled: busy(key), onclick: () => {
    ops.delete(key);
    type(key, 'inline', value);
    requestAnimationFrame(() => document.getElementById(key + 'inline')?.select());
  } }, h('span.cut', value || label), icon('edit')), trouble(key));
  const commit = async () => {
    const next = typed(key, 'inline')?.trim();
    if (next === undefined || busy(key)) return;
    if (next === value || await run(key, () => save(next)) !== undefined) drop();
  };
  return h('div.tight', input(key, 'inline', { 'aria-label': label, disabled: busy(key), onblur: commit, onkeydown: event => {
    if (event.key === 'Enter' && !event.isComposing) event.currentTarget.blur();
    else if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      ops.delete(key);
      drop();
    }
  } }), trouble(key));
}

// 每个字段最后一次没被改时的值。开始改以后就不动，保存前拿它和现在的值比。
const began = new Map();
const current = spec => JSON.stringify(spec.was ?? spec.value ?? null);

function changes(key, specs) {
  const set = {};
  for (const spec of specs) {
    const draft = typed(key, spec.path);
    if (draft === undefined) continue;
    const value = parsed[spec.type] ? parsed[spec.type](draft, spec) : draft;
    if (value !== undefined && JSON.stringify(value) !== JSON.stringify(spec.value ?? null)) set[spec.path] = value;
  }
  const moved = specs.filter(spec => spec.path in set && began.get(key + spec.path) !== current(spec));
  if (moved.length) throw new Error(t('「{0}」在别处改过了，这次没有保存。点「放弃修改」看新的值，再改。', moved.map(spec => spec.label).join(t('、'))));
  return set;
}

// 只提交改过的字段。保存失败时，已填的内容留着。保存期间又改的字段也留着。
function form(key, specs, { save = configure, before, label } = {}) {
  const dirty = draftOf(key).size > 0;
  const { revision } = state;
  for (const spec of specs) if (typed(key, spec.path) === undefined || !began.has(key + spec.path)) began.set(key + spec.path, current(spec));
  return h('form.stack', { key: 'form-' + key, onsubmit: event => {
    event.preventDefault();
    run(key, async () => {
      const sent = [...draftOf(key)];
      const set = changes(key, specs);
      if (before && !await before(set)) return;
      if (Object.keys(set).length) await save(set, revision);
      for (const [path, draft] of sent) {
        if (typed(key, path) === draft) draftOf(key).delete(path);
        else began.delete(key + path);
      }
      toast(t('已保存'));
    });
  } },
  h('div.fields', specs.map(spec => [
    spec.type === 'bool' || spec.type === 'map' ? h('span.label', spec.label) : h('label', { for: key + spec.path }, spec.label),
    h('div.tight', control(key, spec), spec.hint && h('span.sub', spec.hint)),
  ])),
  trouble(key),
  h('div.row', h('button.primary', { disabled: !dirty || busy(key) }, busy(key) ? t('正在保存…') : label || t('保存')),
    dirty && h('button', { type: 'button', onclick: () => {
      drafts.delete(key);
      ops.delete(key);
      draw();
    } }, t('放弃修改'))));
}
