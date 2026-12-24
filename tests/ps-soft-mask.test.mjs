import assert from 'node:assert/strict';
import test from 'node:test';

import { createPsPageRenderer } from '../examples/ps-renderer.js';

function parseCssColor(value) {
  const match = /^rgba?\(([^)]+)\)$/.exec(String(value).trim());
  if (!match) return [0, 0, 0, 1];
  const parts = match[1].split(',').map((entry) => Number(entry.trim()));
  return [
    Math.max(0, Math.min(255, Math.round(parts[0] || 0))),
    Math.max(0, Math.min(255, Math.round(parts[1] || 0))),
    Math.max(0, Math.min(255, Math.round(parts[2] || 0))),
    Math.max(0, Math.min(1, parts.length > 3 ? parts[3] : 1)),
  ];
}

function createFakeTarget(width = 100, height = 100, log = []) {
  const stack = [];
  let transform = [1, 0, 0, 1, 0, 0];
  let pixels = new Uint8ClampedArray(width * height * 4);
  const fillPixels = (color) => {
    const [r, g, b, a] = parseCssColor(color);
    for (let index = 0; index < pixels.length; index += 4) {
      pixels[index] = r;
      pixels[index + 1] = g;
      pixels[index + 2] = b;
      pixels[index + 3] = Math.round(a * 255);
    }
  };
  const ctx = {
    fillStyle: '',
    strokeStyle: '',
    globalAlpha: 1,
    globalCompositeOperation: 'source-over',
    lineWidth: 1,
    miterLimit: 10,
    lineCap: 'butt',
    lineJoin: 'miter',
    font: '',
    textBaseline: '',
    lineDashOffset: 0,
    setTransform(...matrix) {
      transform = matrix;
    },
    save() {
      stack.push({
        fillStyle: ctx.fillStyle,
        strokeStyle: ctx.strokeStyle,
        globalAlpha: ctx.globalAlpha,
        globalCompositeOperation: ctx.globalCompositeOperation,
        lineWidth: ctx.lineWidth,
        miterLimit: ctx.miterLimit,
        lineCap: ctx.lineCap,
        lineJoin: ctx.lineJoin,
        font: ctx.font,
        textBaseline: ctx.textBaseline,
        lineDashOffset: ctx.lineDashOffset,
        transform: transform.slice(),
      });
    },
    restore() {
      const saved = stack.pop();
      if (!saved) return;
      ctx.fillStyle = saved.fillStyle;
      ctx.strokeStyle = saved.strokeStyle;
      ctx.globalAlpha = saved.globalAlpha;
      ctx.globalCompositeOperation = saved.globalCompositeOperation;
      ctx.lineWidth = saved.lineWidth;
      ctx.miterLimit = saved.miterLimit;
      ctx.lineCap = saved.lineCap;
      ctx.lineJoin = saved.lineJoin;
      ctx.font = saved.font;
      ctx.textBaseline = saved.textBaseline;
      ctx.lineDashOffset = saved.lineDashOffset;
      transform = saved.transform;
    },
    clearRect(x, y, w, h) {
      if (x === 0 && y === 0 && w === width && h === height) {
        pixels = new Uint8ClampedArray(width * height * 4);
      }
    },
    fillRect(x, y, w, h) {
      if (x === 0 && y === 0 && w === width && h === height) {
        fillPixels(ctx.fillStyle);
      }
      log.push({
        call: 'fillRect',
        fillStyle: ctx.fillStyle,
        alpha: ctx.globalAlpha,
        composite: ctx.globalCompositeOperation,
      });
    },
    beginPath() {},
    moveTo() {},
    lineTo() {},
    bezierCurveTo() {},
    closePath() {},
    rect() {},
    clip() {},
    createLinearGradient(...args) {
      const gradient = {
        kind: 'linear',
        args,
        stops: [],
        addColorStop(offset, color) {
          this.stops.push([offset, color]);
        },
      };
      log.push({ call: 'createLinearGradient', args, gradient });
      return gradient;
    },
    fill(rule) {
      fillPixels(ctx.fillStyle);
      log.push({
        call: 'fill',
        rule,
        fillStyle: ctx.fillStyle,
        alpha: ctx.globalAlpha,
        composite: ctx.globalCompositeOperation,
        transform: transform.slice(),
      });
    },
    stroke() {
      log.push({
        call: 'stroke',
        strokeStyle: ctx.strokeStyle,
        alpha: ctx.globalAlpha,
        composite: ctx.globalCompositeOperation,
        transform: transform.slice(),
      });
    },
    setLineDash() {},
    fillText() {},
    strokeText() {},
    drawImage(image, ...args) {
      log.push({
        call: 'drawImage',
        image,
        args,
        alpha: ctx.globalAlpha,
        composite: ctx.globalCompositeOperation,
        transform: transform.slice(),
      });
    },
    getImageData(x, y, w, h) {
      return {
        width: w,
        height: h,
        data: new Uint8ClampedArray(pixels),
      };
    },
    putImageData(image) {
      pixels = new Uint8ClampedArray(image.data);
    },
  };
  return {
    canvas: {
      width,
      height,
      getContext: () => ctx,
      ownerDocument: null,
    },
    ctx,
    log,
    pixels: () => pixels,
  };
}

