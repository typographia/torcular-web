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
//     font id): a sparse `textMap` carries ToUnicode/Encoding overrides when
//     present, otherwise shape 1 keeps WinAnsi/CP1252 simple-font bytes, shape
//     2 decodes fixed two-byte big-endian codes as UTF-16BE, and shapes 3/4
//     decode Shift-JIS/GBK mixed one/two-byte codes through TextDecoder.
//     Vertical fonts arrive with the VM's vertical-axis advances and the
//     per-glyph vertical-origin displacement already carried in the ShowText
//     matrix, so the renderer paints the upright fallback glyph at that
//     origin.  Embedded font programs exposed by `fontInfo(id).fontData`
//     register through `FontFace` when the host provides `document.fonts`;
//     otherwise the glyph face is the host's choice.  Embedded-font runs
//     that stay on one baseline, style and VM advance keep a single
//     `fillText`/`strokeText` string so Canvas2D shapes ligatures/marks, with
//     a `measureText` width check against the VM advances, bounded horizontal
//     scaling when shaping changes the run width, and per-glyph fallback when
//     the host metrics or positions diverge.
//     `fontResolver(fontId)` can supply a CSS family (or
//     `{family, weight, style}`).
//   - ExtGState soft masks render alpha/luminosity mask groups into cached
//     device-resolution surfaces (with optional /BC backdrop and /TR table)
//     and composite each masked mark through its own buffer.  Axial/radial
//     shading fills, strokes and `sh` paint with Canvas gradients; sampled and mesh shadings
//     (`kind: "raster"`) paint their cached RGBA texture through the pattern
//     matrix, bbox/domain clip and background.  Tiling patterns paint cached
//     cell tiles through the path clip on the `/XStep`/`/YStep` grid with
//     colored or uncolored tint, alpha and blend state.  Blend modes are
//     mapped from the numeric `state.blendMode` register to Canvas
//     compositing; text clip modes (4..7) use the host glyph-metric bounds
//     when available and fall back to the em box because Canvas2D has no
//     glyph-outline path API.
//   - Raw, DCT/JPX images and `/ImageMask` stencils decode here; mask
//     coverage is tinted with the current fill colour and painted through the
//     normal CTM/clip/blend path.  CCITT/JBIG2 payloads need a host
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

export function invertMatrix(matrix) {
  const [a, b, c, d, e, f] = matrix;
  const det = a * d - b * c;
  if (!Number.isFinite(det) || Math.abs(det) < 1e-12) return null;
  return [
    d / det,
    -b / det,
    -c / det,
    a / det,
    (c * f - d * e) / det,
    (b * e - a * f) / det,
  ];
}

function normalizeMatrix(value) {
  if (!Array.isArray(value) || value.length !== 6) return null;
  const matrix = value.map(Number);
  return matrix.every(Number.isFinite) ? matrix : null;
}

function normalizeColor(value) {
  if (!Array.isArray(value) || value.length < 4) return null;
  const color = value.slice(0, 4).map(Number);
  return color.every(Number.isFinite) ? color : null;
}

function cssRgba(color) {
  const [r, g, b, a] = color;
  const channel = (value) => Math.max(0, Math.min(255, Math.round(value * 255)));
  const alpha = Math.max(0, Math.min(1, a));
  return `rgba(${channel(r)}, ${channel(g)}, ${channel(b)}, ${alpha})`;
}

function normalizeShadingPixels(value, expected) {
  let pixels = null;
  if (value instanceof Uint8ClampedArray) {
    pixels = value;
  } else if (ArrayBuffer.isView(value)) {
    pixels = new Uint8ClampedArray(value.buffer, value.byteOffset, value.byteLength);
  } else if (Array.isArray(value)) {
    pixels = Uint8ClampedArray.from(value);
  }
  if (!pixels || pixels.length < expected) return null;
  return pixels.length === expected ? pixels : pixels.slice(0, expected);
}

function normalizeShadingSpec(raw, id) {
  if (!raw || typeof raw !== 'object') return null;
  let kind = null;
  if (raw.kind === 'radial') kind = 'radial';
  else if (raw.kind === 'axial') kind = 'axial';
  else if (
    raw.kind === 'raster' ||
    raw.kind === 'sampled' ||
    raw.kind === 'mesh' ||
    raw.kind === 'image'
  ) {
    kind = 'raster';
  }
  if (!kind) return null;
  const matrix = normalizeMatrix(raw.matrix) || IDENTITY.slice();
  const extendRaw = Array.isArray(raw.extend) ? raw.extend : [false, false];
  const extend = [Boolean(extendRaw[0]), Boolean(extendRaw[1])];
  const background = normalizeColor(raw.background);
  const bboxRaw = Array.isArray(raw.bbox) && raw.bbox.length === 4 ? raw.bbox.map(Number) : null;
  const bbox = bboxRaw && bboxRaw.every(Number.isFinite) ? bboxRaw : null;
  if (kind === 'raster') {
    const width = Number(raw.width);
    const height = Number(raw.height);
    if (!Number.isInteger(width) || !Number.isInteger(height) || width <= 0 || height <= 0) {
      return null;
    }
    if (width * height > 1048576) return null;
    const boundsRaw =
      Array.isArray(raw.bounds) && raw.bounds.length === 4 ? raw.bounds.map(Number) : null;
    if (!boundsRaw || !boundsRaw.every(Number.isFinite)) return null;
    const [x0, y0, x1, y1] = boundsRaw;
    if (!(Math.abs(x1 - x0) > 0) || !(Math.abs(y1 - y0) > 0)) return null;
    const pixels = normalizeShadingPixels(raw.pixels, width * height * 4);
    if (!pixels) return null;
    return {
      id: Number(raw.id ?? id),
      kind,
      matrix,
      extend,
      background,
      bbox,
      width,
      height,
      bounds: [x0, y0, x1, y1],
      bottomUp: Boolean(raw.bottomUp),
      pixels,
    };
  }
  const coords = Array.isArray(raw.coords) ? raw.coords.map(Number) : [];
  let start = Array.isArray(raw.start) ? raw.start.slice(0, 2).map(Number) : null;
  let end = Array.isArray(raw.end) ? raw.end.slice(0, 2).map(Number) : null;
  let startRadius = Number(raw.startRadius);
  let endRadius = Number(raw.endRadius);
  if (kind === 'axial') {
    if (!start && coords.length >= 4) start = [coords[0], coords[1]];
    if (!end && coords.length >= 4) end = [coords[2], coords[3]];
  } else {
    if (coords.length >= 6) {
      if (!start) start = [coords[0], coords[1]];
      if (!Number.isFinite(startRadius)) startRadius = coords[2];
      if (!end) end = [coords[3], coords[4]];
      if (!Number.isFinite(endRadius)) endRadius = coords[5];
    }
  }
  if (
    !start ||
    !end ||
    start.length !== 2 ||
    end.length !== 2 ||
    !start.every(Number.isFinite) ||
    !end.every(Number.isFinite)
  ) {
    return null;
  }
  if (kind === 'radial') {
    if (!Number.isFinite(startRadius)) startRadius = 0;
    if (!Number.isFinite(endRadius)) endRadius = 0;
    startRadius = Math.max(0, startRadius);
    endRadius = Math.max(0, endRadius);
  }
  const rawStops = Array.isArray(raw.stops) ? raw.stops : [];
  const stops = [];
  for (const entry of rawStops) {
    let offset;
    let color;
    if (Array.isArray(entry) && entry.length >= 5) {
      offset = Number(entry[0]);
      color = normalizeColor(entry.slice(1, 5));
    } else if (Array.isArray(entry) && entry.length === 2) {
      offset = Number(entry[0]);
      color = normalizeColor(entry[1]);
    } else if (entry && typeof entry === 'object') {
      offset = Number(entry.offset ?? entry[0]);
      color = normalizeColor(entry.color ?? entry.rgba);
    }
    if (!Number.isFinite(offset) || !color) continue;
    stops.push([Math.max(0, Math.min(1, offset)), color]);
  }
  if (stops.length === 0) return null;
  stops.sort((left, right) => left[0] - right[0]);
  return {
    id: Number(raw.id ?? id),
    kind,
    matrix,
    start,
    end,
    startRadius,
    endRadius,
    stops,
    extend,
    background,
    bbox,
  };
}

const MAX_PATTERN_TILE = 1024;
const MAX_PATTERN_TILES = 10000;

function normalizeTileNumberArray(value, length, fallback) {
  if (!Array.isArray(value) || value.length < length) return fallback.slice();
  const numbers = value.slice(0, length).map(Number);
  return numbers.every(Number.isFinite) ? numbers : fallback.slice();
}

function normalizeTileState(raw) {
  if (!raw || typeof raw !== 'object') return null;
  const finiteOr = (value, fallback) => {
    const number = Number(value);
    return Number.isFinite(number) ? number : fallback;
  };
  const dashRaw = Array.isArray(raw.dash) ? raw.dash.map(Number) : [];
  const dash = dashRaw.filter(Number.isFinite).slice(0, 8);
  return {
    ctm: normalizeMatrix(raw.ctm) || IDENTITY.slice(),
    fill: normalizeTileNumberArray(raw.fill, 8, [0, 0, 0, 3, 0, 0, 0, 0]),
    stroke: normalizeTileNumberArray(raw.stroke, 8, [0, 0, 0, 3, 0, 0, 0, 0]),
    lineWidth: finiteOr(raw.lineWidth, 1),
    miterLimit: finiteOr(raw.miterLimit, 10),
    lineCap: finiteOr(raw.lineCap, 0),
    lineJoin: finiteOr(raw.lineJoin, 0),
    fillAlpha: finiteOr(raw.fillAlpha, 1),
    strokeAlpha: finiteOr(raw.strokeAlpha, 1),
    dash,
    dashPhase: finiteOr(raw.dashPhase, 0),
    text: normalizeTileNumberArray(
      raw.text,
      13,
      [0, 1, 0, 0, 0, 100, 0, 1, 0, 0, 1, 0, 0],
    ),
    blendMode: finiteOr(raw.blendMode, 0),
  };
}

function normalizePatternSpec(raw, id) {
  if (!raw || typeof raw !== 'object') return null;
  const matrix = normalizeMatrix(raw.matrix) || IDENTITY.slice();
  const bboxRaw = Array.isArray(raw.bbox) && raw.bbox.length === 4 ? raw.bbox.map(Number) : null;
  if (!bboxRaw || !bboxRaw.every(Number.isFinite)) return null;
  const left = Math.min(bboxRaw[0], bboxRaw[2]);
  const bottom = Math.min(bboxRaw[1], bboxRaw[3]);
  const right = Math.max(bboxRaw[0], bboxRaw[2]);
  const top = Math.max(bboxRaw[1], bboxRaw[3]);
  if (!(right > left) || !(top > bottom)) return null;
  const xStep = Number(raw.xStep ?? raw.xstep ?? raw.x_step);
  const yStep = Number(raw.yStep ?? raw.ystep ?? raw.y_step);
  if (!Number.isFinite(xStep) || !Number.isFinite(yStep) || xStep <= 0 || yStep <= 0) {
    return null;
  }
  let commands = null;
  const rawCommands = Array.isArray(raw.commands)
    ? raw.commands
    : Array.isArray(raw.ops)
      ? raw.ops
      : null;
  if (rawCommands) {
    commands = [];
    for (const entry of rawCommands) {
      if (!entry || typeof entry !== 'object') return null;
      const opcode = Number(entry.opcode);
      if (!Number.isInteger(opcode) || opcode < 0 || opcode > 0xffff) return null;
      const args = normalizeTileNumberArray(entry.args, 8, [0, 0, 0, 0, 0, 0, 0, 0]);
      const stateRaw = entry.state ?? entry.style;
      const state = stateRaw ? normalizeTileState(stateRaw) : null;
      commands.push({ opcode, args, state });
    }
  }
  let raster = null;
  const pixelsRaw = raw.pixels ?? raw.data;
  if (pixelsRaw !== undefined) {
    const width = Number(raw.width);
    const height = Number(raw.height);
    if (!Number.isInteger(width) || !Number.isInteger(height) || width <= 0 || height <= 0) {
      return null;
    }
    if (width * height > 1048576) return null;
    const pixels = normalizeShadingPixels(pixelsRaw, width * height * 4);
    if (!pixels) return null;
    raster = { width, height, pixels };
  }
  if (commands === null && !raster) return null;
  return {
    id: Number(raw.id ?? id),
    matrix,
    bbox: [left, bottom, right, top],
    xStep,
    yStep,
    colored: raw.colored !== false,
    matrixIncluded: raw.matrixIncluded === true || raw.matrixApplied === true,
    commands: commands || [],
    raster,
  };
}

function normalizeGroupCommands(rawCommands) {
  if (!Array.isArray(rawCommands)) return null;
  const commands = [];
  for (const entry of rawCommands) {
    if (!entry || typeof entry !== 'object') return null;
    const opcode = Number(entry.opcode);
    if (!Number.isInteger(opcode) || opcode < 0 || opcode > 0xffff) return null;
    const args = normalizeTileNumberArray(entry.args, 8, [0, 0, 0, 0, 0, 0, 0, 0]);
    const stateRaw = entry.state ?? entry.style;
    const state = stateRaw ? normalizeTileState(stateRaw) : null;
    commands.push({ opcode, args, state });
  }
  return commands;
}

