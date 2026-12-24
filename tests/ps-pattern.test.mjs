import assert from 'node:assert/strict';
import test from 'node:test';

import {
  baseMatrix,
  createPsPageRenderer,
  multiplyMatrix,
} from '../examples/ps-renderer.js';

function createFakeTarget(width = 100, height = 100, log = []) {
  const stack = [];
  let clip = 0;
  let transform = [1, 0, 0, 1, 0, 0];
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
      log.push({ call: 'setTransform', matrix: matrix.slice() });
    },
    save() {
      stack.push({
        clip,
        transform: transform.slice(),
        fillStyle: ctx.fillStyle,
        strokeStyle: ctx.strokeStyle,
        globalAlpha: ctx.globalAlpha,
        globalCompositeOperation: ctx.globalCompositeOperation,
      });
      log.push({ call: 'save' });
    },
    restore() {
      const saved = stack.pop();
      if (saved) {
        clip = saved.clip;
        transform = saved.transform;
        ctx.fillStyle = saved.fillStyle;
        ctx.strokeStyle = saved.strokeStyle;
        ctx.globalAlpha = saved.globalAlpha;
        ctx.globalCompositeOperation = saved.globalCompositeOperation;
      }
      log.push({ call: 'restore' });
    },
    clearRect() {},
    beginPath() {
      log.push({ call: 'beginPath' });
    },
    moveTo(...args) {
      log.push({ call: 'moveTo', args });
    },
    lineTo(...args) {
      log.push({ call: 'lineTo', args });
    },
    bezierCurveTo(...args) {
      log.push({ call: 'bezierCurveTo', args });
    },
    closePath() {
      log.push({ call: 'closePath' });
    },
    rect(...args) {
      log.push({ call: 'rect', args });
    },
    clip(rule) {
      clip += 1;
      log.push({ call: 'clip', rule, clip });
    },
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
    fillRect(...args) {
      log.push({ call: 'fillRect', args });
    },
    setLineDash(dash) {
      log.push({ call: 'setLineDash', dash: dash.slice() });
    },
    fillText(...args) {
      log.push({ call: 'fillText', args, fillStyle: ctx.fillStyle });
    },
    strokeText(...args) {
      log.push({ call: 'strokeText', args, strokeStyle: ctx.strokeStyle });
    },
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
    createPattern(image, repeat) {
      const pattern = {
        image,
        repeat,
        matrix: null,
        setTransform(matrix) {
          this.matrix = matrix;
        },
      };
      log.push({ call: 'createPattern', image, repeat, pattern });
      return pattern;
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
    getTransform: () => transform.slice(),
  };
}