function createSurfaceFactory() {
  const surfaces = [];
  const createTileCanvas = (width, height) => {
    const log = [];
    const target = createFakeTarget(width, height, log);
    const surface = {
      width,
      height,
      log,
      ctx: target.ctx,
      target,
      getContext: () => target.ctx,
    };
    surfaces.push(surface);
    return surface;
  };
  return { createTileCanvas, surfaces };
}

const paintState = () => ({
  ctm: [1, 0, 0, 1, 0, 0],
  lineWidth: 1,
  miterLimit: 10,
  lineCap: 0,
  lineJoin: 0,
  fillAlpha: 1,
  strokeAlpha: 1,
  fill: [1, 0, 0, 3, 0, 0, 0, 0],
  stroke: [0, 0, 0, 3, 0, 0, 0, 0],
  blendMode: 0,
  dash: [],
  dashPhase: 0,
  text: [1, 12, 0, 0, 0, 100, 0],
});

const maskStyle = () => ({
  ctm: [1, 0, 0, 1, 0, 0],
  fill: [0, 0, 1, 3, 0, 0, 0, 0],
  stroke: [0, 0, 0, 3, 0, 0, 0, 0],
  lineWidth: 1,
  miterLimit: 10,
  lineCap: 0,
  lineJoin: 0,
  fillAlpha: 1,
  strokeAlpha: 1,
  dash: [],
  dashPhase: 0,
  blendMode: 0,
  text: [1, 12, 0, 0, 0, 100, 0, 1, 0, 0, 1, 0, 0],
});

const groupCommands = () => [
  { opcode: 4, args: [0, 0, 100, 100, 0, 0, 0, 0], state: null },
  { opcode: 6, args: [0, 0, 0, 0, 0, 0, 0, 0], state: maskStyle() },
];

