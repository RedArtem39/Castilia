// Run test262 tests in V8 (Node's vm module) with the same rules as examples/t262.rs:
// one run per test, strict only for onlyStrict, sloppy otherwise.
// usage: node --experimental-vm-modules tools/test262_node.js TEST262_ROOT LIST
'use strict';
const fs = require('fs'), path = require('path'), vm = require('vm');
const [root, listFile] = process.argv.slice(2);
const H = n => { try { return fs.readFileSync(path.join(root, 'harness', n), 'utf8'); } catch { return ''; } };
function meta(src) {
  const m = { includes: [], flags: [], negative: null };
  const s = src.indexOf('/*---'), e = src.indexOf('---*/', s);
  if (s < 0 || e < 0) return m;
  let key = '';
  for (const line of src.slice(s + 5, e).split('\n')) {
    const t = line.trim();
    if (!/^\s/.test(line) && t.includes(':')) {
      key = t.slice(0, t.indexOf(':')).trim();
      const v = t.slice(t.indexOf(':') + 1).trim();
      const list = v.replace(/^\[|\]$/g, '').split(',').map(x => x.trim()).filter(Boolean);
      if (key === 'includes' && v.startsWith('[')) m.includes = list;
      if (key === 'flags' && v.startsWith('[')) m.flags = list;
      if (key === 'negative') m.negative = {};
    } else if (t.startsWith('- ')) {
      if (key === 'includes') m.includes.push(t.slice(2).trim());
      if (key === 'flags') m.flags.push(t.slice(2).trim());
    } else if (key === 'negative') {
      if (t.startsWith('phase:')) m.negative.phase = t.slice(6).trim();
      if (t.startsWith('type:')) m.negative.type = t.slice(5).trim();
    }
  }
  return m;
}
function makeContext(out) {
  // microtasks run inside evaluation so the timeout also stops runaway promise jobs
  const ctx = vm.createContext({}, { microtaskMode: 'afterEvaluate' });
  const g = vm.runInContext('globalThis', ctx);
  g.print = x => out.push(String(x));
  g.console = { log: x => out.push(String(x)) };
  const $262 = {
    global: g, gc() {}, agent: {},
    evalScript(src) { return vm.runInContext(src, ctx); },
    detachArrayBuffer(b) { structuredClone(b, { transfer: [b] }); },
    createRealm() { return makeContext(out).$262; },
  };
  g.$262 = $262;
  return { ctx, $262 };
}
async function runOne(rel) {
  const src = fs.readFileSync(path.join(root, rel), 'utf8');
  const m = meta(src);
  const has = f => m.flags.includes(f);
  const out = [];
  const { ctx } = makeContext(out);
  let pre = '';
  if (!has('raw')) {
    pre += H('assert.js') + H('sta.js');
    if (has('async')) pre += H('doneprintHandle.js');
    for (const i of m.includes) pre += H(i) + '\n';
  }
  let err = null;
  try {
    vm.runInContext(pre, ctx);
    if (has('module')) {
      const cache = new Map();
      const load = (file) => {
        if (cache.has(file)) return cache.get(file);
        const mod = new vm.SourceTextModule(fs.readFileSync(file, 'utf8'), { context: ctx, identifier: file });
        cache.set(file, mod);
        return mod;
      };
      const mod = load(path.join(root, rel));
      await mod.link((spec, ref) => load(path.resolve(path.dirname(ref.identifier), spec)));
      await mod.evaluate({ timeout: 5000 });
    } else {
      const body = has('onlyStrict') ? '"use strict";\n' + src : src;
      new vm.Script(body, { filename: rel }).runInContext(ctx, { timeout: 5000 });
    }
    if (has('async')) {
      // drain the context's microtask queue (afterEvaluate mode) with a bounded evaluation
      for (let i = 0; i < 40 && !out.some(l => /Test262:Async/.test(l)); i++) {
        vm.runInContext('0', ctx, { timeout: 2000 });
        await new Promise(r => setTimeout(r, 5));
      }
    }
  } catch (e) { err = e; }
  const name = e => (e && e.constructor && e.constructor.name) || (e && e.name) || String(e);
  if (m.negative) {
    if (!err) return 'FAIL expected ' + m.negative.type + ', no error';
    return name(err) === m.negative.type ? 'PASS' : 'FAIL expected ' + m.negative.type + ', got ' + name(err);
  }
  if (err) return 'FAIL ' + name(err) + ': ' + String(err && err.message).slice(0, 120).replace(/\n/g, ' ');
  if (has('async')) {
    if (out.some(l => l.includes('Test262:AsyncTestComplete'))) return 'PASS';
    return 'FAIL ' + (out.find(l => l.includes('Test262:AsyncTestFailure')) || 'async test did not finish').slice(0, 120);
  }
  return 'PASS';
}
(async () => {
  for (const rel of fs.readFileSync(listFile, 'utf8').split('\n').map(s => s.trim()).filter(Boolean)) {
    let r;
    try { r = await runOne(rel); } catch (e) { r = 'FAIL runner ' + e; }
    process.stdout.write(`T262 ${rel} ${r}\n`);
  }
})();