function createTileFactory() {
  const surfaces = [];
  const createTileCanvas = (width, height) => {
    const log = [];
    const target = createFakeTarget(width, height, log);
    const surface = {
      width,
      height,
      log,
      ctx: target.ctx,
      getContext: () => target.ctx,
    };
    surfaces.push(surface);
    return surface;
  };
  return { createTileCanvas, surfaces };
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

const tileStyle = (fill = [0, 0, 1, 3, 0, 0, 0, 0]) => ({
  ctm: [1, 0, 0, 1, 0, 0],
  fill,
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

const coloredPatternSpec = (overrides = {}) => ({
  id: 7,
  matrix: [1, 0, 0, 1, 0, 0],
  bbox: [0, 0, 10, 10],
  xStep: 10,
  yStep: 10,
  colored: true,
  commands: [
    {
      opcode: 4,
      args: [0, 0, 10, 10, 0, 0, 0, 0],
      state: null,
    },
    {
      opcode: 6,
      args: [0, 0, 0, 0, 0, 0, 0, 0],
      state: tileStyle(),
    },
  ],
  ...overrides,
});

test('colored tiling pattern fills the clipped path with cached replicated tile draws', async () => {
  const log = [];
  const { canvas } = createFakeTarget(100, 100, log);
  const { createTileCanvas, surfaces } = createTileFactory();
  let infoCalls = 0;
  const vm = {
    patternInfo(id) {
      infoCalls += 1;
      return id === 7 ? coloredPatternSpec() : null;
    },
  };
  const renderer = createPsPageRenderer({
    canvas,
    vm,
    dpi: 72,
    createTileCanvas,
  });
  const state = baseState({
    fill: [0.2, 0.4, 0.6, 3, 0, 0, 0, 0],
    fillAlpha: 0.5,
    blendMode: 1,
  });
  renderer.begin();
  const commands = [
    { opcode: 38, args: [7, 1, 0, 0, 1, 0, 0, 1], state },
    { opcode: 4, args: [0, 0, 10, 10], state },
    { opcode: 6, args: [], state },
    { opcode: 4, args: [0, 0, 10, 10], state },
    { opcode: 6, args: [], state },
  ];
  await renderer.apply(commands);
  assert.equal(infoCalls, 1, 'patternInfo is cached');
  assert.equal(surfaces.length, 1, 'tile surface is cached across fills');
  assert.equal(surfaces[0].width, 10);
  assert.equal(surfaces[0].height, 10);
  // The tile cell commands were replayed with a fill into the tile surface.
  assert.ok(surfaces[0].log.some((entry) => entry.call === 'fill'));

  const fills = log.filter((entry) => entry.call === 'fill');
  assert.equal(fills.length, 0, 'pattern fill does not paint a solid fill');
  const clips = log.filter((entry) => entry.call === 'clip');
  assert.equal(clips.length, 2);
  assert.equal(clips[0].rule, 'nonzero');
  const draws = log.filter((entry) => entry.call === 'drawImage');
  assert.ok(draws.length > 0);
  assert.equal(draws.length % 2, 0, 'two fills draw the same tile grid');
  assert.equal(draws[0].image, surfaces[0]);
  assert.equal(draws[0].alpha, 0.5);
  assert.equal(draws[0].composite, 'multiply');
  assert.deepEqual(draws[0].args, [0, 0, 1, 1]);

  const base = baseMatrix({ width: 100, height: 100, dpi: 72 });
  const patternToCanvas = multiplyMatrix(base, [1, 0, 0, 1, 0, 0]);
  const expectedOrigin = multiplyMatrix(
    patternToCanvas,
    multiplyMatrix([1, 0, 0, 1, 0, 0], [10, 0, 0, -10, 0, 10]),
  );
  const hasOrigin = draws.some((draw) =>
    draw.transform.every((value, index) => Math.abs(value - expectedOrigin[index]) < 1e-9),
  );
  assert.ok(hasOrigin, 'tile at the pattern grid origin uses bbox transform');
  // The grid step shifts a neighbouring tile by exactly XStep/YStep in pattern space.
  const expectedShifted = multiplyMatrix(
    patternToCanvas,
    multiplyMatrix([1, 0, 0, 1, 10, 0], [10, 0, 0, -10, 0, 10]),
  );
  const hasShifted = draws.some((draw) =>
    draw.transform.every((value, index) => Math.abs(value - expectedShifted[index]) < 1e-9),
  );
  assert.ok(hasShifted, 'neighbouring tile honours XStep');
  assert.equal(renderer.stats().skippedPatterns, 0);
});

test('uncolored tiling pattern uses the current tint and caches per tint', async () => {
  const log = [];
  const { canvas } = createFakeTarget(100, 100, log);
  const { createTileCanvas, surfaces } = createTileFactory();
  const vm = {
    patternInfo(id) {
      return id === 8
        ? coloredPatternSpec({ id: 8, colored: false })
        : null;
    },
  };
  const renderer = createPsPageRenderer({
    canvas,
    vm,
    dpi: 72,
    createTileCanvas,
  });
  const red = baseState({ fill: [1, 0, 0, 3, 0, 0, 0, 0] });
  const green = baseState({ fill: [0, 1, 0, 3, 0, 0, 0, 0] });
  renderer.begin();
  await renderer.apply([
    { opcode: 38, args: [8, 1, 0, 0, 1, 0, 0, 1], state: red },
    { opcode: 4, args: [0, 0, 10, 10], state: red },
    { opcode: 6, args: [], state: red },
    { opcode: 4, args: [0, 0, 10, 10], state: red },
    { opcode: 6, args: [], state: red },
    { opcode: 38, args: [8, 1, 0, 0, 1, 0, 0, 1], state: green },
    { opcode: 4, args: [0, 0, 10, 10], state: green },
    { opcode: 6, args: [], state: green },
  ]);
  assert.equal(surfaces.length, 2, 'uncolored tile cached per tint colour');
  const tileFills = surfaces.map((surface) =>
    surface.log.find((entry) => entry.call === 'fill'),
  );
  assert.equal(tileFills[0].fillStyle, 'rgb(255, 0, 0)');
  assert.equal(tileFills[1].fillStyle, 'rgb(0, 255, 0)');
  const draws = log.filter((entry) => entry.call === 'drawImage');
  assert.ok(draws.length > 0);
  assert.equal(renderer.stats().skippedPatterns, 0);
});

test('tiling pattern stroke paints through a repeating CanvasPattern transform', async () => {
  const log = [];
  const { canvas } = createFakeTarget(100, 100, log);
  const { createTileCanvas, surfaces } = createTileFactory();
  const vm = {
    patternInfo(id) {
      return id === 9 ? coloredPatternSpec({ id: 9 }) : null;
    },
  };
  const renderer = createPsPageRenderer({
    canvas,
    vm,
    dpi: 72,
    createTileCanvas,
  });
  const state = baseState({
    ctm: [2, 0, 0, 2, 0, 0],
    strokeAlpha: 0.6,
    blendMode: 2,
    lineWidth: 4,
  });
  renderer.begin();
  await renderer.apply([
    { opcode: 39, args: [9, 1, 0, 0, 1, 5, 6, 1], state },
    { opcode: 0, args: [0, 0], state },
    { opcode: 1, args: [10, 10], state },
    { opcode: 8, args: [], state },
  ]);
  assert.equal(surfaces.length, 1);
  const patterns = log.filter((entry) => entry.call === 'createPattern');
  assert.equal(patterns.length, 1);
  assert.equal(patterns[0].repeat, 'repeat');
  assert.equal(patterns[0].image, surfaces[0]);
  const stateCtmInverse = [0.5, 0, 0, 0.5, 0, 0];
  const toUser = multiplyMatrix(stateCtmInverse, [1, 0, 0, 1, 5, 6]);
  const expected = multiplyMatrix(toUser, [1, 0, 0, -1, 0, 10]);
  assert.deepEqual(patterns[0].pattern.matrix, {
    a: expected[0],
    b: expected[1],
    c: expected[2],
    d: expected[3],
    e: expected[4],
    f: expected[5],
  });
  const strokes = log.filter((entry) => entry.call === 'stroke');
  assert.equal(strokes.length, 1);
  assert.equal(strokes[0].strokeStyle, patterns[0].pattern);
  assert.equal(strokes[0].alpha, 0.6);
  assert.equal(strokes[0].composite, 'screen');
});

test('unsupported or malformed patterns skip cleanly and later fills still paint', async () => {
  const log = [];
  const { canvas } = createFakeTarget(100, 100, log);
  const { createTileCanvas, surfaces } = createTileFactory();
  let calls = 0;
  const vm = {
    patternInfo(id) {
      calls += 1;
      if (id === 10) return { ...coloredPatternSpec({ id: 10 }), xStep: 0 };
      if (id === 11) throw new Error('bad pattern info');
      return null;
    },
  };
  const renderer = createPsPageRenderer({
    canvas,
    vm,
    dpi: 72,
    createTileCanvas,
  });
  const state = baseState();
  renderer.begin();
  await renderer.apply([
    { opcode: 38, args: [10, 1, 0, 0, 1, 0, 0, 1], state },
    { opcode: 4, args: [0, 0, 10, 10], state },
    { opcode: 6, args: [], state },
    { opcode: 38, args: [11, 1, 0, 0, 1, 0, 0, 1], state },
    { opcode: 4, args: [0, 0, 10, 10], state },
    { opcode: 6, args: [], state },
    { opcode: 38, args: [99, 1, 0, 0, 1, 0, 0, 1], state },
    { opcode: 4, args: [0, 0, 10, 10], state },
    { opcode: 6, args: [], state },
    { opcode: 24, args: [], state },
    { opcode: 4, args: [0, 0, 10, 10], state },
    { opcode: 6, args: [], state },
  ]);
  assert.equal(calls, 3);
  assert.equal(surfaces.length, 0);
  assert.equal(log.filter((entry) => entry.call === 'drawImage').length, 0);
  const fills = log.filter((entry) => entry.call === 'fill');
  assert.equal(fills.length, 1, 'the solid fill after a skipped pattern still paints');
  assert.equal(fills[0].fillStyle, 'rgb(255, 0, 0)');
  assert.equal(renderer.stats().skippedPatterns, 3);
});

test('save/restore and solid colour selection manage pattern state without corruption', async () => {
  const log = [];
  const { canvas } = createFakeTarget(100, 100, log);
  const { createTileCanvas, surfaces } = createTileFactory();
  const vm = { patternInfo: (id) => (id === 7 ? coloredPatternSpec() : null) };
  const renderer = createPsPageRenderer({
    canvas,
    vm,
    dpi: 72,
    createTileCanvas,
  });
  const state = baseState();
  renderer.begin();
  await renderer.apply([
    { opcode: 38, args: [7, 1, 0, 0, 1, 0, 0, 1], state },
    { opcode: 20, args: [], state },
    { opcode: 24, args: [], state },
    { opcode: 4, args: [0, 0, 10, 10], state },
    { opcode: 6, args: [], state },
    { opcode: 21, args: [], state },
    { opcode: 4, args: [0, 0, 10, 10], state },
    { opcode: 6, args: [], state },
  ]);
  assert.equal(surfaces.length, 1);
  assert.ok(log.some((entry) => entry.call === 'drawImage'));
  const fills = log.filter((entry) => entry.call === 'fill');
  assert.equal(fills.length, 1, 'restored pattern paints tiles, not a solid fill');
  assert.equal(fills[0].fillStyle, 'rgb(255, 0, 0)');
});

test('pattern matrix composition honours anchored command matrix and spec matrix fallback', async () => {
  {
    const log = [];
    const { canvas } = createFakeTarget(200, 200, log);
    const { createTileCanvas, surfaces } = createTileFactory();
    const spec = coloredPatternSpec({ matrix: [9, 9, 9, 9, 9, 9], matrixIncluded: true });
    const renderer = createPsPageRenderer({
      canvas,
      vm: { patternInfo: (id) => (id === 7 ? spec : null) },
      dpi: 72,
      width: 200,
      height: 200,
      createTileCanvas,
    });
    const state = baseState();
    renderer.begin();
    const combined = [2, 0, 0, 2, 5, 6];
    await renderer.apply([
      { opcode: 38, args: [7, ...combined, 1], state },
      { opcode: 4, args: [5, 6, 20, 20], state },
      { opcode: 6, args: [], state },
    ]);
    assert.equal(surfaces.length, 1);
    assert.equal(surfaces[0].width, 20, 'device bbox follows the anchored pattern matrix');
    assert.equal(surfaces[0].height, 20);
    const base = baseMatrix({ width: 200, height: 200, dpi: 72 });
    const patternToCanvas = multiplyMatrix(base, combined);
    const expected = multiplyMatrix(
      patternToCanvas,
      multiplyMatrix([1, 0, 0, 1, 0, 0], [10, 0, 0, -10, 0, 10]),
    );
    const draws = log.filter((entry) => entry.call === 'drawImage');
    assert.ok(
      draws.some((draw) =>
        draw.transform.every((value, index) => Math.abs(value - expected[index]) < 1e-9),
      ),
    );
  }
  {
    const log = [];
    const { canvas } = createFakeTarget(200, 200, log);
    const { createTileCanvas, surfaces } = createTileFactory();
    const spec = coloredPatternSpec({ matrix: [2, 0, 0, 2, 5, 6] });
    const renderer = createPsPageRenderer({
      canvas,
      vm: { patternInfo: (id) => (id === 7 ? spec : null) },
      dpi: 72,
      width: 200,
      height: 200,
      createTileCanvas,
    });
    const state = baseState();
    renderer.begin();
    await renderer.apply([
      { opcode: 38, args: [7, 1, 0, 0, 1, 0, 0, 1], state },
      { opcode: 4, args: [5, 6, 20, 20], state },
      { opcode: 6, args: [], state },
    ]);
    assert.equal(surfaces.length, 1);
    assert.equal(surfaces[0].width, 20, 'spec matrix applies when not already included');
    const base = baseMatrix({ width: 200, height: 200, dpi: 72 });
    const patternToCanvas = multiplyMatrix(base, [2, 0, 0, 2, 5, 6]);
    const expected = multiplyMatrix(
      patternToCanvas,
      multiplyMatrix([1, 0, 0, 1, 0, 0], [10, 0, 0, -10, 0, 10]),
    );
    const draws = log.filter((entry) => entry.call === 'drawImage');
    assert.ok(
      draws.some((draw) =>
        draw.transform.every((value, index) => Math.abs(value - expected[index]) < 1e-9),
      ),
    );
  }
});

test('tiling pattern cells replay combined fill and stroke commands', async () => {
  const log = [];
  const { canvas } = createFakeTarget(100, 100, log);
  const { createTileCanvas, surfaces } = createTileFactory();
  const spec = coloredPatternSpec({
    commands: [
      { opcode: 4, args: [0, 0, 10, 10, 0, 0, 0, 0], state: null },
      { opcode: 42, args: [0, 0, 0, 0, 0, 0, 0, 0], state: tileStyle() },
    ],
  });
  const renderer = createPsPageRenderer({
    canvas,
    vm: { patternInfo: (id) => (id === 7 ? spec : null) },
    dpi: 72,
    createTileCanvas,
  });
  const state = baseState();
  renderer.begin();
  await renderer.apply([
    { opcode: 38, args: [7, 1, 0, 0, 1, 0, 0, 1], state },
    { opcode: 4, args: [0, 0, 10, 10], state },
    { opcode: 6, args: [], state },
  ]);
  const paints = surfaces[0].log.filter(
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


test('tiling pattern cells paint shaded fills', async () => {
  const log = [];
  const { canvas } = createFakeTarget(100, 100, log);
  const { createTileCanvas, surfaces } = createTileFactory();
  const shading = {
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
  const spec = coloredPatternSpec({
    commands: [
      { opcode: 35, args: [5, 1, 0, 0, 1, 0, 0, 1], state: null },
      { opcode: 4, args: [0, 0, 10, 10, 0, 0, 0, 0], state: null },
      { opcode: 6, args: [0, 0, 0, 0, 0, 0, 0, 0], state: tileStyle() },
    ],
  });
  const renderer = createPsPageRenderer({
    canvas,
    vm: {
      patternInfo: (id) => (id === 7 ? spec : null),
      shadingInfo: (id) => (id === 5 ? shading : null),
    },
    dpi: 72,
    createTileCanvas,
  });
  const state = baseState();
  renderer.begin();
  await renderer.apply([
    { opcode: 38, args: [7, 1, 0, 0, 1, 0, 0, 1], state },
    { opcode: 4, args: [0, 0, 10, 10], state },
    { opcode: 6, args: [], state },
  ]);
  const gradient = surfaces[0].log.find((entry) => entry.call === 'createLinearGradient');
  assert.ok(gradient, 'tile cell shaded fill creates a gradient');
  assert.deepEqual(gradient.args, [0, 0, 100, 0]);
  const fills = surfaces[0].log.filter((entry) => entry.call === 'fill');
  assert.ok(fills.length >= 1);
  assert.equal(fills[0].fillStyle, gradient.gradient);
  assert.equal(renderer.stats().skippedShadings, 0);
});

test('tiling pattern cells apply text clipping modes to following marks', async () => {
  const log = [];
  const { canvas } = createFakeTarget(100, 100, log);
  const { createTileCanvas, surfaces } = createTileFactory();
  const clipStyle = {
    ...tileStyle(),
    text: [1, 12, 7, 0, 0, 100, 0, 1, 0, 0, 1, 0, 0],
  };
  const spec = coloredPatternSpec({
    commands: [
      { opcode: 12, args: [1, 1, 0, 0, 1, 0, 0, 0x41], state: clipStyle },
      { opcode: 4, args: [0, 0, 10, 10, 0, 0, 0, 0], state: null },
      { opcode: 6, args: [0, 0, 0, 0, 0, 0, 0, 0], state: tileStyle() },
    ],
  });
  const renderer = createPsPageRenderer({
    canvas,
    vm: { patternInfo: (id) => (id === 7 ? spec : null) },
    dpi: 72,
    createTileCanvas,
  });
  const state = baseState();
  renderer.begin();
  await renderer.apply([
    { opcode: 38, args: [7, 1, 0, 0, 1, 0, 0, 1], state },
    { opcode: 4, args: [0, 0, 10, 10], state },
    { opcode: 6, args: [], state },
  ]);
  const entries = surfaces[0].log;
  const clipIndex = entries.findIndex((entry) => entry.call === 'clip');
  const fillIndex = entries.findIndex((entry) => entry.call === 'fill');
  assert.ok(clipIndex >= 0, 'text clip mode applies a clip path');
  assert.ok(clipIndex < fillIndex, 'clip is applied before the following fill');
  assert.ok(
    entries.slice(0, clipIndex).some((entry) => entry.call === 'restore'),
    'clip persists after the glyph save/restore',
  );
});

test('tiling pattern cells can select a nested tiling pattern', async () => {
  const log = [];
  const { canvas } = createFakeTarget(100, 100, log);
  const { createTileCanvas, surfaces } = createTileFactory();
  const inner = {
    id: 8,
    matrix: [1, 0, 0, 1, 0, 0],
    bbox: [0, 0, 5, 5],
    xStep: 5,
    yStep: 5,
    colored: true,
    commands: [
      { opcode: 4, args: [0, 0, 5, 5, 0, 0, 0, 0], state: null },
      { opcode: 6, args: [0, 0, 0, 0, 0, 0, 0, 0], state: tileStyle() },
    ],
  };
  const outer = {
    id: 7,
    matrix: [1, 0, 0, 1, 0, 0],
    bbox: [0, 0, 10, 10],
    xStep: 10,
    yStep: 10,
    colored: true,
    commands: [
      { opcode: 38, args: [8, 1, 0, 0, 1, 0, 0, 1], state: null },
      { opcode: 4, args: [0, 0, 10, 10, 0, 0, 0, 0], state: null },
      { opcode: 6, args: [0, 0, 0, 0, 0, 0, 0, 0], state: tileStyle() },
    ],
  };
  const renderer = createPsPageRenderer({
    canvas,
    vm: {
      patternInfo: (id) => (id === 7 ? outer : id === 8 ? inner : null),
    },
    dpi: 72,
    createTileCanvas,
  });
  const state = baseState();
  renderer.begin();
  await renderer.apply([
    { opcode: 38, args: [7, 1, 0, 0, 1, 0, 0, 1], state },
    { opcode: 4, args: [0, 0, 10, 10], state },
    { opcode: 6, args: [], state },
  ]);
  assert.ok(surfaces.length >= 2, 'nested and outer tile surfaces are allocated');
  const nestedDraw = surfaces.some((surface) =>
    surface.log.some(
      (entry) => entry.call === 'drawImage' && entry.image && entry.image !== surface,
    ),
  );
  assert.ok(nestedDraw, 'nested tile surface is drawn into the outer tile cell');
  assert.equal(renderer.stats().skippedPatterns, 0);
});

test('tiling pattern cells apply soft masks to their marks', async () => {
  const log = [];
  const { canvas } = createFakeTarget(100, 100, log);
  const { createTileCanvas, surfaces } = createTileFactory();
  const maskSpec = {
    id: 20,
    bbox: [0, 0, 10, 10],
    luminosity: false,
    backdrop: null,
    transfer: null,
    commands: [
      { opcode: 4, args: [0, 0, 10, 10, 0, 0, 0, 0], state: null },
      { opcode: 6, args: [0, 0, 0, 0, 0, 0, 0, 0], state: tileStyle() },
    ],
  };
  const spec = coloredPatternSpec({
    commands: [
      { opcode: 40, args: [20, 0, 0, 0, 0, 0, 0, 0], state: null },
      { opcode: 4, args: [0, 0, 10, 10, 0, 0, 0, 0], state: null },
      { opcode: 6, args: [0, 0, 0, 0, 0, 0, 0, 0], state: tileStyle() },
      { opcode: 41, args: [], state: null },
    ],
  });
  const renderer = createPsPageRenderer({
    canvas,
    vm: {
      patternInfo: (id) => (id === 7 ? spec : null),
      softMaskInfo: (id) => (id === 20 ? maskSpec : null),
    },
    dpi: 72,
    createTileCanvas,
  });
  const state = baseState();
  renderer.begin();
  await renderer.apply([
    { opcode: 38, args: [7, 1, 0, 0, 1, 0, 0, 1], state },
    { opcode: 4, args: [0, 0, 10, 10], state },
    { opcode: 6, args: [], state },
  ]);
  assert.ok(surfaces.length >= 3, 'tile, mask and layer surfaces are allocated');
  assert.ok(
    surfaces.some((surface) =>
      surface.log.some(
        (entry) =>
          entry.call === 'drawImage' &&
          entry.composite === 'destination-in' &&
          entry.image,
      ),
    ),
    'tile mark layer is masked with the cell soft mask',
  );
  assert.equal(renderer.stats().skippedSoftMasks, 0);
});