test('alpha soft mask paints each mark into a layer, masks it and composites normally', async () => {
  const log = [];
  const target = createFakeTarget(100, 100, log);
  const factory = createSurfaceFactory();
  const spec = {
    id: 7,
    bbox: [0, 0, 100, 100],
    luminosity: false,
    backdrop: null,
    transfer: null,
    commands: groupCommands(),
  };
  let calls = 0;
  const renderer = createPsPageRenderer({
    canvas: target.canvas,
    vm: {
      softMaskInfo(id) {
        calls += 1;
        return id === 7 ? spec : null;
      },
    },
    dpi: 72,
    createTileCanvas: factory.createTileCanvas,
  });
  const state = paintState();
  renderer.begin();
  await renderer.apply([
    { opcode: 40, args: [7, 0, 0, 0, 0, 0, 0, 0], state },
    { opcode: 4, args: [0, 0, 100, 100, 0, 0, 0, 0], state },
    { opcode: 6, args: [], state },
    { opcode: 41, args: [], state },
    { opcode: 4, args: [0, 0, 100, 100, 0, 0, 0, 0], state },
    { opcode: 6, args: [], state },
  ]);
  assert.equal(calls, 1, 'softMaskInfo is cached');
  assert.equal(factory.surfaces.length, 2, 'one mask surface and one mark layer');
  const [maskSurface, layerSurface] = factory.surfaces;
  assert.ok(maskSurface.log.some((entry) => entry.call === 'fill'));
  const maskApply = layerSurface.log.find(
    (entry) => entry.call === 'drawImage' && entry.composite === 'destination-in',
  );
  assert.ok(maskApply, 'mask is multiplied into the mark layer');
  assert.equal(maskApply.image, maskSurface);

  const composites = log.filter(
    (entry) => entry.call === 'drawImage' && entry.image === layerSurface,
  );
  assert.equal(composites.length, 1);
  assert.equal(composites[0].composite, 'source-over');
  assert.equal(composites[0].alpha, 1);
  const solid = log.filter((entry) => entry.call === 'fill');
  assert.equal(solid.length, 1, 'only the fill after clear_soft_mask paints directly');
  assert.equal(renderer.stats().skippedSoftMasks, 0);
});

test('save_state/restore_state preserves the active soft mask selection', async () => {
  const target = createFakeTarget(100, 100);
  const factory = createSurfaceFactory();
  const spec = {
    id: 8,
    bbox: [0, 0, 100, 100],
    luminosity: false,
    backdrop: null,
    transfer: null,
    commands: groupCommands(),
  };
  const renderer = createPsPageRenderer({
    canvas: target.canvas,
    vm: { softMaskInfo: (id) => (id === 8 ? spec : null) },
    dpi: 72,
    createTileCanvas: factory.createTileCanvas,
  });
  const state = paintState();
  renderer.begin();
  await renderer.apply([
    { opcode: 40, args: [8, 0, 0, 0, 0, 0, 0, 0], state },
    { opcode: 20, args: [], state },
    { opcode: 41, args: [], state },
    { opcode: 21, args: [], state },
    { opcode: 4, args: [0, 0, 100, 100, 0, 0, 0, 0], state },
    { opcode: 6, args: [], state },
  ]);
  assert.equal(factory.surfaces.length, 2, 'one mask surface and one masked mark layer');
  assert.equal(
    target.log.filter((entry) => entry.call === 'fill').length,
    0,
    'restored mask routes the fill through a layer',
  );
  assert.ok(target.log.some((entry) => entry.call === 'drawImage'));
});

test('luminosity mask composites over /BC and applies the transfer table', async () => {
  const target = createFakeTarget(4, 4);
  const factory = createSurfaceFactory();
  const transfer = Array.from({ length: 256 }, (_, index) => Math.floor(index / 2));
  const spec = {
    id: 9,
    bbox: [0, 0, 4, 4],
    luminosity: true,
    backdrop: [0.2, 0.4, 0.6, 1],
    transfer,
    commands: [],
  };
  const renderer = createPsPageRenderer({
    canvas: target.canvas,
    vm: { softMaskInfo: (id) => (id === 9 ? spec : null) },
    dpi: 72,
    width: 4,
    height: 4,
    createTileCanvas: factory.createTileCanvas,
  });
  const state = paintState();
  renderer.begin();
  await renderer.apply([
    { opcode: 40, args: [9, 0, 0, 0, 0, 0, 0, 0], state },
    { opcode: 4, args: [0, 0, 4, 4, 0, 0, 0, 0], state },
    { opcode: 6, args: [], state },
  ]);
  assert.equal(factory.surfaces.length, 2);
  const maskSurface = factory.surfaces[0];
  const luma = Math.floor((30 * 51 + 59 * 102 + 11 * 153) / 100);
  const expectedAlpha = transfer[luma];
  assert.equal(expectedAlpha, 46, `luma=${luma}`);
  const pixels = maskSurface.target.pixels();
  for (let index = 0; index < pixels.length; index += 4) {
    assert.equal(pixels[index], 255);
    assert.equal(pixels[index + 1], 255);
    assert.equal(pixels[index + 2], 255);
    assert.equal(pixels[index + 3], expectedAlpha);
  }
});

