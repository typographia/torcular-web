// Canvas2D renderer for a `PSPC` page driven by `TorcularPsVm`.
//
// A PSPC page is not a display list: it is the page PostScript program plus a
// compact VM snapshot.  `renderPageContent` steps the VM and consumes the host
// command stream produced by `runRenderCommands`.  Each command carries the
// VM register snapshot from the instruction that emitted it (CTM, fill/stroke
// colour, line state, text state, page box), which the plain
// `takeHostCommands` stream does not.
//
// Stepping happens inside one wasm call (`runRenderCommands` loops in Rust
// over a bounded instruction chunk) so the main-thread boundary is crossed
// per batch, not per VM instruction; only emitted host commands cross as JS
// objects.  Chunk size bounds wasm memory and lets a page yield between
// batches.
//
// Coordinate model: PDF/PostScript user space is y-up.  `baseMatrix` maps it
// to canvas pixels for the page crop box and `/Rotate`, then each command's
// CTM is composed on top.  Path segments are kept in user space and replayed
// with the paint-time CTM, matching the PDF rule that a path uses the CTM in
// force at the painting operator, not the one at construction.
//
// Host state commands `save_state`/`restore_state` (opcodes 20/21) rebuild the
// Canvas save stack, so clips opened inside q/Q restore correctly.  Colour and
// line-state commands (opcodes 22..33) need no Canvas action because every
// host command carries the register snapshot in force when it was emitted.
//
// Known gaps:
//   - Text is decoded per font metadata from `vm.fontInfo(fontId)` (cached per
//     font id): shape 1 keeps WinAnsi/CP1252 simple-font bytes, shape 2 decodes
//     fixed two-byte big-endian codes as UTF-16BE, and shapes 3/4 decode
//     Shift-JIS/GBK mixed one/two-byte codes through TextDecoder.  Vertical
//     fonts keep the VM's vertical-axis advances and paint upright glyphs with
//     the default top-centre vertical origin.  ToUnicode/CID mappings are not
//     available from the VM, so shape 2 uses its raw UTF-16BE identity, and
//     embedded font programs, vertical glyph variants, per-glyph /W2 origins
//     and shaping are not resolved; the glyph face is the host's choice.
//     `fontResolver(fontId)` can supply a CSS family (or
//     `{family, weight, style}`).
//   - Soft masks and patterns remain unsupported.  Blend modes are mapped from
//     the numeric `state.blendMode` register to Canvas compositing; text clip
//     modes (4..7) use a conservative glyph box because Canvas2D has no
//     glyph-outline path API.
//   - Raw and DCT/JPX images decode here; CCITT/JBIG2 payloads need a host
//     `imageDecoder(id, vm)` callback returning a CanvasImageSource/ImageBitmap
//     (or null).  No CCITT/JBIG2 decoder is bundled in the browser example.

const IDENTITY = [1, 0, 0, 1, 0, 0];

export function identityMatrix() {
  return IDENTITY.slice();
}

// Matrix form is [a, b, c, d, e, f]: x' = a*x + c*y + e, y' = b*x + d*y + f.
export function multiplyMatrix(m, n) {
  return [
    m[0] * n[0] + m[2] * n[1],
    m[1] * n[0] + m[3] * n[1],
    m[0] * n[2] + m[2] * n[3],
    m[1] * n[2] + m[3] * n[3],
    m[0] * n[4] + m[2] * n[5] + m[4],
    m[1] * n[4] + m[3] * n[5] + m[5],
  ];
}

export function translateMatrix(x, y) {
  return [1, 0, 0, 1, x, y];
}

export function scaleMatrix(x, y) {
  return [x, 0, 0, y, 0, 0];
}

// Numeric `HostRegister::BlendMode` order matches torcular-display::BlendMode.
const BLEND_MODES = [
  'source-over',
  'multiply',
  'screen',
  'overlay',
  'darken',
  'lighten',
  'color-dodge',
  'color-burn',
  'hard-light',
  'soft-light',
  'difference',
  'exclusion',
  'hue',
  'saturation',
  'color',
  'luminosity',
];

export function blendModeName(value) {
  const index = Number(value);
  if (!Number.isInteger(index) || index < 0 || index >= BLEND_MODES.length) {
    return 'source-over';
  }
  return BLEND_MODES[index];
}

