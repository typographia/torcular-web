// Host side of the Type-4 wasm JIT, modelled on unkernel's js/core/jit.ts:
// the guest owns pre-allocated `__indirect_function_table` stubs
// (`torcular-content::ps_jit::SLOT_COUNT`), and this host patches one table
// slot with a compiled module's `eval`.  Calls then go through the guest's
// own wasm `call_indirect`: no JS crossing in the hot path.
//
// Control-plane contract (provided by torcular-web's inline JS):
//
//   attach(exports)                    -> bool (false: no exported table)
//   compile(ptr, len, table_slot, flags) -> i32 (0 installed, -1 failed)
//   free(table_slot)                   -> void (restore the stub)
//
// `ptr/len` are in the main module's shared memory.  The generated module
// imports `env.memory`; its math imports are bound to the main module's raw
// `__torcular_ps_*` wasm exports when present (direct wasm→wasm calls), with
// Math.* only as a standalone/diagnostic fallback.  `compileBytes`/`eval`
// remain for the standalone host demo where no table is available.

const MATH = {
  sin: Math.sin,
  cos: Math.cos,
  ln: Math.log,
  log: Math.log10,
  exp: Math.exp,
  atan2: Math.atan2,
  pow: Math.pow,
};

const MATH_EXPORTS = {
  sin: '__torcular_ps_sin',
  cos: '__torcular_ps_cos',
  ln: '__torcular_ps_ln',
  log: '__torcular_ps_log',
  exp: '__torcular_ps_exp',
  atan2: '__torcular_ps_atan2',
  pow: '__torcular_ps_pow',
};

