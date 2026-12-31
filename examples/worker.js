// Tile-rendering worker for Torcular's wasm core.
//
// The worker owns the `TorcularDocument` handle: the PDF is parsed once and
// each page raster is cached, so scrolling/zooming only rasterises new tiles.
// The main thread transfers an `OffscreenCanvas` once; this worker fills it
// with `putImageData`, which replaces pixels (no compositing) — the
// straight-alpha bytes from `render_tile` are exactly what ImageData wants.
// A page that fits one raster (<= 48 MB and <= 4096 px per side) is rendered
// and uploaded in one call unless it is heavy, in which case it streams in
// horizontal bands so the top paints early; larger pages fall back to 256 px
// tiles so the working set stays bounded.
//
// Messages in:
//   {type: 'open',   id, bytes}                      ArrayBuffer, transferred
//   {type: 'open-file', id, file[, password, editing, ranged]} File/Blob
//   {type: 'open-url',  id, url[, password, editing, ranged]}  fetched here
//   {type: 'render', id, page, dpi[, canvas][, renderer]}
//                                                    canvas only on first render;
//                                                    renderer='windfoil' opts into
//                                                    the WebGL2 windfoil bridge
//   {type: 'page-content', id, page}                  PSPC bytes + crop geometry
//   {type: 'text',   id, page}                        selectable line geometry
//   {type: 'release', id, pages}                      free page bitmaps/caches
//   {type: 'cancel',  id, pages}                      stop queued renders
//   {type: 'cache-clear', id, kind}                   clear a named cache
//   {type: 'cache-limits', id, limits}                set cache budgets
//   {type: 'close',  id}                              drop the document
//   {type: 'invalidate', id, page}
//   {type: 'annotations', id[, page]}                 list annotations (all when page omitted)
//   {type: 'highlight', id, page, rects, contents, incremental} -> {type: 'saved', id, bytes}
//   {type: 'ink',       id, page, strokes, color, borderWidth, incremental} -> {type: 'saved', id, bytes}
//   {type: 'freetext',  id, page, rect, text, fontSize, color?, incremental} -> {type: 'saved', id, bytes}
//   {type: 'annotate-spec', id, spec, incremental}    create/edit/delete via JSON spec
//   {type: 'edit-annotation', id, annotationId, page, edits, incremental} -> {type: 'saved', id, bytes}
//   {type: 'save-current', id}                        download bytes of the edited handle
//   {type: 'page-matrices', id}                       display -> user affine per page
//   {type: 'a11y', id}                                accessibility report (null if untagged)
//   {type: 'xfdf-out', id}                            export current field values
//   {type: 'xfdf-in',  id, xml}                       apply values and save
//   {type: 'sign', id, keyPem, certPem, reason?, location?, field?, options?}
//   {type: 'sign', id, pkcs12, password?, reason?, location?, field?, options?}
//                                                    sign with PEM or PKCS#12
//   Responses carrying a caller `requestId` echo it back (and mutate the
//   editing handle after every save so chained edits build on prior bytes).
// Messages out:
//   {type: 'ready',      id, pages}
//   {type: 'read',       id, loaded, total}          data ingest progress
//   {type: 'progress',   id, done, total}
//   {type: 'done',       id, page, version, width, height}
//   {type: 'text',       id, page, width, height, lines}
//   {type: 'page-content', id, page, bytes, geometry[, error]}
//   {type: 'xfdf',       id, xml}
//   {type: 'saved',      id, bytes}                    transferable PDF bytes
//   {type: 'error',      id, message}

import { installPsJitHost } from './ps-jit-host.mjs';
import init, {
  TorcularDocument,
  verify_signatures,
  verify_signatures_with_trust,
  verify_signatures_with_trust_pem,
} from './pkg/torcular_web.js';
import { PdfFileRangeReader, PdfStreamLoader, PdfUrlRangeReader } from './loader.js';
import { PriorityQueue } from './render-queue.js';
import { createWindfoilWebGL2 } from './windfoil-webgl2.js';

installPsJitHost();
let ready = null;
const documents = new Map();

/// Scripts (AcroForm actions, XFA calculations) run in the browser's own JS
/// realm through the provider; the wasm build never embeds QuickJS.
function attachHostJs(document) {
  if (typeof document.set_js_provider === 'function') {
    document.set_js_provider((code) => (0, eval)(code));
  }
  return document;
}

function withRequestId(message, payload) {
  return message?.requestId === undefined ? payload : { ...payload, requestId: message.requestId };
}

/// Replaces the worker's editing handle with the bytes just saved so the
/// next edit builds on the previous one (incremental revisions chain and a
/// full rewrite starts from the latest state) while rendered page canvases
/// and the viewer's scroll position/state stay intact.
function replaceEditingDocument(id, document, bytes) {
  const next = attachHostJs(TorcularDocument.open_for_editing(bytes.slice()));
  try {
    document?.free();
  } catch {
    // already released
  }
  documents.set(id, next);
  return next;
}

function postSaved(message, document, bytes, extra = {}) {
  replaceEditingDocument(message.id, document, bytes);
  self.postMessage(
    withRequestId(message, { type: 'saved', id: message.id, bytes, ...extra }),
    [bytes.buffer],
  );
}

// Where a document came from, for the on-demand signature report.
const sources = new Map();
// Transferred OffscreenCanvas per rendered page.  The viewer releases pages
// outside its ~10-page window (`release`), which zeroes the bitmap here; the
// handle stays so a later render can reuse it.
const canvases = new Map();
// Render jobs the viewer no longer needs (the page scrolled away before its
// turn).  The tile loop checks this between yields and frees the bitmap.
const cancelled = new Set();
// Newest render request token per document:page.  A queued render whose token
// was superseded is skipped, so a jump never renders an older copy first.
const renderTokens = new Map();

// One CPU-heavy job at a time (page raster, thumbnail, text extraction).  The
// handlers are async and yield between tiles, so without this a thumbnail
// requested by the sidebar can run inside the first page's render and delay
// its paint.  Cancellation still arrives immediately: it is handled outside
// the queue and only flips a flag the running job checks.
// Priority CPU queue: lower numbers run first.  Interactive render requests
// and jumps use priority 0, visible pages 2, prefetch 5, text 15 and
// thumbnails 20.  A single worker thread still executes jobs serially.
const cpuQueue = new PriorityQueue();
const workerCounters = {
  renderStarted: 0,
  renderDone: 0,
  renderCancelled: 0,
  renderSuperseded: 0,
  thumbnailStarted: 0,
  thumbnailDone: 0,
  gpuCopies: 0,
  windfoilRenders: 0,
  windfoilFallbacks: 0,
};
function queueCpu(task, priority = 5) {
  return cpuQueue.enqueue(task, priority);
}

async function core() {
  if (!ready) {
    // wasm-bindgen `--target web` output; resolves once per worker.
    ready = init();
  }
  await ready;
}