test('malformed or missing soft masks paint unmasked and count as skipped', async () => {
  const target = createFakeTarget(100, 100);
  const factory = createSurfaceFactory();
  const renderer = createPsPageRenderer({
    canvas: target.canvas,
    vm: {
      softMaskInfo(id) {
        if (id === 10) {
          return {
            id: 10,
            bbox: [0, 0, 0, 0],
            luminosity: false,
            commands: groupCommands(),
          };
        }
        return null;
      },
    },
    dpi: 72,
    createTileCanvas: factory.createTileCanvas,
  });
  const state = paintState();
  renderer.begin();
  await renderer.apply([
    { opcode: 40, args: [10, 0, 0, 0, 0, 0, 0, 0], state },
    { opcode: 4, args: [0, 0, 100, 100, 0, 0, 0, 0], state },
    { opcode: 6, args: [], state },
    { opcode: 40, args: [99, 0, 0, 0, 0, 0, 0, 0], state },
    { opcode: 4, args: [0, 0, 100, 100, 0, 0, 0, 0], state },
    { opcode: 6, args: [], state },
  ]);
  assert.equal(factory.surfaces.length, 0);
  assert.equal(target.log.filter((entry) => entry.call === 'fill').length, 2);
  assert.equal(renderer.stats().skippedSoftMasks, 2);
});

test('fill_stroke paints both fill and stroke from the same path', async () => {
  const target = createFakeTarget(100, 100);
  const renderer = createPsPageRenderer({
    canvas: target.canvas,
    dpi: 72,
    createTileCanvas: createSurfaceFactory().createTileCanvas,
  });
  const state = paintState();
  renderer.begin();
  await renderer.apply([
    { opcode: 4, args: [0, 0, 10, 10, 0, 0, 0, 0], state },
    { opcode: 42, args: [0, 0, 0, 0, 0, 0, 0, 0], state },
  ]);
  const paints = target.log.filter((entry) => entry.call === 'fill' || entry.call === 'stroke');
  assert.deepEqual(
    paints.map((entry) => entry.call),
    ['fill', 'stroke'],
  );
  assert.equal(paints[0].fillStyle, 'rgb(255, 0, 0)');
  assert.equal(paints[1].strokeStyle, 'rgb(0, 0, 0)');
  assert.deepEqual(paints[0].transform, paints[1].transform);
});

test('soft mask groups replay combined fill and stroke commands', async () => {
  const target = createFakeTarget(100, 100);
  const factory = createSurfaceFactory();
  const spec = {
    id: 11,
    bbox: [0, 0, 100, 100],
    luminosity: false,
    backdrop: null,
    transfer: null,
    commands: [
      { opcode: 4, args: [0, 0, 100, 100, 0, 0, 0, 0], state: null },
      { opcode: 42, args: [0, 0, 0, 0, 0, 0, 0, 0], state: maskStyle() },
    ],
  };
  const renderer = createPsPageRenderer({
    canvas: target.canvas,
    vm: { softMaskInfo: (id) => (id === 11 ? spec : null) },
    dpi: 72,
    createTileCanvas: factory.createTileCanvas,
  });
  const state = paintState();
  renderer.begin();
  await renderer.apply([
    { opcode: 40, args: [11, 0, 0, 0, 0, 0, 0, 0], state },
    { opcode: 4, args: [0, 0, 100, 100, 0, 0, 0, 0], state },
    { opcode: 6, args: [], state },
  ]);
  const maskSurface = factory.surfaces[0];
  const paints = maskSurface.log.filter(
    (entry) => entry.call === 'fill' || entry.call === 'stroke',
  );
  assert.deepEqual(
    paints.map((entry) => entry.call),
    ['fill', 'stroke'],
  );
  assert.equal(paints[0].fillStyle, 'rgb(0, 0, 255)');
  assert.equal(paints[1].strokeStyle, 'rgb(0, 0, 0)');
  assert.deepEqual(paints[0].transform, paints[1].transform);
});