export function createPsJitHost({
  memory = null,
  log = () => {},
  maxLogs = 8,
  imageDecode = null,
  fileOp = null,
} = {}) {
  const memorySource =
    typeof memory === 'function' ? memory : memory ? () => memory : null;
  let imageDecodeHook = typeof imageDecode === 'function' ? imageDecode : null;
  let fileOpHook = typeof fileOp === 'function' ? fileOp : null;
  let attachedMemory = null;
  let attachedExports = null;
  let mathExports = null;
  let table = null;
  const saved = new Map();
  const bindings = new Map();
  const instances = new Map();
  let logged = 0;
  const stats = {
    compiles: 0,
    frees: 0,
    failures: 0,
    bytes: 0,
    compileMs: 0,
    evalCalls: 0,
    evalFailures: 0,
    tablePatches: 0,
    mathSource: 'unset',
    imageHook: false,
    fileHook: false,
  };
  const note = (message) => {
    if (logged++ < maxLogs) log(`[ps-jit] ${message}`);
  };
  const getMemory = () => {
    if (attachedMemory) return attachedMemory;
    if (memorySource) return memorySource();
    throw new Error('ps-jit host memory is not attached');
  };
  const mathEnv = () => {
    const memory = getMemory();
    const env = { memory };
    let wasmMath = true;
    for (const [name, fallback] of Object.entries(MATH)) {
      const prefix = MATH_EXPORTS[name];
      const raw = mathExports?.[name]
        ?? attachedExports?.[prefix]
        ?? attachedExports?.[Object.keys(attachedExports || {}).find(
          (key) => key.startsWith(`${prefix}_`),
        )];
      if (typeof raw === 'function') env[name] = raw;
      else {
        wasmMath = false;
        env[name] = fallback;
      }
    }
    if (stats.mathSource === 'unset') stats.mathSource = wasmMath ? 'wasm' : 'js-fallback';
    if (imageDecodeHook) {
      env.__torcular_ps_image_decode = (...args) => imageDecodeHook(...args);
      stats.imageHook = true;
    }
    if (fileOpHook) {
      env.__torcular_ps_file_op = (...args) => fileOpHook(...args);
      stats.fileHook = true;
    }
    return env;
  };

  /** Bind to the guest's exported memory and function table. */
  function attach(exportsObject) {
    if (!exportsObject || !(exportsObject.memory instanceof WebAssembly.Memory)) {
      note('attach: exports object has no WebAssembly.Memory');
      return false;
    }
    attachedMemory = exportsObject.memory;
    attachedExports = exportsObject;
    mathExports = {};
    for (const [name, prefix] of Object.entries(MATH_EXPORTS)) {
      const key = Object.keys(exportsObject).find(
        (candidate) => candidate === prefix || candidate.startsWith(`${prefix}_`),
      );
      if (key && typeof exportsObject[key] === 'function') mathExports[name] = exportsObject[key];
    }
    const candidate = exportsObject.__indirect_function_table;
    table = candidate instanceof WebAssembly.Table ? candidate : null;
    if (!table) note('attach: exports has no __indirect_function_table (build with --keep-lld-exports)');
    return table !== null;
  }

  function compileBytes(bytes, slot, { tableMode = table !== null } = {}) {
    const t0 = performance.now();
    try {
      if (!(bytes instanceof Uint8Array) || bytes.length === 0) throw new Error('empty module');
      const module = new WebAssembly.Module(bytes);
      const instance = new WebAssembly.Instance(module, { env: mathEnv() });
      const entry = instance.exports.eval;
      if (typeof entry !== 'function') throw new Error('module exports no eval');
      if (tableMode) {
        if (!table) throw new Error('no function table attached');
        if (!saved.has(slot)) saved.set(slot, table.get(slot));
        table.set(slot, entry);
        bindings.set(slot, instance);
        stats.tablePatches++;
      } else {
        if (instances.has(slot)) stats.frees++;
        instances.set(slot, instance);
      }
      stats.compiles++;
      stats.bytes += bytes.length;
      return 0;
    } catch (error) {
      stats.failures++;
      note(`compile slot ${slot} failed: ${error?.message ?? error}`);
      return -1;
    } finally {
      stats.compileMs += performance.now() - t0;
    }
  }

  function compile(ptr, len, slot) {
    try {
      const buffer = getMemory().buffer;
      const p = Number(ptr) >>> 0;
      const n = Number(len) >>> 0;
      if (!(n > 0 && p + n <= buffer.byteLength)) throw new Error(`bad module range ${p}+${n}`);
      const view = new Uint8Array(buffer, p, n);
      // WebAssembly.Module takes a copy; shared views need an explicit slice
      // on engines that reject SharedArrayBuffer-backed views.
      return compileBytes(buffer instanceof ArrayBuffer ? view : view.slice(), slot);
    } catch (error) {
      stats.failures++;
      note(`compile slot ${slot} failed: ${error?.message ?? error}`);
      return -1;
    }
  }

  // Map-mode evaluation for the standalone demo; the browser path never calls
  // this because the guest invokes the patched table slot directly.
  function evaluate(slot, scratch, inPtr, outPtr, count) {
    const instance = instances.get(slot);
    if (!instance) return -1;
    try {
      const status = instance.exports.eval(scratch, inPtr, outPtr, count) | 0;
      stats.evalCalls++;
      return status;
    } catch (error) {
      stats.evalFailures++;
      note(`eval slot ${slot} failed: ${error?.message ?? error}`);
      return -1;
    }
  }

  function free(slot) {
    if (table && saved.has(slot)) {
      table.set(slot, saved.get(slot));
      saved.delete(slot);
      bindings.delete(slot);
      stats.frees++;
    } else if (instances.delete(slot)) {
      stats.frees++;
    } else {
      note(`free of empty slot ${slot}`);
    }
  }

  return {
    stats,
    attach,
    compile,
    compileBytes,
    eval: evaluate,
    free,
    setImageDecode(fn) {
      imageDecodeHook = typeof fn === 'function' ? fn : null;
    },
    setFileOp(fn) {
      fileOpHook = typeof fn === 'function' ? fn : null;
    },
    imports: {
      ps_jit_compile: (ptr, len, slot) => compile(ptr, len, slot),
      ps_jit_free: (slot) => free(slot),
    },
  };
}

/**
 * Install the process/worker-global host object read by torcular-web's
 * `src/ps_jit.rs`.  `attach(exports)` receives the raw wasm-bindgen exports
 * object (with `memory` and, under `--keep-lld-exports`, the indirect table).
 */
export function installPsJitHost(options = {}) {
  if (globalThis.__torcularPsJit) return globalThis.__torcularPsJit;
  const hooks = globalThis.__torcularPsJitHooks || {};
  const host = createPsJitHost({
    log: (message) => console.warn(message),
    imageDecode: options.imageDecode ?? hooks.imageDecode ?? null,
    fileOp: options.fileOp ?? hooks.fileOp ?? null,
  });
  const api = {
    attach: (exports) => host.attach(exports),
    compile: (ptr, len, slot) => host.compile(ptr, len, slot),
    free: host.free,
    stats: host.stats,
    setImageDecode: host.setImageDecode,
    setFileOp: host.setFileOp,
  };
  globalThis.__torcularPsJit = api;
  return api;
}
