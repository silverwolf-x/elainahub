const SVG = 'http://www.w3.org/2000/svg';
const DRAWN = new Set(['svg', 'rect', 'line', 'text', 'path', 'g', 'title-svg']);

function kids(list, out = []) {
  for (const kid of list) {
    if (Array.isArray(kid)) kids(kid, out);
    else if (kid instanceof Node) out.push(kid);
    else out.push(document.createTextNode(kid === undefined || kid === null || kid === false ? '' : String(kid)));
  }
  return out;
}

function h(tag, props, ...rest) {
  const [name, ...classes] = tag.split('.');
  const node = DRAWN.has(name) ? document.createElementNS(SVG, name) : document.createElement(name);
  if (classes.length) node.setAttribute('class', classes.join(' '));
  if (props !== null && (typeof props !== 'object' || props instanceof Node || Array.isArray(props))) {
    rest.unshift(props);
    props = null;
  }
  for (const [key, value] of Object.entries(props || {})) {
    if (value === undefined || value === null || value === false) continue;
    if (key === 'key') node._key = String(value);
    else if (key === 'value') node._value = String(value);
    else if (key === 'class') node.setAttribute('class', [...classes, value].join(' '));
    else if (key.startsWith('on')) {
      (node._on ||= {})[key] = value;
      node[key] = value;
    } else if (key === 'href' && !/^(https?:\/\/|#)/i.test(value)) continue;
    else node.setAttribute(key, value === true ? '' : String(value));
  }
  node.append(...kids(rest));
  if (node._value !== undefined) node.value = node._value;
  return node;
}

function patch(old, next) {
  if (old.nodeType !== 1) {
    if (old.data !== next.data) old.data = next.data;
    return;
  }
  for (const { name } of [...old.attributes]) {
    if (name !== 'open' && !next.hasAttribute(name)) old.removeAttribute(name);
  }
  for (const { name, value } of next.attributes) {
    if (name !== 'open' && old.getAttribute(name) !== value) old.setAttribute(name, value);
  }
  for (const name of Object.keys({ ...old._on, ...next._on })) old[name] = next._on?.[name] ?? null;
  old._on = next._on;
  morph(old, [...next.childNodes]);
  old._value = next._value;
  if (next._value !== undefined && old.value !== next._value) old.value = next._value;
}

// 把 parent 的子节点改成 list 的样子。带 key 的按 key 对应，其余按位置对应，所以焦点、滚动和选区都留在原处。
function morph(parent, list) {
  const keyed = new Map();
  for (const node of parent.childNodes) if (node._key !== undefined) keyed.set(node._key, node);
  const wanted = new Set(list.map(node => node._key));
  let at = parent.firstChild;
  const drop = () => {
    const gone = at;
    at = at.nextSibling;
    gone.remove();
  };
  for (const node of list) {
    while (at && at._key !== undefined && !wanted.has(at._key)) drop();
    if (node._key !== undefined) {
      const old = keyed.get(node._key);
      if (!old || old.nodeName !== node.nodeName) parent.insertBefore(node, at);
      else {
        if (old === at) at = at.nextSibling;
        else parent.insertBefore(old, at);
        patch(old, node);
      }
    } else if (at && at._key === undefined) {
      if (at.nodeName === node.nodeName) {
        patch(at, node);
        at = at.nextSibling;
      } else {
        parent.insertBefore(node, at);
        drop();
      }
    } else parent.insertBefore(node, at);
  }
  while (at) drop();
}

let drawing = false;
function draw() {
  if (drawing) return;
  drawing = true;
  requestAnimationFrame(() => {
    drawing = false;
    paint();
  });
}

const faults = new Map();
function fault(where, error) {
  if (!faults.has(where)) console.error(where, error);
  faults.set(where, String(error?.message || error));
}

function guarded(where, work) {
  try {
    const node = work();
    faults.delete(where);
    return node;
  } catch (error) {
    fault(where, error);
    return h('div.note.error', { role: 'alert' }, h('div', t('这一块画不出来：{0}。其余功能不受影响。', faults.get(where))),
      h('button', { onclick: draw }, t('重试')));
  }
}

const dialogs = [];
function openDialog(dialog) {
  dialogs.push(dialog);
  draw();
  return dialog;
}
function closeDialog(dialog) {
  const at = dialogs.indexOf(dialog);
  if (at < 0) return;
  dialogs.splice(at, 1);
  dialog.node?.close();
  dialog.node?.remove();
  dialog.closed?.();
  draw();
}

function paintDialogs(all) {
  for (const [dialog, body] of all) {
    const top = dialog === dialogs.at(-1);
    const parts = [
      h('div.head', h('h1', dialog.title()), h('button', { onclick: () => closeDialog(dialog), 'aria-label': t('关闭') }, '✕')),
      h('div.stack', top && leftovers.length ? h('div.tight', leftovers) : null, body),
    ];
    if (!dialog.node) {
      dialog.node = h('dialog', { class: dialog.big ? 'big' : '', onclose: () => closeDialog(dialog) }, parts);
      document.body.append(dialog.node);
      dialog.node.showModal();
      dialog.node.querySelector('[autofocus]')?.focus();
    } else morph(dialog.node, kids(parts));
  }
}

function ask({ title, text, yes, danger = true }) {
  return new Promise(resolve => {
    let answer = false;
    const dialog = openDialog({
      title: () => title,
      body: () => h('div.stack', h('p.wrap', text), h('div.foot',
        h('button', { onclick: () => closeDialog(dialog) }, t('取消')),
        h(danger ? 'button.danger' : 'button.primary', {
          autofocus: true,
          onclick: () => {
            answer = true;
            closeDialog(dialog);
          },
        }, yes))),
      closed: () => resolve(answer),
    });
  });
}

function toast(text, kind = 'ok') {
  const box = document.getElementById('toasts');
  const item = h('div.toast', { class: kind }, text);
  if (!box.firstElementChild) box.append(h('div'));
  box.firstElementChild.append(item);
  if (box.matches(':popover-open')) box.hidePopover();
  box.showPopover();
  setTimeout(() => {
    item.remove();
    if (!box.firstElementChild.childElementCount) box.hidePopover();
  }, 4000);
}
