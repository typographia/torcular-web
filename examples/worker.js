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
//   {type: 'render', id, page, dpi[, canvas]}        canvas only on first render
//   {type: 'text',   id, page}                        selectable line geometry
//   {type: 'release', id, pages}                      free page bitmaps/caches
//   {type: 'cancel',  id, pages}                      stop queued renders
//   {type: 'cache-clear', id, kind}                   clear a named cache
//   {type: 'cache-limits', id, limits}                set cache budgets
//   {type: 'close',  id}                              drop the document
//   {type: 'invalidate', id, page}
// Messages out:
//   {type: 'ready',      id, pages}
//   {type: 'read',       id, loaded, total}          data ingest progress
//   {type: 'progress',   id, done, total}
//   {type: 'done',       id, page, version, width, height}
//   {type: 'text',       id, page, width, height, lines}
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
// Where a document came from, for the on-demand signature report.
const sources = new Map();
// Transferred OffscreenCanvas per rendered page.  The viewer releases pages
// outside its ~10-page window (`release`), which zeroes the bitmap here; the
// handle stays so a later render can reuse it.
const canvases = new Map();
// Render jobs the viewer no longer needs (the page scrolled away before its
// turn).  The tile loop checks this between yields and frees the bitmap.
const cancelled = new Set();

// One CPU-heavy job at a time (page raster, thumbnail, text extraction).  The
// handlers are async and yield between tiles, so without this a thumbnail
// requested by the sidebar can run inside the first page's render and delay
// its paint.  Cancellation still arrives immediately: it is handled outside
// the queue and only flips a flag the running job checks.
let cpuQueue = Promise.resolve();
function queueCpu(task) {
  const run = cpuQueue.then(task, task);
  cpuQueue = run.then(
    () => {},
    () => {},
  );
  return run;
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
    gl = canvas.getContext('webgl2', { alpha: true, premultipliedAlpha: false });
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

async function renderTiles(id, document, message) {
  const key = `${id}:${message.page}`;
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
    self.postMessage({ type: 'cancelled', id, page: message.page });
    return;
  }
  cancelled.delete(key);
  const [width, height] = document.page_size(message.page, message.dpi);
  // Size the bitmap before creating the context: the viewer keeps every page
  // placeholder at 1x1 until it renders, so the first render is the resize
  // that gives this canvas its real backing store.
  canvas.width = width;
  canvas.height = height;
  const surface = message.renderer === 'webgl' ? webglSurface(canvas) : null;
  const context = surface ? null : canvas.getContext('2d');
  if (surface) {
    releaseWebglTextures(surface, width, height);
    surface.gl.viewport(0, 0, width, height);
    surface.gl.clearColor(0, 0, 0, 0);
    surface.gl.clear(surface.gl.COLOR_BUFFER_BIT);
  }

  const cancel = () => {
    cancelled.delete(key);
    canvas.width = 0;
    canvas.height = 0;
    self.postMessage({ type: 'cancelled', id, page: message.page });
  };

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
          const preview = document.renderRegion(
            message.page,
            previewDpi,
            0,
            0,
            previewWidth,
            previewHeight,
          );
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
        const pixels = document.renderRegion(
          message.page,
          message.dpi,
          0,
          band.y,
          width,
          band.h,
        );
        uploadBlock(surface, context, 0, band.y, height - band.y - band.h, width, band.h, pixels);
        done += 1;
        self.postMessage({ type: 'progress', id, done, total });
        await new Promise((resolve) => setTimeout(resolve, 0));
      }
    } else {
      const pixels = document.render_tile(message.page, message.dpi, 0, 0, MAX_TILE);
      if (cancelled.has(key)) {
        cancel();
        return;
      }
      uploadBlock(surface, context, 0, 0, 0, width, height, pixels);
      self.postMessage({ type: 'progress', id, done: 1, total: 1 });
      await new Promise((resolve) => setTimeout(resolve, 0));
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
      const pixels = document.render_tile(message.page, message.dpi, tx, ty, tile);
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
        self.postMessage({ type: 'progress', id, done, total });
        // Yield so progress messages and cancellation can interleave.
        await new Promise((resolve) => setTimeout(resolve, 0));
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
  self.postMessage({
    type: 'done',
    id,
    page: message.page,
    version: document.page_version(message.page),
    width,
    height,
    renderer: surface ? 'webgl' : 'canvas2d',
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
        documents.set(message.id, document);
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
            documents.set(message.id, document);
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
        documents.set(message.id, document);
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
            documents.set(message.id, document);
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
        documents.set(message.id, document);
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
        await queueCpu(() => renderTiles(message.id, document, message));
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
        await queueCpu(() => {
          const thumbnail = document.page_thumbnail(message.page, message.width);
          self.postMessage(
            { type: 'thumbnail', id: message.id, page: message.page, ...thumbnail },
            [thumbnail.data.buffer],
          );
        });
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

// Compile the wasm module while the page is idle instead of on the first
// open request.  `core()` caches the init promise, so the first message still
// awaits the same compilation; this just overlaps it with page setup and the
// user's file pick, which makes the first paint feel immediate.
core().catch((error) => console.warn('wasm preload failed:', error));