function webglSurface(canvas) {
  if (canvas.__torcularGl !== undefined) {
    return canvas.__torcularGl;
  }
  let gl = null;
  try {
    gl = canvas.getContext('webgl2', {
      alpha: true,
      premultipliedAlpha: false,
      antialias: false,
      depth: false,
      stencil: false,
      desynchronized: false,
      // A worker render yields (setTimeout) between tile batches; with the
      // default preserveDrawingBuffer:false the compositor clears the drawing
      // buffer on every yield, so only the last batch survives (a tall page
      // showed just its bottom rows).  Keep the buffer across yields.
      preserveDrawingBuffer: true,
      powerPreference: 'high-performance',
    });
  } catch (error) {
    gl = null;
  }
  if (!gl) {
    canvas.__torcularGl = null;
    return null;
  }
  const vertexSource = [
    '#version 300 es',
    'in vec2 a_pos;',
    'in vec2 a_uv;',
    'out vec2 v_uv;',
    'void main() { v_uv = a_uv; gl_Position = vec4(a_pos, 0.0, 1.0); }',
  ].join('\n');
  const fragmentSource = [
    '#version 300 es',
    'precision mediump float;',
    'in vec2 v_uv;',
    'uniform sampler2D u_tex;',
    'out vec4 outColor;',
    'void main() { outColor = texture(u_tex, v_uv); }',
  ].join('\n');
  const compile = (type, source) => {
    const shader = gl.createShader(type);
    gl.shaderSource(shader, source);
    gl.compileShader(shader);
    if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
      throw new Error(gl.getShaderInfoLog(shader) || 'shader compile failed');
    }
    return shader;
  };
  try {
    const program = gl.createProgram();
    gl.attachShader(program, compile(gl.VERTEX_SHADER, vertexSource));
    gl.attachShader(program, compile(gl.FRAGMENT_SHADER, fragmentSource));
    gl.linkProgram(program);
    if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
      throw new Error(gl.getProgramInfoLog(program) || 'program link failed');
    }
    const buffer = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
    gl.bufferData(
      gl.ARRAY_BUFFER,
      new Float32Array([-1, -1, 0, 0, 1, -1, 1, 0, -1, 1, 0, 1, 1, 1, 1, 1]),
      gl.STATIC_DRAW,
    );
    const stride = 4 * 4;
    const position = gl.getAttribLocation(program, 'a_pos');
    const uv = gl.getAttribLocation(program, 'a_uv');
    gl.enableVertexAttribArray(position);
    gl.vertexAttribPointer(position, 2, gl.FLOAT, false, stride, 0);
    gl.enableVertexAttribArray(uv);
    gl.vertexAttribPointer(uv, 2, gl.FLOAT, false, stride, 2 * 4);
    gl.useProgram(program);
    gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, true);
    const surface = {
      kind: 'webgl',
      gl,
      // One texture per uploaded block size.  Bands, tiles and previews of a
      // given size reuse the texture storage through texSubImage2D instead of
      // asking the driver to create/respecify a texture for every upload.
      textures: new Map(),
      width: canvas.width,
      height: canvas.height,
    };
    canvas.__torcularGl = surface;
    return surface;
  } catch (error) {
    console.warn('WebGL2 unavailable, using Canvas2D:', error);
    canvas.__torcularGl = null;
    return null;
  }
}

function webglBlockTexture(surface, width, height) {
  const key = `${width}x${height}`;
  let entry = surface.textures.get(key);
  if (entry) return entry;
  const gl = surface.gl;
  const texture = gl.createTexture();
  gl.bindTexture(gl.TEXTURE_2D, texture);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
  entry = { texture, allocated: false };
  surface.textures.set(key, entry);
  return entry;
}

function releaseWebglTextures(surface, width, height) {
  if (!surface || (surface.width === width && surface.height === height)) return;
  for (const entry of surface.textures.values()) {
    surface.gl.deleteTexture(entry.texture);
  }
  surface.textures.clear();
  surface.width = width;
  surface.height = height;
}

function uploadWebglTexture(surface, width, height, pixels) {
  const gl = surface.gl;
  const entry = webglBlockTexture(surface, width, height);
  gl.bindTexture(gl.TEXTURE_2D, entry.texture);
  if (entry.allocated) {
    gl.texSubImage2D(
      gl.TEXTURE_2D,
      0,
      0,
      0,
      width,
      height,
      gl.RGBA,
      gl.UNSIGNED_BYTE,
      pixels,
    );
  } else {
    gl.texImage2D(
      gl.TEXTURE_2D,
      0,
      gl.RGBA,
      width,
      height,
      0,
      gl.RGBA,
      gl.UNSIGNED_BYTE,
      pixels,
    );
    entry.allocated = true;
  }
}

// Uploads one straight-alpha RGBA block.  `pixels` is the Uint8Array that
// wasm-bindgen already copied out of wasm memory (straight alpha, exactly the
// format ImageData and an RGBA texture want).  The ImageData path wraps that
// buffer in a Uint8ClampedArray view instead of copying it again, and the
// WebGL path hands the same view to texImage2D/texSubImage2D untouched.
function uploadBlock(surface, context, x, top, glY, width, height, pixels) {
  if (surface?.kind === 'webgpu') {
    webgpuTile(surface, x, top, width, height, pixels);
    return;
  }
  if (surface) {
    const gl = surface.gl;
    uploadWebglTexture(surface, width, height, pixels);
    // WebGL's origin is bottom-left; the raster is top-down.
    gl.viewport(x, glY, width, height);
    gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
  } else {
    const clamped = new Uint8ClampedArray(
      pixels.buffer,
      pixels.byteOffset,
      pixels.length,
    );
    context.putImageData(new ImageData(clamped, width, height), x, top);
  }
}

// Uploads a low-resolution full-page preview stretched over the page canvas.
// The follow-up high-resolution bands overwrite it band by band, so the
// reader sees the page layout almost immediately after the display list.
function uploadPreview(surface, context, width, height, pixels, pw, ph) {
  if (surface?.kind === 'webgpu') {
    return;
  }
  if (surface) {
    const gl = surface.gl;
    uploadWebglTexture(surface, pw, ph, pixels);
    gl.viewport(0, 0, width, height);
    gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
  } else {
    const clamped = new Uint8ClampedArray(pixels.buffer, pixels.byteOffset, pixels.length);
    const image = new ImageData(clamped, pw, ph);
    const preview = new OffscreenCanvas(pw, ph);
    preview.getContext('2d').putImageData(image, 0, 0);
    context.imageSmoothingEnabled = true;
    context.drawImage(preview, 0, 0, width, height);
  }
}

// Largest raster the engine will keep as one full-page buffer (48 MB of RGBA)
// and the largest single tile it accepts.  A page inside both limits renders
// and uploads in one call; anything larger falls back to tiles so the working
// set stays bounded.
const FULL_RASTER_BYTES = 48 * 1024 * 1024;
const MAX_TILE = 4096;
// Pages whose display list is expensive to raster (heavy vector/image pages)
// or whose bitmap is large stream in horizontal bands: the first band uploads
// as soon as the display list exists, so the top of the page paints while the
// rest is still rasterising instead of waiting for the full page.
const PROGRESSIVE_DISPLAY_BYTES = 4 * 1024 * 1024;
const PROGRESSIVE_PIXELS = 2 * 1000 * 1000;
const PROGRESSIVE_BAND_PX = 96;
// First band of a heavy page is shorter so the top of the visible area paints
// sooner; the remaining bands use the normal size.
const PROGRESSIVE_FIRST_BAND_PX = 48;

