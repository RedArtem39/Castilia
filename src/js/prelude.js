// Standard web platform pieces implemented on top of the native DOM/BOM bridges.
(function (G) {
  'use strict';
  const hide = (o, k, v) => Object.defineProperty(o, k, { value: v, writable: true, configurable: true, enumerable: false });
  const expose = (name, v) => hide(G, name, v);

  class DOMException extends Error {
    constructor(message = '', name = 'Error') {
      super(message);
      hide(this, 'name', name);
      const codes = { IndexSizeError: 1, HierarchyRequestError: 3, WrongDocumentError: 4, InvalidCharacterError: 5, NotFoundError: 8, NotSupportedError: 9, InvalidStateError: 11, SyntaxError: 12, InvalidModificationError: 13, NamespaceError: 14, InvalidAccessError: 15, SecurityError: 18, NetworkError: 19, AbortError: 20, TimeoutError: 23, DataCloneError: 25 };
      hide(this, 'code', codes[name] || 0);
    }
  }
  expose('DOMException', DOMException);
  // `select` events of text controls fire from a queued task, once per pending change
  hide(G, '__queueSelect', (el) => {
    if (el.__selectPending) return;
    hide(el, '__selectPending', true);
    setTimeout(() => { el.__selectPending = false; G.__fireTrusted(el, 'select', true); }, 0);
  });

  // ---- URL -------------------------------------------------------------
  const blobUrls = new Map();
  const enc = (s) => encodeURIComponent(s).replace(/%20/g, '+').replace(/[!'()~]/g, (c) => '%' + c.charCodeAt(0).toString(16).toUpperCase());
  const dec = (s) => { try { return decodeURIComponent(s.replace(/\+/g, ' ')); } catch (e) { return s; } };

  class URLSearchParams {
    #list = [];
    #url = null;
    constructor(init) {
      if (init === undefined || init === null) return;
      if (typeof init === 'string') this.#parse(init);
      else if (init instanceof URLSearchParams) this.#list = init.#list.map((p) => [p[0], p[1]]);
      else if (typeof init[Symbol.iterator] === 'function') { for (const p of init) this.#list.push([String(p[0]), String(p[1])]); }
      else for (const k of Object.keys(init)) this.#list.push([k, String(init[k])]);
    }
    #parse(s) {
      this.#list = [];
      if (s[0] === '?') s = s.slice(1);
      if (!s) return;
      for (const part of s.split('&')) {
        if (!part) continue;
        const i = part.indexOf('=');
        this.#list.push(i < 0 ? [dec(part), ''] : [dec(part.slice(0, i)), dec(part.slice(i + 1))]);
      }
    }
    _attach(url) { this.#url = url; }
    _reset(s) { this.#parse(s); }
    #update() { if (this.#url) this.#url._setSearch(this.toString()); }
    get size() { return this.#list.length; }
    append(k, v) { this.#list.push([String(k), String(v)]); this.#update(); }
    delete(k, v) { this.#list = this.#list.filter((p) => !(p[0] === String(k) && (v === undefined || p[1] === String(v)))); this.#update(); }
    get(k) { const p = this.#list.find((p) => p[0] === String(k)); return p ? p[1] : null; }
    getAll(k) { return this.#list.filter((p) => p[0] === String(k)).map((p) => p[1]); }
    has(k, v) { return this.#list.some((p) => p[0] === String(k) && (v === undefined || p[1] === String(v))); }
    set(k, v) {
      k = String(k); v = String(v);
      const i = this.#list.findIndex((p) => p[0] === k);
      if (i < 0) this.#list.push([k, v]);
      else { this.#list[i][1] = v; this.#list = this.#list.filter((p, j) => j <= i || p[0] !== k); }
      this.#update();
    }
    sort() { this.#list.sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0)); this.#update(); }
    forEach(cb, thisArg) { for (const [k, v] of this.#list) cb.call(thisArg, v, k, this); }
    keys() { return this.#list.map((p) => p[0])[Symbol.iterator](); }
    values() { return this.#list.map((p) => p[1])[Symbol.iterator](); }
    entries() { return this.#list.map((p) => [p[0], p[1]])[Symbol.iterator](); }
    [Symbol.iterator]() { return this.entries(); }
    toString() { return this.#list.map((p) => enc(p[0]) + '=' + enc(p[1])).join('&'); }
  }
  expose('URLSearchParams', URLSearchParams);

  class URL {
    #p;
    #sp = null;
    constructor(url, base) {
      const p = __parseURL(String(url), base === undefined ? null : String(base instanceof URL ? base.href : base));
      if (!p) throw new TypeError("Failed to construct 'URL': Invalid URL" + (G.__urlDebug ? ' ' + url + ' | ' + base : ''));
      this.#p = p;
    }
    static canParse(url, base) { try { new URL(url, base); return true; } catch (e) { return false; } }
    static parse(url, base) { try { return new URL(url, base); } catch (e) { return null; } }
    static createObjectURL(blob) { const u = 'blob:null/' + Math.random().toString(16).slice(2) + Math.random().toString(16).slice(2); blobUrls.set(u, blob); return u; }
    static revokeObjectURL(u) { blobUrls.delete(u); }
    _setSearch(s) { this.#set('search', s ? '?' + s : ''); }
    #set(part, v) { const r = __setURLPart(this.#p.href, part, String(v)); if (r) this.#p = r; }
    get href() { return this.#p.href; }
    set href(v) { const p = __parseURL(String(v), null); if (!p) throw new TypeError('Invalid URL'); this.#p = p; if (this.#sp) this.#sp._reset(p.search); }
    get origin() { return this.#p.origin; }
    get protocol() { return this.#p.protocol; } set protocol(v) { this.#set('protocol', v); }
    get username() { return this.#p.username; } set username(v) { this.#set('username', v); }
    get password() { return this.#p.password; } set password(v) { this.#set('password', v); }
    get host() { return this.#p.host; } set host(v) { this.#set('host', v); }
    get hostname() { return this.#p.hostname; } set hostname(v) { this.#set('hostname', v); }
    get port() { return this.#p.port; } set port(v) { this.#set('port', v); }
    get pathname() { return this.#p.pathname; } set pathname(v) { this.#set('pathname', v); }
    get search() { return this.#p.search; } set search(v) { this.#set('search', v); if (this.#sp) this.#sp._reset(this.#p.search); }
    get hash() { return this.#p.hash; } set hash(v) { this.#set('hash', v); }
    get searchParams() {
      if (!this.#sp) { this.#sp = new URLSearchParams(this.#p.search); this.#sp._attach(this); }
      return this.#sp;
    }
    toString() { return this.#p.href; }
    toJSON() { return this.#p.href; }
  }
  expose('URL', URL);
  expose('webkitURL', URL);

  // ---- Blob / File / FileReader / FormData ------------------------------
  const utf8 = (s) => unescape(encodeURIComponent(s));
  class Blob {
    #text; #type;
    constructor(parts = [], opts = {}) {
      let t = '';
      for (const p of parts) t += (p instanceof Blob) ? p._text() : (p && p.length !== undefined && typeof p !== 'string' ? String.fromCharCode.apply(null, Array.from(p)) : String(p));
      this.#text = t; this.#type = opts.type ? String(opts.type).toLowerCase() : '';
    }
    _text() { return this.#text; }
    get size() { return utf8(this.#text).length; }
    get type() { return this.#type; }
    slice(s, e, t) { return new Blob([this.#text.slice(s, e)], { type: t }); }
    text() { return Promise.resolve(this.#text); }
    arrayBuffer() { return Promise.resolve(new TextEncoder().encode(this.#text)); }
    stream() { throw new DOMException('Not supported', 'NotSupportedError'); }
  }
  expose('Blob', Blob);
  class File extends Blob {
    constructor(parts, name, opts = {}) { super(parts, opts); hide(this, 'name', String(name)); hide(this, 'lastModified', opts.lastModified || Date.now()); }
  }
  expose('File', File);
  class FileReader extends EventTarget {
    constructor() { super(); this.readyState = 0; this.result = null; this.error = null; this.onload = null; this.onloadend = null; this.onerror = null; this.onprogress = null; }
    #done(result) {
      setTimeout(() => {
        this.result = result; this.readyState = 2;
        for (const t of ['load', 'loadend']) { this.dispatchEvent(new ProgressEvent(t)); }
      }, 0);
    }
    readAsText(b) { this.#done(b._text()); }
    readAsDataURL(b) { this.#done('data:' + (b.type || 'application/octet-stream') + ';base64,' + btoa(utf8(b._text()))); }
    readAsArrayBuffer(b) { this.#done(new TextEncoder().encode(b._text())); }
    abort() {}
  }
  expose('FileReader', FileReader);
  class FormData {
    #l = [];
    constructor(form) {
      if (form) for (const p of __formData(form)) this.#l.push([p[0], p[1]]);
    }
    append(k, v) { this.#l.push([String(k), v instanceof Blob ? v : String(v)]); }
    delete(k) { this.#l = this.#l.filter((p) => p[0] !== String(k)); }
    get(k) { const p = this.#l.find((p) => p[0] === String(k)); return p ? p[1] : null; }
    getAll(k) { return this.#l.filter((p) => p[0] === String(k)).map((p) => p[1]); }
    has(k) { return this.#l.some((p) => p[0] === String(k)); }
    set(k, v) { k = String(k); const i = this.#l.findIndex((p) => p[0] === k); const nv = v instanceof Blob ? v : String(v); if (i < 0) this.#l.push([k, nv]); else { this.#l[i][1] = nv; this.#l = this.#l.filter((p, j) => j <= i || p[0] !== k); } }
    forEach(cb, t) { for (const [k, v] of this.#l) cb.call(t, v, k, this); }
    keys() { return this.#l.map((p) => p[0])[Symbol.iterator](); }
    values() { return this.#l.map((p) => p[1])[Symbol.iterator](); }
    entries() { return this.#l.map((p) => [p[0], p[1]])[Symbol.iterator](); }
    [Symbol.iterator]() { return this.entries(); }
  }
  expose('FormData', FormData);

  // ---- Encoding -----------------------------------------------------------
  class TextEncoder {
    get encoding() { return 'utf-8'; }
    encode(s = '') { const b = utf8(String(s)); const out = new Uint8Array(b.length); for (let i = 0; i < b.length; i++) out[i] = b.charCodeAt(i); return out; }
    encodeInto(s, dest) { const e = this.encode(s); const n = Math.min(e.length, dest.length); for (let i = 0; i < n; i++) dest[i] = e[i]; return { read: s.length, written: n }; }
  }
  class TextDecoder {
    constructor(label = 'utf-8') { this.encoding = String(label).toLowerCase(); this.fatal = false; this.ignoreBOM = false; }
    decode(buf) {
      if (buf === undefined) return '';
      const a = Array.from(buf instanceof ArrayBuffer ? [] : buf);
      let s = '';
      for (let i = 0; i < a.length; i += 8192) s += String.fromCharCode.apply(null, a.slice(i, i + 8192));
      if (this.encoding === 'utf-8' || this.encoding === 'utf8') { try { return decodeURIComponent(escape(s)); } catch (e) { return s; } }
      return s;
    }
  }
  expose('TextEncoder', TextEncoder);
  expose('TextDecoder', TextDecoder);

  // ---- Fetch API ----------------------------------------------------------
  class Headers {
    #m = new Map();
    constructor(init) {
      if (!init) return;
      if (init instanceof Headers) init.forEach((v, k) => this.append(k, v));
      else if (Array.isArray(init) || typeof init[Symbol.iterator] === 'function') { for (const p of init) this.append(p[0], p[1]); }
      else for (const k of Object.keys(init)) this.append(k, init[k]);
    }
    append(k, v) { k = String(k).toLowerCase(); v = String(v); this.#m.set(k, this.#m.has(k) ? this.#m.get(k) + ', ' + v : v); }
    set(k, v) { this.#m.set(String(k).toLowerCase(), String(v)); }
    get(k) { const v = this.#m.get(String(k).toLowerCase()); return v === undefined ? null : v; }
    has(k) { return this.#m.has(String(k).toLowerCase()); }
    delete(k) { this.#m.delete(String(k).toLowerCase()); }
    forEach(cb, t) { for (const [k, v] of [...this.#m].sort()) cb.call(t, v, k, this); }
    keys() { return [...this.#m.keys()].sort()[Symbol.iterator](); }
    values() { return [...this.#m].sort().map((p) => p[1])[Symbol.iterator](); }
    entries() { return [...this.#m].sort()[Symbol.iterator](); }
    [Symbol.iterator]() { return this.entries(); }
  }
  expose('Headers', Headers);

  function bodyToText(body) {
    if (body === undefined || body === null) return null;
    if (typeof body === 'string') return body;
    if (body instanceof URLSearchParams) return body.toString();
    if (body instanceof Blob) return body._text();
    if (body instanceof FormData) { const sp = new URLSearchParams(); body.forEach((v, k) => sp.append(k, typeof v === 'string' ? v : v.name || '')); return sp.toString(); }
    if (body.length !== undefined) return new TextDecoder().decode(body);
    return String(body);
  }

  class Body {
    #text; #used = false;
    _init(text) { this.#text = text; }
    get bodyUsed() { return this.#used; }
    _bodyText() { return this.#text === undefined ? null : this.#text; }
    #take() { if (this.#used) return Promise.reject(new TypeError('Body has already been consumed.')); this.#used = true; return Promise.resolve(this.#text === undefined || this.#text === null ? '' : this.#text); }
    text() { return this.#take(); }
    json() { return this.#take().then((t) => JSON.parse(t)); }
    blob() { return this.#take().then((t) => new Blob([t], { type: this.headers.get('content-type') || '' })); }
    arrayBuffer() { return this.#take().then((t) => new TextEncoder().encode(t)); }
    formData() { return this.#take().then((t) => { const fd = new FormData(); new URLSearchParams(t).forEach((v, k) => fd.append(k, v)); return fd; }); }
  }

  class Request extends Body {
    constructor(input, init = {}) {
      super();
      const r = input instanceof Request ? input : null;
      this.url = r ? r.url : (G.location && G.location.href !== 'about:blank' ? new URL(String(input), G.location.href).href : String(input));
      this.method = String(init.method || (r && r.method) || 'GET').toUpperCase();
      this.headers = new Headers(init.headers || (r && r.headers));
      this.signal = init.signal || (r && r.signal) || null;
      this.credentials = init.credentials || 'same-origin';
      this.mode = init.mode || 'cors';
      this.cache = init.cache || 'default';
      this.redirect = init.redirect || 'follow';
      this.referrer = init.referrer || 'about:client';
      this._init(init.body !== undefined ? bodyToText(init.body) : r ? r._bodyText() : null);
    }
    clone() { return new Request(this); }
  }
  expose('Request', Request);

  class Response extends Body {
    constructor(body = null, init = {}) {
      super();
      this.status = init.status === undefined ? 200 : init.status;
      this.statusText = init.statusText === undefined ? '' : String(init.statusText);
      this.headers = new Headers(init.headers);
      this.url = init.url || '';
      this.redirected = false;
      this.type = 'basic';
      this._init(bodyToText(body));
    }
    get ok() { return this.status >= 200 && this.status < 300; }
    clone() { const r = new Response(this._bodyText(), { status: this.status, statusText: this.statusText, headers: this.headers, url: this.url }); return r; }
    static error() { const r = new Response(null, { status: 0 }); r.type = 'error'; return r; }
    static json(data, init = {}) { const r = new Response(JSON.stringify(data), init); r.headers.set('content-type', 'application/json'); return r; }
    static redirect(url, status = 302) { return new Response(null, { status, headers: { location: url } }); }
  }
  expose('Response', Response);

  expose('fetch', function fetch(input, init) {
    return new Promise((resolve, reject) => {
      let req;
      try { req = new Request(input, init); } catch (e) { reject(e); return; }
      if (req.signal && req.signal.aborted) { reject(req.signal.reason || new DOMException('The operation was aborted.', 'AbortError')); return; }
      const hdrs = [];
      req.headers.forEach((v, k) => hdrs.push([k, v]));
      const r = __hostFetch(req.method, req.url, hdrs, req._bodyText());
      if (!r) { reject(new TypeError('Failed to fetch')); return; }
      const res = new Response(r.body, { status: r.status, statusText: r.statusText, headers: r.headers, url: r.url });
      resolve(res);
    });
  });

  // XHR as in browsers: event handler attributes live on XMLHttpRequestEventTarget.prototype and
  // the state on XMLHttpRequest.prototype getters (scripts wrap these descriptors)
  const handlerSlots = new WeakMap();
  const defineHandlers = (proto, names) => {
    for (const n of names) {
      Object.defineProperty(proto, 'on' + n, {
        configurable: true, enumerable: true,
        get() { const m = handlerSlots.get(this); return (m && m[n]) || null; },
        set(f) { let m = handlerSlots.get(this); if (!m) { m = {}; handlerSlots.set(this, m); } m[n] = typeof f === 'function' ? f : null; },
      });
    }
  };
  class XMLHttpRequestEventTarget extends EventTarget {}
  defineHandlers(XMLHttpRequestEventTarget.prototype, ['loadstart', 'progress', 'abort', 'error', 'load', 'timeout', 'loadend']);
  class XMLHttpRequestUpload extends XMLHttpRequestEventTarget {}
  expose('XMLHttpRequestEventTarget', XMLHttpRequestEventTarget);
  expose('XMLHttpRequestUpload', XMLHttpRequestUpload);
  class XMLHttpRequest extends XMLHttpRequestEventTarget {
    constructor() {
      super();
      this._rs = 0; this._status = 0; this._statusText = ''; this._text = ''; this._response = ''; this._url2 = '';
      this.responseType = ''; this.timeout = 0; this.withCredentials = false;
      this._h = []; this._rh = []; this._async = true; this._upload = new XMLHttpRequestUpload();
    }
    get readyState() { return this._rs; }
    get status() { return this._status; }
    get statusText() { return this._statusText; }
    get responseText() { return this._text; }
    get response() { return this._response; }
    get responseURL() { return this._url2; }
    get responseXML() { return null; }
    get upload() { return this._upload; }
    open(method, url, async = true) { this._method = String(method).toUpperCase(); this._url = String(url); this._async = async !== false; this._rs = 1; this._fire('readystatechange'); }
    setRequestHeader(k, v) { this._h.push([String(k), String(v)]); }
    overrideMimeType() {}
    getResponseHeader(k) { const h = this._rh.find((p) => p[0].toLowerCase() === String(k).toLowerCase()); return h ? h[1] : null; }
    getAllResponseHeaders() { return this._rh.map((p) => p[0] + ': ' + p[1]).join('\r\n') + (this._rh.length ? '\r\n' : ''); }
    abort() { this._aborted = true; this._rs = 0; this._fire('abort'); }
    _fire(type) {
      const ev = new ProgressEvent(type);
      this.dispatchEvent(ev);
    }
    send(body) {
      const run = () => {
        if (this._aborted) return;
        const r = __hostFetch(this._method, this._url, this._h, body === undefined || body === null ? null : bodyToText(body));
        if (!r) { this._rs = 4; this._fire('readystatechange'); this._fire('error'); this._fire('loadend'); return; }
        this._status = r.status; this._statusText = r.statusText; this._url2 = r.url; this._rh = r.headers; this._text = r.body;
        if (this.responseType === 'json') { try { this._response = JSON.parse(r.body); } catch (e) { this._response = null; } }
        else if (this.responseType === 'arraybuffer') this._response = new TextEncoder().encode(r.body).buffer;
        else if (this.responseType === 'blob') this._response = new Blob([r.body]);
        else this._response = r.body;
        this._rs = 2; this._fire('readystatechange');
        this._rs = 3; this._fire('readystatechange');
        this._rs = 4; this._fire('readystatechange');
        this._fire('load'); this._fire('loadend');
      };
      this._fire('loadstart');
      if (this._async) setTimeout(run, 0); else run();
    }
  }
  defineHandlers(XMLHttpRequest.prototype, ['readystatechange']);
  for (const [k, v] of [['UNSENT', 0], ['OPENED', 1], ['HEADERS_RECEIVED', 2], ['LOADING', 3], ['DONE', 4]]) { XMLHttpRequest[k] = v; XMLHttpRequest.prototype[k] = v; }
  expose('XMLHttpRequest', XMLHttpRequest);


  // Element-specific attributes live on their interfaces' prototypes (as in browsers), not on
  // HTMLElement.prototype: custom elements (Polymer, Lit, resin sanitizers) inspect `prop in el`.
  {
    const HE = HTMLElement.prototype, EL = Element.prototype;
    const FORMS = ['HTMLInputElement', 'HTMLButtonElement', 'HTMLSelectElement', 'HTMLTextAreaElement', 'HTMLOutputElement', 'HTMLFieldSetElement', 'HTMLObjectElement'];
    const LISTED = ['HTMLInputElement', 'HTMLButtonElement', 'HTMLSelectElement', 'HTMLTextAreaElement', 'HTMLOutputElement', 'HTMLFieldSetElement', 'HTMLObjectElement', 'HTMLLabelElement', 'HTMLLegendElement', 'HTMLOptionElement'];
    const LINK = ['HTMLAnchorElement', 'HTMLAreaElement'];
    const URLPARTS = ['hash', 'host', 'hostname', 'origin', 'password', 'pathname', 'port', 'protocol', 'search', 'username', 'toString'];
    const MEDIA = ['HTMLMediaElement'];
    const ALIGN = ['HTMLDivElement', 'HTMLParagraphElement', 'HTMLHeadingElement', 'HTMLImageElement', 'HTMLTableElement', 'HTMLTableRowElement', 'HTMLTableCellElement', 'HTMLTableSectionElement', 'HTMLTableColElement', 'HTMLTableCaptionElement', 'HTMLHRElement', 'HTMLLegendElement', 'HTMLIFrameElement', 'HTMLEmbedElement', 'HTMLObjectElement', 'HTMLInputElement'];
    const map = {
      abbr: ['HTMLTableCellElement'], headers: ['HTMLTableCellElement'], scope: ['HTMLTableCellElement'], cellIndex: ['HTMLTableCellElement'], colSpan: ['HTMLTableCellElement'], rowSpan: ['HTMLTableCellElement'],
      cells: ['HTMLTableRowElement'], rowIndex: ['HTMLTableRowElement'], sectionRowIndex: ['HTMLTableRowElement'], insertCell: ['HTMLTableRowElement'], deleteCell: ['HTMLTableRowElement'],
      tBodies: ['HTMLTableElement'], caption: ['HTMLTableElement'], deleteRow: ['HTMLTableElement', 'HTMLTableSectionElement'], insertRow: ['HTMLTableElement', 'HTMLTableSectionElement'],
      rows: ['HTMLTableElement', 'HTMLTableSectionElement', 'HTMLTextAreaElement'], cols: ['HTMLTextAreaElement'], wrap: ['HTMLTextAreaElement'],
      bgColor: ['HTMLBodyElement', 'HTMLTableElement', 'HTMLTableRowElement', 'HTMLTableCellElement'], vAlign: ['HTMLTableCellElement', 'HTMLTableRowElement', 'HTMLTableSectionElement', 'HTMLTableColElement'], span: ['HTMLTableColElement'],
      align: ALIGN, color: ['HTMLFontElement'], face: ['HTMLFontElement'],
      accept: ['HTMLInputElement'], indeterminate: ['HTMLInputElement'], files: ['HTMLInputElement'], valueAsNumber: ['HTMLInputElement'], stepUp: ['HTMLInputElement'], stepDown: ['HTMLInputElement'],
      checked: ['HTMLInputElement'], defaultChecked: ['HTMLInputElement'], pattern: ['HTMLInputElement'], step: ['HTMLInputElement'],
      max: ['HTMLInputElement', 'HTMLMeterElement', 'HTMLProgressElement'], min: ['HTMLInputElement', 'HTMLMeterElement'],
      maxLength: ['HTMLInputElement', 'HTMLTextAreaElement'], minLength: ['HTMLInputElement', 'HTMLTextAreaElement'], placeholder: ['HTMLInputElement', 'HTMLTextAreaElement'],
      readOnly: ['HTMLInputElement', 'HTMLTextAreaElement'], required: ['HTMLInputElement', 'HTMLSelectElement', 'HTMLTextAreaElement'], multiple: ['HTMLInputElement', 'HTMLSelectElement'],
      size: ['HTMLInputElement', 'HTMLSelectElement', 'HTMLFontElement'], select: ['HTMLInputElement', 'HTMLTextAreaElement'],
      selectionStart: ['HTMLInputElement', 'HTMLTextAreaElement'], selectionEnd: ['HTMLInputElement', 'HTMLTextAreaElement'], setSelectionRange: ['HTMLInputElement', 'HTMLTextAreaElement'],
      defaultValue: ['HTMLInputElement', 'HTMLTextAreaElement', 'HTMLOutputElement'],
      autocomplete: ['HTMLInputElement', 'HTMLFormElement', 'HTMLSelectElement', 'HTMLTextAreaElement'],
      formAction: ['HTMLInputElement', 'HTMLButtonElement'], formNoValidate: ['HTMLInputElement', 'HTMLButtonElement'],
      checkValidity: FORMS.concat(['HTMLFormElement']), reportValidity: FORMS.concat(['HTMLFormElement']), setCustomValidity: FORMS, validity: FORMS, validationMessage: FORMS, willValidate: FORMS,
      labels: ['HTMLInputElement', 'HTMLButtonElement', 'HTMLSelectElement', 'HTMLTextAreaElement', 'HTMLOutputElement', 'HTMLMeterElement', 'HTMLProgressElement'],
      form: LISTED, disabled: ['HTMLInputElement', 'HTMLButtonElement', 'HTMLSelectElement', 'HTMLTextAreaElement', 'HTMLOptionElement', 'HTMLOptGroupElement', 'HTMLFieldSetElement', 'HTMLLinkElement', 'HTMLStyleElement'],
      value: ['HTMLInputElement', 'HTMLButtonElement', 'HTMLSelectElement', 'HTMLTextAreaElement', 'HTMLOptionElement', 'HTMLLIElement', 'HTMLMeterElement', 'HTMLProgressElement', 'HTMLOutputElement', 'HTMLDataElement', 'HTMLParamElement'],
      options: ['HTMLSelectElement'], selectedIndex: ['HTMLSelectElement'], selectedOptions: ['HTMLSelectElement'], length: ['HTMLSelectElement', 'HTMLFormElement'],
      selected: ['HTMLOptionElement'], defaultSelected: ['HTMLOptionElement'], index: ['HTMLOptionElement'], label: ['HTMLOptionElement', 'HTMLOptGroupElement', 'HTMLTrackElement'],
      text: ['HTMLAnchorElement', 'HTMLScriptElement', 'HTMLOptionElement', 'HTMLTitleElement', 'HTMLBodyElement'],
      action: ['HTMLFormElement'], enctype: ['HTMLFormElement'], noValidate: ['HTMLFormElement'], requestSubmit: ['HTMLFormElement'], reset: ['HTMLFormElement'], submit: ['HTMLFormElement'],
      elements: ['HTMLFormElement', 'HTMLFieldSetElement'],
      htmlFor: ['HTMLLabelElement', 'HTMLOutputElement', 'HTMLScriptElement'],
      alt: ['HTMLImageElement', 'HTMLAreaElement', 'HTMLInputElement'], complete: ['HTMLImageElement'], naturalWidth: ['HTMLImageElement'], naturalHeight: ['HTMLImageElement'],
      isMap: ['HTMLImageElement'], useMap: ['HTMLImageElement', 'HTMLInputElement', 'HTMLObjectElement'], longDesc: ['HTMLImageElement', 'HTMLIFrameElement'],
      srcset: ['HTMLImageElement', 'HTMLSourceElement'], sizes: ['HTMLImageElement', 'HTMLSourceElement', 'HTMLLinkElement'], decoding: ['HTMLImageElement'],
      loading: ['HTMLImageElement', 'HTMLIFrameElement'], currentSrc: ['HTMLImageElement', 'HTMLMediaElement'],
      crossOrigin: ['HTMLImageElement', 'HTMLScriptElement', 'HTMLLinkElement', 'HTMLMediaElement'],
      referrerPolicy: ['HTMLAnchorElement', 'HTMLAreaElement', 'HTMLImageElement', 'HTMLIFrameElement', 'HTMLLinkElement', 'HTMLScriptElement'],
      fetchPriority: ['HTMLImageElement', 'HTMLLinkElement', 'HTMLScriptElement'],
      width: ['HTMLImageElement', 'HTMLCanvasElement', 'HTMLVideoElement', 'HTMLIFrameElement', 'HTMLEmbedElement', 'HTMLObjectElement', 'HTMLInputElement', 'HTMLSourceElement', 'HTMLTableElement', 'HTMLTableCellElement', 'HTMLHRElement', 'HTMLPreElement'],
      height: ['HTMLImageElement', 'HTMLCanvasElement', 'HTMLVideoElement', 'HTMLIFrameElement', 'HTMLEmbedElement', 'HTMLObjectElement', 'HTMLInputElement', 'HTMLSourceElement', 'HTMLTableCellElement'],
      getContext: ['HTMLCanvasElement'], toBlob: ['HTMLCanvasElement'], toDataURL: ['HTMLCanvasElement'],
      src: ['HTMLImageElement', 'HTMLScriptElement', 'HTMLIFrameElement', 'HTMLEmbedElement', 'HTMLInputElement', 'HTMLSourceElement', 'HTMLTrackElement', 'HTMLMediaElement', 'HTMLFrameElement'],
      contentDocument: ['HTMLIFrameElement', 'HTMLObjectElement', 'HTMLFrameElement'], contentWindow: ['HTMLIFrameElement', 'HTMLObjectElement', 'HTMLFrameElement'],
      async: ['HTMLScriptElement'], defer: ['HTMLScriptElement'], noModule: ['HTMLScriptElement'], charset: ['HTMLScriptElement', 'HTMLAnchorElement', 'HTMLLinkElement'],
      integrity: ['HTMLScriptElement', 'HTMLLinkElement'],
      type: ['HTMLInputElement', 'HTMLButtonElement', 'HTMLSelectElement', 'HTMLTextAreaElement', 'HTMLOListElement', 'HTMLUListElement', 'HTMLLIElement', 'HTMLLinkElement', 'HTMLScriptElement', 'HTMLStyleElement', 'HTMLSourceElement', 'HTMLEmbedElement', 'HTMLObjectElement', 'HTMLAnchorElement', 'HTMLOutputElement', 'HTMLFieldSetElement', 'HTMLMenuElement'],
      media: ['HTMLLinkElement', 'HTMLStyleElement', 'HTMLSourceElement', 'HTMLMetaElement'], sheet: ['HTMLLinkElement', 'HTMLStyleElement'],
      href: ['HTMLAnchorElement', 'HTMLAreaElement', 'HTMLLinkElement', 'HTMLBaseElement'], hreflang: ['HTMLAnchorElement', 'HTMLLinkElement'],
      rel: ['HTMLAnchorElement', 'HTMLAreaElement', 'HTMLLinkElement', 'HTMLFormElement'], target: ['HTMLAnchorElement', 'HTMLAreaElement', 'HTMLFormElement', 'HTMLBaseElement'],
      download: LINK, coords: LINK, shape: LINK,
      content: ['HTMLMetaElement', 'HTMLTemplateElement'], httpEquiv: ['HTMLMetaElement'],
      name: ['HTMLAnchorElement', 'HTMLButtonElement', 'HTMLEmbedElement', 'HTMLFieldSetElement', 'HTMLFormElement', 'HTMLIFrameElement', 'HTMLImageElement', 'HTMLInputElement', 'HTMLMapElement', 'HTMLMetaElement', 'HTMLObjectElement', 'HTMLOutputElement', 'HTMLParamElement', 'HTMLSelectElement', 'HTMLSlotElement', 'HTMLTextAreaElement', 'HTMLFrameElement'],
      cite: ['HTMLQuoteElement', 'HTMLModElement'], open: ['HTMLDetailsElement', 'HTMLDialogElement'], close: ['HTMLDialogElement'], show: ['HTMLDialogElement'], showModal: ['HTMLDialogElement'],
      reversed: ['HTMLOListElement'], start: ['HTMLOListElement'], default: ['HTMLTrackElement'], poster: ['HTMLVideoElement'], playsInline: ['HTMLVideoElement'],
      autoplay: MEDIA, controls: MEDIA, loop: MEDIA, muted: MEDIA, canPlayType: MEDIA, play: MEDIA, pause: MEDIA, load: MEDIA,
    };
    for (const p of URLPARTS) map[p] = LINK;
    for (const [prop, ifaces] of Object.entries(map)) {
      const d = Object.getOwnPropertyDescriptor(HE, prop);
      if (!d) continue;
      for (const name of ifaces) {
        const C = G[name];
        if (C && C.prototype && !Object.prototype.hasOwnProperty.call(C.prototype, prop)) Object.defineProperty(C.prototype, prop, d);
      }
      delete HE[prop];
    }
    // attributes every element has
    for (const prop of ['id', 'className', 'slot', 'role', 'ariaLabel', 'ariaHidden', 'ariaExpanded']) {
      const d = Object.getOwnPropertyDescriptor(HE, prop);
      if (!d) continue;
      if (!Object.prototype.hasOwnProperty.call(EL, prop)) Object.defineProperty(EL, prop, d);
      delete HE[prop];
    }
  }

  // ---- constraint validation (HTML "the constraint validation API") ----------------------
  {
    const custom = new WeakMap();
    const TEXT = ['text', 'search', 'url', 'tel', 'email', 'password'];
    const READONLY = TEXT.concat(['date', 'month', 'week', 'time', 'datetime-local', 'number']);
    const REQUIRED = READONLY.concat(['checkbox', 'radio', 'file']);
    const EMAIL = /^[a-zA-Z0-9.!#$%&'*+\/=?^_`{|}~-]+@[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?(?:\.[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?)*$/;
    const disabledByFieldset = (el) => {
      for (let p = el.parentElement; p; p = p.parentElement) {
        if (p.localName === 'fieldset' && p.hasAttribute('disabled')) {
          const legend = Array.prototype.find.call(p.children, (c) => c.localName === 'legend');
          if (!(legend && legend.contains(el))) return true;
        }
      }
      return false;
    };
    const disabled = (el) => el.hasAttribute('disabled') || disabledByFieldset(el);
    const barred = (el) => {
      const tag = el.localName;
      if (tag === 'output' || tag === 'fieldset' || tag === 'object') return true;
      if (tag === 'input' && ['hidden', 'reset', 'button'].includes(el.type)) return true;
      if (tag === 'button' && el.type !== 'submit') return true;
      if (disabled(el)) return true;
      if (tag === 'textarea' && el.hasAttribute('readonly')) return true;
      if (tag === 'input' && el.hasAttribute('readonly') && READONLY.includes(el.type)) return true;
      for (let p = el.parentElement; p; p = p.parentElement) if (p.localName === 'datalist') return true;
      return false;
    };
    const mutable = (el) => !disabled(el) && !el.hasAttribute('readonly');
    // the input value as a number in the type's units (ms for dates and times, months for month)
    const toNumber = (type, v) => {
      if (v === '' || v == null) return NaN;
      switch (type) {
        case 'number': case 'range': return /^-?(\d+|\d*\.\d+)([eE][-+]?\d+)?$/.test(v) ? Number(v) : NaN;
        case 'date': { const m = /^(\d{4,})-(\d\d)-(\d\d)$/.exec(v); return m ? Date.UTC(+m[1], +m[2] - 1, +m[3]) : NaN; }
        case 'month': { const m = /^(\d{4,})-(\d\d)$/.exec(v); return m ? (+m[1] - 1970) * 12 + (+m[2] - 1) : NaN; }
        case 'week': {
          const m = /^(\d{4,})-W(\d\d)$/.exec(v); if (!m) return NaN;
          const jan4 = Date.UTC(+m[1], 0, 4), dow = (new Date(jan4).getUTCDay() + 6) % 7;
          return jan4 - dow * 86400000 + (+m[2] - 1) * 604800000;
        }
        case 'time': { const m = /^(\d\d):(\d\d)(?::(\d\d)(?:\.(\d{1,3}))?)?$/.exec(v); return m ? ((+m[1] * 60 + +m[2]) * 60 + +(m[3] || 0)) * 1000 + +((m[4] || '0') + '00').slice(0, 3) : NaN; }
        case 'datetime-local': {
          const m = /^(\d{4,})-(\d\d)-(\d\d)[T ](\d\d):(\d\d)(?::(\d\d)(?:\.(\d{1,3}))?)?$/.exec(v);
          return m ? Date.UTC(+m[1], +m[2] - 1, +m[3], +m[4], +m[5], +(m[6] || 0), +((m[7] || '0') + '00').slice(0, 3)) : NaN;
        }
      }
      return NaN;
    };
    // `v`-mode character classes reserve ( ) { } / | as syntax characters
    const vClassOk = (p) => {
      let depth = 0;
      for (let i = 0; i < p.length; i++) {
        const c = p[i];
        if (c === '\\') { i++; continue; }
        if (c === '[') { depth++; continue; }
        if (c === ']' && depth) { depth--; continue; }
        if (depth && '(){}/|'.includes(c)) return false;
      }
      return true;
    };
    const STEP = { number: [1, 1], range: [1, 1], date: [1, 86400000], month: [1, 1], week: [1, 604800000], time: [60, 1000], 'datetime-local': [60, 1000] };
    const flags = (el) => {
      const f = { valueMissing: false, typeMismatch: false, patternMismatch: false, tooLong: false, tooShort: false, rangeUnderflow: false, rangeOverflow: false, stepMismatch: false, badInput: false, customError: !!custom.get(el) };
      const tag = el.localName;
      if (tag === 'input') {
        const t = el.type, v = el.value;
        if (el.hasAttribute('required') && REQUIRED.includes(t) && mutable(el)) {
          if (t === 'checkbox') f.valueMissing = !el.checked;
          else if (t === 'radio') {
            const root = el.getRootNode();
            const group = el.name ? Array.prototype.filter.call(root.querySelectorAll ? root.querySelectorAll('input') : [], (e) => e.type === 'radio' && e.name === el.name && e.form === el.form) : [el];
            f.valueMissing = !group.some((e) => e.checked);
          } else if (t === 'file') f.valueMissing = true;
          else f.valueMissing = v === '';
        }
        if (v !== '') {
          const list = t === 'email' && el.hasAttribute('multiple') ? v.split(',') : [v];
          if (t === 'email') f.typeMismatch = !list.every((x) => EMAIL.test(x));
          if (t === 'url') { try { new URL(v); } catch (e) { f.typeMismatch = true; } }
          if (TEXT.includes(t) && el.hasAttribute('pattern')) {
            let re = null;
            const pat = el.getAttribute('pattern');
            try { new RegExp(pat, 'v'); re = vClassOk(pat) ? new RegExp('^(?:' + pat + ')$', 'v') : null; } catch (e) { re = null; }
            if (re) f.patternMismatch = !list.every((x) => re.test(x));
          }
          if (STEP[t]) {
            const n = toNumber(t, v);
            if (!Number.isNaN(n)) {
              const min = toNumber(t, el.getAttribute('min')), max = toNumber(t, el.getAttribute('max'));
              if (t === 'time' && !Number.isNaN(min) && !Number.isNaN(max) && min > max) {
                if (n < min && n > max) { f.rangeUnderflow = true; f.rangeOverflow = true; }
              } else {
                if (!Number.isNaN(min) && n < min) f.rangeUnderflow = true;
                if (!Number.isNaN(max) && n > max) f.rangeOverflow = true;
              }
              const sa = el.getAttribute('step');
              if (!(sa && sa.trim().toLowerCase() === 'any')) {
                let step = sa != null && /^(\d+|\d*\.\d+)([eE][-+]?\d+)?$/.test(sa.trim()) && Number(sa) > 0 ? Number(sa) : STEP[t][0];
                step *= STEP[t][1];
                if ((t === 'month' || t === 'date' || t === 'week') && step % STEP[t][1] === 0) {} 
                let base = !Number.isNaN(min) ? min : toNumber(t, el.getAttribute('value'));
                if (Number.isNaN(base)) base = t === 'week' ? -259200000 : 0;
                const q = (n - base) / step;
                if (Math.abs(q - Math.round(q)) > 1e-9 * Math.max(1, Math.abs(q))) f.stepMismatch = true;
              }
            }
          }
        }
      } else if (tag === 'textarea') {
        if (el.hasAttribute('required') && mutable(el) && el.value === '') f.valueMissing = true;
      } else if (tag === 'select') {
        if (el.hasAttribute('required')) {
          const sel = Array.prototype.filter.call(el.options, (o) => o.selected);
          if (!sel.length) f.valueMissing = true;
          else if (!el.multiple && (el.size || 1) <= 1 && sel.length === 1 && sel[0] === el.options[0] && sel[0].value === '' && sel[0].parentElement === el) f.valueMissing = true;
        }
      }
      f.valid = !Object.keys(f).some((k) => f[k]);
      return f;
    };
    class ValidityState {}
    for (const k of ['valueMissing', 'typeMismatch', 'patternMismatch', 'tooLong', 'tooShort', 'rangeUnderflow', 'rangeOverflow', 'stepMismatch', 'badInput', 'customError', 'valid']) {
      Object.defineProperty(ValidityState.prototype, k, { get() { return flags(this._el)[k]; }, configurable: true, enumerable: true });
    }
    expose('ValidityState', ValidityState);
    const states = new WeakMap();
    const fireInvalid = (el) => el.dispatchEvent(new Event('invalid', { cancelable: true }));
    const check = (el) => {
      if (barred(el)) return true;
      if (flags(el).valid) return true;
      fireInvalid(el);
      return false;
    };
    const api = {
      validity: { get() { let s = states.get(this); if (!s) { s = Object.create(ValidityState.prototype); Object.defineProperty(s, '_el', { value: this }); states.set(this, s); } return s; } },
      willValidate: { get() { return !barred(this); } },
      validationMessage: {
        get() {
          if (barred(this)) return '';
          const c = custom.get(this);
          if (c) return c;
          const f = flags(this);
          if (f.valid) return '';
          if (f.valueMissing) return 'Please fill out this field.';
          if (f.typeMismatch) return 'Please enter a valid value.';
          if (f.patternMismatch) return 'Please match the requested format.';
          if (f.rangeUnderflow) return 'Value must be greater than or equal to ' + this.getAttribute('min') + '.';
          if (f.rangeOverflow) return 'Value must be less than or equal to ' + this.getAttribute('max') + '.';
          return 'Please enter a valid value.';
        },
      },
      checkValidity: { value() { return check(this); } },
      reportValidity: { value() { return check(this); } },
      setCustomValidity: { value(m) { if (arguments.length < 1) throw new TypeError("Failed to execute 'setCustomValidity': 1 argument required"); custom.set(this, String(m)); } },
    };
    for (const name of ['HTMLInputElement', 'HTMLButtonElement', 'HTMLSelectElement', 'HTMLTextAreaElement', 'HTMLOutputElement', 'HTMLFieldSetElement', 'HTMLObjectElement']) {
      const C = G[name];
      if (!C || !C.prototype) continue;
      for (const [k, d] of Object.entries(api)) Object.defineProperty(C.prototype, k, Object.assign({ configurable: true, enumerable: true }, d.value ? { writable: true } : {}, d));
    }
    const formCheck = function () {
      let ok = true;
      for (const el of Array.from(this.elements || [])) {
        if (typeof el.checkValidity !== 'function' || barred(el)) continue;
        if (!flags(el).valid) { ok = false; fireInvalid(el); }
      }
      return ok;
    };
    if (G.HTMLFormElement) {
      Object.defineProperty(G.HTMLFormElement.prototype, 'checkValidity', { value: formCheck, writable: true, configurable: true });
      Object.defineProperty(G.HTMLFormElement.prototype, 'reportValidity', { value: formCheck, writable: true, configurable: true });
    }
  }

  // element.attributes is a live NamedNodeMap: length and indices follow the current attributes
  // (React empties it with `while (attrs.length) el.removeAttributeNode(attrs[0])`)
  {
    const maps = new WeakMap();
    const NNM = G.NamedNodeMap || function NamedNodeMap() { throw new TypeError('Illegal constructor'); };
    const proto = NNM.prototype;
    const names = (el) => el.getAttributeNames();
    Object.assign(proto, {
      item(i) { const n = names(this._el)[i >>> 0]; return n === undefined ? null : this._el.getAttributeNode(n); },
      getNamedItem(n) { return this._el.getAttributeNode(String(n)); },
      getNamedItemNS(ns, n) { return this._el.getAttributeNode(String(n)); },
      setNamedItem(a) { return this._el.setAttributeNode(a); },
      setNamedItemNS(a) { return this._el.setAttributeNode(a); },
      removeNamedItem(n) {
        const a = this._el.getAttributeNode(String(n));
        if (!a) throw new DOMException("Failed to execute 'removeNamedItem': no item named '" + n + "'", 'NotFoundError');
        this._el.removeAttribute(String(n));
        return a;
      },
      removeNamedItemNS(ns, n) { return this.removeNamedItem(n); },
      *[Symbol.iterator]() { for (const n of names(this._el)) yield this._el.getAttributeNode(n); },
    });
    Object.defineProperty(proto, 'length', { configurable: true, get() { return names(this._el).length; } });
    Object.defineProperty(proto, Symbol.toStringTag, { configurable: true, value: 'NamedNodeMap' });
    const handler = {
      get(t, k, r) {
        if (typeof k === 'string') {
          if (/^\d+$/.test(k)) return t.item(+k);
          if (!(k in t) && t._el.hasAttribute(k)) return t._el.getAttributeNode(k);
        }
        const v = Reflect.get(t, k, t);
        return v;
      },
      has(t, k) { return typeof k === 'string' && (/^\d+$/.test(k) ? +k < names(t._el).length : k in t || t._el.hasAttribute(k)); },
      ownKeys(t) { return names(t._el).map((_, i) => String(i)); },
      getOwnPropertyDescriptor(t, k) {
        if (typeof k === 'string' && /^\d+$/.test(k) && +k < names(t._el).length) return { value: t.item(+k), enumerable: true, configurable: true, writable: false };
        return undefined;
      },
    };
    Object.defineProperty(Element.prototype, 'attributes', {
      configurable: true, enumerable: true,
      get() {
        let m = maps.get(this);
        if (!m) { const t = Object.create(proto); Object.defineProperty(t, '_el', { value: this }); m = new Proxy(t, handler); maps.set(this, m); }
        return m;
      },
    });
  }

  // Annex B String.prototype HTML methods ("x".bold() === "<b>x</b>")
  {
    const SP = String.prototype;
    const html = (tag, attr) => function (v) {
      if (this === undefined || this === null) throw new TypeError('String.prototype method called on null or undefined');
      const a = attr ? ' ' + attr + '="' + String(v).replace(/"/g, '&quot;') + '"' : '';
      return '<' + tag + a + '>' + String(this) + '</' + tag + '>';
    };
    const list = { anchor: ['a', 'name'], big: ['big'], blink: ['blink'], bold: ['b'], fixed: ['tt'], fontcolor: ['font', 'color'], fontsize: ['font', 'size'], italics: ['i'], link: ['a', 'href'], small: ['small'], strike: ['strike'], sub: ['sub'], sup: ['sup'] };
    for (const [name, [tag, attr]] of Object.entries(list)) if (!SP[name]) hide(SP, name, { [name]: html(tag, attr) }[name]);
  }
  // ---- assorted platform interfaces scripts test for or construct -------------------------
  if (G.CSSStyleDeclaration) {
    const P = CSSStyleDeclaration.prototype;
    Object.defineProperty(P, Symbol.toStringTag, { value: 'CSSStyleDeclaration', configurable: true });
    for (const m of ['getPropertyValue', 'getPropertyPriority', 'setProperty', 'removeProperty', 'item']) {
      if (!P[m]) hide(P, m, { [m](...a) { const f = this[m]; return f && f !== P[m] ? f.apply(this, a) : ''; } }[m]);
    }
  }
  if (G.HTMLScriptElement && !HTMLScriptElement.supports) HTMLScriptElement.supports = (t) => ['classic', 'module', 'importmap'].includes(String(t));
  class DOMRectReadOnly {
    constructor(x = 0, y = 0, width = 0, height = 0) { this._x = +x; this._y = +y; this._w = +width; this._h = +height; }
    get x() { return this._x; } get y() { return this._y; } get width() { return this._w; } get height() { return this._h; }
    get top() { return Math.min(this._y, this._y + this._h); } get bottom() { return Math.max(this._y, this._y + this._h); }
    get left() { return Math.min(this._x, this._x + this._w); } get right() { return Math.max(this._x, this._x + this._w); }
    toJSON() { const { x, y, width, height, top, right, bottom, left } = this; return { x, y, width, height, top, right, bottom, left }; }
    static fromRect(r = {}) { return new this(r.x, r.y, r.width, r.height); }
  }
  class DOMRect extends DOMRectReadOnly {
    set x(v) { this._x = +v; } set y(v) { this._y = +v; } set width(v) { this._w = +v; } set height(v) { this._h = +v; }
    get x() { return this._x; } get y() { return this._y; } get width() { return this._w; } get height() { return this._h; }
  }
  expose('DOMRectReadOnly', DOMRectReadOnly);
  expose('DOMRect', DOMRect);
  class DOMPointReadOnly { constructor(x = 0, y = 0, z = 0, w = 1) { this.x = +x; this.y = +y; this.z = +z; this.w = +w; } static fromPoint(p = {}) { return new this(p.x, p.y, p.z, p.w); } toJSON() { return { x: this.x, y: this.y, z: this.z, w: this.w }; } }
  if (!G.DOMPoint) expose('DOMPoint', class DOMPoint extends DOMPointReadOnly {});
  expose('DOMPointReadOnly', DOMPointReadOnly);
  class DOMStringMap {}
  expose('DOMStringMap', DOMStringMap);
  hide(G, '__DOMStringMapProto', DOMStringMap.prototype);
  expose('FileList', class FileList { constructor() { this.length = 0; } item() { return null; } });
  class MediaQueryList extends EventTarget {}
  expose('MediaQueryList', MediaQueryList);
  hide(G, '__MediaQueryListProto', MediaQueryList.prototype);
  class PerformanceEntry { toJSON() { return { name: this.name, entryType: this.entryType, startTime: this.startTime, duration: this.duration }; } }
  expose('PerformanceEntry', PerformanceEntry);
  expose('PerformanceMark', class PerformanceMark extends PerformanceEntry { constructor(name, opts = {}) { super(); this.name = String(name); this.entryType = 'mark'; this.startTime = opts.startTime ?? performance.now(); this.duration = 0; this.detail = opts.detail ?? null; } });
  expose('PerformanceMeasure', class PerformanceMeasure extends PerformanceEntry {});
  expose('PerformanceResourceTiming', class PerformanceResourceTiming extends PerformanceEntry {});
  expose('PerformanceNavigationTiming', class PerformanceNavigationTiming extends PerformanceEntry {});
  class VisualViewport extends EventTarget {
    get width() { return innerWidth; } get height() { return innerHeight; } get scale() { return 1; }
    get offsetLeft() { return 0; } get offsetTop() { return 0; } get pageLeft() { return scrollX; } get pageTop() { return scrollY; }
  }
  expose('VisualViewport', VisualViewport);
  if (!G.visualViewport) hide(G, 'visualViewport', new VisualViewport());
  class ImageData {
    constructor(a, b, c) {
      if (typeof a === 'number') { this.width = a; this.height = b; this.data = new Uint8ClampedArray(a * b * 4); }
      else { this.data = a; this.width = b; this.height = c ?? (a.length / 4 / b); }
      this.colorSpace = 'srgb';
    }
  }
  expose('ImageData', ImageData);
  for (const n of ['CanvasRenderingContext2D', 'OffscreenCanvasRenderingContext2D', 'WebGLRenderingContext', 'WebGL2RenderingContext', 'ImageBitmap', 'CanvasGradient', 'CanvasPattern', 'TextMetrics']) {
    if (!G[n]) expose(n, { [n]: class { constructor() { throw new TypeError('Illegal constructor'); } } }[n]);
  }
  if (!G.Path2D) expose('Path2D', class Path2D { addPath() {} closePath() {} moveTo() {} lineTo() {} bezierCurveTo() {} quadraticCurveTo() {} arc() {} arcTo() {} ellipse() {} rect() {} roundRect() {} });
  if (!G.createImageBitmap) hide(G, 'createImageBitmap', () => Promise.reject(new DOMException('Not supported', 'InvalidStateError')));
  // Font loading API: faces added from scripts are remembered; loading resolves immediately
  class FontFace {
    constructor(family, source, desc = {}) {
      this.family = String(family); this.style = desc.style || 'normal'; this.weight = String(desc.weight || 'normal');
      this.stretch = desc.stretch || 'normal'; this.unicodeRange = desc.unicodeRange || 'U+0-10FFFF'; this.display = desc.display || 'auto';
      this.status = 'unloaded'; this._src = source; this.loaded = Promise.resolve(this);
    }
    load() { this.status = 'loaded'; return Promise.resolve(this); }
  }
  expose('FontFace', FontFace);
  class FontFaceSet extends EventTarget {
    constructor() { super(); this._s = new Set(); this.status = 'loaded'; this.ready = Promise.resolve(this); this.onloading = null; this.onloadingdone = null; this.onloadingerror = null; }
    get size() { return this._s.size; }
    add(f) { this._s.add(f); return this; } delete(f) { return this._s.delete(f); } clear() { this._s.clear(); } has(f) { return this._s.has(f); }
    forEach(cb, t) { this._s.forEach((v) => cb.call(t, v, v, this)); }
    values() { return this._s.values(); } keys() { return this._s.values(); } entries() { return Array.from(this._s, (v) => [v, v]).values(); } [Symbol.iterator]() { return this._s.values(); }
    load() { return Promise.resolve(Array.from(this._s)); } check() { return true; }
  }
  expose('FontFaceSet', FontFaceSet);
  {
    const fonts = new FontFaceSet();
    Object.defineProperty(Document.prototype, 'fonts', { configurable: true, get() { return fonts; } });
  }
  // Trusted Types: policies pass strings through (sinks accept plain strings here)
  if (!G.trustedTypes) {
    class TrustedHTML { constructor(s) { this._s = s; } toString() { return this._s; } toJSON() { return this._s; } }
    class TrustedScript extends TrustedHTML {}
    class TrustedScriptURL extends TrustedHTML {}
    // policies return Trusted* objects; sinks (innerHTML, src, ...) stringify them
    const make = (C, rule, s, a) => {
      if (!rule) throw new TypeError('Policy does not implement this method');
      return new C(String(rule(String(s), ...a)));
    };
    class TrustedTypePolicy {
      constructor(name, rules) { this.name = name; this._r = rules || {}; }
      createHTML(s, ...a) { return make(TrustedHTML, this._r.createHTML, s, a); }
      createScript(s, ...a) { return make(TrustedScript, this._r.createScript, s, a); }
      createScriptURL(s, ...a) { return make(TrustedScriptURL, this._r.createScriptURL, s, a); }
    }
    const policy = (name, rules) => new TrustedTypePolicy(name, rules);
    class TrustedTypePolicyFactory {
      createPolicy(name, rules) { return policy(name, rules); }
      isHTML(v) { return v instanceof TrustedHTML; } isScript(v) { return v instanceof TrustedScript; } isScriptURL(v) { return v instanceof TrustedScriptURL; }
      getAttributeType() { return null; } getPropertyType() { return null; }
      get emptyHTML() { return new TrustedHTML(''); } get emptyScript() { return new TrustedScript(''); } get defaultPolicy() { return null; }
    }
    expose('TrustedHTML', TrustedHTML); expose('TrustedScript', TrustedScript); expose('TrustedScriptURL', TrustedScriptURL);
    expose('TrustedTypePolicyFactory', TrustedTypePolicyFactory);
    expose('TrustedTypePolicy', TrustedTypePolicy);
    hide(G, 'trustedTypes', new TrustedTypePolicyFactory());
  }
  // Atomics over ordinary typed arrays (single-threaded: plain reads and writes)
  if (!G.Atomics) {
    const A = {
      load: (a, i) => a[i], store: (a, i, v) => (a[i] = v), add: (a, i, v) => { const o = a[i]; a[i] = o + v; return o; },
      sub: (a, i, v) => { const o = a[i]; a[i] = o - v; return o; }, and: (a, i, v) => { const o = a[i]; a[i] = o & v; return o; },
      or: (a, i, v) => { const o = a[i]; a[i] = o | v; return o; }, xor: (a, i, v) => { const o = a[i]; a[i] = o ^ v; return o; },
      exchange: (a, i, v) => { const o = a[i]; a[i] = v; return o; }, compareExchange: (a, i, e, v) => { const o = a[i]; if (o === e) a[i] = v; return o; },
      isLockFree: (n) => [1, 2, 4, 8].includes(n), wait: () => 'not-equal', waitAsync: () => ({ async: false, value: 'not-equal' }), notify: () => 0,
    };
    Object.defineProperty(A, Symbol.toStringTag, { value: 'Atomics' });
    hide(G, 'Atomics', A);
  }
  if (!G.CustomElementRegistry && G.customElements) { const R = function CustomElementRegistry() { throw new TypeError('Illegal constructor'); }; R.prototype = Object.getPrototypeOf(customElements); expose('CustomElementRegistry', R); }
  for (const n of ['NodeFilter', 'XPathResult']) {
    const o = G[n];
    if (o && typeof o !== 'function') { const F = { [n]: function () { throw new TypeError('Illegal constructor'); } }[n]; Object.assign(F, o); expose(n, F); }
  }

  // ---- Abort ---------------------------------------------------------------
  class AbortSignal extends EventTarget {
    constructor() { super(); this.aborted = false; this.reason = undefined; this.onabort = null; }
    throwIfAborted() { if (this.aborted) throw this.reason; }
    static abort(reason) { const s = new AbortSignal(); s.aborted = true; s.reason = reason === undefined ? new DOMException('This operation was aborted', 'AbortError') : reason; return s; }
    static timeout(ms) { const s = new AbortSignal(); setTimeout(() => s._abort(new DOMException('The operation timed out.', 'TimeoutError')), ms); return s; }
    static any(signals) { const s = new AbortSignal(); for (const x of signals) { if (x.aborted) { s._abort(x.reason); break; } x.addEventListener('abort', () => s._abort(x.reason)); } return s; }
    _abort(reason) {
      if (this.aborted) return;
      this.aborted = true; this.reason = reason === undefined ? new DOMException('This operation was aborted', 'AbortError') : reason;
      const ev = new Event('abort');
      this.dispatchEvent(ev);
    }
  }
  class AbortController {
    constructor() { this.signal = new AbortSignal(); }
    abort(reason) { this.signal._abort(reason); }
  }
  expose('AbortSignal', AbortSignal);
  expose('AbortController', AbortController);

  // ---- Intl ----------------------------------------------------------------
  const Intl = {};
  // BCP 47 tags: canonical case, the languages ICU ships, best-fit resolution, likely subtags
  const KNOWN_LANGS = new Set('af am ar as az be bg bn bs ca cs cy da de el en es et eu fa fi fil fr ga gl gu he hi hr hu hy id is it ja ka kk km kn ko ky lo lt lv mk ml mn mr ms my nb ne nl no or pa pl ps pt ro ru si sk sl sq sr sv sw ta te th tk tr uk ur uz vi zh zu yue haw jv su ceb ig yo ha so ti om rw mg ny sn st xh tg tt ug fo fy lb mt gd br co eo ia la sa sd ks ckb ku dz bo ii'.split(' '));
  const LIKELY = { en: 'Latn-US', ru: 'Cyrl-RU', uk: 'Cyrl-UA', be: 'Cyrl-BY', bg: 'Cyrl-BG', sr: 'Cyrl-RS', kk: 'Cyrl-KZ', zh: 'Hans-CN', ja: 'Jpan-JP', ko: 'Kore-KR', ar: 'Arab-EG', fa: 'Arab-IR', ur: 'Arab-PK', he: 'Hebr-IL', hi: 'Deva-IN', mr: 'Deva-IN', ne: 'Deva-NP', bn: 'Beng-BD', ta: 'Taml-IN', te: 'Telu-IN', th: 'Thai-TH', el: 'Grek-GR', ka: 'Geor-GE', hy: 'Armn-AM', de: 'Latn-DE', fr: 'Latn-FR', es: 'Latn-ES', pt: 'Latn-BR', it: 'Latn-IT', nl: 'Latn-NL', pl: 'Latn-PL', tr: 'Latn-TR', vi: 'Latn-VN', id: 'Latn-ID', ms: 'Latn-MY', sv: 'Latn-SE', da: 'Latn-DK', fi: 'Latn-FI', nb: 'Latn-NO', no: 'Latn-NO', cs: 'Latn-CZ', sk: 'Latn-SK', hu: 'Latn-HU', ro: 'Latn-RO', hr: 'Latn-HR', sl: 'Latn-SI', lt: 'Latn-LT', lv: 'Latn-LV', et: 'Latn-EE', ca: 'Latn-ES', fil: 'Latn-PH', sw: 'Latn-TZ', af: 'Latn-ZA', az: 'Latn-AZ', uz: 'Latn-UZ' };
  const canonTag = (tag) => {
    if (tag instanceof Object && tag.baseName !== undefined) tag = String(tag);
    if (typeof tag !== 'string' || !/^[A-Za-z]{2,8}([-_][A-Za-z0-9]{1,8})*$/.test(tag)) throw new RangeError('Incorrect locale information provided');
    const parts = tag.split(/[-_]/);
    const out = [parts[0].toLowerCase()];
    for (let i = 1; i < parts.length; i++) {
      const q = parts[i];
      if (q.length === 1) { out.push(...parts.slice(i).map((x) => x.toLowerCase())); break; }
      if (q.length === 4 && /^[A-Za-z]{4}$/.test(q) && i === 1) out.push(q[0].toUpperCase() + q.slice(1).toLowerCase());
      else if ((q.length === 2 && /^[A-Za-z]{2}$/.test(q)) || /^\d{3}$/.test(q)) out.push(q.toUpperCase());
      else out.push(q.toLowerCase());
    }
    return out.join('-');
  };
  const localeList = (l) => {
    if (l === undefined) return [];
    const arr = typeof l === 'string' || (l instanceof Object && l.baseName !== undefined) ? [l] : Array.from(l);
    return [...new Set(arr.map(canonTag))];
  };
  const supported = (tag) => KNOWN_LANGS.has(tag.split('-')[0]);
  const resolveLocale = (l) => localeList(l).find(supported) || (typeof navigator !== 'undefined' && navigator.language) || 'en-US';
  const supportedLocalesOf = (l) => localeList(l).filter(supported);
  Intl.NumberFormat = class NumberFormat {
    constructor(locale, opts) { this._o = opts || {}; this._l = locale; }
    format(n) { return Number(n).toLocaleString(this._l, this._o); }
    formatToParts(n) { return [{ type: 'literal', value: this.format(n) }]; }
    resolvedOptions() { return Object.assign({ locale: resolveLocale(this._l), numberingSystem: 'latn', style: 'decimal', minimumFractionDigits: 0, maximumFractionDigits: 3 }, this._o); }
    static supportedLocalesOf(l) { return supportedLocalesOf(l); }
  };
  Intl.DateTimeFormat = class DateTimeFormat {
    constructor(locale, opts) { this._o = opts; this._l = locale; }
    format(d) { d = d === undefined ? new Date() : new Date(d); const o = this._o; return (o && (o.hour || o.minute) && !(o.year || o.month || o.day || o.weekday)) ? d.toLocaleTimeString(this._l, o) : (o && (o.hour || o.minute)) ? d.toLocaleString(this._l, o) : d.toLocaleDateString(this._l, o); }
    formatToParts(d) { return [{ type: 'literal', value: this.format(d) }]; }
    resolvedOptions() {
      const o = this._o || {};
      const fields = ['weekday', 'era', 'year', 'month', 'day', 'dayPeriod', 'hour', 'minute', 'second', 'fractionalSecondDigits', 'dateStyle', 'timeStyle'];
      const defaults = fields.some((f) => o[f] !== undefined) ? {} : { year: 'numeric', month: 'numeric', day: 'numeric' };
      return Object.assign({ locale: resolveLocale(this._l), calendar: 'gregory', numberingSystem: 'latn', timeZone: 'UTC' }, defaults, o);
    }
    static supportedLocalesOf(l) { return supportedLocalesOf(l); }
  };
  Intl.Collator = class Collator {
    constructor(locale, opts) { this._o = opts || {}; this._l = locale; const self = this; this.compare = (a, b) => String(a).localeCompare(String(b), locale, self._o); }
    resolvedOptions() { return { locale: resolveLocale(this._l), usage: 'sort', sensitivity: 'variant', ignorePunctuation: false, collation: 'default', numeric: false, caseFirst: 'false' }; }
  };
  Intl.PluralRules = class PluralRules {
    constructor(l, o) { this._ord = o && o.type === 'ordinal'; this._l = l; }
    select(n) {
      if (this._ord) { const a = n % 10, b = n % 100; return a === 1 && b !== 11 ? 'one' : a === 2 && b !== 12 ? 'two' : a === 3 && b !== 13 ? 'few' : 'other'; }
      return n === 1 ? 'one' : 'other';
    }
    resolvedOptions() { return { locale: resolveLocale(this._l), type: this._ord ? 'ordinal' : 'cardinal', pluralCategories: this._ord ? ['few', 'one', 'two', 'other'] : ['one', 'other'] }; }
  };
  Intl.RelativeTimeFormat = class RelativeTimeFormat {
    constructor(l, o) { this._o = o || {}; }
    format(v, unit) {
      unit = String(unit).replace(/s$/, '');
      if (this._o.numeric === 'auto') { if (v === 0) return unit === 'day' ? 'today' : 'this ' + unit; if (v === 1 && unit === 'day') return 'tomorrow'; if (v === -1 && unit === 'day') return 'yesterday'; }
      const a = Math.abs(v); const u = a === 1 ? unit : unit + 's';
      return v < 0 || Object.is(v, -0) ? a + ' ' + u + ' ago' : 'in ' + a + ' ' + u;
    }
  };
  Intl.ListFormat = class ListFormat {
    constructor(l, o) { this._o = o || {}; }
    format(list) {
      const a = Array.from(list); const w = this._o.type === 'disjunction' ? 'or' : 'and';
      if (a.length <= 1) return a.join('');
      if (a.length === 2) return a[0] + ' ' + w + ' ' + a[1];
      return a.slice(0, -1).join(', ') + ', ' + w + ' ' + a[a.length - 1];
    }
  };
  Intl.Segmenter = class Segmenter {
    constructor(l, o) { this._g = (o && o.granularity) || 'grapheme'; }
    segment(s) {
      const g = this._g; const out = [];
      if (g === 'word') { let m; const re = /\w+|\W/g; while ((m = re.exec(s))) out.push({ segment: m[0], index: m.index, input: s, isWordLike: /\w/.test(m[0]) }); }
      else { let i = 0; for (const ch of s) { out.push({ segment: ch, index: i, input: s }); i += ch.length; } }
      return out;
    }
  };
  Intl.DisplayNames = class DisplayNames { constructor() {} of(c) { return c; } };
  Intl.getCanonicalLocales = (l) => localeList(l);
  Intl.supportedValuesOf = () => [];
  // the legacy Intl constructors may be called without `new`
  for (const k of ['NumberFormat', 'DateTimeFormat', 'Collator']) {
    const C = Intl[k];
    const W = { [k]: function (...args) { return new C(...args); } }[k];
    W.prototype = C.prototype;
    Object.defineProperty(C.prototype, 'constructor', { value: W, writable: true, configurable: true });
    for (const s of Object.getOwnPropertyNames(C)) if (!['length', 'name', 'prototype'].includes(s)) W[s] = C[s];
    if (!W.supportedLocalesOf) W.supportedLocalesOf = supportedLocalesOf;
    Intl[k] = W;
  }
  for (const k of ['PluralRules', 'RelativeTimeFormat', 'ListFormat', 'Segmenter', 'DisplayNames']) {
    if (Intl[k]) Intl[k].supportedLocalesOf = supportedLocalesOf;
  }
  if (!Intl.Locale) {
    Intl.Locale = class Locale {
      constructor(tag, opts = {}) {
        const parts = canonTag(String(tag).split('-u-')[0]).split('-');
        this.language = opts.language || parts[0] || 'en';
        this.script = opts.script || parts.find((p, i) => i > 0 && /^[A-Z][a-z]{3}$/.test(p)) || undefined;
        this.region = opts.region || parts.find((p, i) => i > 0 && (/^[A-Z]{2}$/.test(p) || /^\d{3}$/.test(p))) || undefined;
        this.baseName = [this.language, this.script, this.region].filter(Boolean).join('-');
        this.calendar = opts.calendar; this.numberingSystem = opts.numberingSystem; this.hourCycle = opts.hourCycle;
      }
      toString() { return this.baseName; }
      maximize() {
        const [sc, rg] = (LIKELY[this.language] || 'Latn-US').split('-');
        return new Locale(this.language, { script: this.script || sc, region: this.region || rg });
      }
      minimize() {
        const [sc, rg] = (LIKELY[this.language] || '').split('-');
        const script = this.script && this.script !== sc ? this.script : undefined;
        const region = this.region && this.region !== rg ? this.region : undefined;
        return new Locale(this.language, { script, region });
      }
      getWeekInfo() { return { firstDay: 1, weekend: [6, 7], minimalDays: 1 }; }
      getTextInfo() { return { direction: 'ltr' }; }
    };
  }
  expose('Intl', Intl);

  // ---- DOM helpers -----------------------------------------------------------
  class DOMParser {
    parseFromString(str, type) { return __parseDocument(String(str), String(type || 'text/html')); }
  }
  expose('DOMParser', DOMParser);
  class XMLSerializer { serializeToString(n) { return n.outerHTML !== undefined ? n.outerHTML : n.textContent; } }
  expose('XMLSerializer', XMLSerializer);
  expose('Image', function Image(w, h) { const i = document.createElement('img'); if (w !== undefined) i.setAttribute('width', w); if (h !== undefined) i.setAttribute('height', h); return i; });
  expose('Option', function Option(text, value, defaultSelected, selected) { const o = document.createElement('option'); if (text !== undefined) o.textContent = text; if (value !== undefined) o.setAttribute('value', value); if (defaultSelected || selected) o.setAttribute('selected', ''); return o; });
  expose('Audio', function Audio(src) { const a = document.createElement('audio'); if (src) a.setAttribute('src', src); return a; });

  const NodeFilter = { FILTER_ACCEPT: 1, FILTER_REJECT: 2, FILTER_SKIP: 3, SHOW_ALL: 0xFFFFFFFF, SHOW_ELEMENT: 1, SHOW_ATTRIBUTE: 2, SHOW_TEXT: 4, SHOW_CDATA_SECTION: 8, SHOW_COMMENT: 128, SHOW_DOCUMENT: 256, SHOW_DOCUMENT_TYPE: 512, SHOW_DOCUMENT_FRAGMENT: 1024 };
  expose('NodeFilter', NodeFilter);
  function* walk(root) { for (const c of Array.from(root.childNodes)) { yield c; yield* walk(c); } }
  // ---- TreeWalker / NodeIterator (live, per the DOM standard) -------------------------
  const FILTER_ACCEPT = 1, FILTER_REJECT = 2, FILTER_SKIP = 3;
  function acceptNode(w, n) {
    if (!(w.whatToShow & (1 << (n.nodeType - 1)))) return FILTER_SKIP;
    const f = w.filter;
    if (!f) return FILTER_ACCEPT;
    return typeof f === 'function' ? f(n) : f.acceptNode(n);
  }
  class TreeWalker {
    constructor(root, what, filter) { this.root = root; this.whatToShow = what === undefined ? 0xFFFFFFFF : what >>> 0; this.filter = filter || null; this.currentNode = root; }
    parentNode() {
      let n = this.currentNode;
      while (n && n !== this.root) { n = n.parentNode; if (n && acceptNode(this, n) === FILTER_ACCEPT) { this.currentNode = n; return n; } }
      return null;
    }
    _children(first) {
      let n = first ? this.currentNode.firstChild : this.currentNode.lastChild;
      while (n) {
        const r = acceptNode(this, n);
        if (r === FILTER_ACCEPT) { this.currentNode = n; return n; }
        if (r === FILTER_SKIP) { const c = first ? n.firstChild : n.lastChild; if (c) { n = c; continue; } }
        while (n) {
          const sib = first ? n.nextSibling : n.previousSibling;
          if (sib) { n = sib; break; }
          const parent = n.parentNode;
          if (!parent || parent === this.root || parent === this.currentNode) return null;
          n = parent;
        }
      }
      return null;
    }
    firstChild() { return this._children(true); }
    lastChild() { return this._children(false); }
    _siblings(next) {
      let node = this.currentNode;
      if (node === this.root) return null;
      for (;;) {
        let sib = next ? node.nextSibling : node.previousSibling;
        while (sib) {
          node = sib;
          const r = acceptNode(this, node);
          if (r === FILTER_ACCEPT) { this.currentNode = node; return node; }
          sib = next ? node.firstChild : node.lastChild;
          if (r === FILTER_REJECT || !sib) sib = next ? node.nextSibling : node.previousSibling;
        }
        node = node.parentNode;
        if (!node || node === this.root) return null;
        if (acceptNode(this, node) === FILTER_ACCEPT) return null;
      }
    }
    nextSibling() { return this._siblings(true); }
    previousSibling() { return this._siblings(false); }
    previousNode() {
      let node = this.currentNode;
      while (node !== this.root) {
        let sib = node.previousSibling;
        while (sib) {
          node = sib;
          let r = acceptNode(this, node);
          while (r !== FILTER_REJECT && node.lastChild) { node = node.lastChild; r = acceptNode(this, node); }
          if (r === FILTER_ACCEPT) { this.currentNode = node; return node; }
          sib = node.previousSibling;
        }
        if (node === this.root || !node.parentNode) return null;
        node = node.parentNode;
        if (acceptNode(this, node) === FILTER_ACCEPT) { this.currentNode = node; return node; }
      }
      return null;
    }
    nextNode() {
      let node = this.currentNode, r = FILTER_ACCEPT;
      for (;;) {
        while (r !== FILTER_REJECT && node.firstChild) {
          node = node.firstChild;
          r = acceptNode(this, node);
          if (r === FILTER_ACCEPT) { this.currentNode = node; return node; }
        }
        let following = null, t = node;
        while (t) {
          if (t === this.root) return null;
          if (t.nextSibling) { following = t.nextSibling; break; }
          t = t.parentNode;
        }
        if (!following) return null;
        node = following;
        r = acceptNode(this, node);
        if (r === FILTER_ACCEPT) { this.currentNode = node; return node; }
      }
    }
  }
  class NodeIterator {
    constructor(root, what, filter) { this.root = root; this.whatToShow = what === undefined ? 0xFFFFFFFF : what >>> 0; this.filter = filter || null; this.referenceNode = root; this.pointerBeforeReferenceNode = true; }
    _following(n) {
      if (n.firstChild) return n.firstChild;
      while (n) { if (n === this.root) return null; if (n.nextSibling) return n.nextSibling; n = n.parentNode; }
      return null;
    }
    _preceding(n) {
      if (n === this.root) return null;
      let p = n.previousSibling;
      if (!p) return n.parentNode;
      while (p.lastChild) p = p.lastChild;
      return p;
    }
    // the reference node was removed since it was returned: continue from the node that preceded
    // it (the spec's pre-removing steps, applied lazily)
    _repair() {
      const r = this.referenceNode;
      if (r === this.root || this.root.contains(r)) return;
      const p = this._prev;
      if (p && (p === this.root || this.root.contains(p))) { this.referenceNode = p; this.pointerBeforeReferenceNode = false; }
      else { this.referenceNode = this.root; this.pointerBeforeReferenceNode = true; }
    }
    nextNode() {
      this._repair();
      let n = this.referenceNode, before = this.pointerBeforeReferenceNode;
      for (;;) {
        if (before) before = false; else { n = this._following(n); if (!n) return null; }
        if (acceptNode(this, n) === FILTER_ACCEPT) { this._prev = this._preceding(n); this.referenceNode = n; this.pointerBeforeReferenceNode = false; return n; }
      }
    }
    previousNode() {
      this._repair();
      let n = this.referenceNode, before = this.pointerBeforeReferenceNode;
      for (;;) {
        if (!before) before = true; else { n = this._preceding(n); if (!n) return null; }
        if (acceptNode(this, n) === FILTER_ACCEPT) { this._prev = this._preceding(n); this.referenceNode = n; this.pointerBeforeReferenceNode = true; return n; }
      }
    }
    detach() {}
  }
  expose('TreeWalker', TreeWalker);
  expose('NodeIterator', NodeIterator);
  expose('NodeFilter', Object.assign(G.NodeFilter || {}, { FILTER_ACCEPT, FILTER_REJECT, FILTER_SKIP, SHOW_ALL: 0xFFFFFFFF, SHOW_ELEMENT: 1, SHOW_ATTRIBUTE: 2, SHOW_TEXT: 4, SHOW_CDATA_SECTION: 8, SHOW_PROCESSING_INSTRUCTION: 64, SHOW_COMMENT: 128, SHOW_DOCUMENT: 256, SHOW_DOCUMENT_TYPE: 512, SHOW_DOCUMENT_FRAGMENT: 1024 }));
  hide(Document.prototype, 'createTreeWalker', function (root, what, filter) { return new TreeWalker(root, what, filter); });
  hide(Document.prototype, 'createNodeIterator', function (root, what, filter) { return new NodeIterator(root, what, filter); });
  // constructable style sheets; adopted ones are pushed to the engine as CSS text per root
  const sheetRoots = new WeakMap();
  const adoptedLists = new WeakMap();
  const syncRoot = (root) => {
    const list = adoptedLists.get(root) || [];
    const text = list.filter((sh) => sh && !sh.disabled).map((sh) => sh._text()).join('\n');
    try { __setAdoptedCss(root, text); } catch (e) {}
  };
  const resyncSheet = (sh) => { const roots = sheetRoots.get(sh); if (roots) for (const r of roots) syncRoot(r); };
  // ---- CSSOM: rule lists parsed from sheet text; edits are written back to the engine ----------
  const stripComments = (t) => {
    let out = '', i = 0;
    const n = t.length;
    while (i < n) {
      const ch = t[i];
      if (ch === '/' && t[i + 1] === '*') { const e = t.indexOf('*/', i + 2); i = e < 0 ? n : e + 2; out += ' '; continue; }
      if (ch === '"' || ch === "'") {
        let j = i + 1;
        while (j < n && t[j] !== ch) { if (t[j] === '\\') j++; j++; }
        out += t.slice(i, j + 1); i = j + 1; continue;
      }
      out += ch; i++;
    }
    return out;
  };
  // top-level rules of a sheet or block (strings respected, comments removed)
  const splitRules = (text) => {
    const t = text.indexOf('/*') >= 0 ? stripComments(text) : text;
    const out = [];
    let depth = 0, start = 0;
    for (let i = 0, n = t.length; i < n; i++) {
      const ch = t[i];
      if (ch === '"' || ch === "'") { let j = i + 1; while (j < n && t[j] !== ch) { if (t[j] === '\\') j++; j++; } i = j; continue; }
      if (ch === '{') depth++;
      else if (ch === '}') {
        depth--;
        if (depth <= 0) { const r = t.slice(start, i + 1).trim(); if (r) out.push(r); start = i + 1; depth = 0; }
      } else if (ch === ';' && depth === 0) { const r = t.slice(start, i + 1).trim(); if (r && r[0] === '@') out.push(r); start = i + 1; }
    }
    return out;
  };
  const kebabProp = (k) => k.startsWith('--') ? k : k.replace(/[A-Z]/g, (m) => '-' + m.toLowerCase()).replace(/^(webkit|moz|ms)-/, '-$1-');
  const parseDecls = (body) => {
    const list = [];
    let depth = 0, start = 0, q = null;
    const push = (s) => {
      const c = s.indexOf(':');
      if (c <= 0) return;
      let v = s.slice(c + 1).trim(), imp = '';
      const m = /\s*!\s*important\s*$/i.exec(v);
      if (m) { v = v.slice(0, m.index); imp = 'important'; }
      list.push([s.slice(0, c).trim().toLowerCase(), v, imp]);
    };
    for (let i = 0; i < body.length; i++) {
      const ch = body[i];
      if (q) { if (ch === '\\') i++; else if (ch === q) q = null; continue; }
      if (ch === '"' || ch === "'") q = ch;
      else if (ch === '(') depth++;
      else if (ch === ')') depth--;
      else if (ch === ';' && depth <= 0) { push(body.slice(start, i)); start = i + 1; }
    }
    push(body.slice(start));
    return list;
  };
  class CSSStyleDeclarationImpl {
    constructor(rule, body) { this._rule = rule; this._d = parseDecls(body || ''); }
    get cssText() { return this._d.map(([k, v, p]) => k + ': ' + v + (p ? ' !important' : '') + ';').join(' '); }
    set cssText(t) { this._d = parseDecls(String(t)); this._changed(); }
    get length() { return this._d.length; }
    item(i) { return this._d[i] ? this._d[i][0] : ''; }
    getPropertyValue(k) { k = kebabProp(String(k)); const e = this._d.find((d) => d[0] === k); return e ? e[1] : ''; }
    getPropertyPriority(k) { k = kebabProp(String(k)); const e = this._d.find((d) => d[0] === k); return e ? e[2] : ''; }
    setProperty(k, v, p) {
      k = kebabProp(String(k));
      const i = this._d.findIndex((d) => d[0] === k);
      if (v === null || v === undefined || v === '') { if (i >= 0) this._d.splice(i, 1); }
      else if (i >= 0) this._d[i] = [k, String(v), p || ''];
      else this._d.push([k, String(v), p || '']);
      this._changed();
    }
    removeProperty(k) { const old = this.getPropertyValue(k); this.setProperty(k, ''); return old; }
    _changed() { const sh = this._rule && this._rule.parentStyleSheet; if (sh) sh._touch(); }
  }
  const styleProxy = (decl) => new Proxy(decl, {
    get(t, k) {
      if (typeof k !== 'string' || k in t) { const v = t[k]; return typeof v === 'function' ? v.bind(t) : v; }
      return /^\d+$/.test(k) ? t.item(+k) : t.getPropertyValue(k);
    },
    set(t, k, v) { if (typeof k !== 'string' || k in t || k[0] === '_') t[k] = v; else t.setProperty(k, v); return true; },
  });
  class CSSRuleImpl {
    constructor(sheet, parent, type) { this.parentStyleSheet = sheet; this.parentRule = parent; this.type = type; }
  }
  for (const [k, v] of Object.entries({ STYLE_RULE: 1, CHARSET_RULE: 2, IMPORT_RULE: 3, MEDIA_RULE: 4, FONT_FACE_RULE: 5, PAGE_RULE: 6, KEYFRAMES_RULE: 7, KEYFRAME_RULE: 8, NAMESPACE_RULE: 10, SUPPORTS_RULE: 12 })) { CSSRuleImpl[k] = v; CSSRuleImpl.prototype[k] = v; }
  class CSSStyleRuleImpl extends CSSRuleImpl {
    constructor(sheet, parent, sel, body) { super(sheet, parent, 1); this.selectorText = sel; this._body = body; this._style = null; }
    get style() { if (!this._style) this._style = styleProxy(new CSSStyleDeclarationImpl(this, this._body)); return this._style; }
    get cssText() { return this.selectorText + ' { ' + (this._style ? this._style.cssText : this._body.trim()) + ' }'; }
  }
  class CSSGroupingRuleImpl extends CSSRuleImpl {
    constructor(sheet, parent, type, name, prelude, body) {
      super(sheet, parent, type); this._name = name; this.conditionText = prelude;
      this.cssRules = ruleList(splitRules(body).map((r) => makeRule(r, sheet, this)));
    }
    get media() { return mediaList(this.conditionText); }
    get name() { return this.conditionText; }
    get cssText() { return '@' + this._name + ' ' + this.conditionText + ' {\n' + Array.from(this.cssRules, (r) => '  ' + r.cssText).join('\n') + '\n}'; }
    insertRule(r, i = 0) { const p = splitRules(String(r)); if (p.length !== 1) throw new DOMException('Failed to parse the rule', 'SyntaxError'); this.cssRules.splice(i, 0, makeRule(p[0], this.parentStyleSheet, this)); if (this.parentStyleSheet) this.parentStyleSheet._touch(); return i; }
    deleteRule(i) { this.cssRules.splice(i, 1); if (this.parentStyleSheet) this.parentStyleSheet._touch(); }
  }
  class CSSMediaRuleImpl extends CSSGroupingRuleImpl {}
  class CSSSupportsRuleImpl extends CSSGroupingRuleImpl {}
  class CSSKeyframesRuleImpl extends CSSGroupingRuleImpl {}
  class CSSOtherRuleImpl extends CSSRuleImpl {
    constructor(sheet, parent, type, text) { super(sheet, parent, type); this._text = text; }
    get cssText() { return this._text; }
    get style() { const b = this._text.indexOf('{'); return styleProxy(new CSSStyleDeclarationImpl(this, b >= 0 ? this._text.slice(b + 1, this._text.lastIndexOf('}')) : '')); }
    get href() { const m = /url\(\s*['"]?([^'")]+)|['"]([^'"]+)/.exec(this._text); return m ? (m[1] || m[2]) : ''; }
  }
  const mediaList = (text) => { const items = text ? text.split(',').map((s) => s.trim()).filter(Boolean) : []; const l = items.slice(); l.mediaText = text || ''; l.item = (i) => items[i] ?? null; l.appendMedium = () => {}; l.deleteMedium = () => {}; l.toString = () => l.mediaText; return l; };
  const ruleList = (rules) => { rules.item = function (i) { return this[i] ?? null; }; return rules; };
  const makeRule = (text, sheet, parent) => {
    const brace = text.indexOf('{');
    if (text[0] === '@') {
      const m = /^@([-\w]+)\s*/.exec(text);
      const name = m ? m[1].toLowerCase() : '';
      const prelude = (brace >= 0 ? text.slice(m ? m[0].length : 1, brace) : text.slice(m ? m[0].length : 1).replace(/;\s*$/, '')).trim();
      const body = brace >= 0 ? text.slice(brace + 1, text.lastIndexOf('}')) : '';
      if (name === 'media') return new CSSMediaRuleImpl(sheet, parent, 4, name, prelude, body);
      if (name === 'supports') return new CSSSupportsRuleImpl(sheet, parent, 12, name, prelude, body);
      if (/keyframes$/.test(name)) return new CSSKeyframesRuleImpl(sheet, parent, 7, name, prelude, body);
      if (['layer', 'container', 'document', '-moz-document', 'scope', 'starting-style'].includes(name) && brace >= 0) return new CSSGroupingRuleImpl(sheet, parent, 0, name, prelude, body);
      return new CSSOtherRuleImpl(sheet, parent, name === 'font-face' ? 5 : name === 'import' ? 3 : name === 'page' ? 6 : name === 'charset' ? 2 : name === 'namespace' ? 10 : 0, text);
    }
    if (brace < 0) return new CSSOtherRuleImpl(sheet, parent, 0, text);
    return new CSSStyleRuleImpl(sheet, parent, text.slice(0, brace).trim(), text.slice(brace + 1, text.lastIndexOf('}')));
  };
  // sheets of <style>/<link> elements write their text back in one batch per microtask checkpoint
  const pendingSheets = new Set();
  const flushSheets = () => {
    for (const sh of pendingSheets) { pendingSheets.delete(sh); if (sh._own) { try { __setSheetText(sh._own, sh._text()); sh._stamp = __sheetStamp(sh._own); } catch (e) {} } }
  };
  hide(G, '__flushSheets', flushSheets);
  class CSSStyleSheetImpl {
    constructor(opts = {}, own) {
      this._own = own || null; this._rules = ruleList([]); this._stamp = undefined;
      this.disabled = !!opts.disabled; this._media = opts.media || ''; this.title = null;
      this.parentStyleSheet = null; this.ownerRule = null; this.type = 'text/css';
    }
    get ownerNode() { return this._own; }
    get href() { return this._own && this._own.localName === 'link' ? this._own.href : null; }
    get media() { return mediaList(this._own ? (this._own.getAttribute('media') || '') : this._media); }
    _sync() {
      if (!this._own || pendingSheets.has(this)) return;
      const st = __sheetStamp(this._own);
      if (st === this._stamp) return;
      this._stamp = st;
      this._rules = ruleList(splitRules(__sheetText(this._own)).map((r) => makeRule(r, this, null)));
    }
    get cssRules() { this._sync(); return this._rules; }
    get rules() { return this.cssRules; }
    _text() { return Array.from(this._rules, (r) => r.cssText).join('\n'); }
    _touch() {
      if (this._own) { if (!pendingSheets.size) queueMicrotask(flushSheets); pendingSheets.add(this); }
      else resyncSheet(this);
    }
    insertRule(rule, index = 0) {
      this._sync();
      index = index >>> 0;
      if (index > this._rules.length) throw new DOMException('Index ' + index + ' is out of range', 'IndexSizeError');
      const p = splitRules(String(rule));
      if (p.length !== 1) throw new DOMException("Failed to parse the rule '" + rule + "'", 'SyntaxError');
      this._rules.splice(index, 0, makeRule(p[0], this, null));
      this._touch();
      return index;
    }
    deleteRule(index) { this._sync(); if (index >= this._rules.length) throw new DOMException('Index out of range', 'IndexSizeError'); this._rules.splice(index, 1); this._touch(); }
    addRule(sel, decl, i) { return this.insertRule(sel + '{' + decl + '}', i === undefined ? this.cssRules.length : i), -1; }
    removeRule(i) { this.deleteRule(i || 0); }
    replaceSync(t) { this._rules = ruleList(splitRules(String(t)).map((r) => makeRule(r, this, null))); this._touch(); }
    replace(t) { this.replaceSync(t); return Promise.resolve(this); }
  }
  expose('CSSStyleSheet', CSSStyleSheetImpl);
  expose('StyleSheet', CSSStyleSheetImpl);
  expose('CSSRule', CSSRuleImpl);
  expose('CSSStyleRule', CSSStyleRuleImpl);
  expose('CSSGroupingRule', CSSGroupingRuleImpl);
  expose('CSSConditionRule', CSSGroupingRuleImpl);
  expose('CSSMediaRule', CSSMediaRuleImpl);
  expose('CSSSupportsRule', CSSSupportsRuleImpl);
  expose('CSSKeyframesRule', CSSKeyframesRuleImpl);
  expose('CSSFontFaceRule', CSSOtherRuleImpl);
  expose('CSSImportRule', CSSOtherRuleImpl);
  expose('CSSRuleList', Array);
  expose('StyleSheetList', Array);
  expose('MediaList', Array);
  const ownedSheets = new WeakMap();
  const isSheetNode = (n) => n && n.nodeType === 1 && (n.localName === 'style' || (n.localName === 'link' && /(^|\s)stylesheet(\s|$)/i.test(n.getAttribute('rel') || '')));
  hide(G, '__sheetFor', (n) => {
    if (!isSheetNode(n) || !n.isConnected) return null;
    let sh = ownedSheets.get(n);
    if (!sh) { sh = new CSSStyleSheetImpl({}, n); ownedSheets.set(n, sh); }
    return sh;
  });
  Object.defineProperty(Document.prototype, 'styleSheets', {
    configurable: true,
    get() {
      const list = Array.from(this.querySelectorAll('style, link[rel~="stylesheet" i]'), (n) => __sheetFor(n)).filter(Boolean);
      list.item = (i) => list[i] ?? null;
      return list;
    },
  });
  {
    // per-document / per-shadow-root lists
    const desc = {
      configurable: true,
      get() { let a = adoptedLists.get(this); if (!a) { a = []; adoptedLists.set(this, a); } return a; },
      set(v) {
        const list = Array.from(v || []);
        adoptedLists.set(this, list);
        for (const sh of list) { if (!sh) continue; let roots = sheetRoots.get(sh); if (!roots) { roots = new Set(); sheetRoots.set(sh, roots); } roots.add(this); }
        syncRoot(this);
      },
    };
    Object.defineProperty(Document.prototype, 'adoptedStyleSheets', desc);
    if (G.DocumentFragment) Object.defineProperty(G.DocumentFragment.prototype, 'adoptedStyleSheets', desc);
    if (G.ShadowRoot && G.ShadowRoot.prototype) Object.defineProperty(G.ShadowRoot.prototype, 'adoptedStyleSheets', desc);
  }

  // ---- XPath (minimal; evaluates nothing) ----------------------------------------------
  const XPathResult = { ANY_TYPE: 0, NUMBER_TYPE: 1, STRING_TYPE: 2, BOOLEAN_TYPE: 3, UNORDERED_NODE_ITERATOR_TYPE: 4, ORDERED_NODE_ITERATOR_TYPE: 5, UNORDERED_NODE_SNAPSHOT_TYPE: 6, ORDERED_NODE_SNAPSHOT_TYPE: 7, ANY_UNORDERED_NODE_TYPE: 8, FIRST_ORDERED_NODE_TYPE: 9 };
  expose('XPathResult', XPathResult);
  const emptyXPath = () => ({ snapshotLength: 0, singleNodeValue: null, booleanValue: false, numberValue: NaN, stringValue: '', iterateNext() { return null; }, snapshotItem() { return null; } });
  expose('XPathEvaluator', class XPathEvaluator { evaluate() { return emptyXPath(); } createExpression() { return { evaluate: emptyXPath }; } });
  hide(Document.prototype, 'evaluate', function () { return emptyXPath(); });

  // ---- Observers ----------------------------------------------------------------
  // Intersection is computed from the laid-out boxes against the viewport (expanded by rootMargin);
  // targets are checked once layout exists and again after every layout (__afterLayout).
  const intersectionObservers = new Set();
  const hasLayout = () => { const d = document.documentElement; return !!d && d.getBoundingClientRect().width > 0; };
  const ioRect = (x, y, w, h) => ({ x, y, width: w, height: h, top: y, left: x, right: x + w, bottom: y + h });
  const marginPx = (v, size) => { v = String(v).trim(); const n = parseFloat(v) || 0; return v.endsWith('%') ? n * size / 100 : n; };
  class IntersectionObserver {
    constructor(cb, opts) {
      opts = opts || {};
      this._cb = cb; this.root = opts.root || null; this.rootMargin = opts.rootMargin || '0px';
      const th = opts.threshold === undefined ? [0] : [].concat(opts.threshold);
      this.thresholds = th.map(Number).sort((a, b) => a - b);
      this._t = new Map();
      intersectionObservers.add(this);
    }
    observe(el) {
      if (!el || this._t.has(el)) return;
      this._t.set(el, undefined);
      setTimeout(() => { if (hasLayout()) this._check(); }, 0);
    }
    unobserve(el) { this._t.delete(el); }
    disconnect() { this._t.clear(); }
    takeRecords() { return []; }
    _check() {
      const vw = innerWidth, vh = innerHeight;
      const m = this.rootMargin.split(/\s+/);
      const [mt, mr, mb, ml] = [m[0], m[1] ?? m[0], m[2] ?? m[0], m[3] ?? m[1] ?? m[0]];
      let root = { top: -marginPx(mt, vh), left: -marginPx(ml, vw), bottom: vh + marginPx(mb, vh), right: vw + marginPx(mr, vw) };
      if (this.root && this.root.getBoundingClientRect) {
        const rr = this.root.getBoundingClientRect();
        root = { top: rr.top - marginPx(mt, rr.height), left: rr.left - marginPx(ml, rr.width), bottom: rr.bottom + marginPx(mb, rr.height), right: rr.right + marginPx(mr, rr.width) };
      }
      const rootBounds = ioRect(root.left, root.top, root.right - root.left, root.bottom - root.top);
      const entries = [];
      for (const [el, last] of this._t) {
        const r = el.getBoundingClientRect();
        const connected = el.isConnected !== false;
        const top = Math.max(r.top, root.top), left = Math.max(r.left, root.left);
        const bottom = Math.min(r.bottom, root.bottom), right = Math.min(r.right, root.right);
        const touching = connected && bottom >= top && right >= left && (r.width > 0 || r.height > 0 || r.top >= root.top);
        const area = r.width * r.height;
        const ratio = !touching ? 0 : area > 0 ? Math.max(0, (right - left) * (bottom - top)) / area : 1;
        const isIntersecting = touching && (this.thresholds[0] === 0 ? true : ratio >= this.thresholds[0]);
        const state = isIntersecting + ':' + this.thresholds.filter((t) => ratio >= t).length;
        if (state === last) continue;
        this._t.set(el, state);
        const ir = touching ? ioRect(left, top, Math.max(0, right - left), Math.max(0, bottom - top)) : ioRect(0, 0, 0, 0);
        entries.push({ target: el, isIntersecting, intersectionRatio: ratio, boundingClientRect: r, intersectionRect: ir, rootBounds, time: performance.now() });
      }
      if (entries.length) this._cb(entries, this);
    }
  }
  expose('IntersectionObserver', IntersectionObserver);
  // Sizes are reported once after observe() and again by __afterLayout() (called by the page after
  // each layout) for elements whose box changed, like the browser's post-layout observation step.
  const resizeObservers = new Set();
  const resizeEntry = (el) => {
    const r = el.getBoundingClientRect();
    const size = [{ inlineSize: r.width, blockSize: r.height }];
    return { target: el, contentRect: r, borderBoxSize: size, contentBoxSize: size, devicePixelContentBoxSize: size };
  };
  class ResizeObserver {
    constructor(cb) { this._cb = cb; this._t = new Map(); }
    observe(el) {
      if (this._t.has(el)) return;
      this._t.set(el, null);
      resizeObservers.add(this);
      setTimeout(() => {
        if (!this._t.has(el)) return;
        const e = resizeEntry(el);
        this._t.set(el, e.contentRect.width + 'x' + e.contentRect.height);
        this._cb([e], this);
      }, 0);
    }
    unobserve(el) { this._t.delete(el); }
    disconnect() { this._t.clear(); resizeObservers.delete(this); }
    _check() {
      const changed = [];
      for (const [el, last] of this._t) {
        const e = resizeEntry(el);
        const key = e.contentRect.width + 'x' + e.contentRect.height;
        if (key !== last) { this._t.set(el, key); changed.push(e); }
      }
      if (changed.length) this._cb(changed, this);
    }
  }
  expose('ResizeObserver', ResizeObserver);
  hide(G, '__afterLayout', () => {
    for (const o of Array.from(resizeObservers)) { try { o._check(); } catch (e) { reportError(e); } }
    for (const o of Array.from(intersectionObservers)) { if (o._t.size) { try { o._check(); } catch (e) { reportError(e); } } }
  });
  expose('PerformanceObserver', class PerformanceObserver { constructor(cb) {} observe() {} disconnect() {} takeRecords() { return []; } static get supportedEntryTypes() { return []; } });

  // ---- Misc platform objects -------------------------------------------------------
  const crypto = {
    getRandomValues(a) { const b = __randomBytes(a.length); for (let i = 0; i < a.length; i++) a[i] = b[i]; return a; },
    randomUUID() { const b = __randomBytes(16); b[6] = (b[6] & 15) | 64; b[8] = (b[8] & 63) | 128; const h = Array.from(b, (x) => x.toString(16).padStart(2, '0')).join(''); return h.slice(0, 8) + '-' + h.slice(8, 12) + '-' + h.slice(12, 16) + '-' + h.slice(16, 20) + '-' + h.slice(20); },
    subtle: {},
  };
  expose('crypto', crypto);
  expose('CSS', {
    supports(a, b) { return true; },
    escape(s) { return String(s).replace(/[^a-zA-Z0-9_ -￿-]/g, (c) => '\\' + c).replace(/^(\d)/, '\\3$1 '); },
  });
  expose('Notification', class Notification { constructor() {} static get permission() { return 'denied'; } static requestPermission() { return Promise.resolve('denied'); } close() {} });
  expose('WebSocket', class WebSocket extends EventTarget {
    constructor(url) { super(); this.url = url; this.readyState = 3; this.onerror = null; this.onclose = null; this.onopen = null; this.onmessage = null; setTimeout(() => { this.dispatchEvent(new Event('error')); this.dispatchEvent(new Event('close')); }, 0); }
    send() { throw new DOMException('WebSocket is not open', 'InvalidStateError'); }
    close() {}
  });
  expose('Worker', class Worker extends EventTarget { constructor() { super(); throw new DOMException('Workers are not supported', 'NotSupportedError'); } });
  class MessagePort extends EventTarget {
    constructor() { super(); this.onmessage = null; this._o = null; }
    postMessage(data) { const o = this._o; setTimeout(() => { o.dispatchEvent(new MessageEvent('message', { data })); }, 0); }
    start() {} close() {}
  }
  expose('MessageChannel', class MessageChannel { constructor() { this.port1 = new MessagePort(); this.port2 = new MessagePort(); this.port1._o = this.port2; this.port2._o = this.port1; } });
  expose('BroadcastChannel', class BroadcastChannel extends EventTarget { constructor(n) { super(); this.name = n; this.onmessage = null; } postMessage() {} close() {} });
  expose('visualViewport', { width: 1024, height: 768, scale: 1, offsetLeft: 0, offsetTop: 0, pageLeft: 0, pageTop: 0, addEventListener() {}, removeEventListener() {} });
  expose('webkitRequestAnimationFrame', G.requestAnimationFrame);
  expose('webkitCancelAnimationFrame', G.cancelAnimationFrame);
  expose('MediaQueryListEvent', class MediaQueryListEvent extends Event {});

  // ---- Typed array algorithms that build new arrays ----------------------------
  const TAP = Object.getPrototypeOf(Uint8Array.prototype);
  const taNew = (ta, n) => new ta.constructor(n);
  const def = (o, k, v) => Object.defineProperty(o, k, { value: v, writable: true, configurable: true, enumerable: false });
  def(TAP, 'map', function (f, t) { const r = taNew(this, this.length); for (let i = 0; i < this.length; i++) r[i] = f.call(t, this[i], i, this); return r; });
  def(TAP, 'filter', function (f, t) { const out = []; for (let i = 0; i < this.length; i++) if (f.call(t, this[i], i, this)) out.push(this[i]); return new this.constructor(out); });
  def(TAP, 'reverse', function () { for (let i = 0, j = this.length - 1; i < j; i++, j--) { const x = this[i]; this[i] = this[j]; this[j] = x; } return this; });
  def(TAP, 'sort', function (cmp) { const a = Array.from(this).sort(cmp || ((x, y) => (x < y ? -1 : x > y ? 1 : 0))); for (let i = 0; i < a.length; i++) this[i] = a[i]; return this; });
  def(TAP, 'copyWithin', function (t, s, e) { const a = Array.prototype.copyWithin.call(Array.from(this), t, s, e); for (let i = 0; i < a.length; i++) this[i] = a[i]; return this; });
  def(TAP, 'toReversed', function () { return this.slice().reverse(); });
  def(TAP, 'toSorted', function (c) { return this.slice().sort(c); });
  def(TAP, 'with', function (i, v) { const r = this.slice(); r[i < 0 ? this.length + i : i] = v; return r; });

  // ---- Encoding (bytes) ----------------------------------------------------------
  const bytesOf = (buf) => {
    if (buf === undefined || buf === null) return new Uint8Array(0);
    if (buf instanceof ArrayBuffer) return new Uint8Array(buf);
    if (ArrayBuffer.isView(buf)) return new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength);
    return new Uint8Array(buf);
  };
  const utf8Decode = (b, fatal) => {
    let i = 0;
    if (b.length >= 3 && b[0] === 0xef && b[1] === 0xbb && b[2] === 0xbf) i = 3;
    const parts = [];
    let codes = [];
    for (; i < b.length;) {
      const c = b[i];
      let cp = -1, n = 0;
      if (c < 0x80) { cp = c; n = 1; }
      else if (c >= 0xc2 && c < 0xe0 && i + 1 < b.length && (b[i + 1] & 0xc0) === 0x80) { cp = ((c & 31) << 6) | (b[i + 1] & 63); n = 2; }
      else if (c >= 0xe0 && c < 0xf0 && i + 2 < b.length && (b[i + 1] & 0xc0) === 0x80 && (b[i + 2] & 0xc0) === 0x80) { cp = ((c & 15) << 12) | ((b[i + 1] & 63) << 6) | (b[i + 2] & 63); n = 3; if (cp < 0x800 || (cp >= 0xd800 && cp < 0xe000)) cp = -1; }
      else if (c >= 0xf0 && c < 0xf5 && i + 3 < b.length && (b[i + 1] & 0xc0) === 0x80 && (b[i + 2] & 0xc0) === 0x80 && (b[i + 3] & 0xc0) === 0x80) { cp = ((c & 7) << 18) | ((b[i + 1] & 63) << 12) | ((b[i + 2] & 63) << 6) | (b[i + 3] & 63); n = 4; if (cp < 0x10000 || cp > 0x10ffff) cp = -1; }
      if (cp < 0) { if (fatal) throw new TypeError('The encoded data was not valid for encoding utf-8'); cp = 0xfffd; n = 1; }
      if (cp > 0xffff) { cp -= 0x10000; codes.push(0xd800 + (cp >> 10), 0xdc00 + (cp & 1023)); } else codes.push(cp);
      i += n;
      if (codes.length > 8000) { parts.push(String.fromCharCode.apply(null, codes)); codes = []; }
    }
    parts.push(String.fromCharCode.apply(null, codes));
    return parts.join('');
  };
  def(TextDecoder.prototype, 'decode', function (buf) {
    const b = bytesOf(buf);
    const enc = this.encoding;
    if (enc === 'utf-8' || enc === 'utf8' || enc === 'unicode-1-1-utf-8') return __utf8Decode(b, this.fatal);
    if (enc === 'utf-16le' || enc === 'utf-16') { let s = ''; for (let i = 0; i + 1 < b.length; i += 2) s += String.fromCharCode(b[i] | (b[i + 1] << 8)); return s; }
    let s = ''; for (let i = 0; i < b.length; i++) s += String.fromCharCode(b[i]); return s;
  });
  def(TextEncoder.prototype, 'encode', function (str = '') { return __utf8Encode(String(str)); });
  def(TextEncoder.prototype, '_encodeJs', function (str = '') {
    str = String(str);
    const out = new Uint8Array(str.length * 3);
    let n = 0;
    for (let i = 0; i < str.length; i++) {
      let c = str.charCodeAt(i);
      if (c >= 0xd800 && c < 0xdc00 && i + 1 < str.length) { const d = str.charCodeAt(i + 1); if (d >= 0xdc00 && d < 0xe000) { c = 0x10000 + ((c - 0xd800) << 10) + (d - 0xdc00); i++; } else c = 0xfffd; }
      else if (c >= 0xd800 && c < 0xe000) c = 0xfffd;
      if (c < 0x80) out[n++] = c;
      else if (c < 0x800) { out[n++] = 0xc0 | (c >> 6); out[n++] = 0x80 | (c & 63); }
      else if (c < 0x10000) { out[n++] = 0xe0 | (c >> 12); out[n++] = 0x80 | ((c >> 6) & 63); out[n++] = 0x80 | (c & 63); }
      else { out[n++] = 0xf0 | (c >> 18); out[n++] = 0x80 | ((c >> 12) & 63); out[n++] = 0x80 | ((c >> 6) & 63); out[n++] = 0x80 | (c & 63); }
    }
    return out.slice(0, n);
  });
  def(TextEncoder.prototype, 'encodeInto', function (s, dest) {
    const e = this.encode(s); const n = Math.min(e.length, dest.length); dest.set(e.subarray(0, n)); return { read: s.length, written: n };
  });
  def(Blob.prototype, 'arrayBuffer', function () { return Promise.resolve(new TextEncoder().encode(this._text()).buffer); });
  def(Blob.prototype, 'bytes', function () { return Promise.resolve(new TextEncoder().encode(this._text())); });
  def(Blob.prototype, 'stream', function () { const t = this._text(); return new ReadableStream({ start(c) { c.enqueue(new TextEncoder().encode(t)); c.close(); } }); });

  // ---- Streams ---------------------------------------------------------------------
  class ReadableStreamDefaultController {
    constructor(s) { this._s = s; }
    get desiredSize() { return this._s._hwm - this._s._queue.length; }
    enqueue(chunk) { const s = this._s; if (s._state !== 'readable' || s._closeRequested) throw new TypeError('Cannot enqueue into a closed stream'); if (s._readers.length) s._readers.shift().resolve({ value: chunk, done: false }); else s._queue.push(chunk); }
    close() { const s = this._s; if (s._closeRequested) return; s._closeRequested = true; if (!s._queue.length) s._finish(); }
    error(e) { this._s._fail(e); }
  }
  class ReadableStreamDefaultReader {
    constructor(stream) { if (stream._reader) throw new TypeError('ReadableStream is locked'); this._s = stream; stream._reader = this; this.closed = new Promise((r, j) => { this._close = r; this._err = j; }); this.closed.catch(() => {}); if (stream._state === 'closed') this._close(); }
    read() {
      const s = this._s;
      if (!s) return Promise.reject(new TypeError('Reader released'));
      if (s._queue.length) { const v = s._queue.shift(); if (!s._queue.length && s._closeRequested) s._finish(); else s._pull(); return Promise.resolve({ value: v, done: false }); }
      if (s._state === 'closed') return Promise.resolve({ value: undefined, done: true });
      if (s._state === 'errored') return Promise.reject(s._error);
      const p = new Promise((resolve, reject) => s._readers.push({ resolve, reject }));
      s._pull();
      return p;
    }
    releaseLock() { if (this._s) { this._s._reader = null; this._s = null; } }
    cancel(r) { return this._s ? this._s.cancel(r) : Promise.resolve(); }
  }
  class ReadableStream {
    constructor(src = {}, strategy = {}) {
      this._src = src; this._queue = []; this._readers = []; this._state = 'readable'; this._reader = null; this._closeRequested = false; this._pulling = false;
      this._hwm = strategy.highWaterMark === undefined ? 1 : strategy.highWaterMark;
      this._ctrl = new ReadableStreamDefaultController(this);
      let started;
      try { started = src.start ? src.start(this._ctrl) : undefined; } catch (e) { this._fail(e); return; }
      Promise.resolve(started).then(() => { this._started = true; this._pull(); }, (e) => this._fail(e));
    }
    _pull() {
      if (!this._started || this._pulling || this._state !== 'readable' || this._closeRequested || !this._src.pull) return;
      if (this._queue.length >= this._hwm && !this._readers.length) return;
      this._pulling = true;
      let r; try { r = this._src.pull(this._ctrl); } catch (e) { this._fail(e); return; }
      Promise.resolve(r).then(() => { this._pulling = false; if (this._readers.length) this._pull(); }, (e) => this._fail(e));
    }
    _finish() { this._state = 'closed'; for (const r of this._readers.splice(0)) r.resolve({ value: undefined, done: true }); if (this._reader) this._reader._close(); }
    _fail(e) { if (this._state !== 'readable') return; this._state = 'errored'; this._error = e; this._queue = []; for (const r of this._readers.splice(0)) r.reject(e); if (this._reader) this._reader._err(e); }
    get locked() { return !!this._reader; }
    getReader() { return new ReadableStreamDefaultReader(this); }
    cancel(reason) { this._queue = []; this._state = 'closed'; for (const r of this._readers.splice(0)) r.resolve({ value: undefined, done: true }); return Promise.resolve(this._src.cancel ? this._src.cancel(reason) : undefined); }
    async pipeTo(dest, opts = {}) {
      const r = this.getReader(); const w = dest.getWriter();
      try { for (;;) { const { value, done } = await r.read(); if (done) break; await w.write(value); } if (!opts.preventClose) await w.close(); }
      catch (e) { if (!opts.preventAbort) await w.abort(e); throw e; }
      finally { r.releaseLock(); w.releaseLock(); }
    }
    pipeThrough(t, opts) { this.pipeTo(t.writable, opts).catch(() => {}); return t.readable; }
    // ReadableStreamDefaultTee: one read at a time, chunks go to the branches not canceled, the
    // source is canceled only when both branches are
    tee() {
      const r = this.getReader();
      const ctrls = [], canceled = [false, false], reasons = [];
      let reading = false, again = false, finished = false, resolveCancel;
      const cancelPromise = new Promise((res) => { resolveCancel = res; });
      const each = (f) => ctrls.forEach((c, i) => { if (!canceled[i]) { try { f(c); } catch (e) {} } });
      const pull = () => {
        if (reading) { again = true; return Promise.resolve(); }
        if (finished) return Promise.resolve();
        reading = true;
        r.read().then(({ value, done }) => {
          reading = false;
          if (done) { finished = true; each((c) => c.close()); return; }
          each((c) => c.enqueue(value));
          if (again) { again = false; pull(); }
        }, (e) => { reading = false; finished = true; each((c) => c.error(e)); });
        return Promise.resolve();
      };
      const branch = (i) => new ReadableStream({
        start(c) { ctrls[i] = c; },
        pull,
        cancel(reason) {
          canceled[i] = true; reasons[i] = reason;
          if (canceled[0] && canceled[1]) resolveCancel(r.cancel(reasons));
          return cancelPromise;
        },
      });
      return [branch(0), branch(1)];
    }
    values(opts = {}) {
      const r = this.getReader();
      return { next: () => r.read(), return: (v) => { if (!opts.preventCancel) r.cancel(v); r.releaseLock(); return Promise.resolve({ value: v, done: true }); }, [Symbol.asyncIterator]() { return this; } };
    }
    [Symbol.asyncIterator](o) { return this.values(o); }
    static from(it) {
      if (it instanceof ReadableStream) return it;
      const i = it[Symbol.asyncIterator] ? it[Symbol.asyncIterator]() : it[Symbol.iterator]();
      return new ReadableStream({ async pull(c) { const { value, done } = await i.next(); if (done) c.close(); else c.enqueue(value); } }, { highWaterMark: 0 });
    }
  }
  class WritableStreamDefaultWriter {
    constructor(s) { if (s._writer) throw new TypeError('WritableStream is locked'); this._s = s; s._writer = this; this.closed = s._closedP; this.ready = Promise.resolve(); }
    get desiredSize() { return 1; }
    write(chunk) { const s = this._s; return s._enqueue(() => (s._sink.write ? s._sink.write(chunk, s._ctrl) : undefined)); }
    close() { const s = this._s; return s._enqueue(() => (s._sink.close ? s._sink.close() : undefined)).then(() => { s._state = 'closed'; s._resolveClosed(); }); }
    abort(r) { const s = this._s; s._state = 'errored'; return Promise.resolve(s._sink.abort ? s._sink.abort(r) : undefined); }
    releaseLock() { if (this._s) { this._s._writer = null; this._s = null; } }
  }
  class WritableStream {
    constructor(sink = {}) {
      this._sink = sink; this._writer = null; this._state = 'writable';
      this._ctrl = { error: (e) => { this._state = 'errored'; this._error = e; }, signal: new AbortController().signal };
      this._closedP = new Promise((r) => { this._resolveClosed = r; });
      this._chain = Promise.resolve(sink.start ? sink.start(this._ctrl) : undefined);
    }
    _enqueue(fn) { const p = this._chain.then(() => { if (this._state === 'errored') throw this._error; return fn(); }); this._chain = p.catch(() => {}); return p; }
    get locked() { return !!this._writer; }
    getWriter() { return new WritableStreamDefaultWriter(this); }
    close() { return this.getWriter().close(); }
    abort(r) { return this.getWriter().abort(r); }
  }
  class TransformStream {
    constructor(t = {}) {
      let rc;
      this.readable = new ReadableStream({ start(c) { rc = c; } });
      const ctrl = { enqueue: (c) => rc.enqueue(c), error: (e) => rc.error(e), terminate: () => rc.close(), get desiredSize() { return 1; } };
      const started = t.start ? t.start(ctrl) : undefined;
      this.writable = new WritableStream({
        start: () => started,
        write: (chunk) => (t.transform ? t.transform(chunk, ctrl) : ctrl.enqueue(chunk)),
        close: () => Promise.resolve(t.flush ? t.flush(ctrl) : undefined).then(() => rc.close()),
        abort: (e) => rc.error(e),
      });
    }
  }
  class TextEncoderStream extends TransformStream { constructor() { const e = new TextEncoder(); super({ transform(c, ctl) { ctl.enqueue(e.encode(c)); } }); } }
  class TextDecoderStream extends TransformStream { constructor(l) { const d = new TextDecoder(l); super({ transform(c, ctl) { ctl.enqueue(d.decode(c)); } }); } }
  for (const [n, c] of Object.entries({ ReadableStream, ReadableStreamDefaultReader, ReadableStreamDefaultController, WritableStream, WritableStreamDefaultWriter, TransformStream, TextEncoderStream, TextDecoderStream })) expose(n, c);
  expose('ByteLengthQueuingStrategy', class ByteLengthQueuingStrategy { constructor(o) { this.highWaterMark = o.highWaterMark; } size(c) { return c.byteLength; } });
  expose('CountQueuingStrategy', class CountQueuingStrategy { constructor(o) { this.highWaterMark = o.highWaterMark; } size() { return 1; } });
  // Response/Request bodies as streams
  for (const C of [G.Response, G.Request]) {
    if (!C) continue;
    Object.defineProperty(C.prototype, 'body', { configurable: true, get() { const t = this._bodyText(); if (t === null) return null; const bytes = new TextEncoder().encode(t); return new ReadableStream({ start(c) { c.enqueue(bytes); c.close(); } }); } });
    def(C.prototype, 'bytes', function () { return this.text().then((t) => new TextEncoder().encode(t)); });
    def(C.prototype, 'arrayBuffer', function () { return this.text().then((t) => new TextEncoder().encode(t).buffer); });
  }

  // ---- Interfaces scripts feature-detect or extend --------------------------------
  const iface = (name, proto, base) => {
    const C = { [name]: function () { throw new TypeError('Illegal constructor'); } }[name];
    const p = proto || Object.create(base ? base.prototype : Object.prototype);
    Object.defineProperty(C, 'prototype', { value: p, writable: false }); def(p, 'constructor', C);
    Object.defineProperty(p, Symbol.toStringTag, { value: name, configurable: true });
    if (base) Object.setPrototypeOf(C, base);
    expose(name, C);
    return C;
  };
  const adopt = (name, obj, base) => {
    if (!obj || G[name]) return;
    const p = Object.create(base ? base.prototype : Object.getPrototypeOf(obj) || Object.prototype);
    iface(name, p);
    try { Object.setPrototypeOf(obj, p); } catch (e) {}
  };
  adopt('Location', G.location);
  adopt('History', G.history);
  adopt('Navigator', G.navigator);
  adopt('Screen', G.screen);
  adopt('Performance', G.performance);
  adopt('Storage', G.localStorage);
  if (G.sessionStorage && G.Storage) try { Object.setPrototypeOf(G.sessionStorage, G.Storage.prototype); } catch (e) {}
  if (!G.Window) iface('Window', Object.create(G.EventTarget ? G.EventTarget.prototype : Object.prototype));
  // window → Window.prototype → EventTarget.prototype (polyfills capture natives from the prototypes)
  try { if (Object.getPrototypeOf(G) !== G.Window.prototype) Object.setPrototypeOf(G, G.Window.prototype); } catch (e) {}
  for (const n of ['CDATASection', 'ProcessingInstruction']) if (!G[n]) iface(n, null, G.Text || G.Node);
  if (!G.StaticRange) expose('StaticRange', class StaticRange { constructor(i) { Object.assign(this, { startContainer: i.startContainer, startOffset: i.startOffset, endContainer: i.endContainer, endOffset: i.endOffset }); this.collapsed = this.startContainer === this.endContainer && this.startOffset === this.endOffset; } });
  if (!G.Crypto) adopt('Crypto', G.crypto);
  if (!G.SubtleCrypto) iface('SubtleCrypto');
  if (!G.MessagePort) expose('MessagePort', MessagePort);
  if (!G.ElementInternals) expose('ElementInternals', class ElementInternals { constructor() { this.states = new Set(); this.form = null; this.validity = { valid: true }; } setFormValue() {} setValidity() {} checkValidity() { return true; } reportValidity() { return true; } });
  if (G.HTMLElement && !G.HTMLElement.prototype.attachInternals) def(G.HTMLElement.prototype, 'attachInternals', function () { return new G.ElementInternals(); });
  if (!G.DOMMatrix) {
    class DOMMatrixReadOnly {
      constructor(init) { const m = Array.isArray(init) && init.length === 6 ? init : [1, 0, 0, 1, 0, 0]; [this.a, this.b, this.c, this.d, this.e, this.f] = m; this.is2D = true; }
      get m11() { return this.a; } get m12() { return this.b; } get m21() { return this.c; } get m22() { return this.d; } get m41() { return this.e; } get m42() { return this.f; }
      get isIdentity() { return this.a === 1 && this.b === 0 && this.c === 0 && this.d === 1 && this.e === 0 && this.f === 0; }
      multiply(o) { const a = this; return new DOMMatrix([a.a * o.a + a.c * o.b, a.b * o.a + a.d * o.b, a.a * o.c + a.c * o.d, a.b * o.c + a.d * o.d, a.a * o.e + a.c * o.f + a.e, a.b * o.e + a.d * o.f + a.f]); }
      translate(x = 0, y = 0) { return this.multiply(new DOMMatrix([1, 0, 0, 1, x, y])); }
      scale(s = 1, sy = s) { return this.multiply(new DOMMatrix([s, 0, 0, sy, 0, 0])); }
      inverse() { const { a, b, c, d, e, f } = this; const det = a * d - b * c; return new DOMMatrix([d / det, -b / det, -c / det, a / det, (c * f - d * e) / det, (b * e - a * f) / det]); }
      transformPoint(p = {}) { const x = p.x || 0, y = p.y || 0; return { x: this.a * x + this.c * y + this.e, y: this.b * x + this.d * y + this.f, z: 0, w: 1 }; }
      toString() { return 'matrix(' + [this.a, this.b, this.c, this.d, this.e, this.f].join(', ') + ')'; }
    }
    class DOMMatrix extends DOMMatrixReadOnly {}
    expose('DOMMatrixReadOnly', DOMMatrixReadOnly); expose('DOMMatrix', DOMMatrix); expose('WebKitCSSMatrix', DOMMatrix);
    expose('DOMPoint', class DOMPoint { constructor(x = 0, y = 0, z = 0, w = 1) { Object.assign(this, { x, y, z, w }); } });
  }
  if (!G.Path2D) expose('Path2D', class Path2D { addPath() {} closePath() {} moveTo() {} lineTo() {} bezierCurveTo() {} quadraticCurveTo() {} arc() {} arcTo() {} ellipse() {} rect() {} roundRect() {} });
  if (!G.EventSource) expose('EventSource', class EventSource extends EventTarget { constructor(url) { super(); this.url = String(url); this.readyState = 2; this.onerror = null; this.onmessage = null; this.onopen = null; setTimeout(() => this.dispatchEvent(new Event('error')), 0); } close() { this.readyState = 2; } });
  // IndexedDB in memory (per page; nothing persists): databases with versions and upgrades,
  // object stores with keyPath/autoIncrement, indexes, transactions and cursors
  if (!G.indexedDB) {
    const typeRank = (k) => (typeof k === 'number' ? 1 : k instanceof Date ? 2 : typeof k === 'string' ? 3 : k instanceof ArrayBuffer || ArrayBuffer.isView(k) ? 4 : Array.isArray(k) ? 5 : 0);
    const validKey = (k) => {
      const r = typeRank(k);
      if (r === 0) return false;
      if (r === 1) return !Number.isNaN(k);
      if (r === 2) return !Number.isNaN(k.getTime());
      if (r === 5) return k.every(validKey);
      return true;
    };
    const cmp = (a, b) => {
      const ra = typeRank(a), rb = typeRank(b);
      if (ra !== rb) return ra < rb ? -1 : 1;
      if (ra === 5) { for (let i = 0; i < Math.min(a.length, b.length); i++) { const c = cmp(a[i], b[i]); if (c) return c; } return a.length === b.length ? 0 : a.length < b.length ? -1 : 1; }
      if (ra === 2) { a = a.getTime(); b = b.getTime(); }
      if (ra === 4) { a = Array.from(new Uint8Array(a.buffer || a)).join(','); b = Array.from(new Uint8Array(b.buffer || b)).join(','); }
      return a < b ? -1 : a > b ? 1 : 0;
    };
    const dataErr = (m) => new DOMException(m, 'DataError');
    const evalPath = (v, path) => {
      if (Array.isArray(path)) return path.map((p) => evalPath(v, p));
      if (path === '') return v;
      let x = v;
      for (const part of String(path).split('.')) { if (x == null || typeof x !== 'object' || !(part in Object(x))) return undefined; x = x[part]; }
      return x;
    };
    const clone = (v) => (G.structuredClone ? structuredClone(v) : JSON.parse(JSON.stringify(v)));
    class IDBKeyRange {
      constructor(lower, upper, lowerOpen, upperOpen) { this.lower = lower; this.upper = upper; this.lowerOpen = !!lowerOpen; this.upperOpen = !!upperOpen; }
      includes(k) {
        if (this.lower !== undefined) { const c = cmp(k, this.lower); if (c < 0 || (c === 0 && this.lowerOpen)) return false; }
        if (this.upper !== undefined) { const c = cmp(k, this.upper); if (c > 0 || (c === 0 && this.upperOpen)) return false; }
        return true;
      }
      static only(k) { if (!validKey(k)) throw dataErr('invalid key'); return new IDBKeyRange(k, k, false, false); }
      static lowerBound(k, open) { return new IDBKeyRange(k, undefined, open, true); }
      static upperBound(k, open) { return new IDBKeyRange(undefined, k, true, open); }
      static bound(a, b, ao, bo) { if (cmp(a, b) > 0) throw dataErr('lower > upper'); return new IDBKeyRange(a, b, ao, bo); }
    }
    const toRange = (q) => (q === undefined || q === null ? null : q instanceof IDBKeyRange ? q : IDBKeyRange.only(q));
    const fire = (target, type, opts) => {
      const e = new Event(type, Object.assign({ bubbles: false, cancelable: false }, opts));
      target.dispatchEvent(e);
      return e;
    };
    class IDBRequest extends EventTarget {
      constructor(source, tx) { super(); this.source = source || null; this.transaction = tx || null; this._r = undefined; this._e = null; this.readyState = 'pending'; this.onsuccess = null; this.onerror = null; }
      get result() { return this._r; }
      get error() { return this._e; }
    }
    class IDBOpenDBRequest extends IDBRequest { constructor() { super(); this.onupgradeneeded = null; this.onblocked = null; } }
    const dbs = new Map(); // name -> { version, stores: Map(name -> store data) }
    class StoreData {
      constructor(name, keyPath, autoIncrement) { this.name = name; this.keyPath = keyPath ?? null; this.autoIncrement = !!autoIncrement; this.records = []; this.gen = 1; this.indexes = new Map(); }
      find(k) { let lo = 0, hi = this.records.length; while (lo < hi) { const m = (lo + hi) >> 1; const c = cmp(this.records[m][0], k); if (c === 0) return [m, true]; if (c < 0) lo = m + 1; else hi = m; } return [lo, false]; }
    }
    class IDBTransaction extends EventTarget {
      constructor(db, names, mode) {
        super(); this.db = db; this.mode = mode || 'readonly'; this._names = names; this._pending = 0; this._done = false; this.error = null;
        this.oncomplete = null; this.onerror = null; this.onabort = null;
        this.objectStoreNames = names.slice();
        queueMicrotask(() => this._maybeFinish());
      }
      objectStore(n) { if (!this._names.includes(n)) throw new DOMException('No objectStore named ' + n + ' in this transaction', 'NotFoundError'); return new IDBObjectStore(this, this.db._data.stores.get(n)); }
      _req(source, fn) {
        const r = new IDBRequest(source, this); this._pending++;
        setTimeout(() => {
          try { r._r = fn(); r.readyState = 'done'; fire(r, 'success'); }
          catch (e) { r._e = e; r.readyState = 'done'; const ev = fire(r, 'error', { bubbles: true, cancelable: true }); this.error = e; }
          this._pending--; this._maybeFinish();
        }, 0);
        return r;
      }
      _maybeFinish() {
        if (this._done || this._pending > 0) return;
        setTimeout(() => { if (this._done || this._pending > 0) return; this._done = true; fire(this, 'complete'); }, 0);
      }
      abort() { if (this._done) return; this._done = true; fire(this, 'abort'); }
      commit() { this._maybeFinish(); }
    }
    class IDBIndex {
      constructor(store, data) { this.objectStore = store; this._d = data; this.name = data.name; this.keyPath = data.keyPath; this.unique = data.unique; this.multiEntry = data.multiEntry; }
      _entries(range) {
        const out = [];
        for (const [pk, v] of this.objectStore._s.records) {
          let k = evalPath(v, this.keyPath);
          const keys = this.multiEntry && Array.isArray(k) ? k : [k];
          for (const ik of keys) if (ik !== undefined && validKey(ik) && (!range || range.includes(ik))) out.push([ik, pk, v]);
        }
        return out.sort((a, b) => cmp(a[0], b[0]) || cmp(a[1], b[1]));
      }
      get(q) { const r = toRange(q); return this.objectStore._tx._req(this, () => { const e = this._entries(r)[0]; return e ? clone(e[2]) : undefined; }); }
      getKey(q) { const r = toRange(q); return this.objectStore._tx._req(this, () => { const e = this._entries(r)[0]; return e ? e[1] : undefined; }); }
      getAll(q, n) { const r = toRange(q); return this.objectStore._tx._req(this, () => this._entries(r).slice(0, n || undefined).map((e) => clone(e[2]))); }
      getAllKeys(q, n) { const r = toRange(q); return this.objectStore._tx._req(this, () => this._entries(r).slice(0, n || undefined).map((e) => e[1])); }
      count(q) { const r = toRange(q); return this.objectStore._tx._req(this, () => this._entries(r).length); }
      openCursor(q, dir) { return openCursor(this.objectStore._tx, this, () => this._entries(toRange(q)).map((e) => ({ key: e[0], primaryKey: e[1], value: e[2] })), dir, true); }
      openKeyCursor(q, dir) { return openCursor(this.objectStore._tx, this, () => this._entries(toRange(q)).map((e) => ({ key: e[0], primaryKey: e[1], value: e[2] })), dir, false); }
    }
    class IDBCursor {
      constructor(req, source, items, dir, withValue) { this._req = req; this.source = source; this._items = items; this._i = 0; this.direction = dir || 'next'; this._wv = withValue; this._set(); }
      _set() { const it = this._items[this._i]; this.key = it && it.key; this.primaryKey = it && it.primaryKey; if (this._wv) this.value = it && clone(it.value); }
      continue(k) {
        this._i++;
        if (k !== undefined) while (this._i < this._items.length && cmp(this._items[this._i].key, k) < 0) this._i++;
        this._step();
      }
      advance(n) { this._i += n; this._step(); }
      _step() {
        const tx = this._req.transaction; tx._pending++;
        setTimeout(() => { this._set(); this._req._r = this._i < this._items.length ? this : null; fire(this._req, 'success'); tx._pending--; tx._maybeFinish(); }, 0);
      }
      update(v) { const st = this.source instanceof IDBIndex ? this.source.objectStore : this.source; return st.put(v, st.keyPath === null ? this.primaryKey : undefined); }
      delete() { const st = this.source instanceof IDBIndex ? this.source.objectStore : this.source; return st.delete(this.primaryKey); }
    }
    const openCursor = (tx, source, items, dir, withValue) => {
      const req = new IDBRequest(source, tx); tx._pending++;
      setTimeout(() => {
        let list = items();
        if (dir === 'prev' || dir === 'prevunique') list = list.reverse();
        const c = new IDBCursor(req, source, list, dir, withValue);
        req._r = list.length ? c : null; req.readyState = 'done'; fire(req, 'success');
        tx._pending--; tx._maybeFinish();
      }, 0);
      return req;
    };
    class IDBObjectStore {
      constructor(tx, data) { this._tx = tx; this._s = data; this.name = data.name; this.keyPath = data.keyPath; this.autoIncrement = data.autoIncrement; this.transaction = tx; }
      get indexNames() { return domStringList([...this._s.indexes.keys()]); }
      _write() { if (this._tx.mode === 'readonly') throw new DOMException('The transaction is read-only.', 'ReadOnlyError'); }
      _store(v, key, noOverwrite) {
        this._write();
        const s = this._s;
        let k = key;
        if (s.keyPath !== null) {
          if (key !== undefined) throw dataErr('key given for an in-line keys store');
          k = evalPath(v, s.keyPath);
          if (k === undefined && s.autoIncrement) { k = s.gen++; if (typeof s.keyPath === 'string' && v && typeof v === 'object') v[s.keyPath] = k; }
        } else if (k === undefined && s.autoIncrement) k = s.gen++;
        if (!validKey(k)) throw dataErr('Evaluating the object store key path did not yield a value.');
        if (typeof k === 'number' && s.autoIncrement && k >= s.gen) s.gen = Math.floor(k) + 1;
        const value = clone(v);
        return this._tx._req(this, () => {
          const [i, found] = s.find(k);
          if (found && noOverwrite) throw new DOMException('Key already exists in the object store.', 'ConstraintError');
          for (const idx of s.indexes.values()) {
            if (!idx.unique) continue;
            const ik = evalPath(value, idx.keyPath);
            if (ik !== undefined && s.records.some(([pk, rv]) => cmp(pk, k) !== 0 && cmp(evalPath(rv, idx.keyPath) ?? null, ik) === 0)) throw new DOMException('Unable to add key to index: at least one key does not satisfy the uniqueness requirements.', 'ConstraintError');
          }
          if (found) s.records[i] = [k, value]; else s.records.splice(i, 0, [k, value]);
          return k;
        });
      }
      put(v, k) { return this._store(v, k, false); }
      add(v, k) { return this._store(v, k, true); }
      _range(q) { const r = toRange(q); return this._s.records.filter(([k]) => !r || r.includes(k)); }
      get(q) { const r = toRange(q); return this._tx._req(this, () => { const e = this._s.records.find(([k]) => r.includes(k)); return e ? clone(e[1]) : undefined; }); }
      getKey(q) { const r = toRange(q); return this._tx._req(this, () => { const e = this._s.records.find(([k]) => r.includes(k)); return e ? e[0] : undefined; }); }
      getAll(q, n) { return this._tx._req(this, () => this._range(q).slice(0, n || undefined).map((e) => clone(e[1]))); }
      getAllKeys(q, n) { return this._tx._req(this, () => this._range(q).slice(0, n || undefined).map((e) => e[0])); }
      count(q) { return this._tx._req(this, () => this._range(q).length); }
      delete(q) { this._write(); const r = toRange(q); return this._tx._req(this, () => { this._s.records = this._s.records.filter(([k]) => !r.includes(k)); return undefined; }); }
      clear() { this._write(); return this._tx._req(this, () => { this._s.records = []; return undefined; }); }
      openCursor(q, dir) { return openCursor(this._tx, this, () => this._range(q).map(([k, v]) => ({ key: k, primaryKey: k, value: v })), dir, true); }
      openKeyCursor(q, dir) { return openCursor(this._tx, this, () => this._range(q).map(([k, v]) => ({ key: k, primaryKey: k, value: v })), dir, false); }
      createIndex(name, keyPath, opts = {}) {
        if (this._tx.mode !== 'versionchange') throw new DOMException('Not in a version change transaction', 'InvalidStateError');
        if (this._s.indexes.has(name)) throw new DOMException('Index exists', 'ConstraintError');
        const d = { name, keyPath, unique: !!opts.unique, multiEntry: !!opts.multiEntry };
        this._s.indexes.set(name, d);
        return new IDBIndex(this, d);
      }
      deleteIndex(name) { this._s.indexes.delete(name); }
      index(name) { const d = this._s.indexes.get(name); if (!d) throw new DOMException('No index named ' + name, 'NotFoundError'); return new IDBIndex(this, d); }
    }
    const domStringList = (arr) => { const l = arr.slice().sort(); l.contains = (x) => l.includes(x); l.item = (i) => l[i] ?? null; return l; };
    class IDBDatabase extends EventTarget {
      constructor(name, data) { super(); this.name = name; this._data = data; this.onversionchange = null; this.onclose = null; this.onabort = null; this.onerror = null; this._closed = false; }
      get version() { return this._data.version; }
      get objectStoreNames() { return domStringList([...this._data.stores.keys()]); }
      transaction(names, mode) {
        if (this._closed) throw new DOMException('The database connection is closing.', 'InvalidStateError');
        names = typeof names === 'string' ? [names] : Array.from(names);
        for (const n of names) if (!this._data.stores.has(n)) throw new DOMException('One of the specified object stores was not found.', 'NotFoundError');
        return new IDBTransaction(this, names, mode === 'readwrite' ? 'readwrite' : 'readonly');
      }
      createObjectStore(name, opts = {}) {
        if (this._data.stores.has(name)) throw new DOMException('Object store ' + name + ' already exists', 'ConstraintError');
        const d = new StoreData(name, opts.keyPath, opts.autoIncrement);
        this._data.stores.set(name, d);
        if (this._upgrade) this._upgrade._names.push(name);
        return new IDBObjectStore(this._upgrade || { mode: 'versionchange', _req: () => null }, d);
      }
      deleteObjectStore(name) { this._data.stores.delete(name); }
      close() { this._closed = true; }
    }
    class IDBFactory {
      open(name, version) {
        name = String(name);
        const req = new IDBOpenDBRequest();
        if (version !== undefined && (!(version >= 1) || !Number.isFinite(+version))) throw new TypeError("Failed to execute 'open' on 'IDBFactory': The version provided must not be 0.");
        setTimeout(() => {
          let data = dbs.get(name);
          if (!data) { data = { version: 0, stores: new Map() }; dbs.set(name, data); }
          const want = version === undefined ? Math.max(1, data.version) : Math.floor(version);
          if (want < data.version) { req._e = new DOMException('The requested version is less than the existing version.', 'VersionError'); req.readyState = 'done'; fire(req, 'error'); return; }
          const db = new IDBDatabase(name, data);
          req._r = db;
          if (want > data.version) {
            const old = data.version; data.version = want;
            const tx = new IDBTransaction(db, [...data.stores.keys()], 'versionchange');
            db._upgrade = tx; req.transaction = tx;
            tx._pending++;
            req.readyState = 'done';
            const e = new Event('upgradeneeded'); e.oldVersion = old; e.newVersion = want;
            try { req.dispatchEvent(e); } catch (err) { reportError(err); }
            tx._pending--;
            tx.addEventListener('complete', () => { db._upgrade = null; req.transaction = null; fire(req, 'success'); });
            tx._maybeFinish();
          } else { req.readyState = 'done'; fire(req, 'success'); }
        }, 0);
        return req;
      }
      deleteDatabase(name) {
        const req = new IDBOpenDBRequest();
        setTimeout(() => { const d = dbs.get(String(name)); dbs.delete(String(name)); req._r = undefined; req.readyState = 'done'; const e = new Event('success'); e.oldVersion = d ? d.version : 0; e.newVersion = null; req.dispatchEvent(e); }, 0);
        return req;
      }
      databases() { return Promise.resolve([...dbs].map(([name, d]) => ({ name, version: d.version }))); }
      cmp(a, b) { if (!validKey(a) || !validKey(b)) throw dataErr('invalid key'); return cmp(a, b); }
    }
    for (const [n, c] of Object.entries({ IDBRequest, IDBOpenDBRequest, IDBFactory, IDBDatabase, IDBTransaction, IDBObjectStore, IDBIndex, IDBCursor, IDBCursorWithValue: IDBCursor, IDBKeyRange })) expose(n, c);
    expose('IDBVersionChangeEvent', class IDBVersionChangeEvent extends Event { constructor(t, o = {}) { super(t, o); this.oldVersion = o.oldVersion || 0; this.newVersion = o.newVersion ?? null; } });
    expose('indexedDB', new IDBFactory());
  }
  if (!G.caches) expose('caches', { open: () => Promise.reject(new DOMException('CacheStorage is not available', 'SecurityError')), match: () => Promise.resolve(undefined), has: () => Promise.resolve(false), keys: () => Promise.resolve([]), delete: () => Promise.resolve(false) });
  // Navigation timing for `performance.getEntriesByType('navigation')`
  if (G.performance) {
    const nav = { name: String(G.location && G.location.href), entryType: 'navigation', startTime: 0, duration: 120, initiatorType: 'navigation', nextHopProtocol: 'h2', workerStart: 0, redirectStart: 0, redirectEnd: 0, fetchStart: 1, domainLookupStart: 1, domainLookupEnd: 1, connectStart: 1, connectEnd: 1, secureConnectionStart: 1, requestStart: 2, responseStart: 40, responseEnd: 50, transferSize: 0, encodedBodySize: 0, decodedBodySize: 0, serverTiming: [], unloadEventStart: 0, unloadEventEnd: 0, domInteractive: 80, domContentLoadedEventStart: 90, domContentLoadedEventEnd: 91, domComplete: 110, loadEventStart: 115, loadEventEnd: 120, type: 'navigate', redirectCount: 0, activationStart: 0, toJSON() { return Object.assign({}, this); } };
    const byType = (t) => (t === 'navigation' ? [nav] : t === 'paint' ? [{ name: 'first-contentful-paint', entryType: 'paint', startTime: 100, duration: 0 }] : []);
    def(G.performance, 'getEntriesByType', byType);
    def(G.performance, 'getEntries', () => [nav]);
    if (!G.performance.timing) def(G.performance, 'timing', { navigationStart: 0, fetchStart: 1, responseStart: 40, responseEnd: 50, domLoading: 60, domInteractive: 80, domContentLoadedEventStart: 90, domContentLoadedEventEnd: 91, domComplete: 110, loadEventStart: 115, loadEventEnd: 120 });
    if (!G.performance.navigation) def(G.performance, 'navigation', { type: 0, redirectCount: 0 });
  }
  if (!G.PerformanceNavigationTiming) iface('PerformanceNavigationTiming');
  if (G.Element) {
    const EP = G.Element.prototype;
    if (!EP.removeAttributeNode) def(EP, 'removeAttributeNode', function (a) { const v = this.getAttributeNode(a.name); this.removeAttribute(a.name); return v || a; });
    if (!EP.setAttributeNode) def(EP, 'setAttributeNode', function (a) { const old = this.getAttributeNode(a.name); this.setAttribute(a.name, a.value); return old; });
    if (!EP.setAttributeNodeNS) def(EP, 'setAttributeNodeNS', function (a) { return this.setAttributeNode(a); });
    if (!EP.getAttributeNodeNS) def(EP, 'getAttributeNodeNS', function (ns, n) { return this.getAttributeNode(n); });
  }
  if (!Document.prototype.createAttribute) def(Document.prototype, 'createAttribute', function (n) { return { name: String(n).toLowerCase(), localName: String(n).toLowerCase(), value: '', nodeType: 2, specified: true, ownerElement: null }; });
  // SVG elements share style/dataset/focus with HTML elements (both are HTMLOrSVGElement)
  if (G.SVGElement && G.HTMLElement) {
    for (const k of ['style', 'dataset', 'tabIndex', 'focus', 'blur', 'nonce', 'autofocus']) {
      if (!Object.getOwnPropertyDescriptor(G.SVGElement.prototype, k)) {
        const d = Object.getOwnPropertyDescriptor(G.HTMLElement.prototype, k);
        if (d) Object.defineProperty(G.SVGElement.prototype, k, d);
      }
    }
  }
  // ---- iframes: a child browsing context approximated by a window that inherits the page's
  // globals and a private, detached document (writes into it never touch the page) ----
  if (G.HTMLElement) {
    const frames = new WeakMap();
    const frameOf = (el) => {
      let f = frames.get(el);
      if (f) return f;
      const doc = G.document;
      const html = doc.createElement('html'), head = doc.createElement('head'), body = doc.createElement('body');
      html.appendChild(head); html.appendChild(body);
      const win = Object.create(G);
      const fdoc = {
        nodeType: 9, readyState: 'complete', contentType: 'text/html', compatMode: 'CSS1Compat', characterSet: 'UTF-8', title: '', cookie: '', referrer: '',
        documentElement: html, head, body, defaultView: win, location: { href: 'about:blank', protocol: 'about:', host: '', hostname: '', pathname: 'blank', search: '', hash: '', origin: 'null' },
        open() { return this; }, close() {}, write(s) { try { body.insertAdjacentHTML('beforeend', String(s)); } catch (e) {} }, writeln(s) { this.write(String(s) + String.fromCharCode(10)); },
        createElement: (t) => doc.createElement(t), createElementNS: (n, t) => doc.createElementNS(n, t), createTextNode: (t) => doc.createTextNode(t), createComment: (t) => doc.createComment(t), createDocumentFragment: () => doc.createDocumentFragment(),
        getElementById: (id) => html.querySelector('#' + CSS.escape(id)), querySelector: (s) => html.querySelector(s), querySelectorAll: (s) => html.querySelectorAll(s), getElementsByTagName: (t) => html.getElementsByTagName(t),
        addEventListener() {}, removeEventListener() {}, dispatchEvent() { return true; }, hasFocus() { return false; },
      };
      const own = { document: fdoc, parent: G, top: G.top || G, frameElement: el, opener: null, name: el.getAttribute('name') || '', length: 0, closed: false, location: fdoc.location };
      for (const k of Object.keys(own)) Object.defineProperty(win, k, { value: own[k], writable: true, configurable: true });
      for (const k of ['window', 'self', 'frames']) Object.defineProperty(win, k, { value: win, writable: true, configurable: true });
      Object.defineProperty(win, 'postMessage', { configurable: true, writable: true, value: (data, origin) => setTimeout(() => { const ev = new MessageEvent('message', { data, origin: G.location.origin, source: G }); G.dispatchEvent && null; win.onmessage && win.onmessage(ev); }, 0) });
      for (const k of ['addEventListener', 'removeEventListener']) Object.defineProperty(win, k, { value: () => {}, writable: true, configurable: true });
      f = { win, doc: fdoc };
      frames.set(el, f);
      return f;
    };
    const isFrame = (el) => el && (el.tagName === 'IFRAME' || el.tagName === 'FRAME');
    for (const P of [G.HTMLIFrameElement, G.HTMLFrameElement, G.HTMLObjectElement].filter(Boolean).map((C) => C.prototype)) {
      Object.defineProperty(P, 'contentWindow', { configurable: true, enumerable: true, get() { return isFrame(this) && this.isConnected ? frameOf(this).win : null; } });
      Object.defineProperty(P, 'contentDocument', { configurable: true, enumerable: true, get() { return isFrame(this) && this.isConnected ? frameOf(this).doc : null; } });
    }
  }
  if (G.performance && !G.performance.clearMarks) {
    const marks = [];
    def(G.performance, 'mark', (name, o = {}) => { const e = { name: String(name), entryType: 'mark', startTime: o.startTime !== undefined ? o.startTime : G.performance.now(), duration: 0, detail: o.detail === undefined ? null : o.detail }; marks.push(e); return e; });
    def(G.performance, 'measure', (name, a, b) => { const find = (n) => { const m = marks.filter((x) => x.name === n).pop(); return m ? m.startTime : 0; }; const s = typeof a === 'string' ? find(a) : (a && a.start) || 0; const e = typeof b === 'string' ? find(b) : G.performance.now(); const m = { name: String(name), entryType: 'measure', startTime: s, duration: e - s, detail: null }; marks.push(m); return m; });
    def(G.performance, 'clearMarks', (n) => { for (let i = marks.length - 1; i >= 0; i--) if (marks[i].entryType === 'mark' && (n === undefined || marks[i].name === n)) marks.splice(i, 1); });
    def(G.performance, 'clearMeasures', (n) => { for (let i = marks.length - 1; i >= 0; i--) if (marks[i].entryType === 'measure' && (n === undefined || marks[i].name === n)) marks.splice(i, 1); });
    def(G.performance, 'clearResourceTimings', () => {});
    def(G.performance, 'setResourceTimingBufferSize', () => {});
    def(G.performance, 'getEntriesByName', (n, t) => marks.filter((m) => m.name === n && (!t || m.entryType === t)));
    const byType = G.performance.getEntriesByType;
    def(G.performance, 'getEntriesByType', (t) => (t === 'mark' || t === 'measure' ? marks.filter((m) => m.entryType === t) : byType(t)));
    if (G.performance.timeOrigin === undefined) def(G.performance, 'timeOrigin', Date.now() - G.performance.now());
    def(G.performance, 'toJSON', () => ({ timeOrigin: G.performance.timeOrigin }));
  }
  if (!G.PerformanceObserver) expose('PerformanceObserver', class PerformanceObserver { constructor(cb) { this._cb = cb; } observe() {} disconnect() {} takeRecords() { return []; } static get supportedEntryTypes() { return ['mark', 'measure', 'navigation', 'paint']; } });
  // the prelude runs before a document exists: patch the prototype, never the instance
  if (G.Document && !Object.getOwnPropertyDescriptor(G.Document.prototype, 'location')) {
    Object.defineProperty(G.Document.prototype, 'location', { configurable: true, enumerable: true, get() { return G.location; }, set(v) { G.location.href = v; } });
  }
})(globalThis);
