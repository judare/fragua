// Fragua floating button, injected into the active Brave tab (see src/plugins/brave_fab/fab.rs).
// `__CFG__` is replaced with {ver, model, projects:[{id,name}], rules:[{d,p}], corner:{r,b}|null, pos:{x,y}|null}.
// Messages for Fragua are queued in window.__jtOut and drained by the app (~1 s).
(function () {
  var cfg = __CFG__;
  if (window.__jtFabVer === cfg.ver) return '';
  if (window.__jtFabDestroy) window.__jtFabDestroy();
  window.__jtOut = window.__jtOut || [];

  var SIZE = 34;   // logo button
  var ISIZE = 26;  // inspect button, under the logo
  var GAP = 6;
  var FH = SIZE + GAP + ISIZE;
  var MODELS = [['sonnet', 'Sonnet'], ['opus', 'Opus'], ['haiku', 'Haiku']];
  var model = MODELS.some(function (m) { return m[0] === cfg.model; }) ? cfg.model : 'sonnet';

  var host = document.createElement('div');
  host.setAttribute('data-fragua-fab', '');
  host.style.cssText = 'all:initial;position:fixed;left:0;top:0;width:0;height:0;z-index:2147483647;';
  var root = host.attachShadow({ mode: 'closed' });

  // Same palette as the launcher (⌘Space): #1a1a1d card, #262629 hairlines, Fragua red accents.
  // A constructed sheet, not a <style>: pages whose CSP has no 'unsafe-inline' drop the latter.
  var css = [
    '*{box-sizing:border-box;font-family:-apple-system,BlinkMacSystemFont,"SF Pro Text",system-ui,sans-serif;-webkit-font-smoothing:antialiased}',
    '.fab{position:fixed;width:' + SIZE + 'px;height:' + FH + 'px;cursor:grab;user-select:none;touch-action:none;opacity:.95;',
    'filter:drop-shadow(0 6px 10px rgba(0,0,0,.45));transition:opacity .15s}',
    '.fab:hover{opacity:1}.fab.drag{cursor:grabbing}.fab.hide{display:none}',
    '.main{width:' + SIZE + 'px;height:' + SIZE + 'px;transition:transform .15s}',
    '.insp{position:absolute;left:' + ((SIZE - ISIZE) / 2) + 'px;top:' + (SIZE + GAP) + 'px;width:' + ISIZE + 'px;height:' + ISIZE + 'px;border-radius:50%;',
    'display:flex;align-items:center;justify-content:center;background:#1a1a1d;border:1px solid #2f2f34;color:#d7dae0;cursor:pointer;transition:transform .15s,color .1s,border-color .1s}',
    '.insp:hover{color:#ff5a5f;border-color:rgba(255,90,95,.6)}',
    '.insp svg{width:14px;height:14px}',
    '.main:hover,.insp:hover{transform:scale(1.1)}.fab.drag .main,.fab.drag .insp{transform:none}',
    '.fab svg{display:block;pointer-events:none}.main svg{width:100%;height:100%}',
    '.back{position:fixed;left:0;top:0;width:100vw;height:100vh;display:none;background:rgba(0,0,0,.32);-webkit-backdrop-filter:blur(3px);backdrop-filter:blur(3px)}',
    '.back.open{display:block;animation:fade .12s ease-out}',
    '@keyframes fade{from{opacity:0}to{opacity:1}}',
    '.panel{position:fixed;left:50%;top:15vh;width:620px;max-width:calc(100vw - 24px);transform:translateX(-50%);display:none;overflow:hidden;',
    'background:#1a1a1d;color:#d7dae0;border:1px solid #262629;border-radius:14px;font-size:13px;',
    'box-shadow:0 28px 80px rgba(0,0,0,.6),0 0 0 .5px rgba(255,255,255,.04) inset}',
    '.panel.open{display:block;animation:pop .14s ease-out}',
    '@keyframes pop{from{opacity:0;transform:translateX(-50%) translateY(-8px) scale(.985)}to{opacity:1;transform:translateX(-50%)}}',
    '.top{display:flex;align-items:flex-start;gap:13px;padding:16px 18px 14px;border-bottom:1px solid #262629}',
    '.top .logo{width:24px;height:24px;flex:none;margin-top:2px}',
    'textarea{flex:1;min-width:0;display:block;min-height:26px;max-height:260px;resize:none;padding:0;margin:0;border:0;outline:0;background:transparent;',
    'color:#e8eaee;font-size:17px;line-height:1.45;caret-color:#ff5a5f}',
    'textarea::placeholder{color:#5c6168}',
    '.quote{display:none;padding:10px 18px;border-bottom:1px solid #262629;background:#17171a}',
    '.quote.on{display:block}',
    '.quote label{display:inline-flex;align-items:center;gap:7px;cursor:pointer;font-size:11.5px;color:#8a8f98;font-weight:550}',
    '.quote input{accent-color:#ff5a5f;margin:0}',
    '.quote .t{margin-top:5px;font-size:12px;line-height:1.4;color:#6f747c;display:-webkit-box;-webkit-line-clamp:2;-webkit-box-orient:vertical;overflow:hidden}',
    '.chips{display:flex;align-items:center;gap:8px;padding:11px 14px}',
    '.chip{border:0;font:inherit;font-size:11.5px;padding:4px 11px;border-radius:10px;background:#232326;color:#b4b8c0;cursor:pointer;transition:background .1s,color .1s}',
    '.chip:hover{background:#2a2a2f;color:#fff}',
    '.dd{display:inline-flex;align-items:center;gap:7px;padding-right:26px;max-width:230px;outline:none;',
    'background:#232326 url("data:image/svg+xml;utf8,<svg xmlns=\'http://www.w3.org/2000/svg\' width=\'10\' height=\'6\'><path d=\'M1 1l4 4 4-4\' fill=\'none\' stroke=\'%238a8f98\' stroke-width=\'1.5\' stroke-linecap=\'round\'/></svg>") no-repeat right 10px center}',
    '.dd:hover,.dd.open{background-color:#2a2a2f}',
    '.dd .lbl{overflow:hidden;text-overflow:ellipsis;white-space:nowrap}',
    '.ic{width:16px;height:16px;flex:none;border-radius:4px;object-fit:cover;display:block}',
    '.ph{display:flex;align-items:center;justify-content:center;background:#34343a;color:#b4b8c0;font-size:9.5px;font-weight:700}',
    '.menu{position:fixed;display:none;min-width:190px;max-height:320px;overflow:auto;padding:5px;background:#1f1f23;border:1px solid #2f2f34;border-radius:11px;',
    'box-shadow:0 18px 50px rgba(0,0,0,.55);font-size:12.5px;color:#d7dae0}',
    '.menu.open{display:block;animation:fade .1s ease-out}',
    '.item{display:flex;align-items:center;gap:9px;padding:6px 9px;border-radius:7px;cursor:pointer;white-space:nowrap}',
    '.item:hover{background:#2c2c32}.item .ic{width:18px;height:18px;border-radius:5px}',
    '.item .lbl{flex:1}.item .ck{color:#ff5a5f;font-size:12px;width:12px;text-align:right}',
    '.sp{flex:1}.host{display:flex;align-items:center;gap:6px;font-size:11px;color:#5c6168;max-width:200px}',
    '.excl{border:0;background:transparent;font:inherit;font-size:11px;color:#5c6168;cursor:pointer;padding:2px 4px;border-radius:5px}',
    '.excl:hover{color:#ff5a5f;background:#232326}',
    '.host img{width:14px;height:14px;border-radius:3px;flex:none}.host span{overflow:hidden;text-overflow:ellipsis;white-space:nowrap}',
    '.foot{display:flex;align-items:center;gap:14px;height:38px;padding:0 14px;border-top:1px solid #262629;background:#161618;font-size:11.5px;color:#5c6168}',
    '.foot span{display:flex;align-items:center;gap:6px}',
    'kbd{font:inherit;font-size:10.5px;padding:1px 6px;border-radius:5px;background:#232326;color:#8a8f98}',
    '.foot .st{margin-left:auto;color:#8a8f98}.foot .st.ok{color:#7bd88f}',
    'button.go{border:0;font:inherit;font-size:12px;font-weight:650;color:#fff;padding:4px 13px;border-radius:9px;cursor:pointer;',
    'background:linear-gradient(180deg,#ff5a5f,#d6232d);box-shadow:0 2px 8px rgba(214,35,45,.35)}',
    'button.go:hover{filter:brightness(1.1)}button.go:disabled{opacity:.5;cursor:default}'
  ].join('');
  try {
    var sheet = new CSSStyleSheet();
    sheet.replaceSync(css);
    root.adoptedStyleSheets = [sheet];
  } catch (_) {} // checked once it's in the page

  function el(tag, cls, text) {
    var e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text != null) e.textContent = text;
    return e;
  }
  // The Fragua icon (packaging/icon.svg): dark squircle with the two interlocking red corners.
  function logo(withBg) {
    var NS = 'http://www.w3.org/2000/svg';
    function s(tag, attrs, kids) {
      var n = document.createElementNS(NS, tag);
      for (var k in attrs) n.setAttribute(k, attrs[k]);
      (kids || []).forEach(function (c) { n.appendChild(c); });
      return n;
    }
    function grad(id, a, b) {
      return s('linearGradient', { id: id, x1: '0', y1: '0', x2: '1', y2: '1' }, [s('stop', { offset: '0', 'stop-color': a }), s('stop', { offset: '1', 'stop-color': b })]);
    }
    var kids = [s('defs', {}, [grad('jtr', '#ff5a5f', '#e0101e'), grad('jtr2', '#ff8a8d', '#ff3b42'), s('linearGradient', { id: 'jtbg', x1: '0', y1: '0', x2: '0', y2: '1' }, [s('stop', { offset: '0', 'stop-color': '#1c1c1f' }), s('stop', { offset: '1', 'stop-color': '#060607' })])])];
    if (withBg) {
      kids.push(s('rect', { x: '100', y: '100', width: '824', height: '824', rx: '185', fill: 'url(#jtbg)' }));
      kids.push(s('rect', { x: '101.5', y: '101.5', width: '821', height: '821', rx: '183.5', fill: 'none', stroke: '#fff', 'stroke-opacity': '.1', 'stroke-width': '3' }));
    }
    kids.push(s('path', { d: 'M300 300 H620 V420 H420 V620 H300 Z', fill: 'url(#jtr2)', stroke: 'url(#jtr2)', 'stroke-width': '16', 'stroke-linejoin': 'round' }));
    kids.push(s('path', { d: 'M724 724 H404 V604 H604 V404 H724 Z', fill: 'url(#jtr)', stroke: 'url(#jtr)', 'stroke-width': '16', 'stroke-linejoin': 'round' }));
    return s('svg', { viewBox: withBg ? '100 100 824 824' : '280 280 464 464' }, kids);
  }

  var fab = el('div', 'fab');
  var main = el('div', 'main');
  main.appendChild(logo(true));
  main.title = 'Pedir a Claude (Fragua)';
  var insp = el('div', 'insp');
  insp.title = 'Inspeccionar un elemento y enviarlo a Claude';
  // Built with DOM calls, not innerHTML: pages with Trusted Types reject strings as HTML.
  (function () {
    var NS = 'http://www.w3.org/2000/svg';
    var svg = document.createElementNS(NS, 'svg');
    var a = { viewBox: '0 0 16 16', fill: 'none', stroke: 'currentColor', 'stroke-linecap': 'round', 'stroke-linejoin': 'round', 'stroke-width': '1.5' };
    for (var k in a) svg.setAttribute(k, a[k]);
    ['M6 2.5H3.5a1 1 0 0 0-1 1V6M2.5 10v2.5a1 1 0 0 0 1 1H6M10 2.5h2.5a1 1 0 0 1 1 1V6', 'M8.5 8.5l5.5 2-2.25 1.25L10.5 14z'].forEach(function (d) {
      var p = document.createElementNS(NS, 'path');
      p.setAttribute('d', d);
      svg.appendChild(p);
    });
    insp.appendChild(svg);
  })();
  fab.appendChild(main); fab.appendChild(insp);

  var back = el('div', 'back');
  var panel = el('div', 'panel');

  var top = el('div', 'top');
  var mark = el('div', 'logo');
  mark.appendChild(logo(false));
  var ta = document.createElement('textarea');
  ta.rows = 1;
  ta.placeholder = 'Pedir a Claude…';
  top.appendChild(mark); top.appendChild(ta);

  var quote = el('div', 'quote');
  var qLabel = document.createElement('label');
  var qBox = document.createElement('input');
  qBox.type = 'checkbox'; qBox.checked = true;
  var qTitle = el('span');
  qLabel.appendChild(qBox); qLabel.appendChild(qTitle);
  var qText = el('div', 't');
  quote.appendChild(qLabel); quote.appendChild(qText);

  // Inspect mode: the element Fragua just picked is attached; the text is optional.
  var inspecting = false;
  var chips = el('div', 'chips');
  // Dropdowns are drawn here (a native <select> can't show icons).
  var menu = el('div', 'menu');
  var menuOwner = null;
  function closeMenu() {
    menu.className = 'menu';
    if (menuOwner) menuOwner.btn.classList.remove('open');
    menuOwner = null;
  }
  function iconEl(it) {
    if (it.icon) {
      var i = document.createElement('img');
      i.className = 'ic';
      i.src = it.icon;
      return i;
    }
    return el('div', 'ic ph', it.mark || (it.label || '?').charAt(0).toUpperCase());
  }
  function dropdown(items, withIcons, onChange) {
    var value = '';
    var btn = el('button', 'chip dd');
    btn.type = 'button';
    var holder = el('span');
    holder.style.display = 'contents';
    var lbl = el('span', 'lbl');
    btn.appendChild(holder); btn.appendChild(lbl);
    function current() { return items.filter(function (i) { return i.value === value; })[0] || items[0]; }
    function paint() {
      var it = current();
      lbl.textContent = it.label;
      holder.textContent = '';
      if (withIcons) holder.appendChild(iconEl(it));
    }
    var dd = {
      btn: btn,
      get: function () { return value; },
      set: function (v) { value = v; paint(); }
    };
    btn.addEventListener('click', function () {
      if (menuOwner === dd) { closeMenu(); return; }
      closeMenu();
      menu.textContent = '';
      items.forEach(function (it) {
        var row = el('div', 'item');
        if (withIcons) row.appendChild(iconEl(it));
        row.appendChild(el('span', 'lbl', it.label));
        row.appendChild(el('span', 'ck', it.value === value ? '✓' : ''));
        row.addEventListener('click', function () {
          value = it.value;
          paint();
          closeMenu();
          onChange(it.value);
        });
        menu.appendChild(row);
      });
      menuOwner = dd;
      btn.classList.add('open');
      menu.className = 'menu open';
      var r = btn.getBoundingClientRect(), h = menu.offsetHeight;
      menu.style.left = Math.max(8, Math.min(r.left, window.innerWidth - menu.offsetWidth - 8)) + 'px';
      menu.style.top = (r.bottom + 6 + h > window.innerHeight - 8 ? Math.max(8, r.top - 6 - h) : r.bottom + 6) + 'px';
    });
    value = items[0].value;
    paint();
    return dd;
  }
  var touched = false;
  var modelDD = dropdown(MODELS.map(function (m) { return { value: m[0], label: m[1] }; }), false, function (v) {
    model = v;
    window.__jtOut.push({ t: 'model', model: model });
    ta.focus();
  });
  modelDD.set(model);
  var projItems = [{ value: '', label: 'Sin proyecto', mark: '–' }].concat(cfg.projects.map(function (p) { return { value: p.id, label: p.name, icon: p.icon || '' }; }));
  var projDD = dropdown(projItems, true, function () { touched = true; });
  var hostChip = el('span', 'host');
  var hostIcon = document.createElement('img');
  hostIcon.style.display = 'none';
  hostIcon.addEventListener('load', function () { hostIcon.style.display = ''; });
  hostIcon.addEventListener('error', function () { hostIcon.style.display = 'none'; });
  var hostText = el('span');
  hostChip.appendChild(hostIcon); hostChip.appendChild(hostText);
  function showHost() {
    hostText.textContent = location.hostname;
    hostIcon.style.display = 'none';
    var l = document.querySelector('link[rel~="icon" i]'), u = '';
    try { u = l && l.href ? l.href : location.origin + '/favicon.ico'; } catch (_) {}
    if (u) hostIcon.src = u;
  }
  // Hide the button on this site (saved in brave-fab.json `exclude`; Fragua stops injecting there).
  var excl = el('button', 'excl', '✕');
  excl.type = 'button';
  excl.title = 'No mostrar el botón en este sitio';
  excl.addEventListener('click', function () {
    window.__jtOut.push({ t: 'exclude', d: location.hostname.replace(/^www\./, '') });
    close();
    fab.classList.add('hide');
  });
  chips.appendChild(modelDD.btn); chips.appendChild(projDD.btn); chips.appendChild(el('span', 'sp')); chips.appendChild(hostChip); chips.appendChild(excl);

  var foot = el('div', 'foot');
  function hint(k, t) { var s = el('span'); s.appendChild(el('kbd', '', k)); s.appendChild(document.createTextNode(t)); return s; }
  var status = el('span', 'st');
  var go = el('button', 'go', 'Enviar');
  foot.appendChild(hint('↵', 'enviar')); foot.appendChild(hint('⇧↵', 'nueva línea')); foot.appendChild(hint('esc', 'cerrar'));
  foot.appendChild(status); foot.appendChild(go);

  panel.appendChild(top); panel.appendChild(quote); panel.appendChild(chips); panel.appendChild(foot);
  root.appendChild(fab); root.appendChild(back); root.appendChild(panel); root.appendChild(menu);

  function ruleProject() {
    var h = location.hostname.toLowerCase();
    for (var i = 0; i < cfg.rules.length; i++) {
      var d = cfg.rules[i].d.toLowerCase();
      if (h === d || h.slice(-(d.length + 1)) === '.' + d) return cfg.rules[i].p;
    }
    return '';
  }
  function clamp(v, lo, hi) { return Math.max(lo, Math.min(hi, v)); }
  // Anchored to the bottom-right corner: `off` is the distance from the right and bottom edges,
  // so the button follows that corner when the window is resized (a left/top position computed
  // in a narrower window used to leave it in the middle). `cfg.pos` is the old left/top format.
  var off = cfg.corner || (cfg.pos ? { r: window.innerWidth - SIZE - cfg.pos.x, b: window.innerHeight - FH - cfg.pos.y } : { r: 20, b: 90 });
  var pos = { x: 0, y: 0 };
  function place() {
    pos.x = clamp(window.innerWidth - SIZE - off.r, 4, Math.max(4, window.innerWidth - SIZE - 4));
    pos.y = clamp(window.innerHeight - FH - off.b, 4, Math.max(4, window.innerHeight - FH - 4));
    fab.style.left = pos.x + 'px';
    fab.style.top = pos.y + 'px';
  }
  function autosize() {
    ta.style.height = 'auto';
    ta.style.height = Math.min(260, Math.max(26, ta.scrollHeight)) + 'px';
  }
  ta.addEventListener('input', autosize);

  var selection = '';
  function isOpen() { return panel.classList.contains('open'); }
  function open() {
    inspecting = false;
    ta.placeholder = 'Pedir a Claude…';
    quote.className = selection ? 'quote on' : 'quote';
    qTitle.textContent = 'Incluir selección · ' + selection.length + ' caracteres';
    qText.textContent = selection;
    qBox.style.display = '';
    touched = false;
    showHost();
    projDD.set(ruleProject());
    back.classList.add('open');
    panel.classList.add('open');
    autosize();
    ta.focus();
  }
  function close() {
    closeMenu();
    panel.classList.remove('open');
    back.classList.remove('open');
    if (inspecting) { inspecting = false; window.__jtOut.push({ t: 'inspect-discard' }); }
  }
  // Called by Fragua after the user clicked an element: ask which project (and what to do).
  window.__jtFabInspected = function (label, project) {
    fab.classList.remove('hide');
    inspecting = true;
    ta.placeholder = '¿Qué hacemos con este elemento? (opcional)';
    quote.className = 'quote on';
    qBox.style.display = 'none';
    qTitle.textContent = 'Elemento seleccionado';
    qText.textContent = label;
    showHost();
    // Opened from the terminal: that project wins; from the page button: the domain's rule.
    if (project) { projDD.set(project); touched = true; }
    else { touched = false; projDD.set(ruleProject()); }
    back.classList.add('open');
    panel.classList.add('open');
    autosize();
    ta.focus();
  };
  window.__jtFabShow = function () { fab.classList.remove('hide'); };
  window.__jtFabHide = function () { fab.classList.add('hide'); };
  function startInspect() {
    if (isOpen()) close();
    fab.classList.add('hide');
    window.__jtOut.push({ t: 'inspect' });
  }
  function submit() {
    var text = ta.value.trim();
    if (!text && !inspecting) { ta.focus(); return; }
    var wasInspect = inspecting;
    inspecting = false;
    window.__jtOut.push({
      t: 'send', project: projDD.get(), model: model, text: text, url: location.href, title: document.title, inspect: wasInspect,
      sel: !wasInspect && selection && qBox.checked ? selection.slice(0, 20000) : ''
    });
    ta.value = '';
    go.disabled = true;
    status.textContent = 'Enviado a Fragua ✓';
    status.className = 'st ok';
    setTimeout(function () {
      go.disabled = false;
      status.textContent = '';
      status.className = 'st';
      autosize();
      close();
    }, 650);
  }
  go.addEventListener('click', submit);
  back.addEventListener('mousedown', function (e) { e.preventDefault(); if (menuOwner) closeMenu(); else close(); });
  panel.addEventListener('mousedown', function (e) { if (menuOwner && !menu.contains(e.target) && !menuOwner.btn.contains(e.target)) closeMenu(); });
  panel.addEventListener('keydown', function (e) {
    if (e.key === 'Escape') { e.preventDefault(); if (menuOwner) closeMenu(); else close(); }
    else if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) { e.preventDefault(); submit(); }
  });
  // The page's own shortcuts must not see what is typed here.
  ['keydown', 'keyup', 'keypress'].forEach(function (t) {
    host.addEventListener(t, function (e) { e.stopPropagation(); });
  });

  // Drag to move; a click (no movement) opens the box.
  var drag = null;
  fab.addEventListener('mousedown', function (e) { e.preventDefault(); }); // keep the page's selection
  fab.addEventListener('pointerdown', function (e) {
    selection = (window.getSelection ? String(window.getSelection()) : '').trim();
    drag = { sx: e.clientX, sy: e.clientY, ox: pos.x, oy: pos.y, moved: false, insp: insp.contains(e.target) };
    fab.setPointerCapture(e.pointerId);
  });
  fab.addEventListener('pointermove', function (e) {
    if (!drag) return;
    var dx = e.clientX - drag.sx, dy = e.clientY - drag.sy;
    if (!drag.moved && Math.abs(dx) + Math.abs(dy) < 5) return;
    drag.moved = true;
    fab.classList.add('drag');
    off = { r: window.innerWidth - SIZE - (drag.ox + dx), b: window.innerHeight - FH - (drag.oy + dy) };
    place();
  });
  fab.addEventListener('pointerup', function (e) {
    if (!drag) return;
    var moved = drag.moved, onInsp = drag.insp;
    drag = null;
    fab.classList.remove('drag');
    try { fab.releasePointerCapture(e.pointerId); } catch (_) {}
    if (moved) {
      off = { r: window.innerWidth - SIZE - pos.x, b: window.innerHeight - FH - pos.y }; // as clamped
      window.__jtOut.push({ t: 'pos', r: Math.round(off.r), b: Math.round(off.b) });
    }
    else if (onInsp) startInspect();
    else if (isOpen()) close();
    else open();
  });
  window.addEventListener('resize', place);

  window.__jtFabDestroy = function () {
    window.removeEventListener('resize', place);
    host.remove();
    window.__jtFabHost = null;
    window.__jtFabVer = null;
  };
  // On <html>, not <body>: pages that swap or rebuild the body would take the button with them.
  document.documentElement.appendChild(host);
  // Styles didn't take: better no button than loose controls over the page. `__jtFabNo` keeps
  // Fragua from trying again here.
  if (getComputedStyle(fab).position !== 'fixed' || getComputedStyle(panel).position !== 'fixed') {
    window.__jtFabDestroy();
    window.__jtFabDestroy = window.__jtFabInspected = window.__jtFabShow = window.__jtFabHide = null;
    window.__jtFabNo = cfg.ver;
    return '';
  }
  window.__jtFabHost = host;
  place();
  window.__jtFabVer = cfg.ver;
  return '';
})()