/// Orders the 96 px bands of a page so the viewer's visible slice paints
/// first (beginning at the visible top, not the band boundary), with a short
/// first band, then fills the rest outward from the viewport.  `viewport` is
/// an optional `{top, bottom}` fraction of the page height in device pixels
/// (0..1).  Every band still covers the page exactly once, so the finished
/// canvas is identical regardless of ordering.
function planBands(height, viewport) {
  const bands = [];
  for (let y = 0; y < height; y += PROGRESSIVE_BAND_PX) {
    bands.push({ y, h: Math.min(PROGRESSIVE_BAND_PX, height - y) });
  }
  if (!viewport) {
    if (bands.length > 0 && bands[0].h > PROGRESSIVE_FIRST_BAND_PX) {
      const first = bands.shift();
      bands.unshift(
        { y: first.y, h: PROGRESSIVE_FIRST_BAND_PX },
        { y: first.y + PROGRESSIVE_FIRST_BAND_PX, h: first.h - PROGRESSIVE_FIRST_BAND_PX },
      );
    }
    return coalesceBands(bands, PROGRESSIVE_BAND_PX * 4);
  }
  const top = Math.max(0, Math.min(height, Math.round(viewport.top * height)));
  const bottom = Math.max(top, Math.min(height, Math.round(viewport.bottom * height)));
  if (bottom <= top) {
    return planBands(height, null);
  }
  const visible = [];
  const rest = [];
  for (const band of bands) {
    if (band.y < bottom && band.y + band.h > top) {
      visible.push(band);
    } else {
      rest.push(band);
    }
  }
  if (visible.length > 0) {
    const first = visible[0];
    if (top > first.y + 8 && top < first.y + first.h) {
      const tail = { y: top, h: first.y + first.h - top };
      const head = { y: first.y, h: top - first.y };
      visible[0] = tail;
      rest.push(head);
    } else if (first.h > PROGRESSIVE_FIRST_BAND_PX) {
      visible.splice(
        0,
        1,
        { y: first.y, h: PROGRESSIVE_FIRST_BAND_PX },
        { y: first.y + PROGRESSIVE_FIRST_BAND_PX, h: first.h - PROGRESSIVE_FIRST_BAND_PX },
      );
    }
  }
  const distance = (band) => {
    if (band.y >= bottom) {
      return band.y - bottom;
    }
    if (band.y + band.h <= top) {
      return top - (band.y + band.h);
    }
    return 0;
  };
  rest.sort((a, b) => distance(a) - distance(b) || a.y - b.y);
  // Keep the visible remaining bands at a modest 192 px cap so the viewport
  // updates in steps, while offscreen bands coalesce into much larger strips
  // (up to 768 px) to minimise repeated display-list walks.
  const visibleBands = coalesceBands(visible, PROGRESSIVE_BAND_PX * 2, true);
  const restBands = coalesceBands(rest, PROGRESSIVE_BAND_PX * 8, false);
  return visibleBands.concat(restBands);
}

// Merge consecutive bands up to `maxHeight`.  `keepFirst` preserves a small
// leading band for the earliest paint; without it (offscreen rest bands) even
// the first band can coalesce.
function coalesceBands(bands, maxHeight, keepFirst = true) {
  if (bands.length <= 1) return bands;
  const out = keepFirst ? [bands[0]] : [];
  for (let index = keepFirst ? 1 : 0; index < bands.length; index += 1) {
    const band = bands[index];
    const last = out.length ? out[out.length - 1] : null;
    const adjacent =
      last && (last.y + last.h === band.y || band.y + band.h === last.y);
    if (adjacent && last.h + band.h <= maxHeight) {
      if (band.y < last.y) last.y = band.y;
      last.h += band.h;
    } else {
      out.push({ ...band });
    }
  }
  return out;
}

function canRenderWholePage(width, height) {
  return (
    width <= MAX_TILE &&
    height <= MAX_TILE &&
    width * height * 4 <= FULL_RASTER_BYTES
  );
}

// WebGPU surface: the browser's Vulkan/D3D12/Metal path.  On Linux desktop
// Chrome and Firefox both run WebGPU on Vulkan, so this is what "the Vulkan
// branch" means once the engine is inside a wasm sandbox; WebGL2 is the
// fallback where WebGPU is absent (Firefox ships it on Windows only as of
// 141, Chrome has it everywhere, Safari from 26).  Tiles are copied into one
// page-sized `rgba8unorm` texture and composited as straight-alpha content,
// matching the WebGL2 path's `premultipliedAlpha: false`.
function gpuShader() {
  return [
    'struct VSOut { @builtin(position) pos: vec4f, @location(0) uv: vec2f };',
    '@vertex fn vs(@builtin(vertex_index) i: u32) -> VSOut {',
    '  var p = array<vec2f, 6>(vec2f(-1.0, -1.0), vec2f(1.0, -1.0), vec2f(-1.0, 1.0),',
    '                           vec2f(-1.0, 1.0), vec2f(1.0, -1.0), vec2f(1.0, 1.0));',
    '  var o: VSOut;',
    '  o.pos = vec4f(p[i], 0.0, 1.0);',
    '  o.uv = vec2f((p[i].x + 1.0) * 0.5, (1.0 - p[i].y) * 0.5);',
    '  return o;',
    '}',
    '@group(0) @binding(0) var tex: texture_2d<f32>;',
    '@group(0) @binding(1) var samp: sampler;',
    '@fragment fn fs(in: VSOut) -> @location(0) vec4f {',
    '  let c = textureSample(tex, samp, in.uv);',
    '  return vec4f(c.rgb * c.a, c.a);',
    '}',
  ].join('\n');
}

async function webgpuSurface(canvas) {
  if (canvas.__torcularGpu !== undefined) {
    return canvas.__torcularGpu;
  }
  if (!navigator.gpu) {
    canvas.__torcularGpu = null;
    return null;
  }
  try {
    const adapter = await navigator.gpu.requestAdapter();
    if (!adapter) {
      throw new Error('no WebGPU adapter');
    }
    const device = await adapter.requestDevice();
    const context = canvas.getContext('webgpu');
    if (!context) {
      throw new Error('no webgpu context');
    }
    const format = navigator.gpu.getPreferredCanvasFormat();
    context.configure({ device, format, alphaMode: 'premultiplied' });
    const module = device.createShaderModule({ code: gpuShader() });
    const pipeline = device.createRenderPipeline({
      layout: 'auto',
      vertex: { module, entryPoint: 'vs' },
      fragment: { module, entryPoint: 'fs', targets: [{ format }] },
      primitive: { topology: 'triangle-list' },
    });
    const sampler = device.createSampler({ magFilter: 'linear', minFilter: 'linear' });
    const surface = {
      kind: 'webgpu',
      device,
      context,
      pipeline,
      sampler,
      format,
      texture: null,
      textureView: null,
      bindGroup: null,
      size: [0, 0],
    };
    canvas.__torcularGpu = surface;
    return surface;
  } catch (error) {
    console.warn('WebGPU unavailable, falling back:', error);
    canvas.__torcularGpu = null;
    return null;
  }
}

function webgpuResize(surface, width, height) {
  if (surface.size[0] === width && surface.size[1] === height) {
    return;
  }
  surface.texture?.destroy();
  surface.texture = surface.device.createTexture({
    size: [width, height],
    format: 'rgba8unorm',
    usage: GPUTextureUsage.TEXTURE_BINDING | GPUTextureUsage.COPY_DST,
  });
  surface.textureView = surface.texture.createView();
  surface.bindGroup = surface.device.createBindGroup({
    layout: surface.pipeline.getBindGroupLayout(0),
    entries: [
      { binding: 0, resource: surface.textureView },
      { binding: 1, resource: surface.sampler },
    ],
  });
  surface.size = [width, height];
}

function webgpuPass(surface, clear, x, y, width, height) {
  const encoder = surface.device.createCommandEncoder();
  const pass = encoder.beginRenderPass({
    colorAttachments: [
      {
        view: surface.context.getCurrentTexture().createView(),
        loadOp: clear ? 'clear' : 'load',
        storeOp: 'store',
        clearValue: { r: 0, g: 0, b: 0, a: 0 },
      },
    ],
  });
  if (!clear) {
    pass.setPipeline(surface.pipeline);
    pass.setBindGroup(0, surface.bindGroup);
    pass.setViewport(x, y, width, height, 0, 1);
    pass.draw(6);
  }
  pass.end();
  surface.device.queue.submit([encoder.finish()]);
}