// WinAnsiEncoding / CP1252 high-byte map for simple 1-byte fonts.
const CP1252_HIGH = {
  0x80: '\u20AC', 0x82: '\u201A', 0x83: '\u0192', 0x84: '\u201E',
  0x85: '\u2026', 0x86: '\u2020', 0x87: '\u2021', 0x88: '\u02C6',
  0x89: '\u2030', 0x8A: '\u0160', 0x8B: '\u2039', 0x8C: '\u0152',
  0x8E: '\u017D', 0x91: '\u2018', 0x92: '\u2019', 0x93: '\u201C',
  0x94: '\u201D', 0x95: '\u2022', 0x96: '\u2013', 0x97: '\u2014',
  0x98: '\u02DC', 0x99: '\u2122', 0x9A: '\u0161', 0x9B: '\u203A',
  0x9C: '\u0153', 0x9E: '\u017E', 0x9F: '\u0178',
};

/// Decodes one simple-font byte using WinAnsi/CP1252; control bytes with no
/// printable character return an empty string.
export function decodeTextCode(code) {
  const value = Number(code) & 0xff;
  if (value < 0x20 || value === 0x7f) return '';
  if (value >= 0x80 && value <= 0x9f) return CP1252_HIGH[value] || '';
  return String.fromCharCode(value);
}

const TEXT_DECODERS = new Map();

function textDecoderFor(encoding) {
  if (TEXT_DECODERS.has(encoding)) return TEXT_DECODERS.get(encoding);
  let decoder = null;
  try {
    decoder = typeof TextDecoder === 'function' ? new TextDecoder(encoding) : null;
  } catch {
    decoder = null;
  }
  TEXT_DECODERS.set(encoding, decoder);
  return decoder;
}

function decodeSourceBytes(bytes, encoding) {
  if (bytes.length === 1) {
    const value = bytes[0];
    if (value < 0x20 || value === 0x7f) return '';
  }
  const decoder = textDecoderFor(encoding);
  if (decoder) {
    try {
      const decoded = decoder.decode(Uint8Array.from(bytes));
      return decoded === '\uFFFD' ? '' : decoded;
    } catch {
      // Use the small dependency-free fallback below.
    }
  }
  if (encoding === 'utf-16be') {
    let out = '';
    for (let index = 0; index + 1 < bytes.length; index += 2) {
      out += String.fromCharCode((bytes[index] << 8) | bytes[index + 1]);
    }
    return out;
  }
  if (bytes.length === 1) {
    const value = bytes[0];
    if (encoding === 'shift_jis' && value >= 0xa1 && value <= 0xdf) {
      return String.fromCharCode(0xff61 + value - 0xa1);
    }
    return value < 0x80 ? String.fromCharCode(value) : '';
  }
  return String.fromCharCode((bytes[0] << 8) | bytes[1]);
}

/// Clamps a font metadata object's code shape to 1..4 (`codeBytes` or
/// `codeShape`); missing metadata keeps the simple one-byte behaviour.
export function fontCodeShape(fontInfo) {
  const raw = Number(fontInfo?.codeBytes ?? fontInfo?.codeShape ?? 1);
  if (!Number.isFinite(raw)) return 1;
  return Math.min(4, Math.max(1, Math.trunc(raw)));
}

/// Decodes one `ShowText` source code according to the font's code shape:
/// 1 = WinAnsi/CP1252, 2 = fixed two-byte big-endian UTF-16BE, 3 = Shift-JIS
/// mixed one/two-byte, 4 = GBK mixed one/two-byte.
export function decodeFontText(code, fontInfo = null) {
  if (!Number.isFinite(Number(code))) return '';
  const shape = fontCodeShape(fontInfo);
  const value = Number(code) & 0xffff;
  if (shape === 1) return decodeTextCode(value);
  if (shape === 2) {
    if (value === 0) return '';
    const decoded = decodeSourceBytes([(value >> 8) & 0xff, value & 0xff], 'utf-16be');
    return decoded === '\u0000' ? '' : decoded;
  }
  const bytes = value > 0xff ? [(value >> 8) & 0xff, value & 0xff] : [value & 0xff];
  return decodeSourceBytes(bytes, shape === 3 ? 'shift_jis' : 'gbk');
}