function normalizeSoftMaskSpec(raw, id) {
  if (!raw || typeof raw !== 'object') return null;
  const bboxRaw =
    Array.isArray(raw.bbox) && raw.bbox.length === 4 ? raw.bbox.map(Number) : null;
  if (!bboxRaw || !bboxRaw.every(Number.isFinite)) return null;
  const left = Math.min(bboxRaw[0], bboxRaw[2]);
  const bottom = Math.min(bboxRaw[1], bboxRaw[3]);
  const right = Math.max(bboxRaw[0], bboxRaw[2]);
  const top = Math.max(bboxRaw[1], bboxRaw[3]);
  if (!(right > left) || !(top > bottom)) return null;
  const luminosity = Boolean(raw.luminosity);
  let backdrop = null;
  if (
    Array.isArray(raw.backdrop) &&
    raw.backdrop.length >= 3 &&
    raw.backdrop.slice(0, 4).every((value) => Number.isFinite(Number(value)))
  ) {
    const values = raw.backdrop.slice(0, 4).map(Number);
    backdrop = [values[0], values[1], values[2], values.length > 3 ? values[3] : 1];
  } else if (luminosity) {
    backdrop = [0, 0, 0, 1];
  }
  let transfer = null;
  if (Array.isArray(raw.transfer) && raw.transfer.length >= 256) {
    const values = raw.transfer.slice(0, 256).map(Number);
    if (values.every(Number.isFinite)) {
      transfer = values.map((value) => Math.max(0, Math.min(255, Math.round(value))));
    }
  }
  const rawCommands = Array.isArray(raw.commands)
    ? raw.commands
    : Array.isArray(raw.ops)
      ? raw.ops
      : null;
  if (rawCommands === null) return null;
  const commands = normalizeGroupCommands(rawCommands);
  if (!commands) return null;
  return {
    id: Number(raw.id ?? id),
    bbox: [left, bottom, right, top],
    luminosity,
    backdrop,
    transfer,
    commands,
  };
}

function segmentsBounds(segments) {
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  const include = (x, y) => {
    if (!Number.isFinite(x) || !Number.isFinite(y)) return;
    minX = Math.min(minX, x);
    minY = Math.min(minY, y);
    maxX = Math.max(maxX, x);
    maxY = Math.max(maxY, y);
  };
  for (const segment of segments) {
    switch (segment[0]) {
      case 'M':
      case 'L':
        include(segment[1], segment[2]);
        break;
      case 'C':
        include(segment[1], segment[2]);
        include(segment[3], segment[4]);
        include(segment[5], segment[6]);
        break;
      case 'R':
        include(segment[1], segment[2]);
        include(segment[1] + segment[3], segment[2]);
        include(segment[1], segment[2] + segment[4]);
        include(segment[1] + segment[3], segment[2] + segment[4]);
        break;
      default:
        break;
    }
  }
  if (!(maxX >= minX) || !(maxY >= minY)) return null;
  return { minX, minY, maxX, maxY };
}

function transformBounds(matrix, bounds) {
  const corners = [
    transformPoint(matrix, [bounds.minX, bounds.minY]),
    transformPoint(matrix, [bounds.minX, bounds.maxY]),
    transformPoint(matrix, [bounds.maxX, bounds.minY]),
    transformPoint(matrix, [bounds.maxX, bounds.maxY]),
  ];
  const xs = corners.map((point) => point[0]);
  const ys = corners.map((point) => point[1]);
  if (![...xs, ...ys].every(Number.isFinite)) return null;
  return {
    minX: Math.min(...xs),
    minY: Math.min(...ys),
    maxX: Math.max(...xs),
    maxY: Math.max(...ys),
  };
}

function patternTileDimensions(patternToCanvas, width, height) {
  const bounds = transformBounds(patternToCanvas, {
    minX: 0,
    minY: 0,
    maxX: width,
    maxY: height,
  });
  if (!bounds) return null;
  const deviceWidth = bounds.maxX - bounds.minX;
  const deviceHeight = bounds.maxY - bounds.minY;
  if (!(deviceWidth > 0) || !(deviceHeight > 0)) return null;
  let cellW = Math.max(1, Math.ceil(deviceWidth));
  let cellH = Math.max(1, Math.ceil(deviceHeight));
  const scale = Math.min(1, MAX_PATTERN_TILE / Math.max(cellW, cellH));
  cellW = Math.max(1, Math.round(cellW * scale));
  cellH = Math.max(1, Math.round(cellH * scale));
  return { cellW, cellH };
}

function addGradientStops(gradient, spec) {
  for (const [offset, color] of spec.stops) {
    gradient.addColorStop(offset, cssRgba(color));
  }
}

function createShadingGradient(target, spec, geometry = null) {
  const start = geometry?.start || spec.start;
  const end = geometry?.end || spec.end;
  if (spec.kind === 'axial') {
    if (typeof target.createLinearGradient !== 'function') return null;
    const gradient = target.createLinearGradient(start[0], start[1], end[0], end[1]);
    addGradientStops(gradient, spec);
    return gradient;
  }
  if (typeof target.createRadialGradient !== 'function') return null;
  const startRadius = geometry?.startRadius ?? spec.startRadius;
  const endRadius = geometry?.endRadius ?? spec.endRadius;
  const gradient = target.createRadialGradient(
    start[0],
    start[1],
    startRadius,
    end[0],
    end[1],
    endRadius,
  );
  addGradientStops(gradient, spec);
  return gradient;
}

function transformPoint(matrix, point) {
  return [
    matrix[0] * point[0] + matrix[2] * point[1] + matrix[4],
    matrix[1] * point[0] + matrix[3] * point[1] + matrix[5],
  ];
}

function shadingGeometryInTransform(spec, matrix) {
  const start = transformPoint(matrix, spec.start);
  const end = transformPoint(matrix, spec.end);
  if (spec.kind === 'axial') return { start, end };
  const sx = Math.hypot(matrix[0], matrix[1]);
  const sy = Math.hypot(matrix[2], matrix[3]);
  const scale = (sx + sy) / 2;
  return {
    start,
    end,
    startRadius: spec.startRadius * scale,
    endRadius: spec.endRadius * scale,
  };
}

function clipCirclePath(target, center, radius) {
  if (typeof target.arc !== 'function') return false;
  target.beginPath();
  target.arc(center[0], center[1], Math.max(0, radius), 0, Math.PI * 2);
  return true;
}

function applyShadingBBoxClip(target, full, spec) {
  if (!spec.bbox) return;
  target.setTransform(full[0], full[1], full[2], full[3], full[4], full[5]);
  const [x0, y0, x1, y1] = spec.bbox;
  const left = Math.min(x0, x1);
  const top = Math.min(y0, y1);
  const width = Math.abs(x1 - x0);
  const height = Math.abs(y1 - y0);
  target.beginPath();
  target.rect(left, top, width, height);
  target.clip('nonzero');
}

function applyAxialDomainClip(target, full, spec) {
  if (spec.extend[0] && spec.extend[1]) return;
  const dx = spec.end[0] - spec.start[0];
  const dy = spec.end[1] - spec.start[1];
  const length = Math.hypot(dx, dy);
  if (length < 1e-9) return;
  const nx = -dy / length;
  const ny = dx / length;
  const big = 1e7;
  const t0 = spec.extend[0] ? -big : 0;
  const t1 = spec.extend[1] ? big : 1;
  const span = big * Math.max(1, length);
  const corners = [
    [spec.start[0] + dx * t0 + nx * span, spec.start[1] + dy * t0 + ny * span],
    [spec.start[0] + dx * t1 + nx * span, spec.start[1] + dy * t1 + ny * span],
    [spec.start[0] + dx * t1 - nx * span, spec.start[1] + dy * t1 - ny * span],
    [spec.start[0] + dx * t0 - nx * span, spec.start[1] + dy * t0 - ny * span],
  ];
  target.setTransform(full[0], full[1], full[2], full[3], full[4], full[5]);
  target.beginPath();
  target.moveTo(corners[0][0], corners[0][1]);
  for (const corner of corners.slice(1)) target.lineTo(corner[0], corner[1]);
  target.closePath();
  target.clip('nonzero');
}

function applyRadialDomainClip(target, full, spec) {
  if (spec.extend[0] && spec.extend[1]) return;
  const dx = spec.end[0] - spec.start[0];
  const dy = spec.end[1] - spec.start[1];
  if (Math.hypot(dx, dy) > 1e-6) return;
  if (typeof target.arc !== 'function') return;
  const center = spec.start;
  const r0 = spec.startRadius;
  const r1 = spec.endRadius;
  if (Math.abs(r0 - r1) < 1e-9) return;
  const increasing = r1 > r0;
  const inner = Math.min(r0, r1);
  const outer = Math.max(r0, r1);
  target.setTransform(full[0], full[1], full[2], full[3], full[4], full[5]);
  if (increasing) {
    if (!spec.extend[1] && clipCirclePath(target, center, outer)) {
      target.clip('nonzero');
    }
    if (!spec.extend[0] && inner > 0 && typeof target.rect === 'function') {
      const big = 1e7;
      target.beginPath();
      target.rect(-big, -big, 2 * big, 2 * big);
      target.moveTo(center[0] + inner, center[1]);
      target.arc(center[0], center[1], inner, 0, Math.PI * 2);
      target.clip('evenodd');
    }
  } else {
    if (!spec.extend[0] && clipCirclePath(target, center, outer)) {
      target.clip('nonzero');
    }
    if (!spec.extend[1] && inner > 0 && typeof target.rect === 'function') {
      const big = 1e7;
      target.beginPath();
      target.rect(-big, -big, 2 * big, 2 * big);
      target.moveTo(center[0] + inner, center[1]);
      target.arc(center[0], center[1], inner, 0, Math.PI * 2);
      target.clip('evenodd');
    }
  }
}

function applyShadingClip(target, full, spec) {
  applyShadingBBoxClip(target, full, spec);
  if (spec.kind === 'axial') {
    applyAxialDomainClip(target, full, spec);
  } else if (spec.kind === 'radial') {
    applyRadialDomainClip(target, full, spec);
  }
}

function rasterTransform(full, spec) {
  const [x0, y0, x1, y1] = spec.bounds;
  const width = x1 - x0;
  const height = y1 - y0;
  if (!(Math.abs(width) > 0) || !(Math.abs(height) > 0)) return null;
  const local = spec.bottomUp
    ? [width, 0, 0, height, x0, y0]
    : [width, 0, 0, -height, x0, y1];
  return multiplyMatrix(full, local);
}

function paintRasterImage(target, full, spec, bitmap) {
  const transform = rasterTransform(full, spec);
  if (!transform) return false;
  setTransform(target, transform);
  target.drawImage(bitmap, 0, 0, 1, 1);
  return true;
}

