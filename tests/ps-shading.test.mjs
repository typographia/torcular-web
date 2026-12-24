import assert from 'node:assert/strict';
import test from 'node:test';

import {
  createPsPageRenderer,
  multiplyMatrix,
} from '../examples/ps-renderer.js';

function createShadingCanvas(width = 200, height = 100) {
  const calls = [];
  const gradients = [];
  const patterns = [];
  const stack = [];
  let transform = [1, 0, 0, 1, 0, 0];
  const snapshot = () => ({
    transform: transform.slice(),
    fillStyle: ctx.fillStyle,
    strokeStyle: ctx.strokeStyle,
    globalAlpha: ctx.globalAlpha,
    globalCompositeOperation: ctx.globalCompositeOperation,
    lineWidth: ctx.lineWidth,
  });
  const gradient = (kind, args) => {
    const value = {
      kind,
      args,
      stops: [],
      addColorStop(offset, color) {
        this.stops.push([offset, color]);
      },
    };
    gradients.push(value);
    calls.push([kind, ...args]);
    return value;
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
      calls.push(['setTransform', ...matrix]);
    },
    save() {
      stack.push(snapshot());
      calls.push(['save']);
    },
    restore() {
      const saved = stack.pop();
      if (saved) {
        transform = saved.transform;
        ctx.fillStyle = saved.fillStyle;
        ctx.strokeStyle = saved.strokeStyle;
        ctx.globalAlpha = saved.globalAlpha;
        ctx.globalCompositeOperation = saved.globalCompositeOperation;
        ctx.lineWidth = saved.lineWidth;
      }
      calls.push(['restore']);
    },
    createLinearGradient(...args) {
      return gradient('createLinearGradient', args);
    },
    createRadialGradient(...args) {
      return gradient('createRadialGradient', args);
    },
    beginPath() {
      calls.push(['beginPath']);
    },
    moveTo(...args) {
      calls.push(['moveTo', ...args]);
    },
    lineTo(...args) {
      calls.push(['lineTo', ...args]);
    },
    bezierCurveTo(...args) {
      calls.push(['bezierCurveTo', ...args]);
    },
    closePath() {
      calls.push(['closePath']);
    },
    rect(...args) {
      calls.push(['rect', ...args]);
    },
    arc(...args) {
      calls.push(['arc', ...args]);
    },
    clip(rule) {
      calls.push(['clip', rule]);
    },
    fill(rule) {
      calls.push([
        'fill',
        rule,
        this.fillStyle,
        this.globalAlpha,
        this.globalCompositeOperation,
        transform.slice(),
      ]);
    },
    stroke() {
      calls.push([
        'stroke',
        this.strokeStyle,
        this.globalAlpha,
        this.globalCompositeOperation,
        this.lineWidth,
        transform.slice(),
      ]);
    },
    fillRect(...args) {
      calls.push([
        'fillRect',
        ...args,
        this.fillStyle,
        this.globalAlpha,
        this.globalCompositeOperation,
        transform.slice(),
      ]);
    },
    setLineDash(dash) {
      calls.push(['setLineDash', ...dash]);
    },
    fillText(...args) {
      calls.push(['fillText', ...args, this.fillStyle]);
    },
    strokeText(...args) {
      calls.push(['strokeText', ...args, this.strokeStyle]);
    },
    createPattern(image, repeat) {
      const pattern = {
        image,
        repeat,
        matrix: null,
        setTransform(matrix) {
          this.matrix = matrix;
        },
      };
      patterns.push(pattern);
      calls.push(['createPattern', image, repeat]);
      return pattern;
    },
    drawImage(image, ...args) {
      calls.push([
        'drawImage',
        image,
        ...args,
        this.globalAlpha,
        this.globalCompositeOperation,
        transform.slice(),
      ]);
    },
  };
  return {
    canvas: { width, height, getContext: () => ctx },
    calls,
    gradients,
    patterns,
    getTransform: () => transform.slice(),
  };
}