/// Maps page user space to canvas pixels for a crop box at `geometry` and the
/// page `/rotate` (0/90/180/270), with `dpi`-scaled pixels.
export function baseMatrix({ width, height, dpi = 72, geometry = null } = {}) {
  const box = geometry || {};
  // Accept both the pdf.js-style pageGeometry `{view:[x0,y0,x1,y1],
  // rotate, userUnit}` and a plain crop box `{x,y,width,height,rotate}`.
  let left = 0;
  let bottom = 0;
  let boxWidth = 0;
  let boxHeight = 0;
  if (Array.isArray(box.view) && box.view.length === 4) {
    left = Number(box.view[0]) || 0;
    bottom = Number(box.view[1]) || 0;
    boxWidth = (Number(box.view[2]) || 0) - left;
    boxHeight = (Number(box.view[3]) || 0) - bottom;
  } else {
    left = Number(box.x) || 0;
    bottom = Number(box.y) || 0;
    boxWidth = Number(box.width) || 0;
    boxHeight = Number(box.height) || 0;
  }
  const userUnit = Number(box.userUnit) > 0 ? Number(box.userUnit) : 1;
  const scale = (dpi / 72) * userUnit;
  if (!boxWidth) boxWidth = width / scale;
  if (!boxHeight) boxHeight = height / scale;
  const right = left + boxWidth;
  const top = bottom + boxHeight;
  switch (((Number(box.rotate) || 0) % 360 + 360) % 360) {
    case 90:
      // Display space is (y - bottom, x - left).
      return [0, scale, scale, 0, -scale * bottom, -scale * left];
    case 180:
      // Display space is (right - x, y - bottom).
      return [-scale, 0, 0, scale, scale * right, -scale * bottom];
    case 270:
      // Display space is (top - y, right - x).
      return [0, -scale, -scale, 0, scale * top, scale * right];
    default:
      return [scale, 0, 0, -scale, -scale * left, scale * top];
  }
}

// state.fill / state.stroke layout:
// [r, g, b, colorSpace, cyan, magenta, yellow, black]
// colorSpace is the VM's 1 = Gray, 3 = RGB, 4 = CMYK.
export function colorFromState(entry) {
  if (!entry) return [0, 0, 0];
  const [red, green, blue, space, cyan, magenta, yellow, black] = entry;
  if (space === 4) {
    return [
      (1 - Math.min(1, cyan + black)) * 255,
      (1 - Math.min(1, magenta + black)) * 255,
      (1 - Math.min(1, yellow + black)) * 255,
    ];
  }
  return [red * 255, green * 255, blue * 255];
}

function cssColor(entry) {
  const [r, g, b] = colorFromState(entry);
  return `rgb(${Math.round(r)}, ${Math.round(g)}, ${Math.round(b)})`;
}

function alphaValue(value) {
  if (!Number.isFinite(value) || value <= 0) return 1;
  return Math.min(1, value);
}

function setTransform(ctx, matrix) {
  ctx.setTransform(
    matrix[0],
    matrix[1],
    matrix[2],
    matrix[3],
    matrix[4],
    matrix[5],
  );
}

function buildPath(ctx, segments) {
  ctx.beginPath();
  for (const segment of segments) {
    switch (segment[0]) {
      case 'M':
        ctx.moveTo(segment[1], segment[2]);
        break;
      case 'L':
        ctx.lineTo(segment[1], segment[2]);
        break;
      case 'C':
        ctx.bezierCurveTo(
          segment[1],
          segment[2],
          segment[3],
          segment[4],
          segment[5],
          segment[6],
        );
        break;
      case 'Z':
        ctx.closePath();
        break;
      case 'R':
        ctx.rect(segment[1], segment[2], segment[3], segment[4]);
        break;
    }
  }
}

function rgbaFromSamples(spec) {
  const { width, height, components, data } = spec;
  const pixels = width * height;
  const rgba = new Uint8ClampedArray(pixels * 4);
  const count = Math.max(1, Math.min(4, components));
  for (let index = 0; index < pixels; index += 1) {
    const src = index * count;
    const dst = index * 4;
    if (count >= 3) {
      rgba[dst] = data[src];
      rgba[dst + 1] = data[src + 1];
      rgba[dst + 2] = data[src + 2];
      rgba[dst + 3] = count === 4 ? data[src + 3] : 255;
    } else {
      const gray = data[src] ?? 0;
      rgba[dst] = gray;
      rgba[dst + 1] = gray;
      rgba[dst + 2] = gray;
      rgba[dst + 3] = count === 2 ? data[src + 1] : 255;
    }
  }
  return { rgba, width, height };
}