/// Upload one tile into the page-sized texture.  Presentation is a separate,
/// single pass ([`webgpuPresent`]): `getCurrentTexture()` returns a fresh
/// swap-chain image per submit, so clearing/drawing once per tile presented
/// only the last tile and left earlier ones (and the clear) behind.
function webgpuTile(surface, x, y, width, height, pixels) {
  surface.device.queue.writeTexture(
    { texture: surface.texture },
    pixels,
    { bytesPerRow: width * 4, rowsPerImage: height },
    { x, y, width, height },
  );
}

/// One clear + one full-page quad: the whole page is presented in a single
/// submit, straight-alpha texture times alpha (premultiplied swap chain).
function webgpuPresent(surface, width, height) {
  webgpuPass(surface, true, 0, 0, width, height);
}

// A small pool of reusable GPU contexts.  A WebGL2 context per page hits the
// browser's active-context cap (~16) once the persistent page cache holds
// several pages; the oldest contexts are then lost and their pages go blank.
// Rendering into one shared surface per renderer, then copying the finished
// page into the page's 2D canvas, keeps the context count bounded while
// preserving every page bitmap.  Usage counters are reported by `stats`.
const gpuSlots = new Map();
const MAX_GPU_CONTEXTS = 2;
function gpuSlot(requested) {
  const kind = requested === 'webgpu' ? 'webgpu' : 'webgl';
  let slot = gpuSlots.get(kind);
  if (!slot) {
    slot = {
      kind,
      canvas: new OffscreenCanvas(1, 1),
      surface: undefined,
      contexts: 0,
      acquires: 0,
      releases: 0,
      renders: 0,
    };
    gpuSlots.set(kind, slot);
  }
  return slot;
}

async function acquireGpuSurface(requested) {
  if (requested === 'canvas2d') return null;
  const slot = gpuSlot(requested);
  if (slot.surface === undefined) {
    slot.surface = await pickSurface(slot.canvas, requested);
    if (slot.surface) slot.contexts += 1;
  }
  if (!slot.surface) return null;
  slot.acquires += 1;
  return slot;
}

function releaseGpuSurface(slot) {
  if (slot) slot.releases += 1;
}

function gpuResourceStats() {
  let contexts = 0;
  let acquires = 0;
  let releases = 0;
  let renders = 0;
  const kinds = [];
  for (const slot of gpuSlots.values()) {
    contexts += slot.contexts;
    acquires += slot.acquires;
    releases += slot.releases;
    renders += slot.renders;
    if (slot.surface) kinds.push(slot.surface.kind);
  }
  return {
    contexts,
    acquires,
    releases,
    renders,
    kinds,
    slots: gpuSlots.size,
    maxContexts: MAX_GPU_CONTEXTS,
  };
}

async function copyGpuCanvasToPage(gpuCanvas, pageCanvas, width, height) {
  const context = pageCanvas.getContext('2d');
  if (!context) throw new Error('page canvas has no 2d context');
  context.clearRect(0, 0, width, height);
  // Draw the GPU canvas directly: createImageBitmap + drawImage allocated a
  // second full-page bitmap and an extra GPU readback for every page.  Keep
  // the bitmap path as a fallback for a driver that rejects a WebGL canvas as
  // a 2D draw source.
  try {
    context.drawImage(gpuCanvas, 0, 0, width, height);
  } catch (error) {
    const bitmap = await createImageBitmap(gpuCanvas);
    context.drawImage(bitmap, 0, 0);
    bitmap.close?.();
  }
}

/// Renderer selection: `webgpu` -> `webgl` -> `canvas2d`, so a host asks for
/// the best available path and the engine reports what it actually used.
async function pickSurface(canvas, requested) {
  if (requested === 'canvas2d') {
    return null;
  }
  // `auto` prefers WebGL2, the path the corpus and the smokes gate.  WebGPU
  // stays opt-in (`renderer=webgpu`) until its blit has the same coverage;
  // preferring it by default turned every page blank on drivers where the
  // Dawn upload path does not present the tiles.
  if (requested !== 'webgl' && requested !== 'auto') {
    const gpu = await webgpuSurface(canvas);
    if (gpu) {
      return gpu;
    }
  }
  const gl = webglSurface(canvas);
  if (!gl) {
    // WebGL2 is the floor: a PDF reader cannot silently degrade to CPU
    // compositing, and every target (including Firefox on Linux) has WebGL2.
    // `renderer=canvas2d` stays available as an explicit debug path only.
    throw new Error('no WebGL2 surface; the GPU compositor is required');
  }
  return gl;
}

// Opt-in WebGL2 windfoil bridge (`renderer: 'windfoil'` or `windfoil: true`).
// A display list with only fill-only normal-blend paths/glyphs is converted
// by wasm into windfoil tables and rasterised in its own WebGL2 context; any
// warning/GL error falls back to the canonical CPU tile path below.
let windfoilRenderer = null;
let windfoilTarget = null;
let windfoilUnavailable = false;

function windfoilSurfaceRenderer() {
  if (windfoilRenderer) return windfoilRenderer;
  if (windfoilUnavailable || typeof OffscreenCanvas !== 'function') {
    windfoilUnavailable = true;
    return null;
  }
  try {
    windfoilRenderer = createWindfoilWebGL2(new OffscreenCanvas(1, 1));
    return windfoilRenderer;
  } catch (error) {
    windfoilUnavailable = true;
    console.warn('windfoil WebGL2 unavailable, using CPU fallback:', error);
    return null;
  }
}

function resetWindfoilSurface(markUnavailable = false) {
  if (windfoilRenderer && windfoilTarget) {
    try {
      windfoilRenderer.disposeTarget(windfoilTarget);
    } catch {
      // context is already gone
    }
  }
  windfoilTarget = null;
  if (windfoilRenderer) {
    try {
      windfoilRenderer.dispose();
    } catch {
      // context is already gone
    }
    windfoilRenderer = null;
  }
  if (markUnavailable) windfoilUnavailable = true;
}

function renderWindfoilScene(scene, width, height) {
  const renderer = windfoilSurfaceRenderer();
  if (!renderer) return null;
  if (
    !windfoilTarget ||
    windfoilTarget.width !== width ||
    windfoilTarget.height !== height
  ) {
    if (windfoilTarget) renderer.disposeTarget(windfoilTarget);
    windfoilTarget = renderer.createTarget(width, height);
  }
  const frame = renderer.render({
    width,
    height,
    target: windfoilTarget,
    curves: scene.curves,
    rows: scene.rows,
    instances: scene.instances,
    clearColor: [1, 1, 1, 1],
    readback: true,
    flipY: true,
  });
  return frame.rgba;
}

// The windfoil FBO clears to opaque white and composites source-over, so alpha
// stays 255; convert defensively if a driver returns a translucent frame.
function premultipliedToStraight(pixels) {
  let opaque = true;
  for (let index = 3; index < pixels.length; index += 4) {
    if (pixels[index] !== 255) {
      opaque = false;
      break;
    }
  }
  if (opaque) return pixels;
  const out = new Uint8Array(pixels.length);
  for (let index = 0; index < pixels.length; index += 4) {
    const alpha = pixels[index + 3];
    if (alpha === 0 || alpha === 255) {
      out.set(pixels.subarray(index, index + 4), index);
      continue;
    }
    const scale = 255 / alpha;
    out[index] = Math.min(255, Math.round(pixels[index] * scale));
    out[index + 1] = Math.min(255, Math.round(pixels[index + 1] * scale));
    out[index + 2] = Math.min(255, Math.round(pixels[index + 2] * scale));
    out[index + 3] = alpha;
  }
  return out;
}

function putWindfoilFrame(canvas, width, height, pixels) {
  canvas.width = width;
  canvas.height = height;
  const context = canvas.getContext('2d');
  if (!context) throw new Error('page canvas has no 2d context');
  const straight = premultipliedToStraight(pixels);
  const clamped = new Uint8ClampedArray(
    straight.buffer,
    straight.byteOffset,
    straight.length,
  );
  context.putImageData(new ImageData(clamped, width, height), 0, 0);
}