const baseState = (overrides = {}) => ({
  ctm: [1, 0, 0, 1, 0, 0],
  lineWidth: 2,
  miterLimit: 10,
  lineCap: 0,
  lineJoin: 0,
  fillAlpha: 1,
  strokeAlpha: 1,
  fill: [1, 0, 0, 3, 0, 0, 0, 0],
  stroke: [0, 0, 1, 3, 0, 0, 0, 0],
  blendMode: 0,
  dash: [],
  dashPhase: 0,
  text: [1, 12, 0, 0, 0, 100, 0],
  ...overrides,
});

const axialSpec = {
  id: 5,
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

test('axial shading fill creates a cached Canvas gradient with the shading transform', async () => {
  const { canvas, calls, gradients } = createShadingCanvas();
  let infoCalls = 0;
  const vm = {
    shadingInfo(id) {
      infoCalls += 1;
      return id === 5 ? axialSpec : null;
    },
  };
  const renderer = createPsPageRenderer({ canvas, vm, dpi: 72 });
  renderer.begin();
  const state = baseState({ fillAlpha: 0.5, blendMode: 1 });
  const shadingMatrix = [2, 0, 0, 2, 10, 20];
  await renderer.apply([
    { opcode: 35, args: [5, ...shadingMatrix, 1], state },
    { opcode: 0, args: [0, 0], state },
    { opcode: 1, args: [50, 0], state },
    { opcode: 1, args: [50, 50], state },
    { opcode: 3, args: [], state },
    { opcode: 6, args: [], state },
    { opcode: 0, args: [0, 0], state },
    { opcode: 1, args: [10, 10], state },
    { opcode: 6, args: [], state },
  ]);
  assert.equal(infoCalls, 1, 'shading spec is cached across fills');
  assert.equal(gradients.length, 2, 'each shaded fill builds a gradient');
  const gradient = gradients[0];
  assert.equal(gradient.kind, 'createLinearGradient');
  assert.deepEqual(gradient.args, [0, 0, 100, 0]);
  assert.deepEqual(gradient.stops, [
    [0, 'rgba(0, 0, 0, 1)'],
    [1, 'rgba(255, 255, 255, 1)'],
  ]);
  const base = [1, 0, 0, -1, 0, 100];
  const expectedFull = multiplyMatrix(base, shadingMatrix);
  const fills = calls.filter((call) => call[0] === 'fill');
  assert.equal(fills.length, 2);
  assert.equal(fills[0][2], gradient);
  assert.equal(fills[0][3], 0.5);
  assert.equal(fills[0][4], 'multiply');
  assert.deepEqual(fills[0][5], expectedFull);
});

test('radial shading fill paints the background and clips bbox and domain', async () => {
  const { canvas, calls, gradients } = createShadingCanvas();
  const radialSpec = {
    id: 2,
    kind: 'radial',
    start: [50, 50],
    startRadius: 10,
    end: [50, 50],
    endRadius: 40,
    matrix: [1, 0, 0, 1, 0, 0],
    stops: [
      [0, 1, 0, 0, 1],
      [1, 0, 0, 1, 1],
    ],
    extend: [false, false],
    background: [0.1, 0.2, 0.3, 1],
    bbox: [0, 0, 100, 100],
  };
  const vm = { shadingInfo: (id) => (id === 2 ? radialSpec : null) };
  const renderer = createPsPageRenderer({ canvas, vm, dpi: 72 });
  renderer.begin();
  const state = baseState({ fillAlpha: 0.75 });
  await renderer.apply([
    { opcode: 35, args: [2, 1, 0, 0, 1, 0, 0, 1], state },
    { opcode: 4, args: [0, 0, 100, 100], state },
    { opcode: 6, args: [], state },
  ]);
  assert.equal(gradients.length, 1);
  assert.deepEqual(gradients[0].args, [50, 50, 10, 50, 50, 40]);
  const fills = calls.filter((call) => call[0] === 'fill');
  assert.equal(fills[0][2], 'rgba(26, 51, 77, 1)');
  assert.equal(fills[1][2], gradients[0]);
  assert.equal(fills[1][3], 0.75);
  const clips = calls.filter((call) => call[0] === 'clip');
  assert.ok(clips.some((call) => call[1] === 'nonzero'));
  assert.ok(clips.some((call) => call[1] === 'evenodd'));
  assert.ok(calls.some((call) => call[0] === 'arc'));
});

test('show_shading paints the clip with fill alpha and blend state only', async () => {
  const { canvas, calls, gradients } = createShadingCanvas();
  const vm = { shadingInfo: (id) => (id === 5 ? axialSpec : null) };
  const renderer = createPsPageRenderer({ canvas, vm, dpi: 72 });
  renderer.begin();
  const state = baseState({ fillAlpha: 0.4, blendMode: 2 });
  await renderer.apply([
    { opcode: 0, args: [0, 0], state },
    { opcode: 34, args: [5, 1, 0, 0, 1, 5, 6, 0], state },
    { opcode: 12, args: [1, 1, 0, 0, 1, 10, 20, 0x41], state },
    { opcode: 1, args: [10, 10], state },
    { opcode: 6, args: [], state },
  ]);
  assert.equal(gradients.length, 1);
  const shows = calls.filter((call) => call[0] === 'fillRect' && call[5] === gradients[0]);
  assert.equal(shows.length, 1);
  assert.equal(shows[0][5], gradients[0]);
  assert.equal(shows[0][6], 0.4);
  assert.equal(shows[0][7], 'screen');
  const base = [1, 0, 0, -1, 0, 100];
  assert.deepEqual(shows[0][8], multiplyMatrix(base, [1, 0, 0, 1, 5, 6]));
  const fills = calls.filter((call) => call[0] === 'fill');
  assert.equal(fills.length, 1);
  assert.equal(fills[0][2], 'rgb(255, 0, 0)', 'show_shading does not change the fill colour');
  const texts = calls.filter((call) => call[0] === 'fillText');
  assert.equal(texts.length, 1);
  assert.equal(texts[0][4], 'rgb(255, 0, 0)', 'text fill ignores shading state');
});

test('stroke shading uses stroke alpha and inverse-CTM gradient coordinates', async () => {
  const { canvas, calls, gradients } = createShadingCanvas();
  const vm = { shadingInfo: (id) => (id === 5 ? axialSpec : null) };
  const renderer = createPsPageRenderer({ canvas, vm, dpi: 72 });
  renderer.begin();
  const state = baseState({
    ctm: [2, 0, 0, 2, 0, 0],
    strokeAlpha: 0.6,
    blendMode: 3,
    lineWidth: 4,
  });
  await renderer.apply([
    { opcode: 36, args: [5, 1, 0, 0, 1, 0, 0, 1], state },
    { opcode: 0, args: [0, 0], state },
    { opcode: 1, args: [10, 10], state },
    { opcode: 8, args: [], state },
  ]);
  assert.equal(gradients.length, 1);
  assert.deepEqual(gradients[0].args, [0, 0, 50, 0]);
  const strokes = calls.filter((call) => call[0] === 'stroke');
  assert.equal(strokes.length, 1);
  assert.equal(strokes[0][1], gradients[0]);
  assert.equal(strokes[0][2], 0.6);
  assert.equal(strokes[0][3], 'overlay');
  assert.equal(strokes[0][4], 4);
  assert.deepEqual(
    strokes[0][5],
    multiplyMatrix([1, 0, 0, -1, 0, 100], [2, 0, 0, 2, 0, 0]),
  );
});

test('save/restore and solid colours manage shading selection without corruption', async () => {
  const { canvas, calls, gradients } = createShadingCanvas();
  const vm = { shadingInfo: (id) => (id === 5 ? axialSpec : null) };
  const renderer = createPsPageRenderer({ canvas, vm, dpi: 72 });
  renderer.begin();
  const state = baseState();
  await renderer.apply([
    { opcode: 35, args: [5, 1, 0, 0, 1, 0, 0, 1], state },
    { opcode: 20, args: [], state },
    { opcode: 24, args: [], state },
    { opcode: 21, args: [], state },
    { opcode: 4, args: [0, 0, 10, 10], state },
    { opcode: 6, args: [], state },
    { opcode: 24, args: [], state },
    { opcode: 4, args: [0, 0, 10, 10], state },
    { opcode: 6, args: [], state },
  ]);
  const fills = calls.filter((call) => call[0] === 'fill');
  assert.equal(fills.length, 2);
  assert.equal(fills[0][2], gradients[0]);
  assert.equal(fills[1][2], 'rgb(255, 0, 0)');
});

test('unknown shading ids skip cleanly and later commands still render', async () => {
  const { canvas, calls, gradients } = createShadingCanvas();
  let callsToInfo = 0;
  const vm = {
    shadingInfo(id) {
      callsToInfo += 1;
      return id === 5 ? axialSpec : null;
    },
  };
  const renderer = createPsPageRenderer({ canvas, vm, dpi: 72 });
  renderer.begin();
  const state = baseState();
  await renderer.apply([
    { opcode: 35, args: [99, 1, 0, 0, 1, 0, 0, 1], state },
    { opcode: 4, args: [0, 0, 10, 10], state },
    { opcode: 6, args: [], state },
    { opcode: 35, args: [5, 1, 0, 0, 1, 0, 0, 1], state },
    { opcode: 4, args: [0, 0, 10, 10], state },
    { opcode: 6, args: [], state },
    { opcode: 34, args: [123, 1, 0, 0, 1, 0, 0, 0], state },
    { opcode: 24, args: [], state },
    { opcode: 4, args: [0, 0, 5, 5], state },
    { opcode: 6, args: [], state },
  ]);
  assert.equal(callsToInfo, 3);
  assert.equal(gradients.length, 1);
  const fills = calls.filter((call) => call[0] === 'fill');
  assert.equal(fills.length, 2, 'unknown shading fill is skipped, later fills render');
  assert.equal(fills[0][2], gradients[0]);
  assert.equal(fills[1][2], 'rgb(255, 0, 0)');
  assert.equal(renderer.stats().skippedShadings, 2);
});

test('extend false clips axial shadings to their domain', async () => {
  const { canvas, calls, gradients } = createShadingCanvas();
  const spec = { ...axialSpec, id: 7, extend: [false, false], background: null };
  const vm = { shadingInfo: (id) => (id === 7 ? spec : null) };
  const renderer = createPsPageRenderer({ canvas, vm, dpi: 72 });
  renderer.begin();
  const state = baseState();
  await renderer.apply([
    { opcode: 35, args: [7, 1, 0, 0, 1, 0, 0, 1], state },
    { opcode: 4, args: [0, 0, 100, 100], state },
    { opcode: 6, args: [], state },
  ]);
  assert.equal(gradients.length, 1);
  const clips = calls.filter((call) => call[0] === 'clip');
  assert.ok(clips.some((call) => call[1] === 'nonzero'));
  const fills = calls.filter((call) => call[0] === 'fill');
  assert.equal(fills.length, 1);
  assert.equal(fills[0][2], gradients[0]);
});


async function withImageBitmapStub(run) {
  const previousImageData = globalThis.ImageData;
  const previousCreate = globalThis.createImageBitmap;
  const created = [];
  globalThis.ImageData = class FakeImageData {
    constructor(data, width, height) {
      this.data = data;
      this.width = width;
      this.height = height;
    }
  };
  globalThis.createImageBitmap = async (image) => {
    const bitmap = {
      width: image.width,
      height: image.height,
      data: Array.from(image.data),
      kind: 'fake-bitmap',
    };
    created.push(bitmap);
    return bitmap;
  };
  try {
    return await run(created);
  } finally {
    if (previousImageData === undefined) delete globalThis.ImageData;
    else globalThis.ImageData = previousImageData;
    if (previousCreate === undefined) delete globalThis.createImageBitmap;
    else globalThis.createImageBitmap = previousCreate;
  }
}

const rasterPixels = new Uint8Array([
  255, 0, 0, 255,
  0, 255, 0, 255,
  0, 0, 255, 255,
  255, 255, 255, 255,
]);

const rasterSpec = {
  id: 9,
  kind: 'raster',
  width: 2,
  height: 2,
  bottomUp: false,
  bounds: [10, 20, 30, 40],
  matrix: [1, 0, 0, 1, 5, 6],
  pixels: rasterPixels,
  extend: [false, false],
  background: [0.1, 0.2, 0.3, 1],
  bbox: [12, 22, 28, 38],
};

test('raster shading fill caches the bitmap and paints with matrix, bbox, clip, background and alpha', async () => {
  await withImageBitmapStub(async (created) => {
    const { canvas, calls } = createShadingCanvas();
    let infoCalls = 0;
    const vm = {
      shadingInfo(id) {
        infoCalls += 1;
        return id === 9 ? rasterSpec : null;
      },
    };
    const renderer = createPsPageRenderer({ canvas, vm, dpi: 72 });
    renderer.begin();
    const state = baseState({ fillAlpha: 0.5, blendMode: 1 });
    const commandMatrix = [2, 0, 0, 2, 10, 20];
    const select = { opcode: 35, args: [9, ...commandMatrix, 1], state };
    const path = [
      { opcode: 4, args: [0, 0, 100, 100], state },
      { opcode: 6, args: [], state },
    ];
    await renderer.apply([select, ...path, ...path]);
    assert.equal(infoCalls, 1, 'shading spec is cached across fills');
    assert.equal(created.length, 1, 'raster bitmap is decoded once');
    const base = [1, 0, 0, -1, 0, 100];
    const full = multiplyMatrix(base, multiplyMatrix(commandMatrix, rasterSpec.matrix));
    const expectedTransform = multiplyMatrix(full, [20, 0, 0, -20, 10, 40]);
    const draws = calls.filter((call) => call[0] === 'drawImage');
    assert.equal(draws.length, 2);
    assert.equal(draws[0][1], created[0]);
    assert.deepEqual(draws[0].slice(2, 6), [0, 0, 1, 1]);
    assert.equal(draws[0][6], 0.5);
    assert.equal(draws[0][7], 'multiply');
    assert.deepEqual(draws[0][8], expectedTransform);
    const backgrounds = calls.filter(
      (call) => call[0] === 'fill' && call[2] === 'rgba(26, 51, 77, 1)',
    );
    assert.equal(backgrounds.length, 2, 'pattern background is painted under each fill');
    assert.equal(backgrounds[0][3], 0.5);
    assert.equal(backgrounds[0][4], 'multiply');
    const clips = calls.filter((call) => call[0] === 'clip');
    assert.ok(clips.some((call) => call[1] === 'nonzero'));
    assert.ok(calls.some((call) => call[0] === 'rect' && call[1] === 12 && call[2] === 22));
    assert.equal(renderer.stats().skippedShadings, 0);
  });
});

test('show_shading raster paints show-clip only, honoring bottomUp and ignoring background', async () => {
  await withImageBitmapStub(async (created) => {
    const { canvas, calls } = createShadingCanvas();
    const bottomUp = {
      ...rasterSpec,
      id: 11,
      background: null,
      bbox: null,
      bottomUp: true,
      bounds: [0, 0, 10, 20],
      matrix: [1, 0, 0, 1, 0, 0],
    };
    const vm = { shadingInfo: (id) => (id === 11 ? bottomUp : null) };
    const renderer = createPsPageRenderer({ canvas, vm, dpi: 72 });
    renderer.begin();
    const state = baseState({ fillAlpha: 0.75, blendMode: 3 });
    await renderer.apply([
      { opcode: 34, args: [11, 1, 0, 0, 1, 5, 6, 0], state },
    ]);
    assert.equal(created.length, 1);
    const draws = calls.filter((call) => call[0] === 'drawImage');
    assert.equal(draws.length, 1);
    assert.equal(draws[0][6], 0.75);
    assert.equal(draws[0][7], 'overlay');
    const base = [1, 0, 0, -1, 0, 100];
    const full = multiplyMatrix(base, [1, 0, 0, 1, 5, 6]);
    assert.deepEqual(draws[0][8], multiplyMatrix(full, [10, 0, 0, 20, 0, 0]));
    assert.equal(
      calls.filter((call) => call[0] === 'fillRect' && call[5] === 'rgba(26, 51, 77, 1)').length,
      0,
      'show_shading does not paint the shading background',
    );
    assert.equal(renderer.stats().skippedShadings, 0);
  });
});

test('raster shading stroke paints through a transformed Canvas pattern', async () => {
  await withImageBitmapStub(async (created) => {
    const { canvas, calls, patterns } = createShadingCanvas();
    const spec = {
      ...rasterSpec,
      id: 12,
      background: null,
      bbox: null,
      bottomUp: true,
      bounds: [0, 0, 10, 20],
      matrix: [1, 0, 0, 1, 0, 0],
    };
    const vm = { shadingInfo: (id) => (id === 12 ? spec : null) };
    const renderer = createPsPageRenderer({ canvas, vm, dpi: 72 });
    renderer.begin();
    const state = baseState({
      ctm: [2, 0, 0, 2, 0, 0],
      strokeAlpha: 0.6,
      blendMode: 3,
      lineWidth: 4,
    });
    const commandMatrix = [1, 0, 0, 1, 5, 6];
    await renderer.apply([
      { opcode: 36, args: [12, ...commandMatrix, 1], state },
      { opcode: 0, args: [0, 0], state },
      { opcode: 1, args: [10, 10], state },
      { opcode: 8, args: [], state },
    ]);
    assert.equal(created.length, 1);
    assert.equal(patterns.length, 1);
    assert.equal(patterns[0].image, created[0]);
    assert.equal(patterns[0].repeat, 'no-repeat');
    const toUser = multiplyMatrix([0.5, 0, 0, 0.5, 0, 0], commandMatrix);
    const expectedPattern = multiplyMatrix(toUser, [5, 0, 0, 10, 0, 0]);
    assert.deepEqual(patterns[0].matrix, {
      a: expectedPattern[0],
      b: expectedPattern[1],
      c: expectedPattern[2],
      d: expectedPattern[3],
      e: expectedPattern[4],
      f: expectedPattern[5],
    });
    const strokes = calls.filter((call) => call[0] === 'stroke');
    assert.equal(strokes.length, 1);
    assert.equal(strokes[0][2], 0.6);
    assert.equal(strokes[0][3], 'overlay');
    assert.equal(renderer.stats().skippedShadings, 0);
  });
});

test('unknown raster shading ids skip cleanly', async () => {
  await withImageBitmapStub(async (created) => {
    const { canvas, calls } = createShadingCanvas();
    const vm = { shadingInfo: () => null };
    const renderer = createPsPageRenderer({ canvas, vm, dpi: 72 });
    renderer.begin();
    const state = baseState();
    await renderer.apply([
      { opcode: 35, args: [99, 1, 0, 0, 1, 0, 0, 1], state },
      { opcode: 4, args: [0, 0, 10, 10], state },
      { opcode: 6, args: [], state },
      { opcode: 34, args: [123, 1, 0, 0, 1, 0, 0, 0], state },
    ]);
    assert.equal(created.length, 0);
    assert.equal(calls.filter((call) => call[0] === 'drawImage').length, 0);
    assert.equal(renderer.stats().skippedShadings, 2);
  });
});