test('soft mask groups paint shaded fills', async () => {
  const target = createFakeTarget(100, 100);
  const factory = createSurfaceFactory();
  const shading = {
    id: 12,
    kind: 'axial',
    start: [0, 0],
    end: [100, 0],
    matrix: [1, 0, 0, 1, 0, 0],
    stops: [
      [0, 0, 0, 0, 1],
      [1, 1, 1, 1, 1],
    ],
    extend: [true, true],
    background: null,
    bbox: null,
  };
  const spec = {
    id: 13,
    bbox: [0, 0, 100, 100],
    luminosity: false,
    backdrop: null,
    transfer: null,
    commands: [
      { opcode: 35, args: [12, 1, 0, 0, 1, 0, 0, 1], state: null },
      { opcode: 4, args: [0, 0, 100, 100, 0, 0, 0, 0], state: null },
      { opcode: 6, args: [0, 0, 0, 0, 0, 0, 0, 0], state: maskStyle() },
    ],
  };
  const renderer = createPsPageRenderer({
    canvas: target.canvas,
    vm: {
      softMaskInfo: (id) => (id === 13 ? spec : null),
      shadingInfo: (id) => (id === 12 ? shading : null),
    },
    dpi: 72,
    createTileCanvas: factory.createTileCanvas,
  });
  const state = paintState();
  renderer.begin();
  await renderer.apply([
    { opcode: 40, args: [13, 0, 0, 0, 0, 0, 0, 0], state },
    { opcode: 4, args: [0, 0, 100, 100, 0, 0, 0, 0], state },
    { opcode: 6, args: [], state },
  ]);
  const maskSurface = factory.surfaces[0];
  const gradient = maskSurface.log.find((entry) => entry.call === 'createLinearGradient');
  assert.ok(gradient, 'mask group shaded fill creates a gradient');
  assert.deepEqual(gradient.args, [0, 0, 100, 0]);
  const fills = maskSurface.log.filter((entry) => entry.call === 'fill');
  assert.ok(fills.length >= 1);
  assert.equal(fills[0].fillStyle, gradient.gradient);
});

test('soft mask groups paint tiling pattern fills', async () => {
  const target = createFakeTarget(100, 100);
  const factory = createSurfaceFactory();
  const pattern = {
    id: 7,
    matrix: [1, 0, 0, 1, 0, 0],
    bbox: [0, 0, 10, 10],
    xStep: 10,
    yStep: 10,
    colored: true,
    commands: [
      { opcode: 4, args: [0, 0, 10, 10, 0, 0, 0, 0], state: null },
      { opcode: 6, args: [0, 0, 0, 0, 0, 0, 0, 0], state: maskStyle() },
    ],
  };
  const spec = {
    id: 14,
    bbox: [0, 0, 100, 100],
    luminosity: false,
    backdrop: null,
    transfer: null,
    commands: [
      { opcode: 38, args: [7, 1, 0, 0, 1, 0, 0, 1], state: null },
      { opcode: 4, args: [0, 0, 100, 100, 0, 0, 0, 0], state: null },
      { opcode: 6, args: [0, 0, 0, 0, 0, 0, 0, 0], state: maskStyle() },
    ],
  };
  const renderer = createPsPageRenderer({
    canvas: target.canvas,
    vm: {
      softMaskInfo: (id) => (id === 14 ? spec : null),
      patternInfo: (id) => (id === 7 ? pattern : null),
    },
    dpi: 72,
    createTileCanvas: factory.createTileCanvas,
  });
  const state = paintState();
  renderer.begin();
  await renderer.apply([
    { opcode: 40, args: [14, 0, 0, 0, 0, 0, 0, 0], state },
    { opcode: 4, args: [0, 0, 100, 100, 0, 0, 0, 0], state },
    { opcode: 6, args: [], state },
  ]);
  const maskSurface = factory.surfaces.find((surface) => surface.width === 100);
  const tileSurface = factory.surfaces.find((surface) => surface.width === 10);
  assert.ok(maskSurface, 'mask surface is allocated');
  assert.ok(tileSurface, 'pattern tile surface is allocated');
  assert.ok(tileSurface.log.some((entry) => entry.call === 'fill'));
  assert.ok(
    maskSurface.log.some((entry) => entry.call === 'drawImage' && entry.image === tileSurface),
    'pattern tile is painted into the mask surface',
  );
  assert.equal(renderer.stats().skippedPatterns, 0);
});

