(request, serial) => {
    const clip = (s, n = 512) => String(s || '').slice(0, n);
    const old = window.__cyberdogAgent;
    const error = message => JSON.stringify({error: message});
    const enabled = e => !e.matches(':disabled') && !e.closest('[inert]') && e.getAttribute('aria-disabled') !== 'true';
    const visible = e => {
        const r = e.getBoundingClientRect(), s = e.ownerDocument.defaultView.getComputedStyle(e);
        return !!e.getClientRects().length && r.width > 0 && r.height > 0 && s.visibility === 'visible' && s.display !== 'none' && s.opacity !== '0';
    };
    const bounds = record => {
        const r = record.el.getBoundingClientRect();
        let x = r.x, y = r.y;
        for (const frame of record.frames) { const f = frame.getBoundingClientRect(); x += f.x + frame.clientLeft; y += f.y + frame.clientTop; }
        return {x: x * devicePixelRatio, y: y * devicePixelRatio, width: r.width * devicePixelRatio, height: r.height * devicePixelRatio};
    };
    const sameBounds = (a, b) => ['x','y','width','height'].every(k => Math.abs(a[k] - b[k]) < 1);
    const label = e => clip(e.getAttribute('aria-label') ||
        (e.getAttribute('aria-labelledby') || '').split(/\s+/).map(id => e.ownerDocument.getElementById(id)?.textContent || '').join(' ').trim() ||
        (e.labels ? Array.from(e.labels).map(l => l.textContent).join(' ') : '') ||
        e.getAttribute('alt') || e.querySelector('img[alt]')?.getAttribute('alt') || e.getAttribute('title') ||
        (/^(BUTTON|A|SUMMARY)$/.test(e.tagName) || e.getAttribute('role') ? e.textContent : '') || e.getAttribute('placeholder') || e.name || e.id).trim();
    let optionsLeft = 2000;
    const inputState = e => {
      const options=e.options ? Array.from(e.options).slice(0,optionsLeft) : null;
      if(options)optionsLeft-=options.length;
      const choices=e.list ? Array.from(e.list.options).slice(0,optionsLeft) : null;
      if(choices)optionsLeft-=choices.length;
      return {
        value: e.type === 'password' || e.type === 'file' ? null : ('value' in e ? clip(e.value, 4096) : e.isContentEditable ? clip(e.textContent, 4096) : null),
        value_truncated: e.type !== 'password' && e.type !== 'file' && String(e.value || (e.isContentEditable ? e.textContent : '') || '').length>4096,
        value_redacted: e.type === 'password', checked: 'checked' in e ? e.checked : null,
        required: !!e.required, readonly: !!e.readOnly, disabled: !enabled(e),
        valid: e.validity ? e.validity.valid : null, validation_message: clip(e.validationMessage),
        min: e.min || null, max: e.max || null, step: e.step || null, pattern: e.pattern || null,
        maxlength: e.maxLength >= 0 ? e.maxLength : null, multiple: !!e.multiple,
        minlength: e.minLength >= 0 ? e.minLength : null, autocomplete:e.autocomplete || null,
        datalist: choices ? choices.map(o=>({value:clip(o.value),label:clip(o.label)})) : null,
        options_truncated: e.options ? e.options.length>options.length : e.list ? e.list.options.length>choices.length : false,
        directory_upload: e.hasAttribute('webkitdirectory') || e.hasAttribute('directory'),
        accept: e.accept || null, files: e.files ? Array.from(e.files).map(f => ({name:f.name,size:f.size,type:f.type})) : null,
        options: options ? options.map((o,i) => ({index:i,value:clip(o.value),label:clip(o.label),selected:o.selected,disabled:o.disabled || !!o.closest('optgroup[disabled]')})) : null,
      };
    };
    if (request.action === 'observe') {
        if (old) {old.observers.forEach(o => o.disconnect());old.cleanups.forEach(f=>f());}
        const state = {id: serial, url: location.href, width: innerWidth, height: innerHeight, dpr: devicePixelRatio,
            records: new Map(), observers: [], windows: [], cleanups: [], dirty: false};
        const invalidate = () => {state.dirty=true;state.observers.forEach(o=>o.disconnect());state.cleanups.forEach(f=>f());};
        const elements = [], frames = []; let visited = 0, found = 0, truncated = false;
        const walk = (root, chain) => {
            const doc = root.ownerDocument || root, win = doc.defaultView;
            if (!state.windows.some(item => item.win === win)) state.windows.push({win, x:win.scrollX, y:win.scrollY, url:win.location.href});
            const observer = new MutationObserver(invalidate);
            observer.observe(root, {subtree:true,childList:true,attributes:true,characterData:true}); state.observers.push(observer);
            const onScroll = invalidate;root.addEventListener('scroll',onScroll,true);
            state.cleanups.push(()=>root.removeEventListener('scroll',onScroll,true));
            const walker = doc.createTreeWalker(root, NodeFilter.SHOW_ELEMENT); let e;
            while ((e = walker.nextNode())) {
                if (++visited > 20000) {truncated = true; break;}
                const candidate = e.matches('input,textarea,select,button,a[href],area[href],summary,iframe,[role],[tabindex],[contenteditable],[onclick],[data-cyberdog-js-control]') || typeof e.onclick === 'function';
                if (candidate && (visible(e) || e.type === 'hidden')) {
                    const id = 'e' + (++found), record = {el:e,frames:chain};
                    const b = bounds(record); record.bounds = b;
                    const w = innerWidth * devicePixelRatio, h = innerHeight * devicePixelRatio;
                    const inViewport=visible(e) && b.x+b.width>0 && b.y+b.height>0 && b.x<w && b.y<h;
                    let slot=elements.length;
                    if(slot>=1000){truncated=true;slot=inViewport?elements.findIndex(item=>!item.in_viewport):-1;}
                    if(slot>=0){
                    if(elements[slot])state.records.delete(elements[slot].id);
                    state.records.set(id,record);
                    elements[slot]={id,dom_id:e.id || null,tag:e.tagName.toLowerCase(),type:e.type || null,role:e.getAttribute('role'),name:e.name || null,label:label(e),
                        href: e.href || null, form: e.form ? (e.form.id || Array.from(doc.forms).indexOf(e.form).toString()) : null,
                        bounds:b, visible:visible(e), in_viewport:inViewport,
                        onclick: e.hasAttribute('onclick') || typeof e.onclick === 'function' || e.hasAttribute('data-cyberdog-js-control'),
                        requires_javascript: e.hasAttribute('data-cyberdog-js-control'),
                        contenteditable:e.isContentEditable, ...inputState(e)};
                    elements[slot].focused=e.getRootNode().activeElement===e;
                    }
                }
                if (e.shadowRoot) walk(e.shadowRoot,chain);
                if (e.tagName === 'IFRAME') {
                    try { if (!e.contentDocument) throw new Error(); walk(e.contentDocument,chain.concat(e)); }
                    catch (_) { frames.push({src:e.src,semantic_access:false,reason:'cross-origin or unavailable frame; use screenshot coordinates'}); }
                }
            }
        };
        walk(document,[]); window.__cyberdogAgent = state;
        return JSON.stringify({snapshot_id:serial,url:location.href,title:document.title,ready_state:document.readyState,
            text:clip(document.body?.innerText || document.documentElement?.textContent,200000),elements,truncated,frames,
            viewport:{width:Math.round(innerWidth*devicePixelRatio),height:Math.round(innerHeight*devicePixelRatio),device_pixel_ratio:devicePixelRatio,
                scroll_x:scrollX,scroll_y:scrollY,document_width:document.documentElement.scrollWidth,document_height:document.documentElement.scrollHeight},
            coordinate_space:'content viewport image pixels; origin top-left; excludes browser chrome',
            discovery:'Native controls, links, roles, tabindex, inline onclick, open shadow roots and same-origin frames. Arbitrary addEventListener handlers and canvas hit regions cannot be enumerated.'});
    }
    if (!old || old.id !== request.snapshot_id) return error('Stale snapshot; observe the page again');
    if (old.url !== location.href || old.width !== innerWidth || old.height !== innerHeight || old.dpr !== devicePixelRatio || old.dirty ||
        old.windows.some(w => {try{return w.url !== w.win.location.href || w.x !== w.win.scrollX || w.y !== w.win.scrollY}catch(_){return true}})) return error('Page changed since observation; observe again');
    if(request.action==='validate') {
        if(Array.from(old.records.values()).some(r=>!r.el.isConnected || !sameBounds(r.bounds,bounds(r)))) return error('Layout changed during screenshot; observe again');
        return JSON.stringify({validated:true});
    }
    const record = request.element_id ? old.records.get(request.element_id) : null;
    if (request.element_id && (!record || !record.el.isConnected)) return error('Element no longer exists');
    const e = record?.el;
    if(!record && (request.action==='click'||request.action==='move') && Array.from(old.records.values()).some(r=>!r.el.isConnected || !sameBounds(r.bounds,bounds(r)))) return error('Layout changed since screenshot; observe again');
    if (e && (!enabled(e) || !visible(e))) return error('Element is hidden, disabled or inert');
    if (record && !sameBounds(record.bounds,bounds(record))) return error('Element moved; observe again');
    const point = record ? {x:record.bounds.x + record.bounds.width/2,y:record.bounds.y + record.bounds.height/2} : {x:request.x,y:request.y};
    const end = value => { old.observers.forEach(o => o.disconnect()); old.cleanups.forEach(f=>f()); delete window.__cyberdogAgent; return JSON.stringify(value); };
    if (request.action === 'set') {
        let eventsSent = false;
        if (e.readOnly) return error('Field is read-only');
        if (e.tagName === 'SELECT') {
            const values = request.values ?? (request.value != null ? [request.value] : []);
            if (!e.multiple && values.length !== 1) return error('Single-select requires one option value');
            if (values.some(v => !Array.from(e.options).some(o => o.value === v && !o.disabled && !o.closest('optgroup[disabled]')))) return error('Unknown or disabled option');
            for (const option of e.options) option.selected = values.includes(option.value);
        } else if (e.matches('input[type=checkbox],input[type=radio]')) {
            if (typeof request.checked !== 'boolean') return error('Checkbox/radio requires checked');
            if (e.checked !== request.checked) {
                if (e.type === 'checkbox' || request.checked) {e.click();eventsSent=true;}
                else Object.getOwnPropertyDescriptor(e.ownerDocument.defaultView.HTMLInputElement.prototype,'checked').set.call(e,false);
            } else eventsSent=true;
            if (e.checked !== request.checked) return error('Page prevented changing the checked state');
        } else if (e.matches('input[type=file]')) {
            if (request.value !== '') return error('Use files action for file attachments, or empty value to clear');
            e.value = '';
        } else if (e.isContentEditable) {
            if (request.value == null) return error('Contenteditable requires value');
            e.textContent = request.value;
        } else if (e.matches('textarea,input') && !/^(hidden|submit|reset|button|image)$/.test(e.type)) {
            if (request.value == null) return error('Field requires value');
            if (e.maxLength >= 0 && request.value.length > e.maxLength) return error('Value exceeds maxlength');
            const previous = e.value, win = e.ownerDocument.defaultView;
            const setter = Object.getOwnPropertyDescriptor(e.tagName === 'TEXTAREA' ? win.HTMLTextAreaElement.prototype : win.HTMLInputElement.prototype,'value').set;
            setter.call(e, request.value);
            if (e.value !== request.value) {setter.call(e,previous);return error('Value is invalid or normalized by this input type');}
        } else return error('Use click for buttons; hidden inputs cannot be edited');
        e.focus();
        if (!eventsSent) {
            e.dispatchEvent(new Event('input',{bubbles:true,composed:true}));
            e.dispatchEvent(new Event('change',{bubbles:true}));
        }
        return end({ok:true,element_id:request.element_id,state:inputState(e),submission_requested:false,point});
    }
    if (request.action === 'focus') {
        e.scrollIntoView({block:'center',inline:'nearest',behavior:'instant'});e.focus();
        return end({ok:e.ownerDocument.activeElement === e,point:{x:bounds(record).x+bounds(record).width/2,y:bounds(record).y+bounds(record).height/2},submission_requested:false});
    }
    if (request.action === 'files') {
        if (!e.matches('input[type=file]')) return error('Target is not a file input');
        if(e.hasAttribute('webkitdirectory') || e.hasAttribute('directory')) return error('Directory upload is not supported; use an ordinary file input');
        if (!e.multiple && request.paths.length > 1) return error('File input does not allow multiple files');
        if (!request.paths.length) {e.value='';e.dispatchEvent(new Event('change',{bubbles:true}));return end({ok:true,state:inputState(e),submission_requested:false});}
        window.__cyberdogAgentFile = e;
    }
    if (request.action === 'key') {
        if (request.key === 'Enter' && !request.allow_submit) return error('Enter requires allow_submit:true because it can submit forms');
        let active=document.activeElement;
        try {while(active?.shadowRoot?.activeElement || active?.contentDocument?.activeElement) active=active.shadowRoot?.activeElement || active.contentDocument.activeElement;} catch(_) {}
        if(request.key==='Space' && /^(submit|reset|image)$/.test(active?.type) && !request.allow_submit) return error('Activating a submit/reset control requires allow_submit:true');
        return end({kind:'key',key:request.key});
    }
    if (request.action === 'scroll') {
        point.x = request.x ?? innerWidth*devicePixelRatio/2; point.y = request.y ?? innerHeight*devicePixelRatio/2;
    }
    if (!Number.isFinite(point.x) || !Number.isFinite(point.y) || point.x<0 || point.y<0 || point.x>=innerWidth*devicePixelRatio || point.y>=innerHeight*devicePixelRatio) return error('Point is outside the viewport; scroll or focus the element and observe again');
    function hitAt(doc,x,y) {
        let hit=doc.elementFromPoint(x,y),next;
        while (hit?.shadowRoot?.elementFromPoint && (next=hit.shadowRoot.elementFromPoint(x,y)) && next!==hit) hit=next;
        if(hit?.tagName==='IFRAME') {try {const child=hit.contentDocument;if(child){const r=hit.getBoundingClientRect();return hitAt(child,x-r.x-hit.clientLeft,y-r.y-hit.clientTop);}} catch(_) {}}
        return hit;
    }
    let hit = hitAt(document,point.x/devicePixelRatio,point.y/devicePixelRatio);
    if (record && !(hit===e || e.contains(hit))) return error('Element is covered; observe again');
    if (request.action === 'click') {
        let control = (e || hit)?.closest('button,input,a,label');
        if(control?.tagName==='LABEL')control=control.control;
        if (control && /^(submit|reset|image)$/.test(control.type) && !request.allow_submit) return error('Submit/reset controls require allow_submit:true');
    }
    if (request.action === 'scroll' && (!Number.isFinite(request.delta_x) || !Number.isFinite(request.delta_y) || Math.abs(request.delta_x)>10000 || Math.abs(request.delta_y)>10000)) return error('Scroll deltas must be finite and at most 10000 pixels');
    return end({kind:request.action,point,delta_x:request.delta_x,delta_y:request.delta_y});
}