async function renderTiles(id, document, message) {
  const deadlineMs =
    Number.isFinite(message.deadlineMs) && message.deadlineMs > 0
      ? message.deadlineMs
      : 30000;
  const cancelView =
    message.cancel && typeof SharedArrayBuffer !== 'undefined'
      ? new Int32Array(message.cancel)
      : null;
  const key = `${id}:${message.page}`;
  const cancelRequested = () =>
    (cancelView !== null && Atomics.load(cancelView, 0) !== 0) || cancelled.has(key);
  const renderRegion = (page, dpi, x, y, width, height) =>
    cancelView !== null && typeof document.renderRegionWithCancel === 'function'
      ? document.renderRegionWithCancel(
          page,
          dpi,
          x,
          y,
          width,
          height,
          deadlineMs,
          cancelView,
        )
      : typeof document.renderRegionWithDeadline === 'function'
        ? document.renderRegionWithDeadline(page, dpi, x, y, width, height, deadlineMs)
        : document.renderRegion(page, dpi, x, y, width, height);
  const renderTile = (page, dpi, tx, ty, tile) =>
    cancelView !== null && typeof document.renderTileWithCancel === 'function'
      ? document.renderTileWithCancel(page, dpi, tx, ty, tile, deadlineMs, cancelView)
      : typeof document.renderTileWithDeadline === 'function'
        ? document.renderTileWithDeadline(page, dpi, tx, ty, tile, deadlineMs)
        : document.render_tile(page, dpi, tx, ty, tile);
  if (message.canvas) {
    canvases.set(key, message.canvas);
  }
  const canvas = canvases.get(key);
  if (!canvas) {
    throw new Error(`no canvas for document ${id} page ${message.page}`);
  }
  if (cancelled.has(key)) {
    cancelled.delete(key);
    canvas.width = 0;
    canvas.height = 0;
    workerCounters.renderCancelled += 1;
    self.postMessage({ type: 'cancelled', id, page: message.page });
    return;
  }
  cancelled.delete(key);
  const [width, height] = document.page_size(message.page, message.dpi);
  const wantsWindfoil =
    message.renderer === 'windfoil' || message.windfoil === true;
  let gpu = null;
  const cancel = () => {
    cancelled.delete(key);
    canvas.width = 0;
    canvas.height = 0;
    releaseGpuSurface(gpu);
    workerCounters.renderCancelled += 1;
    self.postMessage({ type: 'cancelled', id, page: message.page, seq: message.seq });
  };
  const runRender = (render) => {
    if (cancelRequested()) {
      cancel();
      return null;
    }
    try {
      return render();
    } catch (error) {
      if (cancelRequested() || String(error?.message ?? error).includes('render cancelled')) {
        cancel();
        return null;
      }
      throw error;
    }
  };
  const renderRegionChecked = (...args) => runRender(() => renderRegion(...args));
  const renderTileChecked = (...args) => runRender(() => renderTile(...args));

  let windfoilWarnings = [];
  let windfoilFallbackReason = null;
  let windfoilUsed = false;
  if (wantsWindfoil) {
    if (cancelRequested()) {
      cancel();
      return;
    }
    if (!canRenderWholePage(width, height)) {
      windfoilFallbackReason = `page ${width}x${height} exceeds windfoil raster budget`;
    } else if (typeof document.windfoilScene !== 'function') {
      windfoilFallbackReason = 'windfoil scene API unavailable';
    } else {
      try {
        const scene = document.windfoilScene(message.page, message.dpi);
        windfoilWarnings = Array.isArray(scene?.warnings)
          ? Array.from(scene.warnings)
          : [];
        if (windfoilWarnings.length > 0) {
          windfoilFallbackReason = windfoilWarnings.join('; ');
        } else if (cancelRequested()) {
          cancel();
          return;
        } else {
          const pixels = renderWindfoilScene(scene, width, height);
          if (!pixels) {
            windfoilFallbackReason = 'WebGL2 windfoil renderer unavailable';
          } else if (cancelRequested()) {
            cancel();
            return;
          } else {
            putWindfoilFrame(canvas, width, height, pixels);
            windfoilUsed = true;
          }
        }
      } catch (error) {
        windfoilFallbackReason = String(error?.message ?? error);
        resetWindfoilSurface();
      }
    }
    if (windfoilUsed) {
      if (cancelRequested()) {
        cancel();
        return;
      }
      self.postMessage({ type: 'progress', id, done: 1, total: 1 });
      workerCounters.windfoilRenders += 1;
      workerCounters.renderDone += 1;
      const profile =
        typeof document.renderProfile === 'function' ? document.renderProfile() : null;
      const finishedAt = performance.now();
      const startedAt = Number.isFinite(message.startedAt)
        ? message.startedAt
        : Number.isFinite(message.queuedAt)
          ? message.queuedAt
          : finishedAt;
      const queuedAt = Number.isFinite(message.queuedAt) ? message.queuedAt : startedAt;
      self.postMessage({
        type: 'done',
        id,
        page: message.page,
        seq: message.seq,
        version: document.page_version(message.page),
        width,
        height,
        renderer: 'windfoil',
        windfoil: true,
        windfoilWarnings: [],
        profile,
        timing: {
          queueWaitMs: startedAt - queuedAt,
          renderMs: finishedAt - startedAt,
          totalMs: finishedAt - queuedAt,
        },
      });
      return;
    }
    workerCounters.windfoilFallbacks += 1;
  }

  if (wantsWindfoil) {
    const fallbackRenderer = ['webgl', 'webgpu', 'canvas2d'].includes(message.renderer)
      ? message.renderer
      : 'auto';
    try {
      gpu = await acquireGpuSurface(fallbackRenderer);
    } catch (error) {
      windfoilFallbackReason =
        windfoilFallbackReason || String(error?.message ?? error);
      gpu = null;
    }
  } else {
    gpu = await acquireGpuSurface(message.renderer || 'auto');
  }
  const surface = gpu?.surface ?? null;
  const gpuCanvas = gpu?.canvas ?? null;
  // Size the page bitmap before creating its 2D context: the viewer keeps
  // every placeholder at 1x1 until it renders.  GPU pages are rendered into
  // the pooled surface and copied into this 2D canvas at the end.
  canvas.width = width;
  canvas.height = height;
  const context = surface ? null : canvas.getContext('2d');
  if (surface?.kind === 'webgpu') {
    gpuCanvas.width = width;
    gpuCanvas.height = height;
    webgpuResize(surface, width, height);
  } else if (surface) {
    gpuCanvas.width = width;
    gpuCanvas.height = height;
    releaseWebglTextures(surface, width, height);
    surface.gl.viewport(0, 0, width, height);
    surface.gl.clearColor(0, 0, 0, 0);
    surface.gl.clear(surface.gl.COLOR_BUFFER_BIT);
  }

  // One render + one upload for ordinary pages: fewer wasm boundary crossings
  // and, on WebGL, one texture upload instead of one per tile (which also
  // removes seams from LINEAR filtering across tile edges).
  if (canRenderWholePage(width, height)) {
    const displayBytes = document.preparePage(message.page);
    if (displayBytes >= PROGRESSIVE_DISPLAY_BYTES || width * height >= PROGRESSIVE_PIXELS) {
      const bands = planBands(height, message.viewport);
      // A quarter-scale full-page frame paints the layout while the bands
      // rasterise; the visible bands overwrite it with full-resolution pixels.
      if (width > 0 && height > 0) {
        const previewDpi = message.dpi * 0.25;
        const [previewWidth, previewHeight] = document.page_size(message.page, previewDpi);
        if (previewWidth > 0 && previewHeight > 0) {
          const preview = renderRegionChecked(
            message.page,
            previewDpi,
            0,
            0,
            previewWidth,
            previewHeight,
          );
          if (preview === null) {
            return;
          }
          if (cancelled.has(key)) {
            cancel();
            return;
          }
          uploadPreview(
            surface,
            context,
            width,
            height,
            preview,
            previewWidth,
            previewHeight,
          );
        }
      }
      const total = bands.length;
      let done = 0;
      for (const band of bands) {
        if (cancelled.has(key)) {
          cancel();
          return;
        }
        const pixels = renderRegionChecked(
          message.page,
          message.dpi,
          0,
          band.y,
          width,
          band.h,
        );
        if (pixels === null) {
          return;
        }
        uploadBlock(surface, context, 0, band.y, height - band.y - band.h, width, band.h, pixels);
        done += 1;
        self.postMessage({ type: 'progress', id, done, total });
      }
    } else {
      const pixels = renderTileChecked(message.page, message.dpi, 0, 0, MAX_TILE);
      if (pixels === null) {
        return;
      }
      if (cancelled.has(key)) {
        cancel();
        return;
      }
      uploadBlock(surface, context, 0, 0, 0, width, height, pixels);
      self.postMessage({ type: 'progress', id, done: 1, total: 1 });
    }
  } else {
    const tile = 256;
    const [cols, rows] = document.tile_grid(message.page, message.dpi, tile);
    const tiles = [];
    for (let ty = 0; ty < rows; ty++) {
      for (let tx = 0; tx < cols; tx++) {
        tiles.push({ tx, ty });
      }
    }
    if (message.viewport) {
      const top = Math.max(0, Math.min(height, message.viewport.top * height));
      const bottom = Math.max(top, Math.min(height, message.viewport.bottom * height));
      const distance = (tileRow) => {
        const y0 = tileRow.ty * tile;
        const y1 = Math.min(height, y0 + tile);
        if (y0 >= bottom) {
          return y0 - bottom;
        }
        if (y1 <= top) {
          return top - y1;
        }
        return 0;
      };
      tiles.sort((a, b) => distance(a) - distance(b) || a.ty - b.ty || a.tx - b.tx);
    }
    const total = tiles.length;
    let done = 0;
    for (const { tx, ty } of tiles) {
      if (cancelled.has(key)) {
        cancel();
        return;
      }
      const pixels = renderTileChecked(message.page, message.dpi, tx, ty, tile);
      if (pixels === null) {
        return;
      }
      const tw = Math.min(tile, width - tx * tile);
      const th = Math.min(tile, height - ty * tile);
      uploadBlock(
        surface,
        context,
        tx * tile,
        ty * tile,
        height - ty * tile - th,
        tw,
        th,
        pixels,
      );
      done += 1;
      if (done % 8 === 0 || done === total) {
        // Progress only: never yield between tiles.  A worker yield lets the
        // compositor take (and clear) the drawing buffer, so an earlier batch
        // vanished and a tall page showed only its last tiles.  Rendering one
        // page is a synchronous CPU pass anyway, so the yield bought nothing
        // but that race (preserveDrawingBuffer is still set for print and
        // screenshot paths).
        self.postMessage({ type: 'progress', id, done, total });
      }
    }
  }
  if (cancelRequested()) {
    cancelled.delete(key);
    canvas.width = 0;
    canvas.height = 0;
    releaseGpuSurface(gpu);
    workerCounters.renderCancelled += 1;
    self.postMessage({ type: 'cancelled', id, page: message.page, seq: message.seq });
    return;
  }
  if (surface?.kind === 'webgl') {
    surface.gl.flush();
  } else if (surface?.kind === 'webgpu') {
    webgpuPresent(surface, width, height);
  }
  if (surface) {
    await copyGpuCanvasToPage(gpuCanvas, canvas, width, height);
    if (gpu) gpu.renders += 1;
    workerCounters.gpuCopies += 1;
  }
  releaseGpuSurface(gpu);
  workerCounters.renderDone += 1;
  const profile = typeof document.renderProfile === 'function' ? document.renderProfile() : null;
  const finishedAt = performance.now();
  const startedAt = Number.isFinite(message.startedAt)
    ? message.startedAt
    : Number.isFinite(message.queuedAt)
      ? message.queuedAt
      : finishedAt;
  const queuedAt = Number.isFinite(message.queuedAt) ? message.queuedAt : startedAt;
  self.postMessage({
    type: 'done',
    id,
    page: message.page,
    seq: message.seq,
    version: document.page_version(message.page),
    width,
    height,
    renderer: surface ? surface.kind : 'canvas2d',
    ...(wantsWindfoil
      ? {
          windfoil: false,
          windfoilWarnings,
          windfoilFallback: windfoilFallbackReason,
        }
      : {}),
    profile,
    timing: {
      queueWaitMs: startedAt - queuedAt,
      renderMs: finishedAt - startedAt,
      totalMs: finishedAt - queuedAt,
    },
  });
}