test('soft mask groups mask marks with nested soft masks', async () => {
  const target = createFakeTarget(100, 100);
  const factory = createSurfaceFactory();
  const inner = {
    id: 16,
    bbox: [0, 0, 100, 100],
    luminosity: false,
    backdrop: null,
    transfer: null,
    commands: groupCommands(),
  };
  const outer = {
    id: 15,
    bbox: [0, 0, 100, 100],
    luminosity: false,
    backdrop: null,
    transfer: null,
    commands: [
      { opcode: 40, args: [16, 0, 0, 0, 0, 0, 0, 0], state: null },
      { opcode: 4, args: [0, 0, 100, 100, 0, 0, 0, 0], state: null },
      { opcode: 6, args: [0, 0, 0, 0, 0, 0, 0, 0], state: maskStyle() },
      { opcode: 41, args: [], state: null },
    ],
  };
  const seen = [];
  const renderer = createPsPageRenderer({
    canvas: target.canvas,
    vm: {
      softMaskInfo(id) {
        seen.push(id);
        if (id === 15) return outer;
        if (id === 16) return inner;
        return null;
      },
    },
    dpi: 72,
    createTileCanvas: factory.createTileCanvas,
  });
  const state = paintState();
  renderer.begin();
  await renderer.apply([
    { opcode: 40, args: [15, 0, 0, 0, 0, 0, 0, 0], state },
    { opcode: 4, args: [0, 0, 100, 100, 0, 0, 0, 0], state },
    { opcode: 6, args: [], state },
  ]);
  assert.ok(seen.includes(15) && seen.includes(16), 'both mask specs are queried');
  assert.ok(
    factory.surfaces.some((surface) =>
      surface.log.some(
        (entry) =>
          entry.call === 'drawImage' &&
          entry.composite === 'destination-in' &&
          entry.image,
      ),
    ),
    'nested mask is multiplied into a mark layer while painting the outer mask',
  );
  assert.equal(renderer.stats().skippedSoftMasks, 0);
});

test('transparency groups composite once with the invocation alpha and blend', async () => {
  const target = createFakeTarget(100, 100);
  const factory = createSurfaceFactory();
  const renderer = createPsPageRenderer({
    canvas: target.canvas,
    dpi: 72,
    createTileCanvas: factory.createTileCanvas,
  });
  const outerState = { ...paintState(), fillAlpha: 0.5, blendMode: 1 };
  const innerState = paintState();
  renderer.begin();
  await renderer.apply([
    { opcode: 20, args: [], state: outerState },
    { opcode: 44, args: [1, 0, 0, 0, 0, 0, 0, 0], state: outerState },
    { opcode: 4, args: [0, 0, 100, 100, 0, 0, 0, 0], state: innerState },
    { opcode: 6, args: [0, 0, 0, 0, 0, 0, 0, 0], state: innerState },
    { opcode: 45, args: [], state: outerState },
    { opcode: 21, args: [], state: outerState },
  ]);
  assert.equal(factory.surfaces.length, 1, 'one group layer surface');
  const layer = factory.surfaces[0];
  const innerFills = layer.log.filter((entry) => entry.call === 'fill');
  assert.equal(innerFills.length, 1);
  assert.equal(innerFills[0].alpha, 1, 'group content resets to alpha 1');
  const composite = target.log.find(
    (entry) => entry.call === 'drawImage' && entry.image === layer,
  );
  assert.ok(composite, 'group layer composites onto the parent target');
  assert.equal(composite.alpha, 0.5);
  assert.equal(composite.composite, 'multiply');
});

