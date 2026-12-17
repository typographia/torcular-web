// Tile-rendering worker for Torcular's wasm core.
//
// The worker owns the `TorcularDocument` handle: the PDF is parsed once and
// each page raster is cached, so scrolling/zooming only rasterises new tiles.
// The main thread transfers an `OffscreenCanvas` once; this worker fills it
// tile by tile with `putImageData`, which replaces pixels (no compositing) —
// the straight-alpha bytes from `render_tile` are exactly what ImageData
// wants.
//
// Messages in:
//   {type: 'open',   id, bytes}                      ArrayBuffer, transferred
//   {type: 'open-file', id, file[, password, editing, ranged]} File/Blob
//   {type: 'open-url',  id, url[, password, editing, ranged]}  fetched here
//   {type: 'render', id, page, dpi[, canvas]}        canvas only on first render
//   {type: 'text',   id, page}                        selectable line geometry
//   {type: 'release', id, pages}                      free page bitmaps/caches
//   {type: 'cancel',  id, pages}                      stop queued renders
//   {type: 'cache-clear', id, kind}                   clear a named cache
//   {type: 'cache-limits', id, limits}                set cache budgets
//   {type: 'close',  id}                              drop the document
//   {type: 'invalidate', id, page}
//   {type: 'highlight', id, page, rects, contents, incremental} -> {type: 'saved', id, bytes}
//   {type: 'ink',       id, page, strokes, color, borderWidth, incremental} -> {type: 'saved', id, bytes}
//   {type: 'freetext',  id, page, rect, text, fontSize, incremental} -> {type: 'saved', id, bytes}
//   {type: 'xfdf-out', id}                            export current field values
//   {type: 'xfdf-in',  id, xml}                       apply values and save
// Messages out:
//   {type: 'ready',      id, pages}
//   {type: 'read',       id, loaded, total}          data ingest progress
//   {type: 'progress',   id, done, total}
//   {type: 'done',       id, page, version, width, height}
//   {type: 'text',       id, page, width, height, lines}
//   {type: 'xfdf',       id, xml}
//   {type: 'saved',      id, bytes}                    transferable PDF bytes
//   {type: 'error',      id, message}

import init, {
  TorcularDocument,
  verify_signatures,
  verify_signatures_with_trust,
  verify_signatures_with_trust_pem,
} from './pkg/torcular_web.js';
import { PdfFileRangeReader, PdfStreamLoader, PdfUrlRangeReader } from './loader.js';

let ready = null;
const documents = new Map();

/// Scripts (AcroForm actions, XFA calculations) run in the browser's own JS
/// realm through the provider; the wasm build never embeds QuickJS.
function attachHostJs(document) {
  if (typeof document.set_js_provider === 'function') {
    document.set_js_provider((code) => (0, eval)(code));
  }
  return document;
}// Where a document came from, for the on-demand signature report.
const sources = new Map();
// Transferred OffscreenCanvas per rendered page.  The viewer releases pages
// outside its ~10-page window (`release`), which zeroes the bitmap here; the
// handle stays so a later render can reuse it.
const canvases = new Map();
// Render jobs the viewer no longer needs (the page scrolled away before its
// turn).  The tile loop checks this between yields and frees the bitmap.
const cancelled = new Set();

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
    const texture = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, texture);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    gl.useProgram(program);
    gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, true);
    const surface = { gl, texture };
    canvas.__torcularGl = surface;
    return surface;
  } catch (error) {
    console.warn('WebGL2 unavailable, using Canvas2D:', error);
    canvas.__torcularGl = null;
    return null;
  }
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
    new Uint8Array(pixels),
    { bytesPerRow: width * 4, rowsPerImage: height },
    { x, y, width, height },
  );
}