function readyMessage(id, document, signatures) {
  return {
    type: 'ready',
    id,
    pages: document.page_count(),
    metadata: document.metadata(),
    outline: document.outline(),
    labels: document.page_labels(),
    signatures,
  };
}

function signatureReport(bytes, trust = [], trustPem = '') {
  try {
    if (trustPem) {
      return verify_signatures_with_trust_pem(bytes, trustPem);
    }
    return trust && trust.length
      ? verify_signatures_with_trust(bytes, trust)
      : verify_signatures(bytes);
  } catch (error) {
    console.warn('signature verification failed:', error);
    return [];
  }
}

self.onmessage = async (event) => {
  const message = event.data;
  try {
    await core();
    switch (message.type) {
      case 'open': {
        // wasm-bindgen slices take a Uint8Array view, not the ArrayBuffer.
        const bytes = new Uint8Array(message.bytes);
        const document = new TorcularDocument(bytes);
        documents.set(message.id, attachHostJs(document));
        self.postMessage(
          readyMessage(
            message.id,
            document,
            signatureReport(bytes, message.trust || [], message.trustPem || ''),
          ),
        );
        break;
      }
      case 'open-file': {
        let rangedFailed = false;
        if (message.ranged && !message.editing && typeof FileReaderSync === 'function') {
          try {
            const reader = new PdfFileRangeReader(message.file);
            const document = TorcularDocument.openRanged(reader.length, (offset, length) =>
              reader.read(offset, length),
            );
            documents.set(message.id, attachHostJs(document));
            sources.set(message.id, {
          kind: 'file',
          file: message.file,
          trust: message.trust || [],
          trustPem: message.trustPem || '',
        });
            self.postMessage(readyMessage(message.id, document));
            break;
          } catch (error) {
            // Encrypted files and damaged cross-reference tables are not
            // range-loadable; the streaming loader below is the fallback.
            console.warn('ranged file open failed, reading the whole file:', error);
            rangedFailed = true;
          }
        }
        const loader = new PdfStreamLoader();
        await loader.readFile(message.file, {
          onProgress: (loaded, total) =>
            self.postMessage({ type: 'read', id: message.id, loaded, total }),
        });
        const signatures = message.trustPem
          ? loader.verifySignaturesWithTrustPem(message.trustPem)
          : loader.verifySignaturesWithTrust(message.trust || []);
        const document = loader.finish({
          password: message.password,
          editing: message.editing,
          // A shell cannot open encrypted documents; when the range attempt
          // failed, parse the already-read bytes eagerly instead of failing
          // the lazy shell a second time.
          lazy: message.lazy && !rangedFailed,
        });
        sources.set(message.id, {
          kind: 'file',
          file: message.file,
          trust: message.trust || [],
          trustPem: message.trustPem || '',
        });
        documents.set(message.id, attachHostJs(document));
        self.postMessage(readyMessage(message.id, document, signatures));
        break;
      }
      case 'open-url': {
        let rangedFailed = false;
        if (message.ranged && !message.editing) {
          try {
            const reader = await PdfUrlRangeReader.create(message.url, {
              headers: message.headers,
            });
            const document = TorcularDocument.openRanged(reader.length, reader.read);
            documents.set(message.id, attachHostJs(document));
            sources.set(message.id, {
          kind: 'url',
          url: message.url,
          trust: message.trust || [],
          trustPem: message.trustPem || '',
        });
            self.postMessage(readyMessage(message.id, document));
            break;
          } catch (error) {
            // No Range support, no CORS, encryption or a damaged xref: fall
            // back to the streaming whole-file loader.
            console.warn('ranged URL open failed, streaming the whole file:', error);
            rangedFailed = true;
          }
        }
        const loader = new PdfStreamLoader();
        await loader.readUrl(message.url, {
          onProgress: (loaded, total) =>
            self.postMessage({ type: 'read', id: message.id, loaded, total }),
        });
        const signatures = message.trustPem
          ? loader.verifySignaturesWithTrustPem(message.trustPem)
          : loader.verifySignaturesWithTrust(message.trust || []);
        const document = loader.finish({
          password: message.password,
          editing: message.editing,
          lazy: message.lazy && !rangedFailed,
        });
        sources.set(message.id, {
          kind: 'url',
          url: message.url,
          trust: message.trust || [],
          trustPem: message.trustPem || '',
        });
        documents.set(message.id, attachHostJs(document));
        self.postMessage(readyMessage(message.id, document, signatures));
        break;
      }
      case 'fonts': {
        const document = documents.get(message.id);
        if (!document) {
          break;
        }
        try {
          document.set_host_fonts(message.fonts || []);
        } catch (error) {
          console.warn('set_host_fonts failed:', error);
        }
        break;
      }
      case 'signatures': {
        const source = sources.get(message.id);
        if (!source) {
          self.postMessage({ type: 'signatures', id: message.id, signatures: [] });
          break;
        }
        try {
          let bytes;
          if (source.kind === 'file') {
            bytes = new Uint8Array(
              typeof FileReaderSync === 'function'
                ? new FileReaderSync().readAsArrayBuffer(source.file)
                : await source.file.arrayBuffer(),
            );
          } else {
            bytes = new Uint8Array(await (await fetch(source.url)).arrayBuffer());
          }
          self.postMessage({
            type: 'signatures',
            id: message.id,
            signatures: signatureReport(bytes, source.trust || [], source.trustPem || ''),
          });
        } catch (error) {
          self.postMessage({
            type: 'signatures',
            id: message.id,
            signatures: [],
            error: String(error),
          });
        }
        break;
      }
      case 'page-content': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        await queueCpu(() => {
          try {
            const bytes = document.pageContent(message.page);
            let geometry = null;
            try {
              geometry =
                typeof document.pageGeometry === 'function'
                  ? document.pageGeometry(message.page)
                  : null;
            } catch (error) {
              console.warn('page geometry failed:', error);
            }
            const out =
              bytes.byteOffset === 0 && bytes.byteLength === bytes.buffer.byteLength
                ? bytes
                : bytes.slice();
            self.postMessage(
              { type: 'page-content', id: message.id, page: message.page, bytes: out, geometry },
              [out.buffer],
            );
          } catch (error) {
            self.postMessage({
              type: 'page-content',
              id: message.id,
              page: message.page,
              error: String(error?.message ?? error),
            });
          }
        }, Number.isFinite(message.priority) ? message.priority : 1);
        break;
      }
      case 'render': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        const key = `${message.id}:${message.page}`;
        // A cancel message is delivered before a newer render request; drop
        // the stale tombstone so the fresh request is not cancelled again.
        cancelled.delete(key);
        const token = (renderTokens.get(key) || 0) + 1;
        renderTokens.set(key, token);
        const priority = Number.isFinite(message.priority) ? message.priority : 5;
        message.queuedAt = performance.now();
        await queueCpu(() => {
          message.startedAt = performance.now();
          if (renderTokens.get(key) !== token) {
            workerCounters.renderSuperseded += 1;
            return undefined;
          }
          workerCounters.renderStarted += 1;
          return renderTiles(message.id, document, message);
        }, priority);
        break;
      }
      case 'text': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        await queueCpu(() => {
          // Points, not device pixels: the main thread scales the DOM text
          // layer to the canvas' CSS box.
          const [width, height] = document.page_size(message.page, 72);
          self.postMessage({
            type: 'text',
            id: message.id,
            page: message.page,
            width,
            height,
            items: document.page_text_items(message.page),
          });
        }, Number.isFinite(message.priority) ? message.priority : 15);
        break;
      }
      case 'sizes': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        const sizes = [];
        const geometries = [];
        for (let page = 1; page <= document.page_count(); page++) {
          sizes.push(document.page_size(page, message.dpi));
          try {
            geometries.push(
              typeof document.pageGeometry === 'function'
                ? document.pageGeometry(page)
                : null,
            );
          } catch {
            geometries.push(null);
          }
        }
        self.postMessage({
          type: 'sizes',
          id: message.id,
          dpi: message.dpi,
          sizes,
          geometries,
          fit: message.fit,
        });
        break;
      }
      case 'thumbnail': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        await queueCpu(() => {
          workerCounters.thumbnailStarted += 1;
          const thumbnail = document.page_thumbnail(message.page, message.width);
          workerCounters.thumbnailDone += 1;
          self.postMessage(
            {
              type: 'thumbnail',
              id: message.id,
              page: message.page,
              version: message.version,
              ...thumbnail,
            },
            [thumbnail.data.buffer],
          );
        }, 20);
        break;
      }
      case 'links': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        const [pageWidth, pageHeight] = document.page_size(message.page, 72);
        self.postMessage({
          type: 'links',
          id: message.id,
          page: message.page,
          pageWidth,
          pageHeight,
          links: document.links(message.page),
        });
        break;
      }
      case 'annotations': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        self.postMessage(
          withRequestId(message, {
            type: 'annotations',
            id: message.id,
            page: message.page ?? null,
            annotations: document.annotations(message.page ?? null),
          }),
        );
        break;
      }
      case 'search': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        self.postMessage({
          type: 'search',
          id: message.id,
          query: message.query,
          hits: document.search(message.query, message.page ?? null),
        });
        break;
      }
      case 'form-fields': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        self.postMessage(
          withRequestId(message, {
            type: 'form-fields',
            id: message.id,
            fields: document.form_fields(),
          }),
        );
        break;
      }
      case 'submit-form': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        const request = document.buildSubmitFormRequest(message.fieldName ?? null);
        // body is a Uint8Array view over wasm memory — copy it out before
        // transferring (the backing buffer must not be neutered).
        const body = new Uint8Array(request.body);
        self.postMessage(
          {
            type: 'submit-form',
            id: message.id,
            url: request.url,
            contentType: request.contentType,
            body,
          },
          [body.buffer],
        );
        break;
      }
      case 'save': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        const bytes = document.save_with_form_values(
          message.assignments || [],
          !!message.flatten,
          !!message.incremental,
        );
        postSaved(message, document, bytes);
        break;
      }
      case 'save-current': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        const bytes =
          typeof document.current_bytes === 'function'
            ? document.current_bytes()
            : document.save_with_form_values([], false, false);
        self.postMessage(withRequestId(message, { type: 'saved', id: message.id, bytes }), [
          bytes.buffer,
        ]);
        break;
      }
      case 'manifest': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        self.postMessage({ type: 'manifest', id: message.id, manifest: document.manifest() });
        break;
      }
      case 'a11y': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        self.postMessage(
          withRequestId(message, {
            type: 'a11y',
            id: message.id,
            report: document.a11y_report(),
          }),
        );
        break;
      }
      case 'images': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        self.postMessage({ type: 'images', id: message.id, page: message.page, images: document.page_images(message.page) });
        break;
      }
      case 'sign': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        const bytes = message.pkcs12 !== undefined
          ? document.signWithPkcs12(
            message.pkcs12 instanceof Uint8Array ? message.pkcs12 : new Uint8Array(message.pkcs12),
            message.password ?? null,
            message.reason ?? null,
            message.location ?? null,
            message.field ?? null,
            message.options ?? null,
          )
          : document.sign(
            message.keyPem,
            message.certPem,
            message.reason ?? null,
            message.location ?? null,
            message.field ?? null,
            message.options ?? null,
          );
        postSaved(message, document, bytes);
        break;
      }
      case 'markup': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        const bytes = document.add_markup(
          message.page,
          message.subtype,
          message.rects || [],
          message.color || [1, 0.85, 0],
          message.opacity ?? 0.4,
          message.contents ?? null,
          message.incremental !== false,
        );
        postSaved(message, document, bytes);
        break;
      }
      case 'metadata-set': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        const bytes = document.set_metadata(
          message.edits || {},
          !!message.syncXmp,
          message.incremental !== false,
        );
        postSaved(message, document, bytes);
        break;
      }
      case 'page-matrices': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        self.postMessage(
          withRequestId(message, {
            type: 'page-matrices',
            id: message.id,
            matrices: document.page_display_to_user_matrices(),
          }),
        );
        break;
      }
      case 'xfa': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        if (typeof document.xfa_kind !== 'function') {
          throw new Error('this build has no xfa feature');
        }
        self.postMessage({
          type: 'xfa',
          id: message.id,
          kind: document.xfa_kind(),
          packets: document.xfa_packets(),
          values: document.xfa_values(),
          pageCount: document.xfa_page_count(),
        });
        break;
      }
      case 'xfa-packet': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        const xml = typeof document.xfa_packet === 'function' ? document.xfa_packet(message.name) : null;
        self.postMessage({ type: 'xfa-packet', id: message.id, name: message.name, xml });
        break;
      }
      case 'annotate-spec': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        const bytes = document.annotate_spec(message.spec, !!message.incremental);
        // Keep the editing handle on the EDITED bytes (postSaved) so the
        // next spec applies on top of this one.  The viewer keeps its pages,
        // scroll position and layers and only re-requests the touched pages.
        postSaved(message, document, bytes);
        break;
      }
      case 'edit-annotation': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        if (typeof document.edit_annotation !== 'function') {
          throw new Error('this build has no edit-annotation support');
        }
        const bytes = document.edit_annotation(
          message.annotationId,
          message.page,
          message.edits || {},
          message.incremental !== false,
        );
        postSaved(message, document, bytes);
        break;
      }
      case 'redact': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        const result = document.apply_redactions(
          message.regions || [],
          !!message.fromAnnotations,
          message.incremental !== false,
        );
        postSaved(message, document, result.bytes, { report: result.report });
        break;
      }
      case 'xfdf-out': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        self.postMessage(
          withRequestId(message, {
            type: 'xfdf',
            id: message.id,
            xml: document.export_xfdf(),
          }),
        );
        break;
      }
      case 'xfdf-in': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        const bytes = document.import_xfdf(message.xml);
        postSaved(message, document, bytes);
        break;
      }
      case 'highlight': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        const bytes = document.add_highlight(
          message.page,
          message.rects || [],
          message.contents ?? null,
          !!message.incremental,
        );
        postSaved(message, document, bytes);
        break;
      }
      case 'ink': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        const bytes = document.add_ink(
          message.page,
          message.strokes || [],
          message.color || [],
          message.borderWidth ?? 1.5,
          !!message.incremental,
        );
        postSaved(message, document, bytes);
        break;
      }
      case 'freetext': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        const incremental = !!message.incremental;
        const bytes =
          message.color && typeof document.add_free_text_styled === 'function'
            ? document.add_free_text_styled(
                message.page,
                message.rect || [],
                message.text ?? '',
                message.fontSize ?? 12,
                message.color,
                incremental,
              )
            : document.add_free_text(
                message.page,
                message.rect || [],
                message.text ?? '',
                message.fontSize ?? 12,
                incremental,
              );
        postSaved(message, document, bytes);
        break;
      }
      case 'cancel': {
        for (const page of message.pages || []) {
          cancelled.add(`${message.id}:${page}`);
        }
        break;
      }
      case 'cache-limits': {
        const document = documents.get(message.id);
        if (document) document.setCacheLimits(message.limits || {});
        break;
      }
      case 'cache-clear': {
        const document = documents.get(message.id);
        if (document) document.clearCache(message.kind || 'all');
        break;
      }
      case 'release': {
        const document = documents.get(message.id);
        for (const page of message.pages || []) {
          const key = `${message.id}:${page}`;
          const canvas = canvases.get(key);
          if (canvas) {
            canvas.width = 0;
            canvas.height = 0;
            canvases.delete(key);
          }
          renderTokens.delete(key);
          cancelled.delete(key);
          if (document) document.forget_page(page);
        }
        break;
      }
      case 'close': {
        const document = documents.get(message.id);
        documents.delete(message.id);
        sources.delete(message.id);
        try {
          document?.free();
        } catch {
          // already freed
        }
        TorcularDocument.pruneImageCache();
        const prefix = `${message.id}:`;
        for (const key of cancelled) {
          if (key.startsWith(prefix)) cancelled.delete(key);
        }
        for (const key of renderTokens.keys()) {
          if (key.startsWith(prefix)) renderTokens.delete(key);
        }
        for (const [key, canvas] of canvases) {
          if (key.startsWith(prefix)) {
            canvas.width = 0;
            canvas.height = 0;
            canvases.delete(key);
          }
        }
        break;
      }
      case 'profile-reset': {
        const document = documents.get(message.id);
        document?.resetRenderProfile?.();
        self.postMessage({ type: 'profile-reset', id: message.id });
        break;
      }
      case 'stats': {
        const document = documents.get(message.id);
        let canvasBytes = 0;
        let liveCanvases = 0;
        for (const [key, canvas] of canvases) {
          if (!key.startsWith(`${message.id}:`)) continue;
          if (canvas.width > 0 && canvas.height > 0) {
            liveCanvases += 1;
            canvasBytes += canvas.width * canvas.height * 4;
          }
        }
        self.postMessage({
          type: 'stats',
          id: message.id,
          ...(document ? document.debugStats() : {}),
          liveCanvases,
          canvasBytes,
          gpu: gpuResourceStats(),
          counters: { ...workerCounters },
          queue: cpuQueue.stats(),
          wasmMemoryBytes: TorcularDocument.wasmMemoryBytes(),
        });
        break;
      }
      case 'invalidate': {
        documents.get(message.id)?.invalidate(message.page);
        break;
      }
      default:
        throw new Error(`unknown message ${message.type}`);
    }
  } catch (error) {
    self.postMessage({
      type: 'error',
      id: message.id,
      requestId: message?.requestId,
      message: String(error),
      stack: error?.stack || null,
    });
  }
};

// Compile the wasm module while the page is idle instead of on the first
// open request.  `core()` caches the init promise, so the first message still
// awaits the same compilation; this just overlaps it with page setup and the
// user's file pick, which makes the first paint feel immediate.
core().catch((error) => console.warn('wasm preload failed:', error));