test('isolated gray groups gray the buffer before compositing', async () => {
  const target = createFakeTarget(100, 100);
  const factory = createSurfaceFactory();
  const renderer = createPsPageRenderer({
    canvas: target.canvas,
    dpi: 72,
    createTileCanvas: factory.createTileCanvas,
  });
  const state = paintState();
  renderer.begin();
  await renderer.apply([
    { opcode: 44, args: [3, 0, 0, 0, 0, 0, 0, 0], state },
    { opcode: 4, args: [0, 0, 100, 100, 0, 0, 0, 0], state },
    { opcode: 6, args: [0, 0, 0, 0, 0, 0, 0, 0], state },
    { opcode: 45, args: [], state },
  ]);
  assert.equal(factory.surfaces.length, 1);
  const pixels = factory.surfaces[0].target.pixels();
  const expected = Math.round(0.2126 * 255);
  assert.equal(pixels[0], expected);
  assert.equal(pixels[1], expected);
  assert.equal(pixels[2], expected);
  assert.equal(pixels[3], 255);
  assert.ok(
    target.log.some(
      (entry) => entry.call === 'drawImage' && entry.image === factory.surfaces[0],
    ),
  );
});

test('form mask groups mask the whole form once with its invocation blend', async () => {
  const target = createFakeTarget(100, 100);
  const factory = createSurfaceFactory();
  const maskSpec = {
    id: 30,
    bbox: [0, 0, 100, 100],
    luminosity: false,
    backdrop: null,
    transfer: null,
    commands: groupCommands(),
  };
  const renderer = createPsPageRenderer({
    canvas: target.canvas,
    vm: { softMaskInfo: (id) => (id === 30 ? maskSpec : null) },
    dpi: 72,
    createTileCanvas: factory.createTileCanvas,
  });
  const outerState = { ...paintState(), fillAlpha: 0.5, blendMode: 1 };
  const innerState = { ...paintState(), fillAlpha: 0.5, blendMode: 1 };
  renderer.begin();
  await renderer.apply([
    { opcode: 40, args: [30, 0, 0, 0, 0, 0, 0, 0], state: outerState },
    { opcode: 44, args: [4, 0, 0, 0, 0, 0, 0, 0], state: outerState },
    { opcode: 4, args: [0, 0, 100, 100, 0, 0, 0, 0], state: innerState },
    { opcode: 6, args: [0, 0, 0, 0, 0, 0, 0, 0], state: innerState },
    { opcode: 45, args: [], state: outerState },
    { opcode: 41, args: [], state: outerState },
  ]);
  assert.equal(factory.surfaces.length, 2, 'group layer and mask surface');
  const [layer, mask] = factory.surfaces;
  const layerFill = layer.log.find((entry) => entry.call === 'fill');
  assert.ok(layerFill);
  assert.equal(layerFill.alpha, 0.5, 'content keeps the invocation alpha');
  const masked = layer.log.find(
    (entry) =>
      entry.call === 'drawImage' &&
      entry.image === mask &&
      entry.composite === 'destination-in',
  );
  assert.ok(masked, 'soft mask multiplies the form group layer');
  const composite = target.log.find(
    (entry) => entry.call === 'drawImage' && entry.image === layer,
  );
  assert.ok(composite);
  assert.equal(composite.alpha, 1, 'form group alpha is not applied twice');
  assert.equal(composite.composite, 'multiply');
});