async function bitmapFromRgba(rgba, width, height) {
  if (typeof ImageData !== 'function' || rgba.length !== width * height * 4) {
    return null;
  }
  const image = new ImageData(rgba, width, height);
  if (typeof createImageBitmap === 'function') {
    try {
      return await createImageBitmap(image);
    } catch {
      return null;
    }
  }
  if (typeof OffscreenCanvas === 'function') {
    const canvas = new OffscreenCanvas(width, height);
    canvas.getContext('2d')?.putImageData(image, 0, 0);
    return canvas;
  }
  return null;
}

async function bitmapFromEncoded(bytes, type) {
  if (typeof Blob !== 'function' || typeof createImageBitmap !== 'function') {
    return null;
  }
  try {
    return await createImageBitmap(new Blob([bytes], { type }));
  } catch {
    return null;
  }
}

export function createPsPageRenderer({
  canvas,
  ctx = null,
  vm = null,
  dpi = 72,
  geometry = null,
  width = canvas?.width || 0,
  height = canvas?.height || 0,
  fontFamily = 'sans-serif',
  fontResolver = null,
  imageDecoder = null,
  background = '#ffffff',
} = {}) {
  const target = ctx || canvas?.getContext('2d');
  if (!target) throw new TypeError('createPsPageRenderer needs a 2D context');
  const base = baseMatrix({ width, height, dpi, geometry });
  const images = new Map();
  const fontInfos = new Map();
  let segments = [];
  let commandCount = 0;
  let skipped = 0;
  let saveDepth = 0;
  const pendingTextClips = [];

  const familyFor = (fontId) => {
    if (typeof fontResolver === 'function') {
      const resolved = fontResolver(fontId);
      if (typeof resolved === 'string' && resolved) return resolved;
      if (resolved && typeof resolved === 'object' && resolved.family) {
        return resolved.family;
      }
    }
    return fontFamily;
  };

  const fontInfoFor = (fontId) => {
    if (fontInfos.has(fontId)) return fontInfos.get(fontId);
    let info = null;
    try {
      if (vm && typeof vm.fontInfo === 'function') {
        const raw = vm.fontInfo(fontId);
        if (raw && typeof raw === 'object') {
          info = {
            codeBytes: fontCodeShape(raw),
            vertical: Boolean(raw.vertical),
          };
        }
      }
    } catch {
      info = null;
    }
    fontInfos.set(fontId, info);
    return info;
  };

  const decodeImage = async (id) => {
    if (images.has(id)) return images.get(id);
    let bitmap = null;
    try {
      if (typeof imageDecoder === 'function') {
        bitmap = await imageDecoder(id, vm);
      } else if (vm && typeof vm.imageInfo === 'function') {
        const spec = vm.imageInfo(id);
        if (spec) {
          if (spec.filter === 0) {
            const { rgba, width: w, height: h } = rgbaFromSamples(spec);
            bitmap = await bitmapFromRgba(rgba, w, h);
          } else if (spec.filter === 1) {
            bitmap = await bitmapFromEncoded(spec.data, 'image/jpeg');
          } else if (spec.filter === 2) {
            bitmap = await bitmapFromEncoded(spec.data, 'image/jp2');
          }
        }
      }
    } catch {
      bitmap = null;
    }
    images.set(id, bitmap);
    return bitmap;
  };

  // Text clip modes accumulate conservative glyph boxes and apply one union
  // path at EndText.  Canvas2D has no glyph outline path, so this is a box
  // approximation, not a faithful glyph clip.
  const flushTextClips = () => {
    if (pendingTextClips.length === 0) return;
    target.beginPath();
    for (const clip of pendingTextClips) {
      setTransform(target, clip.matrix);
      target.rect(0, -clip.size, clip.size, clip.size);
    }
    target.clip('nonzero');
    setTransform(target, IDENTITY);
    pendingTextClips.length = 0;
  };

  const paintPath = (command, evenodd, mode) => {
    const state = command.state || {};
    const matrix = multiplyMatrix(base, state.ctm || IDENTITY);
    target.save();
    setTransform(target, matrix);
    target.globalCompositeOperation = blendModeName(state.blendMode);
    buildPath(target, segments);
    if (mode === 'fill') {
      target.globalAlpha = alphaValue(state.fillAlpha);
      target.fillStyle = cssColor(state.fill);
      target.fill(evenodd ? 'evenodd' : 'nonzero');
    } else {
      target.globalAlpha = alphaValue(state.strokeAlpha);
      target.strokeStyle = cssColor(state.stroke);
      target.lineWidth = state.lineWidth > 0 ? state.lineWidth : 1;
      target.miterLimit = state.miterLimit > 0 ? state.miterLimit : 10;
      target.lineCap = ['butt', 'round', 'square'][state.lineCap] || 'butt';
      target.lineJoin = ['miter', 'round', 'bevel'][state.lineJoin] || 'miter';
      target.setLineDash(Array.isArray(state.dash) ? state.dash : []);
      target.lineDashOffset = Number(state.dashPhase) || 0;
      target.stroke();
    }
    target.restore();
    segments = [];
  };

  const clipPath = (command, evenodd) => {
    const state = command.state || {};
    const matrix = multiplyMatrix(base, state.ctm || IDENTITY);
    // Do not wrap this in save/restore: restoring would undo the clip.
    setTransform(target, matrix);
    buildPath(target, segments);
    target.clip(evenodd ? 'evenodd' : 'nonzero');
  };

  const drawText = (command) => {
    const args = command.args || [];
    const state = command.state || {};
    const text = state.text || [];
    const size = text[1] > 0 ? text[1] : 1;
    const renderMode = text[2] || 0;
    const rise = Number(text[6]) || 0;
    const code = args[7] | 0;
    if (renderMode === 3) return;
    const fontId = args[0] | 0;
    const info = fontInfoFor(fontId);
    const glyph = decodeFontText(code, info);
    if (!glyph) return;
    const vertical = Boolean(info?.vertical);
    const textMatrix = [args[1], args[2], args[3], args[4], args[5], args[6]];
    let matrix = multiplyMatrix(base, state.ctm || IDENTITY);
    matrix = multiplyMatrix(matrix, textMatrix);
    if (rise) matrix = multiplyMatrix(matrix, translateMatrix(0, rise));
    target.save();
    target.font = `${size}px ${familyFor(fontId)}`;
    if (vertical) {
      let width = size;
      if (typeof target.measureText === 'function') {
        try {
          const measured = target.measureText(glyph);
          if (measured && Number.isFinite(measured.width) && measured.width > 0) {
            width = measured.width;
          }
        } catch {
          // Keep the full-width fallback.
        }
      }
      matrix = multiplyMatrix(matrix, translateMatrix(-width / 2, -0.88 * size));
    }
    setTransform(target, matrix);
    target.textBaseline = 'alphabetic';
    target.globalCompositeOperation = blendModeName(state.blendMode);
    // PDF Tr modes: 0 fill, 1 stroke, 2 fill+stroke, 3 invisible,
    // 4 fill+clip, 5 stroke+clip, 6 fill+stroke+clip, 7 clip.
    const drawsFill = renderMode === 0 || renderMode === 2 || renderMode === 4 || renderMode === 6;
    const drawsStroke = renderMode === 1 || renderMode === 2 || renderMode === 5 || renderMode === 6;
    const clips = renderMode === 4 || renderMode === 5 || renderMode === 6 || renderMode === 7;
    if (drawsFill) {
      target.globalAlpha = alphaValue(state.fillAlpha);
      target.fillStyle = cssColor(state.fill);
      target.fillText(glyph, 0, 0);
    }
    if (drawsStroke) {
      target.globalAlpha = alphaValue(state.strokeAlpha);
      target.strokeStyle = cssColor(state.stroke);
      target.lineWidth = state.lineWidth > 0 ? state.lineWidth : 1;
      target.strokeText(glyph, 0, 0);
    }
    if (clips) pendingTextClips.push({ matrix: matrix.slice(), size });
    target.restore();
  };

  const drawImage = async (command) => {
    const args = command.args || [];
    const id = args[0] | 0;
    const bitmap = await decodeImage(id);
    if (!bitmap) {
      skipped += 1;
      return;
    }
    const ctm = [args[1], args[2], args[3], args[4], args[5], args[6]];
    let matrix = multiplyMatrix(base, ctm);
    // PDF images occupy the unit square with (0,0) at the lower-left and row 0
    // at the top; flip y locally so `drawImage` lands upright.
    matrix = multiplyMatrix(matrix, translateMatrix(0, 1));
    matrix = multiplyMatrix(matrix, scaleMatrix(1, -1));
    target.save();
    setTransform(target, matrix);
    target.globalCompositeOperation = blendModeName(command.state?.blendMode);
    target.globalAlpha = alphaValue(command.state?.fillAlpha);
    target.drawImage(bitmap, 0, 0, 1, 1);
    target.restore();
  };

  const apply = async (commands) => {
    for (const command of commands || []) {
      commandCount += 1;
      if (pendingTextClips.length > 0) {
        const textRelated =
          command.opcode === 10 ||
          command.opcode === 12 ||
          command.opcode === 14 ||
          command.opcode === 15 ||
          (command.opcode >= 22 && command.opcode <= 33);
        if (!textRelated) flushTextClips();
      }
      switch (command.opcode) {
        case 0:
          segments.push(['M', command.args[0], command.args[1]]);
          break;
        case 1:
          segments.push(['L', command.args[0], command.args[1]]);
          break;
        case 2:
          segments.push(['C', ...command.args.slice(0, 6)]);
          break;
        case 3:
          segments.push(['Z']);
          break;
        case 4:
          segments.push([
            'R',
            command.args[0],
            command.args[1],
            command.args[2],
            command.args[3],
          ]);
          break;
        case 5:
          segments = [];
          break;
        case 6:
          paintPath(command, false, 'fill');
          break;
        case 7:
          paintPath(command, true, 'fill');
          break;
        case 8:
          paintPath(command, false, 'stroke');
          break;
        case 9:
          clipPath(command, false);
          break;
        case 12:
          drawText(command);
          break;
        case 13:
          await drawImage(command);
          break;
        case 19:
          clipPath(command, true);
          break;
        case 20:
          target.save();
          saveDepth += 1;
          break;
        case 21:
          // Match a stray restore_state with the nearest save_state; an
          // unbalanced restore is a no-op rather than corrupting the host
          // canvas' own save stack.
          if (saveDepth > 0) {
            target.restore();
            saveDepth -= 1;
          }
          break;
        default:
          // Opcodes 22..33 are the colour/line/text-state command bridge;
          // every host command already carries the register snapshot in
          // force at emission, so they are deliberately ignored here.
          // BeginText/EndText/SetFont/SetTextMatrix/SetPageDevice/ShowPage/
          // Concat and unknown opcodes are no-ops as well.
          break;
      }
    }
  };

  const begin = () => {
    while (saveDepth > 0) {
      target.restore();
      saveDepth -= 1;
    }
    pendingTextClips.length = 0;
    fontInfos.clear();
    target.setTransform(1, 0, 0, 1, 0, 0);
    target.globalAlpha = 1;
    target.globalCompositeOperation = 'source-over';
    target.fillStyle = background;
    target.fillRect(0, 0, width, height);
    segments = [];
    commandCount = 0;
    skipped = 0;
  };

  return {
    begin,
    apply,
    stats: () => ({ commands: commandCount, skippedImages: skipped }),
    baseMatrix: () => base.slice(),
  };
}

/// Restores nothing by itself; the caller loads a PSPC page into `vm` first
/// (`restorePageContent`), then this runs it and paints the commands.
export async function renderPageContent(vm, canvas, options = {}) {
  if (!vm || typeof vm.runRenderCommands !== 'function') {
    throw new TypeError('renderPageContent needs a TorcularPsVm');
  }
  const renderer = createPsPageRenderer({ ...options, canvas, vm });
  renderer.begin();
  const chunk = options.chunkSize > 0 ? options.chunkSize : 1000000;
  let outcome = 3;
  let batches = 0;
  while (outcome === 3 && batches < 10000) {
    const batch = vm.runRenderCommands(chunk);
    outcome = batch.outcome;
    await renderer.apply(batch.commands);
    batches += 1;
  }
  return { outcome, batches, ...renderer.stats() };
}