/// One clear + one full-page quad: the whole page is presented in a single
/// submit, straight-alpha texture times alpha (premultiplied swap chain).
function webgpuPresent(surface, width, height) {
  webgpuPass(surface, true, 0, 0, width, height);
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
  return { kind: 'webgl', ...gl };
}
async function renderTiles(id, document, message) {
  const key = `${id}:${message.page}`;
  if (message.canvas) {
    canvases.set(key, message.canvas);
  }
  const canvas = canvases.get(key);
  if (!canvas) {
    throw new Error(`no canvas for document ${id} page ${message.page}`);
  }
  cancelled.delete(key);
  const surface = await pickSurface(canvas, message.renderer || 'auto');
  const context = surface ? null : canvas.getContext('2d');
  const [width, height] = document.page_size(message.page, message.dpi);
  canvas.width = width;
  canvas.height = height;
  if (surface?.kind === 'webgpu') {
    webgpuResize(surface, width, height);
  } else if (surface) {
    surface.gl.viewport(0, 0, width, height);
    surface.gl.clearColor(0, 0, 0, 0);
    surface.gl.clear(surface.gl.COLOR_BUFFER_BIT);
  }
  const tile = 256;
  const [cols, rows] = document.tile_grid(message.page, message.dpi, tile);
  const total = cols * rows;
  let done = 0;
  for (let ty = 0; ty < rows; ty++) {
    for (let tx = 0; tx < cols; tx++) {
      if (cancelled.has(key)) {
        cancelled.delete(key);
        canvas.width = 0;
        canvas.height = 0;
        self.postMessage({ type: 'cancelled', id, page: message.page });
        return;
      }
      const pixels = document.render_tile(message.page, message.dpi, tx, ty, tile);
      const tw = Math.min(tile, width - tx * tile);
      const th = Math.min(tile, height - ty * tile);
      if (surface?.kind === 'webgpu') {
        webgpuTile(surface, tx * tile, ty * tile, tw, th, pixels);
      } else if (surface) {
        const gl = surface.gl;
        gl.bindTexture(gl.TEXTURE_2D, surface.texture);
        gl.texImage2D(
          gl.TEXTURE_2D,
          0,
          gl.RGBA,
          tw,
          th,
          0,
          gl.RGBA,
          gl.UNSIGNED_BYTE,
          new Uint8Array(pixels),
        );
        gl.viewport(tx * tile, height - ty * tile - th, tw, th);
        gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
      } else {
        const image = new ImageData(new Uint8ClampedArray(pixels), tw, th);
        context.putImageData(image, tx * tile, ty * tile);
      }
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
  if (cancelled.has(key)) {
    cancelled.delete(key);
    canvas.width = 0;
    canvas.height = 0;
    self.postMessage({ type: 'cancelled', id, page: message.page });
    return;
  }
  if (surface?.kind === 'webgl') {
    surface.gl.flush();
  } else if (surface?.kind === 'webgpu') {
    webgpuPresent(surface, width, height);
  }
  self.postMessage({
    type: 'done',
    id,
    page: message.page,
    version: document.page_version(message.page),
    width,
    height,
    renderer: surface ? surface.kind : 'canvas2d',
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
        if (message.ranged && typeof FileReaderSync === 'function') {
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
        if (message.ranged) {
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
      case 'render': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        await renderTiles(message.id, document, message);
        break;
      }
      case 'text': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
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
        break;
      }
      case 'sizes': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        const sizes = [];
        for (let page = 1; page <= document.page_count(); page++) {
          sizes.push(document.page_size(page, message.dpi));
        }
        self.postMessage({ type: 'sizes', id: message.id, dpi: message.dpi, sizes, fit: message.fit });
        break;
      }
      case 'thumbnail': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        const thumbnail = document.page_thumbnail(message.page, message.width);
        self.postMessage({ type: 'thumbnail', id: message.id, page: message.page, ...thumbnail }, [
          thumbnail.data.buffer,
        ]);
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
        self.postMessage({
          type: 'annotations',
          id: message.id,
          page: message.page,
          annotations: document.annotations(message.page),
        });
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
        self.postMessage({
          type: 'form-fields',
          id: message.id,
          fields: document.form_fields(),
        });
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
        self.postMessage({ type: 'saved', id: message.id, bytes }, [bytes.buffer]);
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
        self.postMessage({ type: 'a11y', id: message.id, report: document.a11y_report() });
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
        const bytes = document.sign(
          message.keyPem,
          message.certPem,
          message.reason ?? null,
          message.location ?? null,
          message.field ?? null,
        );
        self.postMessage({ type: 'saved', id: message.id, bytes }, [bytes.buffer]);
        break;
      }      case 'markup': {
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
        self.postMessage({ type: 'saved', id: message.id, bytes }, [bytes.buffer]);
        break;
      }      case 'metadata-set': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        const bytes = document.set_metadata(
          message.edits || {},
          !!message.syncXmp,
          message.incremental !== false,
        );
        self.postMessage({ type: 'saved', id: message.id, bytes }, [bytes.buffer]);
        break;
      }
      case 'page-matrices': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        self.postMessage({
          type: 'page-matrices',
          id: message.id,
          matrices: document.page_display_to_user_matrices(),
        });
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
        // Keep the editing handle on the EDITED bytes: the next spec must
        // apply on top of this one.  The viewer is not reopened (it keeps its
        // pages, scroll position and text layers) — it only re-requests the
        // annotations of the touched pages.
        try {
          document.free();
        } catch {
          // already released
        }
        documents.set(message.id, TorcularDocument.open_for_editing(bytes.slice()));
        self.postMessage({ type: 'saved', id: message.id, bytes }, [bytes.buffer]);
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
        self.postMessage(
          { type: 'saved', id: message.id, bytes: result.bytes, report: result.report },
          [result.bytes.buffer],
        );
        break;
      }
      case 'xfdf-out': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        self.postMessage({
          type: 'xfdf',
          id: message.id,
          xml: document.export_xfdf(),
        });
        break;
      }
      case 'xfdf-in': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        const bytes = document.import_xfdf(message.xml);
        self.postMessage({ type: 'saved', id: message.id, bytes }, [bytes.buffer]);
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
        self.postMessage({ type: 'saved', id: message.id, bytes }, [bytes.buffer]);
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
        self.postMessage({ type: 'saved', id: message.id, bytes }, [bytes.buffer]);
        break;
      }
      case 'freetext': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        const bytes = document.add_free_text(
          message.page,
          message.rect || [],
          message.text ?? '',
          message.fontSize ?? 12,
          !!message.incremental,
        );
        self.postMessage({ type: 'saved', id: message.id, bytes }, [bytes.buffer]);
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
        for (const [key, canvas] of canvases) {
          if (key.startsWith(prefix)) {
            canvas.width = 0;
            canvas.height = 0;
            canvases.delete(key);
          }
        }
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
    self.postMessage({ type: 'error', id: message.id, message: String(error) });
  }
};