function paintRasterStroke(target, matrix, toUser, spec, bitmap) {
  if (typeof target.createPattern !== 'function') return false;
  const [x0, y0, x1, y1] = spec.bounds;
  const width = x1 - x0;
  const height = y1 - y0;
  if (!(Math.abs(width) > 0) || !(Math.abs(height) > 0)) return false;
  const pixelMatrix = spec.bottomUp
    ? [width / spec.width, 0, 0, height / spec.height, x0, y0]
    : [width / spec.width, 0, 0, -height / spec.height, x0, y1];
  const patternMatrix = multiplyMatrix(toUser, pixelMatrix);
  let pattern = null;
  try {
    pattern = target.createPattern(bitmap, 'no-repeat');
    if (!pattern || typeof pattern.setTransform !== 'function') return false;
    pattern.setTransform({
      a: patternMatrix[0],
      b: patternMatrix[1],
      c: patternMatrix[2],
      d: patternMatrix[3],
      e: patternMatrix[4],
      f: patternMatrix[5],
    });
  } catch {
    return false;
  }
  setTransform(target, matrix);
  target.strokeStyle = pattern;
  target.stroke();
  return true;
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

/// Decodes one `ShowText`/`ShowTextWide` source code according to the font's
/// code shape: 1 = WinAnsi/CP1252, 2 = fixed two-byte big-endian UTF-16BE,
/// 3 = Shift-JIS mixed one/two-byte, 4 = GBK mixed one/two-byte.  Codes above
/// 0xffff keep their exact 32-bit value (wide CMaps) instead of truncating.
export function decodeFontText(code, fontInfo = null) {
  const numeric = Number(code);
  if (!Number.isFinite(numeric)) return '';
  const shape = fontCodeShape(fontInfo);
  const exact = numeric >= 0 ? Math.trunc(numeric) : (Math.trunc(numeric) >>> 0);
  const textMap = fontInfo?.textMap;
  if (textMap && typeof textMap === 'object') {
    const key = String(exact);
    if (Object.prototype.hasOwnProperty.call(textMap, key)) {
      const mapped = textMap[key];
      if (typeof mapped === 'string') return mapped;
    }
  }
  if (exact > 0xffff) return decodeWideFontCode(exact, shape);
  const value = exact & 0xffff;
  if (shape === 1) return decodeTextCode(value);
  if (shape === 2) {
    if (value === 0) return '';
    const decoded = decodeSourceBytes([(value >> 8) & 0xff, value & 0xff], 'utf-16be');
    return decoded === '\u0000' ? '' : decoded;
  }
  const bytes = value > 0xff ? [(value >> 8) & 0xff, value & 0xff] : [value & 0xff];
  return decodeSourceBytes(bytes, shape === 3 ? 'shift_jis' : 'gbk');
}

function bigEndianCodeBytes(value) {
  if (value <= 0xff) return [value & 0xff];
  if (value <= 0xffff) return [(value >>> 8) & 0xff, value & 0xff];
  if (value <= 0xffffff) {
    return [(value >>> 16) & 0xff, (value >>> 8) & 0xff, value & 0xff];
  }
  return [
    (value >>> 24) & 0xff,
    (value >>> 16) & 0xff,
    (value >>> 8) & 0xff,
    value & 0xff,
  ];
}

function codePointText(value) {
  if (!Number.isInteger(value) || value < 0 || value > 0x10ffff) return '';
  if (value >= 0xd800 && value <= 0xdfff) return '';
  return String.fromCodePoint(value);
}

function decodeWideFontCode(value, shape) {
  if (shape === 2) {
    const codePoint = codePointText(value);
    if (codePoint) return codePoint;
    return decodeSourceBytes(bigEndianCodeBytes(value), 'utf-16be');
  }
  if (shape === 1) {
    const codePoint = codePointText(value);
    if (codePoint) return codePoint;
    return decodeSourceBytes(bigEndianCodeBytes(value), 'windows-1252');
  }
  const codePoint = codePointText(value);
  if (codePoint) return codePoint;
  const encoding = shape === 3 ? 'shift_jis' : 'gbk';
  const decoded = decodeSourceBytes(bigEndianCodeBytes(value), encoding);
  if (decoded && decoded !== '\uFFFD') return decoded;
  return '';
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

/// Applies a codec-image `alphaMask` (coverage or colour-key ranges plus
/// optional `/Matte`) to straight RGBA pixels in place.  Used by the Canvas2D
/// renderer for codec payloads decoded by the host, and exported so tests can
/// cover the mask math without a canvas backend.
export function applyAlphaMaskToRgba(rgba, width, height, mask) {
  if (!rgba || !mask || width <= 0 || height <= 0) return rgba;
  const pixels = width * height;
  if (mask.kind === 'ranges') {
    const bits = Math.max(1, Math.min(16, Number(mask.bits) || 8));
    const maximum = bits >= 30 ? 0xffffffff : (1 << bits) - 1;
    const components = Number(mask.components) || 1;
    const ranges = Array.from(mask.ranges || []);
    if ((components !== 1 && components !== 3) || ranges.length < components * 2) {
      return rgba;
    }
    const sample = (value) =>
      Math.max(0, Math.min(maximum, Math.round((value / 255) * maximum)));
    for (let index = 0; index < pixels; index += 1) {
      const dst = index * 4;
      let masked = true;
      if (components === 1) {
        const value = sample(rgba[dst]);
        masked = value >= ranges[0] && value <= ranges[1];
      } else {
        for (let channel = 0; channel < 3; channel += 1) {
          const value = sample(rgba[dst + channel]);
          if (value < ranges[channel * 2] || value > ranges[channel * 2 + 1]) {
            masked = false;
            break;
          }
        }
      }
      if (masked) rgba[dst + 3] = 0;
    }
    return rgba;
  }
  if (mask.kind !== 'coverage') return rgba;
  const maskWidth = Number(mask.width) | 0;
  const maskHeight = Number(mask.height) | 0;
  const data = mask.data;
  if (maskWidth <= 0 || maskHeight <= 0 || !data || data.length < maskWidth * maskHeight) {
    return rgba;
  }
  const matte = Array.isArray(mask.matte) && mask.matte.length === 3 ? mask.matte : null;
  for (let y = 0; y < height; y += 1) {
    const sy = Math.min(maskHeight - 1, Math.floor((y * maskHeight) / height));
    for (let x = 0; x < width; x += 1) {
      const sx = Math.min(maskWidth - 1, Math.floor((x * maskWidth) / width));
      const coverage = Math.max(0, Math.min(255, Number(data[sy * maskWidth + sx]) || 0));
      const dst = (y * width + x) * 4;
      if (matte) {
        if (coverage === 0) {
          rgba[dst] = 255;
          rgba[dst + 1] = 255;
          rgba[dst + 2] = 255;
        } else {
          for (let channel = 0; channel < 3; channel += 1) {
            const value =
              ((rgba[dst + channel] - matte[channel]) * 255) / coverage + matte[channel];
            rgba[dst + channel] = Math.max(0, Math.min(255, Math.round(value)));
          }
        }
      }
      rgba[dst + 3] = Math.round((rgba[dst + 3] * coverage) / 255);
    }
  }
  return rgba;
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
  createTileCanvas = null,
  background = '#ffffff',
} = {}) {
  let target = ctx || canvas?.getContext('2d');
  if (!target) throw new TypeError('createPsPageRenderer needs a 2D context');
  const pageTarget = target;
  const groupStack = [];
  const base = baseMatrix({ width, height, dpi, geometry });
  const images = new Map();
  const imageInfos = new Map();
  const maskBitmaps = new Map();
  const shadingBitmaps = new Map();
  const fontInfos = new Map();
  const shadings = new Map();
  const shadingStateStack = [];
  let fillShading = null;
  let strokeShading = null;
  const patterns = new Map();
  const patternTiles = new Map();
  const softMasks = new Map();
  const softMaskSurfaces = new Map();
  const layerSurfaces = [];
  let fillPattern = null;
  let strokePattern = null;
  let activeSoftMask = null;
  let softMaskBypass = false;
  let segments = [];
  let commandCount = 0;
  let skipped = 0;
  let skippedShadings = 0;
  let skippedPatterns = 0;
  let skippedSoftMasks = 0;
  let saveDepth = 0;
  const pendingTextClips = [];
  let pendingTextRun = null;
  let wideTextMatrixOverride = null;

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
            textMap:
              raw.textMap && typeof raw.textMap === 'object' ? raw.textMap : null,
            fontData: raw.fontData ?? null,
            fontFormat: raw.fontFormat ?? null,
          };
        }
      }
    } catch {
      info = null;
    }
    fontInfos.set(fontId, info);
    return info;
  };

  const embeddedFontFamilies = new Map();
  const embeddedFontPromises = new Map();

  const resolveFontFamily = async (fontId) => {
    if (embeddedFontFamilies.has(fontId)) return embeddedFontFamilies.get(fontId);
    if (embeddedFontPromises.has(fontId)) return embeddedFontPromises.get(fontId);
    const info = fontInfoFor(fontId);
    if (
      !info ||
      !info.fontData ||
      typeof FontFace !== 'function' ||
      typeof document === 'undefined' ||
      !document.fonts ||
      typeof document.fonts.add !== 'function'
    ) {
      return null;
    }
    const family = `torcular-font-${fontId}`;
    const promise = (async () => {
      try {
        const face = new FontFace(family, info.fontData);
        await face.load();
        document.fonts.add(face);
        embeddedFontFamilies.set(fontId, family);
        return family;
      } catch {
        return null;
      }
    })();
    embeddedFontPromises.set(fontId, promise);
    return promise;
  };

  const shadingSpecFor = (id) => {
    if (shadings.has(id)) return shadings.get(id);
    let spec = null;
    try {
      if (vm && typeof vm.shadingInfo === 'function') {
        spec = normalizeShadingSpec(vm.shadingInfo(id), id);
      }
    } catch {
      spec = null;
    }
    shadings.set(id, spec);
    return spec;
  };

  const shadingBitmapFor = async (id, spec) => {
    if (!spec || spec.kind !== 'raster') return null;
    if (shadingBitmaps.has(id)) return shadingBitmaps.get(id);
    let bitmap = null;
    try {
      bitmap = await bitmapFromRgba(spec.pixels, spec.width, spec.height);
    } catch {
      bitmap = null;
    }
    shadingBitmaps.set(id, bitmap);
    return bitmap;
  };

  const resolveShadingSelection = (command, previous) => {
    const args = command.args || [];
    const id = Number(args[0]) | 0;
    const spec = shadingSpecFor(id);
    if (!spec) {
      skippedShadings += 1;
      return { id, spec: null, matrix: null, background: false };
    }
    const commandMatrix = normalizeMatrix(args.slice(1, 7));
    if (!commandMatrix) {
      skippedShadings += 1;
      return { id, spec: null, matrix: null, background: false };
    }
    const matrix = multiplyMatrix(commandMatrix, spec.matrix);
    const flags = Number(args[7]) || 0;
    return {
      id,
      spec,
      matrix,
      background: (flags & 1) !== 0,
      source: previous,
    };
  };

  const paintShadingOn = async (ctx, baseMatrix, command) => {
    const args = command.args || [];
    const id = Number(args[0]) | 0;
    const spec = shadingSpecFor(id);
    const commandMatrix = normalizeMatrix(args.slice(1, 7)) || IDENTITY.slice();
    if (!spec) {
      skippedShadings += 1;
      return;
    }
    const shadingMatrix = multiplyMatrix(commandMatrix, spec.matrix);
    const state = command.state || {};
    const full = multiplyMatrix(baseMatrix, shadingMatrix);
    const flags = Number(args[7]) || 0;
    if (spec.kind === 'raster') {
      const bitmap = await shadingBitmapFor(id, spec);
      if (!bitmap) {
        skippedShadings += 1;
        return;
      }
      ctx.save();
      ctx.globalCompositeOperation = blendModeName(state.blendMode);
      ctx.globalAlpha = alphaValue(state.fillAlpha);
      if ((flags & 1) !== 0 && spec.background) {
        ctx.setTransform(full[0], full[1], full[2], full[3], full[4], full[5]);
        ctx.fillStyle = cssRgba(spec.background);
        ctx.fillRect(-1e7, -1e7, 2e7, 2e7);
      }
      if (spec.bbox) applyShadingBBoxClip(ctx, full, spec);
      if (!paintRasterImage(ctx, full, spec, bitmap)) skippedShadings += 1;
      ctx.restore();
      return;
    }
    ctx.save();
    ctx.globalCompositeOperation = blendModeName(state.blendMode);
    ctx.globalAlpha = alphaValue(state.fillAlpha);
    if ((flags & 1) !== 0 && spec.background) {
      ctx.setTransform(full[0], full[1], full[2], full[3], full[4], full[5]);
      ctx.fillStyle = cssRgba(spec.background);
      ctx.fillRect(-1e7, -1e7, 2e7, 2e7);
    }
    if (spec.bbox || !spec.extend[0] || !spec.extend[1]) {
      applyShadingClip(ctx, full, spec);
    }
    ctx.setTransform(full[0], full[1], full[2], full[3], full[4], full[5]);
    const gradient = createShadingGradient(ctx, spec);
    if (!gradient) {
      skippedShadings += 1;
      ctx.restore();
      return;
    }
    ctx.fillStyle = gradient;
    ctx.fillRect(-1e7, -1e7, 2e7, 2e7);
    ctx.restore();
  };

  const paintShadingCommand = async (command) =>
    paintShadingOn(target, base, command);

  const paintShadedPathOn = async (ctx, baseMatrix, pathSegments, evenodd, mode, selection, matrix, state) => {
    const { spec, matrix: shadingMatrix, background } = selection;
    if (!spec) {
      return true;
    }
    const full = multiplyMatrix(baseMatrix, shadingMatrix);
    const rule = evenodd ? 'evenodd' : 'nonzero';
    const raster = spec.kind === 'raster';
    let bitmap = null;
    if (raster) {
      bitmap = await shadingBitmapFor(spec.id, spec);
      if (!bitmap) {
        skippedShadings += 1;
        return true;
      }
    }
    ctx.save();
    ctx.globalCompositeOperation = blendModeName(state.blendMode);
    if (mode === 'fill') {
      ctx.globalAlpha = alphaValue(state.fillAlpha);
      setTransform(ctx, matrix);
      buildPath(ctx, pathSegments);
      if (background && spec.background) {
        if (spec.bbox) {
          ctx.save();
          applyShadingBBoxClip(ctx, full, spec);
          setTransform(ctx, matrix);
          buildPath(ctx, pathSegments);
          ctx.fillStyle = cssRgba(spec.background);
          ctx.fill(rule);
          ctx.restore();
        } else {
          ctx.fillStyle = cssRgba(spec.background);
          ctx.fill(rule);
        }
      }
      if (raster) {
        ctx.save();
        if (spec.bbox) applyShadingBBoxClip(ctx, full, spec);
        setTransform(ctx, matrix);
        buildPath(ctx, pathSegments);
        ctx.clip(rule);
        if (!paintRasterImage(ctx, full, spec, bitmap)) skippedShadings += 1;
        ctx.restore();
        ctx.restore();
        return true;
      }
      if (spec.bbox || !spec.extend[0] || !spec.extend[1]) {
        ctx.save();
        applyShadingClip(ctx, full, spec);
        setTransform(ctx, matrix);
        buildPath(ctx, pathSegments);
        setTransform(ctx, full);
        const gradient = createShadingGradient(ctx, spec);
        if (!gradient) {
          skippedShadings += 1;
          ctx.restore();
          ctx.restore();
          return true;
        }
        ctx.fillStyle = gradient;
        ctx.fill(rule);
        ctx.restore();
      } else {
        setTransform(ctx, full);
        const gradient = createShadingGradient(ctx, spec);
        if (!gradient) {
          skippedShadings += 1;
          ctx.restore();
          return true;
        }
        ctx.fillStyle = gradient;
        ctx.fill(rule);
      }
      ctx.restore();
      return true;
    }
    ctx.globalAlpha = alphaValue(state.strokeAlpha);
    setTransform(ctx, matrix);
    buildPath(ctx, pathSegments);
    ctx.lineWidth = state.lineWidth > 0 ? state.lineWidth : 1;
    ctx.miterLimit = state.miterLimit > 0 ? state.miterLimit : 10;
    ctx.lineCap = ['butt', 'round', 'square'][state.lineCap] || 'butt';
    ctx.lineJoin = ['miter', 'round', 'bevel'][state.lineJoin] || 'miter';
    ctx.setLineDash(Array.isArray(state.dash) ? state.dash : []);
    ctx.lineDashOffset = Number(state.dashPhase) || 0;
    const stateCtm = normalizeMatrix(state.ctm) || IDENTITY.slice();
    const inverseCtm = invertMatrix(stateCtm);
    const toUser = inverseCtm
      ? multiplyMatrix(inverseCtm, shadingMatrix)
      : shadingMatrix;
    if (background && spec.background) {
      ctx.strokeStyle = cssRgba(spec.background);
      ctx.stroke();
    }
    if (raster) {
      ctx.save();
      if (spec.bbox) applyShadingBBoxClip(ctx, full, spec);
      if (!paintRasterStroke(ctx, matrix, toUser, spec, bitmap)) skippedShadings += 1;
      ctx.restore();
      ctx.restore();
      return true;
    }
    const geometry = shadingGeometryInTransform(spec, toUser);
    const gradient = createShadingGradient(ctx, spec, geometry);
    if (!gradient) {
      skippedShadings += 1;
      ctx.restore();
      return true;
    }
    ctx.strokeStyle = gradient;
    ctx.stroke();
    ctx.restore();
    return true;
  };

  const paintShadedPath = async (evenodd, mode, selection, matrix, state) =>
    paintShadedPathOn(target, base, segments, evenodd, mode, selection, matrix, state);

  const imageInfoFor = (id) => {
    if (imageInfos.has(id)) return imageInfos.get(id);
    let spec = null;
    try {
      if (vm && typeof vm.imageInfo === 'function') {
        spec = vm.imageInfo(id);
      }
    } catch {
      spec = null;
    }
    imageInfos.set(id, spec);
    return spec;
  };

  const isMaskSpec = (spec) =>
    Boolean(
      spec &&
        (spec.filter === 5 ||
          spec.filterName === 'mask' ||
          spec.imageMask === true ||
          spec.mask === true),
    );

  const applyImageAlphaMask = async (id, bitmap) => {
    if (!bitmap) return bitmap;
    const mask = imageInfos.get(id)?.alphaMask;
    if (!mask) return bitmap;
    const spec = imageInfos.get(id);
    const width = Number(spec?.width) || Number(bitmap.width) || 0;
    const height = Number(spec?.height) || Number(bitmap.height) || 0;
    if (width <= 0 || height <= 0) return bitmap;
    if (bitmap.data && typeof bitmap.data.length === 'number') {
      const pixels = width * height * 4;
      if (bitmap.data.length >= pixels) {
        const rgba = new Uint8ClampedArray(bitmap.data.slice(0, pixels));
        applyAlphaMaskToRgba(rgba, width, height, mask);
        const masked = await bitmapFromRgba(rgba, width, height);
        if (masked) return masked;
      }
    }
    const surface = makeTileSurface(width, height);
    const surfaceCtx = surface?.getContext?.('2d');
    if (
      surfaceCtx &&
      typeof surfaceCtx.drawImage === 'function' &&
      typeof surfaceCtx.getImageData === 'function' &&
      typeof surfaceCtx.putImageData === 'function'
    ) {
      try {
        surfaceCtx.drawImage(bitmap, 0, 0, width, height);
        const image = surfaceCtx.getImageData(0, 0, width, height);
        applyAlphaMaskToRgba(image.data, width, height, mask);
        surfaceCtx.putImageData(image, 0, 0);
        return surface;
      } catch {
        return bitmap;
      }
    }
    return bitmap;
  };

  const decodeImage = async (id) => {
    if (images.has(id)) return images.get(id);
    let bitmap = null;
    try {
      if (typeof imageDecoder === 'function') {
        bitmap = await imageDecoder(id, vm);
      } else {
        const spec = imageInfoFor(id);
        if (spec && !isMaskSpec(spec)) {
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
      if (bitmap && imageInfos.get(id)?.alphaMask) {
        bitmap = await applyImageAlphaMask(id, bitmap);
      }
    } catch {
      bitmap = null;
    }
    images.set(id, bitmap);
    return bitmap;
  };

  const maskBitmapFor = async (id, spec, state) => {
    const width = Number(spec.width) | 0;
    const height = Number(spec.height) | 0;
    const data = spec.data;
    if (
      width <= 0 ||
      height <= 0 ||
      !data ||
      data.length < width * height
    ) {
      return null;
    }
    const [red, green, blue] = colorFromState(state.fill);
    const r = Math.max(0, Math.min(255, Math.round(red)));
    const g = Math.max(0, Math.min(255, Math.round(green)));
    const b = Math.max(0, Math.min(255, Math.round(blue)));
    const key = `${id}:${r}:${g}:${b}`;
    if (maskBitmaps.has(key)) return maskBitmaps.get(key);
    const pixels = width * height;
    const rgba = new Uint8ClampedArray(pixels * 4);
    for (let index = 0; index < pixels; index += 1) {
      const dst = index * 4;
      rgba[dst] = r;
      rgba[dst + 1] = g;
      rgba[dst + 2] = b;
      rgba[dst + 3] = Math.max(0, Math.min(255, Number(data[index]) || 0));
    }
    let bitmap = null;
    try {
      bitmap = await bitmapFromRgba(rgba, width, height);
    } catch {
      bitmap = null;
    }
    maskBitmaps.set(key, bitmap);
    return bitmap;
  };

  const glyphClipBox = (glyph, family, size) => {
    const fallback = { left: 0, top: -size, right: size, bottom: size };
    if (typeof target.measureText !== 'function') return fallback;
    try {
      target.save();
      target.font = `${size}px ${family}`;
      const metrics = target.measureText(glyph);
      target.restore();
      if (!metrics) return fallback;
      const left = Number(metrics.actualBoundingBoxLeft);
      const right = Number(metrics.actualBoundingBoxRight);
      const ascent = Number(metrics.actualBoundingBoxAscent);
      const descent = Number(metrics.actualBoundingBoxDescent);
      if (
        [left, right, ascent, descent].every(Number.isFinite) &&
        left + right > 0 &&
        ascent + descent > 0
      ) {
        return { left: -left, top: -ascent, right, bottom: descent };
      }
    } catch {
      // fall through to the em-box approximation
    }
    return fallback;
  };

  // Text clip modes accumulate glyph boxes (Canvas text metrics when the
  // host reports them, otherwise the em box) and apply one union path at
  // EndText.  Canvas2D has no glyph outline path, so this is a box
  // approximation, not a faithful glyph clip.
  const flushTextClips = () => {
    if (pendingTextClips.length === 0) return;
    target.beginPath();
    for (const clip of pendingTextClips) {
      setTransform(target, clip.matrix);
      const box =
        clip.box || { left: 0, top: -clip.size, right: clip.size, bottom: clip.size };
      target.rect(box.left, box.top, box.right - box.left, box.bottom - box.top);
    }
    target.clip('nonzero');
    setTransform(target, IDENTITY);
    pendingTextClips.length = 0;
  };

  const paintPath = async (command, evenodd, mode) => {
    const state = command.state || {};
    const matrix = multiplyMatrix(base, state.ctm || IDENTITY);
    const patternSelection = mode === 'fill' ? fillPattern : strokePattern;
    if (patternSelection) {
      const handled =
        mode === 'fill'
          ? await paintPatternFill(evenodd, patternSelection, matrix, state)
          : await paintPatternStroke(patternSelection, matrix, state);
      if (handled) {
        segments = [];
        return;
      }
    }
    const selection = mode === 'fill' ? fillShading : strokeShading;
    if (selection) {
      if (await paintShadedPath(evenodd, mode, selection, matrix, state)) {
        segments = [];
        return;
      }
    }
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

  const textRunStyleKey = (fontId, size, renderMode, state, linear, rise) =>
    JSON.stringify([
      fontId,
      size,
      renderMode,
      linear,
      rise,
      state.ctm || IDENTITY,
      state.fill,
      state.stroke,
      state.fillAlpha,
      state.strokeAlpha,
      state.blendMode,
      state.lineWidth,
      state.miterLimit,
      state.lineCap,
      state.lineJoin,
      state.dash,
      state.dashPhase,
    ]);

  const glyphAdvance = (fontId, code) => {
    if (!vm || typeof vm.fontWidth !== 'function') return null;
    try {
      const value = Number(vm.fontWidth(fontId, code));
      return Number.isFinite(value) && value >= 0 ? value : null;
    } catch {
      return null;
    }
  };

  const paintTextGlyph = (glyph, family, matrix, state, size, renderMode) => {
    target.save();
    target.font = `${size}px ${family}`;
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
    if (clips) {
      pendingTextClips.push({
        matrix: matrix.slice(),
        size,
        box: glyphClipBox(glyph, family, size),
      });
    }
    target.restore();
  };

  const paintTextRun = (run, text, matrix) => {
    target.save();
    target.font = `${run.size}px ${run.family}`;
    setTransform(target, matrix);
    target.textBaseline = 'alphabetic';
    target.globalCompositeOperation = blendModeName(run.state.blendMode);
    if (run.renderMode === 0 || run.renderMode === 2) {
      target.globalAlpha = alphaValue(run.state.fillAlpha);
      target.fillStyle = cssColor(run.state.fill);
      target.fillText(text, 0, 0);
    }
    if (run.renderMode === 1 || run.renderMode === 2) {
      target.globalAlpha = alphaValue(run.state.strokeAlpha);
      target.strokeStyle = cssColor(run.state.stroke);
      target.lineWidth = run.state.lineWidth > 0 ? run.state.lineWidth : 1;
      target.strokeText(text, 0, 0);
    }
    target.restore();
  };

  const flushPendingTextRun = () => {
    const run = pendingTextRun;
    if (!run) return;
    pendingTextRun = null;
    if (run.entries.length === 1) {
      paintTextRun(run, run.entries[0].glyph, run.entries[0].matrix);
      return;
    }
    let useBatch = false;
    let horizontalScale = 1;
    if (typeof target.measureText === 'function') {
      target.save();
      target.font = `${run.size}px ${run.family}`;
      let measured = null;
      try {
        measured = Number(target.measureText(run.text).width);
      } catch {
        measured = null;
      }
      target.restore();
      const tolerance = Math.max(0.5, run.totalWidth * 0.02);
      if (Number.isFinite(measured) && Math.abs(measured - run.totalWidth) <= tolerance) {
        useBatch = true;
      } else if (Number.isFinite(measured) && measured > 0 && run.totalWidth > 0) {
        // Shaped ligatures/kerning change the host width; stretch the shaped
        // run along the baseline to the VM advance so later glyphs keep their
        // positions, as long as the correction stays visually bounded.
        const ratio = run.totalWidth / measured;
        if (Number.isFinite(ratio) && ratio >= 0.5 && ratio <= 1.5) {
          useBatch = true;
          horizontalScale = ratio;
        }
      }
    }
    if (useBatch) {
      const matrix = run.entries[0].matrix;
      const scaled =
        horizontalScale === 1
          ? matrix
          : [matrix[0] * horizontalScale, matrix[1] * horizontalScale, matrix[2], matrix[3], matrix[4], matrix[5]];
      paintTextRun(run, run.text, scaled);
      return;
    }
    for (const entry of run.entries) {
      paintTextRun(run, entry.glyph, entry.matrix);
    }
  };

  const drawText = async (command) => {
    const args = command.args || [];
    const state = command.state || {};
    const text = state.text || [];
    const size = text[1] > 0 ? text[1] : 1;
    const renderMode = text[2] || 0;
    const rise = Number(text[6]) || 0;
    const wide = command.opcode === 37;
    const code = wide
      ? (Number(args[1]) || 0) * 0x10000 + (Number(args[2]) || 0)
      : args[7] | 0;
    if (renderMode === 3) {
      flushPendingTextRun();
      return;
    }
    const fontId = args[0] | 0;
    const info = fontInfoFor(fontId);
    const glyph = decodeFontText(code, info);
    if (!glyph) return;
    const textMatrixValue = (index, fallback) => {
      const value = Number(text[index]);
      return Number.isFinite(value) ? value : fallback;
    };
    const textMatrix = wide
      ? wideTextMatrixOverride || [
          textMatrixValue(7, 1),
          textMatrixValue(8, 0),
          textMatrixValue(9, 0),
          textMatrixValue(10, 1),
          textMatrixValue(11, 0),
          textMatrixValue(12, 0),
        ]
      : [args[1], args[2], args[3], args[4], args[5], args[6]];
    let matrix = multiplyMatrix(base, state.ctm || IDENTITY);
    matrix = multiplyMatrix(matrix, textMatrix);
    if (rise) matrix = multiplyMatrix(matrix, translateMatrix(0, rise));
    const resolvedFamily = await resolveFontFamily(fontId);
    const family = resolvedFamily || familyFor(fontId);
    const linear = textMatrix.slice(0, 4).map((value) => Number(value) || 0);
    const spacingDefaults =
      Number(text[3] ?? 0) === 0 &&
      Number(text[4] ?? 0) === 0 &&
      Number(text[5] ?? 100) === 100;
    const batchable =
      !wide &&
      !activeSoftMask &&
      code >= 0 &&
      code <= 0xffff &&
      (renderMode === 0 || renderMode === 1 || renderMode === 2) &&
      Boolean(info && info.fontData && !info.vertical) &&
      Boolean(resolvedFamily) &&
      spacingDefaults &&
      typeof target.measureText === 'function' &&
      typeof vm?.fontWidth === 'function';
    const advance = batchable ? glyphAdvance(fontId, code) : null;
    if (advance === null) {
      flushPendingTextRun();
      paintTextGlyph(glyph, family, matrix, state, size, renderMode);
      return;
    }
    const origin = [Number(args[5]) || 0, Number(args[6]) || 0];
    const styleKey = textRunStyleKey(fontId, size, renderMode, state, linear, rise);
    if (pendingTextRun && pendingTextRun.styleKey === styleKey) {
      const run = pendingTextRun;
      const expectedX = run.lastOrigin[0] + run.lastWidth * run.size * linear[0];
      const expectedY = run.lastOrigin[1] + run.lastWidth * run.size * linear[1];
      const tolerance = 1e-3 + 1e-4 * Math.max(Math.abs(expectedX), Math.abs(expectedY));
      if (
        Math.abs(origin[0] - expectedX) <= tolerance &&
        Math.abs(origin[1] - expectedY) <= tolerance
      ) {
        run.text += glyph;
        run.totalWidth += advance * size;
        run.lastOrigin = origin;
        run.lastWidth = advance;
        run.entries.push({ glyph, matrix });
        return;
      }
    }
    flushPendingTextRun();
    pendingTextRun = {
      styleKey,
      family,
      state,
      size,
      renderMode,
      rise,
      text: glyph,
      totalWidth: advance * size,
      lastOrigin: origin,
      lastWidth: advance,
      entries: [{ glyph, matrix }],
    };
  };

  const paintImageBitmap = (bitmap, ctm, state) => {
    let matrix = multiplyMatrix(base, ctm);
    // PDF images occupy the unit square with (0,0) at the lower-left and row 0
    // at the top; flip y locally so `drawImage` lands upright.
    matrix = multiplyMatrix(matrix, translateMatrix(0, 1));
    matrix = multiplyMatrix(matrix, scaleMatrix(1, -1));
    target.save();
    setTransform(target, matrix);
    target.globalCompositeOperation = blendModeName(state.blendMode);
    target.globalAlpha = alphaValue(state.fillAlpha);
    target.drawImage(bitmap, 0, 0, 1, 1);
    target.restore();
  };

  const drawImage = async (command) => {
    const args = command.args || [];
    const id = args[0] | 0;
    const state = command.state || {};
    const ctm = [args[1], args[2], args[3], args[4], args[5], args[6]];
    if (typeof imageDecoder !== 'function') {
      const spec = imageInfoFor(id);
      if (isMaskSpec(spec)) {
        const bitmap = await maskBitmapFor(id, spec, state);
        if (!bitmap) {
          skipped += 1;
          return;
        }
        paintImageBitmap(bitmap, ctm, state);
        return;
      }
    }
    const bitmap = await decodeImage(id);
    if (!bitmap) {
      skipped += 1;
      return;
    }
    paintImageBitmap(bitmap, ctm, state);
  };

  const patternSpecFor = (id) => {
    if (patterns.has(id)) return patterns.get(id);
    let spec = null;
    try {
      if (vm && typeof vm.patternInfo === 'function') {
        spec = normalizePatternSpec(vm.patternInfo(id), id);
      }
    } catch {
      spec = null;
    }
    patterns.set(id, spec);
    return spec;
  };

  const resolvePatternSelection = (command) => {
    const args = command.args || [];
    const id = Number(args[0]) | 0;
    const spec = patternSpecFor(id);
    const commandMatrix = normalizeMatrix(args.slice(1, 7));
    if (!spec || !commandMatrix) {
      skippedPatterns += 1;
      return { id, spec: null, matrix: null };
    }
    const matrix = spec.matrixIncluded
      ? commandMatrix
      : multiplyMatrix(commandMatrix, spec.matrix);
    return { id, spec, matrix };
  };

  const makeTileSurface = (tileWidth, tileHeight) => {
    if (typeof createTileCanvas === 'function') {
      try {
        const surface = createTileCanvas(tileWidth, tileHeight);
        if (surface && typeof surface.getContext === 'function') return surface;
      } catch {
        // Fall through to the browser globals.
      }
    }
    if (typeof OffscreenCanvas === 'function') {
      try {
        const surface = new OffscreenCanvas(tileWidth, tileHeight);
        if (surface && typeof surface.getContext === 'function') return surface;
      } catch {
        // Fall through to a DOM canvas.
      }
    }
    if (typeof document !== 'undefined' && typeof document.createElement === 'function') {
      try {
        const surface = document.createElement('canvas');
        surface.width = tileWidth;
        surface.height = tileHeight;
        if (surface && typeof surface.getContext === 'function') return surface;
      } catch {
        return null;
      }
    }
    return null;
  };

  const tintStateFor = (state, tint) => {
    if (!tint) return state;
    const fill = [
      tint[0] / 255,
      tint[1] / 255,
      tint[2] / 255,
      3,
      0,
      0,
      0,
      0,
    ];
    return { ...state, fill };
  };

  const paintTileCommands = async (tileCtx, spec, tileBase, tint, tileWidth, tileHeight) => {
    let paintCtx = tileCtx;
    const tileMaskScope = {
      baseMatrix: tileBase,
      width: tileWidth,
      height: tileHeight,
      cache: new Map(),
      layers: [],
    };
    const tintCss = tint
      ? `rgb(${Math.max(0, Math.min(255, Math.round(tint[0])))}, ${Math.max(
          0,
          Math.min(255, Math.round(tint[1])),
        )}, ${Math.max(0, Math.min(255, Math.round(tint[2])))})`
      : null;
    const stateWithTint = (state) => {
      if (!tint) return state;
      const color = [tint[0] / 255, tint[1] / 255, tint[2] / 255, 3, 0, 0, 0, 0];
      return { ...state, fill: color, stroke: color };
    };
    let localSegments = [];
    let localSaveDepth = 0;
    let localFillShading = null;
    let localStrokeShading = null;
    let localFillPattern = null;
    let localStrokePattern = null;
    let localSoftMask = null;
    let localWideTextMatrix = null;
    const localShadingStack = [];
    const localTextClips = [];
    const localGroupStack = [];
    const withTileMask = async (paint) => {
      const selection = localSoftMask;
      if (!selection || !selection.spec) {
        await paint();
        return;
      }
      const mask = await maskSurfaceFor(selection, tileMaskScope);
      if (!mask) {
        skippedSoftMasks += 1;
        await paint();
        return;
      }
      const layer = acquireLayerIn(tileMaskScope);
      if (!layer) {
        skippedSoftMasks += 1;
        await paint();
        return;
      }
      const layerCtx = layer.getContext('2d');
      if (!layerCtx) {
        skippedSoftMasks += 1;
        await paint();
        return;
      }
      const destCtx = paintCtx;
      paintCtx = layerCtx;
      try {
        await paint();
      } finally {
        paintCtx = destCtx;
      }
      layerCtx.save();
      layerCtx.setTransform(1, 0, 0, 1, 0, 0);
      layerCtx.globalAlpha = 1;
      layerCtx.globalCompositeOperation = 'destination-in';
      layerCtx.drawImage(mask, 0, 0);
      layerCtx.restore();
      destCtx.save();
      destCtx.setTransform(1, 0, 0, 1, 0, 0);
      destCtx.globalCompositeOperation = 'source-over';
      destCtx.globalAlpha = 1;
      destCtx.drawImage(layer, 0, 0);
      destCtx.restore();
      if (tileMaskScope.layers.length < 4) tileMaskScope.layers.push(layer);
    };
    for (const command of spec.commands || []) {
      const args = command.args || [];
      const state = command.state || null;
      if (localTextClips.length > 0 && command.opcode !== 12 && command.opcode !== 37) {
        for (const clip of localTextClips) {
          setTransform(paintCtx, clip.matrix);
          paintCtx.beginPath();
          paintCtx.rect(0, -clip.size, clip.size, clip.size);
          paintCtx.clip('nonzero');
        }
        localTextClips.length = 0;
      }
      switch (command.opcode) {
        case 0:
          localSegments.push(['M', args[0], args[1]]);
          break;
        case 1:
          localSegments.push(['L', args[0], args[1]]);
          break;
        case 2:
          localSegments.push(['C', ...args.slice(0, 6)]);
          break;
        case 3:
          localSegments.push(['Z']);
          break;
        case 4:
          localSegments.push(['R', args[0], args[1], args[2], args[3]]);
          break;
        case 5:
          localSegments = [];
          break;
        case 6:
        case 7: {
          if (!state) break;
          await withTileMask(async () => {
            const matrix = multiplyMatrix(tileBase, state.ctm || IDENTITY);
            const evenodd = command.opcode === 7;
            if (localFillPattern) {
              await paintPatternFillOn(
                paintCtx,
                tileBase,
                localSegments,
                evenodd,
                localFillPattern,
                matrix,
                stateWithTint(state),
              );
            } else if (localFillShading) {
              await paintShadedPathOn(
                paintCtx,
                tileBase,
                localSegments,
                evenodd,
                'fill',
                localFillShading,
                matrix,
                state,
              );
            } else {
              paintCtx.save();
              setTransform(paintCtx, matrix);
              paintCtx.globalCompositeOperation = blendModeName(state.blendMode);
              paintCtx.globalAlpha = alphaValue(state.fillAlpha);
              buildPath(paintCtx, localSegments);
              paintCtx.fillStyle = tintCss || cssColor(state.fill);
              paintCtx.fill(evenodd ? 'evenodd' : 'nonzero');
              paintCtx.restore();
            }
          });
          localSegments = [];
          break;
        }
        case 8: {
          if (!state) break;
          await withTileMask(async () => {
            const matrix = multiplyMatrix(tileBase, state.ctm || IDENTITY);
            if (localStrokePattern) {
              await paintPatternStrokeOn(
                paintCtx,
                tileBase,
                localSegments,
                localStrokePattern,
                matrix,
                stateWithTint(state),
              );
            } else if (localStrokeShading) {
              await paintShadedPathOn(
                paintCtx,
                tileBase,
                localSegments,
                false,
                'stroke',
                localStrokeShading,
                matrix,
                state,
              );
            } else {
              paintCtx.save();
              setTransform(paintCtx, matrix);
              paintCtx.globalCompositeOperation = blendModeName(state.blendMode);
              paintCtx.globalAlpha = alphaValue(state.strokeAlpha);
              buildPath(paintCtx, localSegments);
              paintCtx.strokeStyle = tintCss || cssColor(state.stroke);
              paintCtx.lineWidth = state.lineWidth > 0 ? state.lineWidth : 1;
              paintCtx.miterLimit = state.miterLimit > 0 ? state.miterLimit : 10;
              paintCtx.lineCap = ['butt', 'round', 'square'][state.lineCap] || 'butt';
              paintCtx.lineJoin = ['miter', 'round', 'bevel'][state.lineJoin] || 'miter';
              paintCtx.setLineDash(Array.isArray(state.dash) ? state.dash : []);
              paintCtx.lineDashOffset = Number(state.dashPhase) || 0;
              paintCtx.stroke();
              paintCtx.restore();
            }
          });
          localSegments = [];
          break;
        }
        case 42:
        case 43: {
          if (!state) break;
          await withTileMask(async () => {
            const matrix = multiplyMatrix(tileBase, state.ctm || IDENTITY);
            const savedSegments = localSegments.slice();
            const evenodd = command.opcode === 43;
            if (localFillPattern) {
              await paintPatternFillOn(
                paintCtx,
                tileBase,
                savedSegments,
                evenodd,
                localFillPattern,
                matrix,
                stateWithTint(state),
              );
            } else if (localFillShading) {
              await paintShadedPathOn(
                paintCtx,
                tileBase,
                savedSegments,
                evenodd,
                'fill',
                localFillShading,
                matrix,
                state,
              );
            } else {
              paintCtx.save();
              setTransform(paintCtx, matrix);
              paintCtx.globalCompositeOperation = blendModeName(state.blendMode);
              paintCtx.globalAlpha = alphaValue(state.fillAlpha);
              buildPath(paintCtx, savedSegments);
              paintCtx.fillStyle = tintCss || cssColor(state.fill);
              paintCtx.fill(evenodd ? 'evenodd' : 'nonzero');
              paintCtx.restore();
            }
            if (localStrokePattern) {
              await paintPatternStrokeOn(
                paintCtx,
                tileBase,
                savedSegments,
                localStrokePattern,
                matrix,
                stateWithTint(state),
              );
            } else if (localStrokeShading) {
              await paintShadedPathOn(
                paintCtx,
                tileBase,
                savedSegments,
                false,
                'stroke',
                localStrokeShading,
                matrix,
                state,
              );
            } else {
              paintCtx.save();
              setTransform(paintCtx, matrix);
              paintCtx.globalCompositeOperation = blendModeName(state.blendMode);
              paintCtx.globalAlpha = alphaValue(state.strokeAlpha);
              buildPath(paintCtx, savedSegments);
              paintCtx.strokeStyle = tintCss || cssColor(state.stroke);
              paintCtx.lineWidth = state.lineWidth > 0 ? state.lineWidth : 1;
              paintCtx.miterLimit = state.miterLimit > 0 ? state.miterLimit : 10;
              paintCtx.lineCap = ['butt', 'round', 'square'][state.lineCap] || 'butt';
              paintCtx.lineJoin = ['miter', 'round', 'bevel'][state.lineJoin] || 'miter';
              paintCtx.setLineDash(Array.isArray(state.dash) ? state.dash : []);
              paintCtx.lineDashOffset = Number(state.dashPhase) || 0;
              paintCtx.stroke();
              paintCtx.restore();
            }
          });
          localSegments = [];
          break;
        }
        case 9:
        case 19: {
          if (!state) break;
          const matrix = multiplyMatrix(tileBase, state.ctm || IDENTITY);
          setTransform(paintCtx, matrix);
          buildPath(paintCtx, localSegments);
          paintCtx.clip(command.opcode === 19 ? 'evenodd' : 'nonzero');
          break;
        }
        case 20:
          paintCtx.save();
          localSaveDepth += 1;
          localShadingStack.push({
            fillShading: localFillShading,
            strokeShading: localStrokeShading,
            fillPattern: localFillPattern,
            strokePattern: localStrokePattern,
            softMask: localSoftMask,
          });
          break;
        case 21:
          if (localSaveDepth > 0) {
            paintCtx.restore();
            localSaveDepth -= 1;
            const savedShading = localShadingStack.pop();
            localFillShading = savedShading ? savedShading.fillShading : null;
            localStrokeShading = savedShading ? savedShading.strokeShading : null;
            localFillPattern = savedShading ? savedShading.fillPattern : null;
            localStrokePattern = savedShading ? savedShading.strokePattern : null;
            localSoftMask = savedShading ? savedShading.softMask : null;
          }
          break;
        case 34:
          await withTileMask(async () => {
            await paintShadingOn(paintCtx, tileBase, command);
          });
          break;
        case 35:
          localFillShading = resolveShadingSelection(command, localFillShading);
          break;
        case 36:
          localStrokeShading = resolveShadingSelection(command, localStrokeShading);
          break;
        case 38:
          localFillPattern = resolvePatternSelection(command);
          localFillShading = null;
          break;
        case 39:
          localStrokePattern = resolvePatternSelection(command);
          localStrokeShading = null;
          break;
        case 40:
          localSoftMask = resolveSoftMaskSelection(command);
          break;
        case 41:
          localSoftMask = null;
          break;
        case 44: {
          const flags = Number(args[0]) || 0;
          const isolated = (flags & 1) !== 0;
          const gray = isolated && (flags & 2) !== 0;
          const formMask = (flags & 4) !== 0;
          const knockout = (flags & 8) !== 0;
          const cmyk = (flags & 16) !== 0;
          const style = command.state || {};
          const selection = localSoftMask;
          const layer = acquireLayerIn(tileMaskScope);
          const layerCtx = layer ? layer.getContext('2d') : null;
          if (!layer || !layerCtx) {
            localGroupStack.push({ passThrough: true, selection, style, formMask });
            break;
          }
          localGroupStack.push({
            passThrough: false,
            parentCtx: paintCtx,
            layer,
            layerCtx,
            style,
            isolated,
            gray,
            knockout,
            cmyk,
            formMask,
            selection,
          });
          paintCtx = layerCtx;
          localSoftMask = null;
          break;
        }
        case 45: {
          const frame = localGroupStack.pop();
          if (!frame) break;
          if (frame.passThrough) {
            localSoftMask = frame.selection;
            break;
          }
          paintCtx = frame.parentCtx;
          localSoftMask = frame.selection;
          const layer = frame.layer;
          const layerCtx = frame.layerCtx;
          if (
            frame.gray &&
            typeof layerCtx.getImageData === 'function' &&
            typeof layerCtx.putImageData === 'function'
          ) {
            const image = layerCtx.getImageData(0, 0, tileWidth, tileHeight);
            const data = image.data;
            for (let index = 0; index < data.length; index += 4) {
              const luma = Math.round(
                0.2126 * data[index] +
                  0.7152 * data[index + 1] +
                  0.0722 * data[index + 2],
              );
              data[index] = luma;
              data[index + 1] = luma;
              data[index + 2] = luma;
            }
            layerCtx.putImageData(image, 0, 0);
          }
          if (frame.selection && frame.selection.spec) {
            const mask = await maskSurfaceFor(frame.selection, tileMaskScope);
            if (mask) {
              layerCtx.save();
              layerCtx.setTransform(1, 0, 0, 1, 0, 0);
              layerCtx.globalAlpha = 1;
              layerCtx.globalCompositeOperation = 'destination-in';
              layerCtx.drawImage(mask, 0, 0);
              layerCtx.restore();
            } else {
              skippedSoftMasks += 1;
            }
          }
          paintCtx.save();
          paintCtx.setTransform(1, 0, 0, 1, 0, 0);
          paintCtx.globalCompositeOperation = blendModeName(frame.style.blendMode);
          paintCtx.globalAlpha = frame.formMask ? 1 : alphaValue(frame.style.fillAlpha);
          paintCtx.drawImage(layer, 0, 0);
          paintCtx.restore();
          if (tileMaskScope.layers.length < 4) tileMaskScope.layers.push(layer);
          break;
        }
        case 15:
          localWideTextMatrix = (command.args || []).slice(0, 6);
          break;
        case 12:
        case 37: {
          if (!state) break;
          const text = state.text || [];
          const size = text[1] > 0 ? text[1] : 1;
          const renderMode = text[2] || 0;
          const rise = Number(text[6]) || 0;
          const wide = command.opcode === 37;
          const code = wide
            ? (Number(args[1]) || 0) * 0x10000 + (Number(args[2]) || 0)
            : args[7] | 0;
          if (renderMode === 3) break;
          const fontId = args[0] | 0;
          const glyph = decodeFontText(code, fontInfoFor(fontId));
          if (!glyph) break;
          const textMatrixValue = (index, fallback) => {
            const value = Number(text[index]);
            return Number.isFinite(value) ? value : fallback;
          };
          const textMatrix = wide
            ? localWideTextMatrix || [
                textMatrixValue(7, 1),
                textMatrixValue(8, 0),
                textMatrixValue(9, 0),
                textMatrixValue(10, 1),
                textMatrixValue(11, 0),
                textMatrixValue(12, 0),
              ]
            : [args[1], args[2], args[3], args[4], args[5], args[6]];
          let matrix = multiplyMatrix(tileBase, state.ctm || IDENTITY);
          matrix = multiplyMatrix(matrix, textMatrix);
          if (rise) matrix = multiplyMatrix(matrix, translateMatrix(0, rise));
          const drawsFill =
            renderMode === 0 || renderMode === 2 || renderMode === 4 || renderMode === 6;
          const drawsStroke =
            renderMode === 1 || renderMode === 2 || renderMode === 5 || renderMode === 6;
          const clips =
            renderMode === 4 || renderMode === 5 || renderMode === 6 || renderMode === 7;
          const family = (await resolveFontFamily(fontId)) || familyFor(fontId);
          await withTileMask(async () => {
            paintCtx.save();
            paintCtx.font = `${size}px ${family}`;
            setTransform(paintCtx, matrix);
            paintCtx.textBaseline = 'alphabetic';
            paintCtx.globalCompositeOperation = blendModeName(state.blendMode);
            if (drawsFill) {
              paintCtx.globalAlpha = alphaValue(state.fillAlpha);
              paintCtx.fillStyle = tintCss || cssColor(state.fill);
              paintCtx.fillText(glyph, 0, 0);
            }
            if (drawsStroke) {
              paintCtx.globalAlpha = alphaValue(state.strokeAlpha);
              paintCtx.strokeStyle = tintCss || cssColor(state.stroke);
              paintCtx.lineWidth = state.lineWidth > 0 ? state.lineWidth : 1;
              paintCtx.strokeText(glyph, 0, 0);
            }
            paintCtx.restore();
          });
          if (clips) localTextClips.push({ matrix: matrix.slice(), size });
          break;
        }
        case 13: {
          if (!state) break;
          const id = args[0] | 0;
          const ctm = [args[1], args[2], args[3], args[4], args[5], args[6]];
          let bitmap = null;
          if (typeof imageDecoder !== 'function') {
            const ispec = imageInfoFor(id);
            if (isMaskSpec(ispec)) {
              bitmap = await maskBitmapFor(id, ispec, tintStateFor(state, tint));
            }
          }
          if (!bitmap) bitmap = await decodeImage(id);
          if (!bitmap) {
            skipped += 1;
            break;
          }
          let matrix = multiplyMatrix(tileBase, ctm);
          matrix = multiplyMatrix(matrix, translateMatrix(0, 1));
          matrix = multiplyMatrix(matrix, scaleMatrix(1, -1));
          await withTileMask(async () => {
            paintCtx.save();
            setTransform(paintCtx, matrix);
            paintCtx.globalCompositeOperation = blendModeName(state.blendMode);
            paintCtx.globalAlpha = alphaValue(state.fillAlpha);
            paintCtx.drawImage(bitmap, 0, 0, 1, 1);
            paintCtx.restore();
          });
          break;
        }
        default:
          break;
      }
    }
  };

  const patternBitmapFor = async (selection, spec, kind, cellW, cellH, tint) => {
    const tintKey = !spec.colored && tint ? `${tint[0]},${tint[1]},${tint[2]}` : 'c';
    if (spec.raster) {
      const key = `r:${selection.id}:${tintKey}`;
      if (!patternTiles.has(key)) {
        const promise = (async () => {
          try {
            const { width, height, pixels } = spec.raster;
            let data = pixels;
            if (!spec.colored && tint) {
              const tinted = new Uint8ClampedArray(pixels.length);
              for (let index = 0; index < pixels.length; index += 4) {
                tinted[index] = tint[0];
                tinted[index + 1] = tint[1];
                tinted[index + 2] = tint[2];
                tinted[index + 3] = pixels[index + 3];
              }
              data = tinted;
            }
            return await bitmapFromRgba(data, width, height);
          } catch {
            return null;
          }
        })();
        patternTiles.set(key, promise);
      }
      return await patternTiles.get(key);
    }
    const key = `${kind}:${selection.id}:${cellW}x${cellH}:${tintKey}`;
    if (!patternTiles.has(key)) {
      const promise = (async () => {
        try {
          const surface = makeTileSurface(cellW, cellH);
          if (!surface) return null;
          const tileCtx = surface.getContext('2d');
          if (!tileCtx) return null;
          const [left, bottom, right, top] = spec.bbox;
          let tileBase;
          if (kind === 'stroke') {
            if (
              right - left > spec.xStep + 1e-6 ||
              top - bottom > spec.yStep + 1e-6
            ) {
              return null;
            }
            tileBase = [
              cellW / spec.xStep,
              0,
              0,
              -cellH / spec.yStep,
              (-left * cellW) / spec.xStep,
              ((bottom + spec.yStep) * cellH) / spec.yStep,
            ];
          } else {
            const width = right - left;
            const height = top - bottom;
            tileBase = [
              cellW / width,
              0,
              0,
              -cellH / height,
              (-left * cellW) / width,
              (top * cellH) / height,
            ];
          }
          await paintTileCommands(tileCtx, spec, tileBase, spec.colored ? null : tint, cellW, cellH);
          return surface;
        } catch {
          return null;
        }
      })();
      patternTiles.set(key, promise);
    }
    return await patternTiles.get(key);
  };

  const paintPatternFillOn = async (ctx, baseMatrix, pathSegments, evenodd, selection, matrix, state) => {
    const spec = selection.spec;
    if (!spec) return true;
    const patternToCanv = multiplyMatrix(baseMatrix, selection.matrix);
    const [left, bottom, right, top] = spec.bbox;
    const width = right - left;
    const height = top - bottom;
    const tint = spec.colored ? null : colorFromState(state.fill).map(Math.round);
    const dims = patternTileDimensions(
      multiplyMatrix(patternToCanv, [1, 0, 0, 1, 0, 0]),
      width,
      height,
    );
    if (!dims) {
      skippedPatterns += 1;
      return true;
    }
    const bitmap = await patternBitmapFor(
      selection,
      spec,
      'fill',
      dims.cellW,
      dims.cellH,
      tint,
    );
    if (!bitmap) {
      skippedPatterns += 1;
      return true;
    }
    const stateCtm = normalizeMatrix(state.ctm) || IDENTITY.slice();
    const inversePattern = invertMatrix(selection.matrix);
    const pathBbox = segmentsBounds(pathSegments);
    if (!inversePattern || !pathBbox) return true;
    const pageBbox = transformBounds(stateCtm, pathBbox);
    if (!pageBbox) return true;
    const patternBbox = transformBounds(inversePattern, pageBbox);
    if (!patternBbox) return true;
    const firstX = Math.ceil((patternBbox.minX - right) / spec.xStep);
    const lastX = Math.floor((patternBbox.maxX - left) / spec.xStep);
    const firstY = Math.ceil((patternBbox.minY - top) / spec.yStep);
    const lastY = Math.floor((patternBbox.maxY - bottom) / spec.yStep);
    const tileCount = Math.max(0, lastX - firstX + 1) * Math.max(0, lastY - firstY + 1);
    if (!(tileCount > 0) || tileCount > MAX_PATTERN_TILES) {
      skippedPatterns += 1;
      return true;
    }
    ctx.save();
    ctx.globalCompositeOperation = blendModeName(state.blendMode);
    ctx.globalAlpha = alphaValue(state.fillAlpha);
    setTransform(ctx, matrix);
    buildPath(ctx, pathSegments);
    ctx.clip(evenodd ? 'evenodd' : 'nonzero');
    const localMatrix = [width, 0, 0, -height, left, top];
    for (let row = firstY; row <= lastY; row += 1) {
      for (let col = firstX; col <= lastX; col += 1) {
        const offsetMatrix = [1, 0, 0, 1, col * spec.xStep, row * spec.yStep];
        const tileMatrix = multiplyMatrix(
          patternToCanv,
          multiplyMatrix(offsetMatrix, localMatrix),
        );
        setTransform(ctx, tileMatrix);
        ctx.drawImage(bitmap, 0, 0, 1, 1);
      }
    }
    ctx.restore();
    return true;
  };

  const paintPatternFill = async (evenodd, selection, matrix, state) =>
    paintPatternFillOn(target, base, segments, evenodd, selection, matrix, state);

  const paintPatternStrokeOn = async (ctx, baseMatrix, pathSegments, selection, matrix, state) => {
    const spec = selection.spec;
    if (!spec) return true;
    if (typeof ctx.createPattern !== 'function') {
      skippedPatterns += 1;
      return true;
    }
    const patternToCanv = multiplyMatrix(baseMatrix, selection.matrix);
    const tint = spec.colored ? null : colorFromState(state.stroke).map(Math.round);
    const dims = patternTileDimensions(
      multiplyMatrix(patternToCanv, [1, 0, 0, 1, 0, 0]),
      spec.xStep,
      spec.yStep,
    );
    if (!dims) {
      skippedPatterns += 1;
      return true;
    }
    const bitmap = await patternBitmapFor(
      selection,
      spec,
      'stroke',
      dims.cellW,
      dims.cellH,
      tint,
    );
    if (!bitmap) {
      skippedPatterns += 1;
      return true;
    }
    let pattern = null;
    try {
      pattern = ctx.createPattern(bitmap, 'repeat');
      if (!pattern || typeof pattern.setTransform !== 'function') {
        skippedPatterns += 1;
        return true;
      }
      const stateCtm = normalizeMatrix(state.ctm) || IDENTITY.slice();
      const inverseCtm = invertMatrix(stateCtm);
      const toUser = inverseCtm
        ? multiplyMatrix(inverseCtm, selection.matrix)
        : selection.matrix;
      const pixelMatrix = spec.raster
        ? [
            spec.xStep / spec.raster.width,
            0,
            0,
            -spec.yStep / spec.raster.height,
            spec.bbox[0],
            spec.bbox[1] + spec.yStep,
          ]
        : [
            spec.xStep / dims.cellW,
            0,
            0,
            -spec.yStep / dims.cellH,
            spec.bbox[0],
            spec.bbox[1] + spec.yStep,
          ];
      const patternMatrix = multiplyMatrix(toUser, pixelMatrix);
      pattern.setTransform({
        a: patternMatrix[0],
        b: patternMatrix[1],
        c: patternMatrix[2],
        d: patternMatrix[3],
        e: patternMatrix[4],
        f: patternMatrix[5],
      });
    } catch {
      skippedPatterns += 1;
      return true;
    }
    ctx.save();
    setTransform(ctx, matrix);
    ctx.globalCompositeOperation = blendModeName(state.blendMode);
    ctx.globalAlpha = alphaValue(state.strokeAlpha);
    ctx.strokeStyle = pattern;
    ctx.lineWidth = state.lineWidth > 0 ? state.lineWidth : 1;
    ctx.miterLimit = state.miterLimit > 0 ? state.miterLimit : 10;
    ctx.lineCap = ['butt', 'round', 'square'][state.lineCap] || 'butt';
    ctx.lineJoin = ['miter', 'round', 'bevel'][state.lineJoin] || 'miter';
    ctx.setLineDash(Array.isArray(state.dash) ? state.dash : []);
    ctx.lineDashOffset = Number(state.dashPhase) || 0;
    buildPath(ctx, pathSegments);
    ctx.stroke();
    ctx.restore();
    return true;
  };

  const paintPatternStroke = async (selection, matrix, state) =>
    paintPatternStrokeOn(target, base, segments, selection, matrix, state);

  const softMaskSpecFor = (id) => {
    if (softMasks.has(id)) return softMasks.get(id);
    let spec = null;
    try {
      if (vm && typeof vm.softMaskInfo === 'function') {
        spec = normalizeSoftMaskSpec(vm.softMaskInfo(id), id);
      }
    } catch {
      spec = null;
    }
    softMasks.set(id, spec);
    return spec;
  };

  const resolveSoftMaskSelection = (command) => {
    const args = command.args || [];
    const id = Number(args[0]) | 0;
    const spec = softMaskSpecFor(id);
    if (!spec) {
      skippedSoftMasks += 1;
      return { id, spec: null };
    }
    return { id, spec };
  };

  const paintMaskCommands = async (surface, spec, scope) => {
    const initialCtx = surface.getContext('2d');
    if (!initialCtx) return false;
    const maskBase = scope.baseMatrix;
    let activeCtx = initialCtx;
    let localSegments = [];
    let localSaveDepth = 0;
    let localFillShading = null;
    let localStrokeShading = null;
    let localFillPattern = null;
    let localStrokePattern = null;
    let localSoftMask = null;
    let localWideTextMatrix = null;
    const localShadingStack = [];
    const localGroupStack = [];
    const withLocalMask = async (paint) => {
      const selection = localSoftMask;
      if (!selection || !selection.spec) {
        await paint();
        return;
      }
      const mask = await maskSurfaceFor(selection, scope);
      if (!mask) {
        skippedSoftMasks += 1;
        await paint();
        return;
      }
      const layer = acquireLayerIn(scope);
      if (!layer) {
        skippedSoftMasks += 1;
        await paint();
        return;
      }
      const layerCtx = layer.getContext('2d');
      if (!layerCtx) {
        skippedSoftMasks += 1;
        await paint();
        return;
      }
      const destCtx = activeCtx;
      activeCtx = layerCtx;
      try {
        await paint();
      } finally {
        activeCtx = destCtx;
      }
      layerCtx.save();
      layerCtx.setTransform(1, 0, 0, 1, 0, 0);
      layerCtx.globalAlpha = 1;
      layerCtx.globalCompositeOperation = 'destination-in';
      layerCtx.drawImage(mask, 0, 0);
      layerCtx.restore();
      destCtx.save();
      destCtx.setTransform(1, 0, 0, 1, 0, 0);
      destCtx.globalCompositeOperation = 'source-over';
      destCtx.globalAlpha = 1;
      destCtx.drawImage(layer, 0, 0);
      destCtx.restore();
      if (scope.layers.length < 4) scope.layers.push(layer);
    };
    const localTextClips = [];
    for (const command of spec.commands || []) {
      const args = command.args || [];
      const state = command.state || null;
      if (localTextClips.length > 0 && command.opcode !== 12 && command.opcode !== 37) {
        for (const clip of localTextClips) {
          setTransform(activeCtx, clip.matrix);
          activeCtx.beginPath();
          activeCtx.rect(0, -clip.size, clip.size, clip.size);
          activeCtx.clip('nonzero');
        }
        localTextClips.length = 0;
      }
      switch (command.opcode) {
        case 0:
          localSegments.push(['M', args[0], args[1]]);
          break;
        case 1:
          localSegments.push(['L', args[0], args[1]]);
          break;
        case 2:
          localSegments.push(['C', ...args.slice(0, 6)]);
          break;
        case 3:
          localSegments.push(['Z']);
          break;
        case 4:
          localSegments.push(['R', args[0], args[1], args[2], args[3]]);
          break;
        case 5:
          localSegments = [];
          break;
        case 6:
        case 7: {
          if (!state) break;
          await withLocalMask(async () => {
            const matrix = multiplyMatrix(maskBase, state.ctm || IDENTITY);
            const evenodd = command.opcode === 7;
            if (localFillPattern) {
              await paintPatternFillOn(
                activeCtx,
                maskBase,
                localSegments,
                evenodd,
                localFillPattern,
                matrix,
                state,
              );
            } else if (localFillShading) {
              await paintShadedPathOn(
                activeCtx,
                maskBase,
                localSegments,
                evenodd,
                'fill',
                localFillShading,
                matrix,
                state,
              );
            } else {
              activeCtx.save();
              setTransform(activeCtx, matrix);
              activeCtx.globalCompositeOperation = blendModeName(state.blendMode);
              activeCtx.globalAlpha = alphaValue(state.fillAlpha);
              buildPath(activeCtx, localSegments);
              activeCtx.fillStyle = cssColor(state.fill);
              activeCtx.fill(evenodd ? 'evenodd' : 'nonzero');
              activeCtx.restore();
            }
          });
          localSegments = [];
          break;
        }
        case 8: {
          if (!state) break;
          await withLocalMask(async () => {
            const matrix = multiplyMatrix(maskBase, state.ctm || IDENTITY);
            if (localStrokePattern) {
              await paintPatternStrokeOn(
                activeCtx,
                maskBase,
                localSegments,
                localStrokePattern,
                matrix,
                state,
              );
            } else if (localStrokeShading) {
              await paintShadedPathOn(
                activeCtx,
                maskBase,
                localSegments,
                false,
                'stroke',
                localStrokeShading,
                matrix,
                state,
              );
            } else {
              activeCtx.save();
              setTransform(activeCtx, matrix);
              activeCtx.globalCompositeOperation = blendModeName(state.blendMode);
              activeCtx.globalAlpha = alphaValue(state.strokeAlpha);
              buildPath(activeCtx, localSegments);
              activeCtx.strokeStyle = cssColor(state.stroke);
              activeCtx.lineWidth = state.lineWidth > 0 ? state.lineWidth : 1;
              activeCtx.miterLimit = state.miterLimit > 0 ? state.miterLimit : 10;
              activeCtx.lineCap = ['butt', 'round', 'square'][state.lineCap] || 'butt';
              activeCtx.lineJoin = ['miter', 'round', 'bevel'][state.lineJoin] || 'miter';
              activeCtx.setLineDash(Array.isArray(state.dash) ? state.dash : []);
              activeCtx.lineDashOffset = Number(state.dashPhase) || 0;
              activeCtx.stroke();
              activeCtx.restore();
            }
          });
          localSegments = [];
          break;
        }
        case 42:
        case 43: {
          if (!state) break;
          await withLocalMask(async () => {
            const matrix = multiplyMatrix(maskBase, state.ctm || IDENTITY);
            const savedSegments = localSegments.slice();
            const evenodd = command.opcode === 43;
            if (localFillPattern) {
              await paintPatternFillOn(
                activeCtx,
                maskBase,
                savedSegments,
                evenodd,
                localFillPattern,
                matrix,
                state,
              );
            } else if (localFillShading) {
              await paintShadedPathOn(
                activeCtx,
                maskBase,
                savedSegments,
                evenodd,
                'fill',
                localFillShading,
                matrix,
                state,
              );
            } else {
              activeCtx.save();
              setTransform(activeCtx, matrix);
              activeCtx.globalCompositeOperation = blendModeName(state.blendMode);
              activeCtx.globalAlpha = alphaValue(state.fillAlpha);
              buildPath(activeCtx, savedSegments);
              activeCtx.fillStyle = cssColor(state.fill);
              activeCtx.fill(evenodd ? 'evenodd' : 'nonzero');
              activeCtx.restore();
            }
            if (localStrokePattern) {
              await paintPatternStrokeOn(
                activeCtx,
                maskBase,
                savedSegments,
                localStrokePattern,
                matrix,
                state,
              );
            } else if (localStrokeShading) {
              await paintShadedPathOn(
                activeCtx,
                maskBase,
                savedSegments,
                false,
                'stroke',
                localStrokeShading,
                matrix,
                state,
              );
            } else {
              activeCtx.save();
              setTransform(activeCtx, matrix);
              activeCtx.globalCompositeOperation = blendModeName(state.blendMode);
              activeCtx.globalAlpha = alphaValue(state.strokeAlpha);
              buildPath(activeCtx, savedSegments);
              activeCtx.strokeStyle = cssColor(state.stroke);
              activeCtx.lineWidth = state.lineWidth > 0 ? state.lineWidth : 1;
              activeCtx.miterLimit = state.miterLimit > 0 ? state.miterLimit : 10;
              activeCtx.lineCap = ['butt', 'round', 'square'][state.lineCap] || 'butt';
              activeCtx.lineJoin = ['miter', 'round', 'bevel'][state.lineJoin] || 'miter';
              activeCtx.setLineDash(Array.isArray(state.dash) ? state.dash : []);
              activeCtx.lineDashOffset = Number(state.dashPhase) || 0;
              activeCtx.stroke();
              activeCtx.restore();
            }
          });
          localSegments = [];
          break;
        }
        case 9:
        case 19: {
          if (!state) break;
          const matrix = multiplyMatrix(maskBase, state.ctm || IDENTITY);
          setTransform(activeCtx, matrix);
          buildPath(activeCtx, localSegments);
          activeCtx.clip(command.opcode === 19 ? 'evenodd' : 'nonzero');
          break;
        }
        case 20:
          activeCtx.save();
          localSaveDepth += 1;
          localShadingStack.push({
            fillShading: localFillShading,
            strokeShading: localStrokeShading,
            fillPattern: localFillPattern,
            strokePattern: localStrokePattern,
            softMask: localSoftMask,
          });
          break;
        case 21:
          if (localSaveDepth > 0) {
            activeCtx.restore();
            localSaveDepth -= 1;
            const savedShading = localShadingStack.pop();
            localFillShading = savedShading ? savedShading.fillShading : null;
            localStrokeShading = savedShading ? savedShading.strokeShading : null;
            localFillPattern = savedShading ? savedShading.fillPattern : null;
            localStrokePattern = savedShading ? savedShading.strokePattern : null;
            localSoftMask = savedShading ? savedShading.softMask : null;
          }
          break;
        case 34:
          await withLocalMask(async () => {
            await paintShadingOn(activeCtx, maskBase, command);
          });
          break;
        case 35:
          localFillShading = resolveShadingSelection(command, localFillShading);
          break;
        case 36:
          localStrokeShading = resolveShadingSelection(command, localStrokeShading);
          break;
        case 38:
          localFillPattern = resolvePatternSelection(command);
          localFillShading = null;
          break;
        case 39:
          localStrokePattern = resolvePatternSelection(command);
          localStrokeShading = null;
          break;
        case 40:
          localSoftMask = resolveSoftMaskSelection(command);
          break;
        case 41:
          localSoftMask = null;
          break;
        case 44: {
          const flags = Number(args[0]) || 0;
          const isolated = (flags & 1) !== 0;
          const gray = isolated && (flags & 2) !== 0;
          const formMask = (flags & 4) !== 0;
          const knockout = (flags & 8) !== 0;
          const cmyk = (flags & 16) !== 0;
          const style = command.state || {};
          const selection = localSoftMask;
          const layer = acquireLayerIn(scope);
          const layerCtx = layer ? layer.getContext('2d') : null;
          if (!layer || !layerCtx) {
            localGroupStack.push({ passThrough: true, selection, style, formMask });
            break;
          }
          localGroupStack.push({
            passThrough: false,
            parentCtx: activeCtx,
            layer,
            layerCtx,
            style,
            isolated,
            gray,
            knockout,
            cmyk,
            formMask,
            selection,
          });
          activeCtx = layerCtx;
          localSoftMask = null;
          break;
        }
        case 45: {
          const frame = localGroupStack.pop();
          if (!frame) break;
          if (frame.passThrough) {
            localSoftMask = frame.selection;
            break;
          }
          activeCtx = frame.parentCtx;
          localSoftMask = frame.selection;
          const layer = frame.layer;
          const layerCtx = frame.layerCtx;
          if (
            frame.gray &&
            typeof layerCtx.getImageData === 'function' &&
            typeof layerCtx.putImageData === 'function'
          ) {
            const image = layerCtx.getImageData(0, 0, scope.width, scope.height);
            const data = image.data;
            for (let index = 0; index < data.length; index += 4) {
              const luma = Math.round(
                0.2126 * data[index] +
                  0.7152 * data[index + 1] +
                  0.0722 * data[index + 2],
              );
              data[index] = luma;
              data[index + 1] = luma;
              data[index + 2] = luma;
            }
            layerCtx.putImageData(image, 0, 0);
          }
          if (frame.selection && frame.selection.spec) {
            const mask = await maskSurfaceFor(frame.selection, scope);
            if (mask) {
              layerCtx.save();
              layerCtx.setTransform(1, 0, 0, 1, 0, 0);
              layerCtx.globalAlpha = 1;
              layerCtx.globalCompositeOperation = 'destination-in';
              layerCtx.drawImage(mask, 0, 0);
              layerCtx.restore();
            } else {
              skippedSoftMasks += 1;
            }
          }
          activeCtx.save();
          activeCtx.setTransform(1, 0, 0, 1, 0, 0);
          activeCtx.globalCompositeOperation = blendModeName(frame.style.blendMode);
          activeCtx.globalAlpha = frame.formMask ? 1 : alphaValue(frame.style.fillAlpha);
          activeCtx.drawImage(layer, 0, 0);
          activeCtx.restore();
          if (scope.layers.length < 4) scope.layers.push(layer);
          break;
        }
        case 15:
          localWideTextMatrix = (command.args || []).slice(0, 6);
          break;
        case 12:
        case 37: {
          if (!state) break;
          const text = state.text || [];
          const size = text[1] > 0 ? text[1] : 1;
          const renderMode = text[2] || 0;
          const rise = Number(text[6]) || 0;
          if (renderMode === 3) break;
          const wide = command.opcode === 37;
          const code = wide
            ? (Number(args[1]) || 0) * 0x10000 + (Number(args[2]) || 0)
            : args[7] | 0;
          const fontId = args[0] | 0;
          const glyph = decodeFontText(code, fontInfoFor(fontId));
          if (!glyph) break;
          const textMatrixValue = (index, fallback) => {
            const value = Number(text[index]);
            return Number.isFinite(value) ? value : fallback;
          };
          const textMatrix = wide
            ? localWideTextMatrix || [
                textMatrixValue(7, 1),
                textMatrixValue(8, 0),
                textMatrixValue(9, 0),
                textMatrixValue(10, 1),
                textMatrixValue(11, 0),
                textMatrixValue(12, 0),
              ]
            : [args[1], args[2], args[3], args[4], args[5], args[6]];
          let matrix = multiplyMatrix(maskBase, state.ctm || IDENTITY);
          matrix = multiplyMatrix(matrix, textMatrix);
          if (rise) matrix = multiplyMatrix(matrix, translateMatrix(0, rise));
          const drawsFill =
            renderMode === 0 || renderMode === 2 || renderMode === 4 || renderMode === 6;
          const drawsStroke =
            renderMode === 1 || renderMode === 2 || renderMode === 5 || renderMode === 6;
          const clips =
            renderMode === 4 || renderMode === 5 || renderMode === 6 || renderMode === 7;
          const family = (await resolveFontFamily(fontId)) || familyFor(fontId);
          await withLocalMask(async () => {
            activeCtx.save();
            activeCtx.font = `${size}px ${family}`;
            setTransform(activeCtx, matrix);
            activeCtx.textBaseline = 'alphabetic';
            activeCtx.globalCompositeOperation = blendModeName(state.blendMode);
            if (drawsFill) {
              activeCtx.globalAlpha = alphaValue(state.fillAlpha);
              activeCtx.fillStyle = cssColor(state.fill);
              activeCtx.fillText(glyph, 0, 0);
            }
            if (drawsStroke) {
              activeCtx.globalAlpha = alphaValue(state.strokeAlpha);
              activeCtx.strokeStyle = cssColor(state.stroke);
              activeCtx.lineWidth = state.lineWidth > 0 ? state.lineWidth : 1;
              activeCtx.strokeText(glyph, 0, 0);
            }
            activeCtx.restore();
          });
          if (clips) localTextClips.push({ matrix: matrix.slice(), size });
          break;
        }
        case 13: {
          if (!state) break;
          const id = args[0] | 0;
          const ctm = [args[1], args[2], args[3], args[4], args[5], args[6]];
          let bitmap = null;
          if (typeof imageDecoder !== 'function') {
            const ispec = imageInfoFor(id);
            if (isMaskSpec(ispec)) bitmap = await maskBitmapFor(id, ispec, state);
          }
          if (!bitmap) bitmap = await decodeImage(id);
          if (!bitmap) continue;
          let matrix = multiplyMatrix(maskBase, ctm);
          matrix = multiplyMatrix(matrix, translateMatrix(0, 1));
          matrix = multiplyMatrix(matrix, scaleMatrix(1, -1));
          await withLocalMask(async () => {
            activeCtx.save();
            setTransform(activeCtx, matrix);
            activeCtx.globalCompositeOperation = blendModeName(state.blendMode);
            activeCtx.globalAlpha = alphaValue(state.fillAlpha);
            activeCtx.drawImage(bitmap, 0, 0, 1, 1);
            activeCtx.restore();
          });
          break;
        }
        default:
          break;
      }
    }
    return true;
  };

  const maskSurfaceFor = async (selection, scope) => {
    if (scope.cache.has(selection.id)) {
      return await scope.cache.get(selection.id);
    }
    const promise = (async () => {
      try {
        const spec = selection.spec;
        if (!spec) return null;
        const surfaceWidth = scope.width;
        const surfaceHeight = scope.height;
        const surface = makeTileSurface(surfaceWidth, surfaceHeight);
        if (!surface) return null;
        const ctx = surface.getContext('2d');
        if (!ctx) return null;
        ctx.save();
        ctx.setTransform(1, 0, 0, 1, 0, 0);
        ctx.globalAlpha = 1;
        ctx.globalCompositeOperation = 'source-over';
        ctx.clearRect(0, 0, surfaceWidth, surfaceHeight);
        if (spec.luminosity) {
          ctx.fillStyle = cssRgba(spec.backdrop || [0, 0, 0, 1]);
          ctx.fillRect(0, 0, surfaceWidth, surfaceHeight);
        }
        ctx.restore();
        if (!(await paintMaskCommands(surface, spec, scope))) return null;
        if (spec.luminosity || spec.transfer) {
          if (
            typeof ctx.getImageData !== 'function' ||
            typeof ctx.putImageData !== 'function'
          ) {
            return null;
          }
          const image = ctx.getImageData(0, 0, surfaceWidth, surfaceHeight);
          const data = image.data;
          for (let index = 0; index < data.length; index += 4) {
            let value = spec.luminosity
              ? Math.floor((30 * data[index] + 59 * data[index + 1] + 11 * data[index + 2]) / 100)
              : data[index + 3];
            if (spec.transfer) value = spec.transfer[Math.max(0, Math.min(255, value))];
            data[index] = 255;
            data[index + 1] = 255;
            data[index + 2] = 255;
            data[index + 3] = value;
          }
          ctx.putImageData(image, 0, 0);
        }
        return surface;
      } catch {
        return null;
      }
    })();
    scope.cache.set(selection.id, promise);
    return await promise;
  };

  const acquireLayerIn = (scope) => {
    const surfaceWidth = scope.width;
    const surfaceHeight = scope.height;
    while (scope.layers.length > 0) {
      const surface = scope.layers.pop();
      if (!surface || surface.width !== surfaceWidth || surface.height !== surfaceHeight) continue;
      const ctx = surface.getContext('2d');
      if (!ctx) continue;
      ctx.save();
      ctx.setTransform(1, 0, 0, 1, 0, 0);
      ctx.globalAlpha = 1;
      ctx.globalCompositeOperation = 'source-over';
      ctx.clearRect(0, 0, surfaceWidth, surfaceHeight);
      ctx.restore();
      return surface;
    }
    const surface = makeTileSurface(surfaceWidth, surfaceHeight);
    if (!surface) return null;
    const ctx = surface.getContext('2d');
    if (!ctx) return null;
    ctx.save();
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.globalAlpha = 1;
    ctx.globalCompositeOperation = 'source-over';
    ctx.clearRect(0, 0, surfaceWidth, surfaceHeight);
    ctx.restore();
    return surface;
  };

  const pageMaskScope = {
    baseMatrix: base,
    width,
    height,
    cache: softMaskSurfaces,
    layers: layerSurfaces,
  };

  const softMaskSurfaceFor = async (selection) =>
    maskSurfaceFor(selection, pageMaskScope);

  const acquireSoftMaskLayer = () => acquireLayerIn(pageMaskScope);

  const withSoftMask = async (paint) => {
    if (!activeSoftMask || softMaskBypass) {
      await paint();
      return;
    }
    const selection = activeSoftMask;
    if (!selection.spec) {
      await paint();
      return;
    }
    const mask = await softMaskSurfaceFor(selection);
    if (!mask) {
      skippedSoftMasks += 1;
      await paint();
      return;
    }
    const layer = acquireSoftMaskLayer();
    if (!layer) {
      skippedSoftMasks += 1;
      await paint();
      return;
    }
    const layerCtx = layer.getContext('2d');
    if (!layerCtx) {
      skippedSoftMasks += 1;
      await paint();
      return;
    }
    const savedTarget = target;
    const savedBypass = softMaskBypass;
    target = layerCtx;
    softMaskBypass = true;
    try {
      await paint();
    } finally {
      target = savedTarget;
      softMaskBypass = savedBypass;
    }
    layerCtx.save();
    layerCtx.setTransform(1, 0, 0, 1, 0, 0);
    layerCtx.globalAlpha = 1;
    layerCtx.globalCompositeOperation = 'destination-in';
    layerCtx.drawImage(mask, 0, 0);
    layerCtx.restore();
    target.save();
    target.setTransform(1, 0, 0, 1, 0, 0);
    target.globalCompositeOperation = 'source-over';
    target.globalAlpha = 1;
    target.drawImage(layer, 0, 0);
    target.restore();
    if (layerSurfaces.length < 4) layerSurfaces.push(layer);
  };

  const apply = async (commands) => {
    for (const command of commands || []) {
      commandCount += 1;
      if (pendingTextRun && command.opcode !== 12) flushPendingTextRun();
      if (pendingTextClips.length > 0) {
        const textRelated =
          command.opcode === 10 ||
          command.opcode === 12 ||
          command.opcode === 14 ||
          command.opcode === 15 ||
          command.opcode === 37 ||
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
          await withSoftMask(() => paintPath(command, false, 'fill'));
          break;
        case 7:
          await withSoftMask(() => paintPath(command, true, 'fill'));
          break;
        case 8:
          await withSoftMask(() => paintPath(command, false, 'stroke'));
          break;
        case 9:
          clipPath(command, false);
          break;
        case 15:
          wideTextMatrixOverride = (command.args || []).slice(0, 6);
          break;
        case 12:
        case 37:
          await withSoftMask(async () => {
            await drawText(command);
          });
          break;
        case 13:
          await withSoftMask(() => drawImage(command));
          break;
        case 19:
          clipPath(command, true);
          break;
        case 20:
          target.save();
          saveDepth += 1;
          shadingStateStack.push({
            fillShading,
            strokeShading,
            fillPattern,
            strokePattern,
            softMask: activeSoftMask,
          });
          break;
        case 21:
          // Match a stray restore_state with the nearest save_state; an
          // unbalanced restore is a no-op rather than corrupting the host
          // canvas' own save stack.
          if (saveDepth > 0) {
            target.restore();
            saveDepth -= 1;
            const saved = shadingStateStack.pop();
            fillShading = saved ? saved.fillShading : null;
            strokeShading = saved ? saved.strokeShading : null;
            fillPattern = saved ? saved.fillPattern : null;
            strokePattern = saved ? saved.strokePattern : null;
            activeSoftMask = saved ? saved.softMask : null;
          }
          break;
        case 24:
          fillShading = null;
          fillPattern = null;
          break;
        case 25:
          strokeShading = null;
          strokePattern = null;
          break;
        case 34:
          await withSoftMask(() => paintShadingCommand(command));
          break;
        case 35:
          fillShading = resolveShadingSelection(command, fillShading);
          fillPattern = null;
          break;
        case 36:
          strokeShading = resolveShadingSelection(command, strokeShading);
          strokePattern = null;
          break;
        case 38:
          fillPattern = resolvePatternSelection(command);
          fillShading = null;
          break;
        case 39:
          strokePattern = resolvePatternSelection(command);
          strokeShading = null;
          break;
        case 40:
          activeSoftMask = resolveSoftMaskSelection(command);
          break;
        case 41:
          activeSoftMask = null;
          break;
        case 42:
        case 43: {
          const evenodd = command.opcode === 43;
          await withSoftMask(async () => {
            const saved = segments.slice();
            await paintPath(
              { ...command, opcode: evenodd ? 7 : 6 },
              evenodd,
              'fill',
            );
            segments = saved;
            await paintPath({ ...command, opcode: 8 }, false, 'stroke');
          });
          break;
        }
        case 44: {
          const args = command.args || [];
          const flags = Number(args[0]) || 0;
          const isolated = (flags & 1) !== 0;
          const gray = isolated && (flags & 2) !== 0;
          const formMask = (flags & 4) !== 0;
          const knockout = (flags & 8) !== 0;
          const cmyk = (flags & 16) !== 0;
          const style = command.state || {};
          const layer = acquireLayerIn(pageMaskScope);
          const layerCtx = layer ? layer.getContext('2d') : null;
          const selection = activeSoftMask;
          if (!layer || !layerCtx) {
            groupStack.push({
              passThrough: true,
              selection,
              style,
              gray: false,
              formMask,
            });
            break;
          }
          groupStack.push({
            passThrough: false,
            parentTarget: target,
            layer,
            layerCtx,
            style,
            isolated,
            gray,
            knockout,
            cmyk,
            formMask,
            selection,
          });
          target = layerCtx;
          activeSoftMask = null;
          break;
        }
        case 45: {
          const frame = groupStack.pop();
          if (!frame) break;
          if (frame.passThrough) {
            activeSoftMask = frame.selection;
            break;
          }
          target = frame.parentTarget;
          activeSoftMask = frame.selection;
          const layer = frame.layer;
          const layerCtx = frame.layerCtx;
          if (frame.gray) {
            if (
              typeof layerCtx.getImageData === 'function' &&
              typeof layerCtx.putImageData === 'function'
            ) {
              const image = layerCtx.getImageData(0, 0, width, height);
              const data = image.data;
              for (let index = 0; index < data.length; index += 4) {
                const luma = Math.round(
                  0.2126 * data[index] +
                    0.7152 * data[index + 1] +
                    0.0722 * data[index + 2],
                );
                data[index] = luma;
                data[index + 1] = luma;
                data[index + 2] = luma;
              }
              layerCtx.putImageData(image, 0, 0);
            }
          }
          if (frame.selection && frame.selection.spec) {
            const mask = await maskSurfaceFor(frame.selection, pageMaskScope);
            if (mask) {
              layerCtx.save();
              layerCtx.setTransform(1, 0, 0, 1, 0, 0);
              layerCtx.globalAlpha = 1;
              layerCtx.globalCompositeOperation = 'destination-in';
              layerCtx.drawImage(mask, 0, 0);
              layerCtx.restore();
            } else {
              skippedSoftMasks += 1;
            }
          }
          target.save();
          target.setTransform(1, 0, 0, 1, 0, 0);
          target.globalCompositeOperation = blendModeName(frame.style.blendMode);
          target.globalAlpha = frame.formMask ? 1 : alphaValue(frame.style.fillAlpha);
          target.drawImage(layer, 0, 0);
          target.restore();
          if (pageMaskScope.layers.length < 4) pageMaskScope.layers.push(layer);
          break;
        }
        default:
          // Opcodes 22..33 are the colour/line/text-state command bridge;
          // every host command already carries the register snapshot in
          // force at emission, so they are deliberately ignored here.
          // BeginText/EndText/SetFont/SetPageDevice/ShowPage/Concat and
          // unknown opcodes are no-ops; SetTextMatrix is handled above for
          // wide-glyph origin snapshots.
          break;
      }
    }
    flushPendingTextRun();
  };

  const begin = () => {
    wideTextMatrixOverride = null;
    while (saveDepth > 0) {
      target.restore();
      saveDepth -= 1;
    }
    pendingTextClips.length = 0;
    pendingTextRun = null;
    fontInfos.clear();
    shadings.clear();
    shadingBitmaps.clear();
    patterns.clear();
    patternTiles.clear();
    softMasks.clear();
    softMaskSurfaces.clear();
    layerSurfaces.length = 0;
    maskBitmaps.clear();
    shadingStateStack.length = 0;
    groupStack.length = 0;
    target = pageTarget;
    fillShading = null;
    strokeShading = null;
    fillPattern = null;
    strokePattern = null;
    activeSoftMask = null;
    softMaskBypass = false;
    skippedShadings = 0;
    skippedPatterns = 0;
    skippedSoftMasks = 0;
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
    stats: () => ({
      commands: commandCount,
      skippedImages: skipped,
      skippedShadings,
      skippedPatterns,
      skippedSoftMasks,
    }),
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
