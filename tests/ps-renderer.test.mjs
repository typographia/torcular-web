import assert from 'node:assert/strict';
import test from 'node:test';

import {
  baseMatrix,
  blendModeName,
  createPsPageRenderer,
  decodeTextCode,
  multiplyMatrix,
  renderPageContent,
} from '../examples/ps-renderer.js';

function createFakeCanvas(width = 100, height = 200) {
  const calls = [];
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
      calls.push(['setTransform', ...matrix]);
    },
    fillRect(...args) {
      calls.push(['fillRect', ...args, clip]);
    },
    save() {
      stack.push({ clip, transform: transform.slice() });
      calls.push(['save', clip]);
    },
    restore() {
      const saved = stack.pop();
      if (saved) {
        clip = saved.clip;
        transform = saved.transform;
      }
      calls.push(['restore', clip]);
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
    fill(rule) {
      calls.push(['fill', rule, clip, this.fillStyle, this.globalAlpha, this.globalCompositeOperation]);
    },
    stroke() {
      calls.push(['stroke', clip, this.strokeStyle, this.lineWidth, this.globalAlpha, this.globalCompositeOperation]);
    },
    clip(rule) {
      clip += 1;
      calls.push(['clip', rule, clip]);
    },
    setLineDash(dash) {
      calls.push(['setLineDash', ...dash]);
    },
    fillText(text, x, y) {
      calls.push(['fillText', text, x, y, this.font, clip, this.globalAlpha, this.globalCompositeOperation]);
    },
    strokeText(text, x, y) {
      calls.push(['strokeText', text, x, y, this.globalAlpha, this.globalCompositeOperation]);
    },
    drawImage(image, ...rest) {
      calls.push([
        'drawImage',
        image,
        ...rest,
        transform.slice(),
        clip,
        this.globalAlpha,
        this.globalCompositeOperation,
      ]);
    },
  };
  return {
    canvas: { width, height, getContext: () => ctx },
    ctx,
    calls,
    stack,
    getClip: () => clip,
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
  page: [0, 0, 0, 100, 200, 72, 100, 200, 0, 0],
  ...overrides,
});

test('save_state/restore_state restores the Canvas clip stack', async () => {
  const { canvas, ctx, calls, stack, getClip } = createFakeCanvas();
  const renderer = createPsPageRenderer({ canvas, dpi: 72 });
  const state = baseState();
  renderer.begin();
  const commands = [
    // Colour/line state bridge commands 22..33 are ignored safely.
    ...Array.from({ length: 12 }, (_, index) => ({
      opcode: 22 + index,
      args: [index],
      state,
    })),
    { opcode: 20, args: [], state },
    { opcode: 4, args: [10, 10, 50, 50], state },
    { opcode: 9, args: [], state },
    { opcode: 6, args: [], state },
    { opcode: 21, args: [], state },
    { opcode: 5, args: [], state },
    { opcode: 4, args: [0, 0, 10, 10], state },
    { opcode: 6, args: [], state },
    // Unknown future state opcode: no-op.
    { opcode: 99, args: [], state },
  ];
  await renderer.apply(commands);
  const fills = calls.filter((call) => call[0] === 'fill');
  assert.equal(fills.length, 2);
  assert.deepEqual(fills[0], ['fill', 'nonzero', 1, 'rgb(255, 0, 0)', 1, 'source-over']);
  assert.deepEqual(fills[1], ['fill', 'nonzero', 0, 'rgb(255, 0, 0)', 1, 'source-over']);
  assert.equal(getClip(), 0);
  assert.equal(stack.length, 0);
  assert.equal(renderer.stats().commands, commands.length);
  assert.equal(ctx.fillStyle, 'rgb(255, 0, 0)');
});

test('an unbalanced restore_state never pops a host Canvas save', async () => {
  const { canvas, ctx, stack } = createFakeCanvas();
  const renderer = createPsPageRenderer({ canvas, dpi: 72 });
  ctx.save();
  assert.equal(stack.length, 1);
  await renderer.apply([{ opcode: 21, args: [] }]);
  assert.equal(stack.length, 1, 'host save state is preserved');
  ctx.restore();
  assert.equal(stack.length, 0);

  // An unclosed save_state from one page is cleaned up by the next begin().
  await renderer.apply([{ opcode: 20, args: [] }]);
  assert.equal(stack.length, 1);
  renderer.begin();
  assert.equal(stack.length, 0);
});

test('imageDecoder callback receives (id, vm) and handles missing/error images', async () => {
  const { canvas, calls } = createFakeCanvas();
  const bitmap = { width: 4, height: 4, kind: 'fake-bitmap' };
  const vm = {
    imageInfo() {
      throw new Error('imageInfo should not be called when imageDecoder is supplied');
    },
  };
  const seen = [];
  const imageDecoder = async (id, vmArgument) => {
    seen.push([id, vmArgument]);
    if (id === 7) return bitmap;
    if (id === 8) return null;
    throw new Error('decode failure');
  };
  const renderer = createPsPageRenderer({ canvas, vm, dpi: 72, imageDecoder });
  const state = baseState({ fillAlpha: 0.3, blendMode: 10 });
  renderer.begin();
  await renderer.apply([
    { opcode: 13, args: [7, 1, 0, 0, 1, 0, 0, 0], state },
    { opcode: 13, args: [8, 1, 0, 0, 1, 0, 0, 0], state },
    { opcode: 13, args: [9, 1, 0, 0, 1, 0, 0, 0], state },
  ]);
  assert.deepEqual(seen, [[7, vm], [8, vm], [9, vm]]);
  const draws = calls.filter((call) => call[0] === 'drawImage');
  assert.equal(draws.length, 1);
  assert.equal(draws[0][1], bitmap);
  assert.deepEqual(draws[0].slice(2, 6), [0, 0, 1, 1]);
  assert.deepEqual(draws[0].slice(-2), [0.3, 'difference']);
  assert.equal(renderer.stats().skippedImages, 2);
});

test('renderer applies crop and page rotation to its base transform', async () => {
  const { canvas, calls } = createFakeCanvas(400, 200);
  const geometry = { view: [10, 20, 110, 220], rotate: 90, userUnit: 1 };
  const renderer = createPsPageRenderer({
    canvas,
    dpi: 144,
    width: 400,
    height: 200,
    geometry,
  });
  const expectedBase = baseMatrix({ width: 400, height: 200, dpi: 144, geometry });
  assert.deepEqual(renderer.baseMatrix(), expectedBase);
  // Crop bottom-left maps to the rotated top-left, top-right to bottom-right.
  const map = (point) => [
    expectedBase[0] * point[0] + expectedBase[2] * point[1] + expectedBase[4],
    expectedBase[1] * point[0] + expectedBase[3] * point[1] + expectedBase[5],
  ];
  assert.deepEqual(map([10, 20]), [0, 0]);
  assert.deepEqual(map([110, 220]), [400, 200]);

  const state = baseState({ ctm: [1, 0, 0, 1, 5, 7] });
  renderer.begin();
  await renderer.apply([
    { opcode: 0, args: [0, 0], state },
    { opcode: 1, args: [10, 10], state },
    { opcode: 8, args: [], state },
  ]);
  const expected = multiplyMatrix(expectedBase, [1, 0, 0, 1, 5, 7]);
  const transforms = calls.filter((call) => call[0] === 'setTransform');
  assert.ok(transforms.some((call) => call.slice(1).every((v, i) => Math.abs(v - expected[i]) < 1e-9)));
  assert.ok(calls.some((call) => call[0] === 'stroke'));
});

test('font fallback decodes WinAnsi bytes and accepts a font resolver object', async () => {
  assert.equal(decodeTextCode(0x41), 'A');
  assert.equal(decodeTextCode(0x93), '\u201C');
  assert.equal(decodeTextCode(0x80), '\u20AC');
  assert.equal(decodeTextCode(0x81), '');
  assert.equal(decodeTextCode(0x0a), '');
  const { canvas, calls } = createFakeCanvas();
  const renderer = createPsPageRenderer({
    canvas,
    dpi: 72,
    fontResolver: (id) => (id === 2 ? { family: 'Test Serif' } : null),
  });
  const state = baseState();
  renderer.begin();
  await renderer.apply([
    { opcode: 12, args: [2, 1, 0, 0, 1, 10, 20, 0x93], state },
    { opcode: 12, args: [2, 1, 0, 0, 1, 10, 20, 0x01], state },
    { opcode: 12, args: [3, 1, 0, 0, 1, 10, 20, 0x41], state },
  ]);
  const texts = calls.filter((call) => call[0] === 'fillText');
  assert.equal(texts.length, 2);
  assert.deepEqual(texts[0].slice(1, 5), ['\u201C', 0, 0, '12px Test Serif']);
  assert.equal(texts[1][4], '12px sans-serif');
});

test('renderPageContent loops through batches and applies state commands', async () => {
  const { canvas, calls } = createFakeCanvas();
  const state = baseState();
  let batch = 0;
  const vm = {
    runRenderCommands() {
      batch += 1;
      if (batch === 1) {
        return {
          outcome: 3,
          commands: [
            { opcode: 20, args: [], state },
            ...Array.from({ length: 12 }, (_, index) => ({
              opcode: 22 + index,
              args: [],
              state,
            })),
            { opcode: 4, args: [0, 0, 10, 10], state },
            { opcode: 6, args: [], state },
          ],
        };
      }
      return {
        outcome: 0,
        commands: [{ opcode: 21, args: [], state }],
      };
    },
  };
  const result = await renderPageContent(vm, canvas, { dpi: 72, chunkSize: 4 });
  assert.equal(result.outcome, 0);
  assert.equal(result.batches, 2);
  assert.equal(result.commands, 16);
  assert.equal(calls.filter((call) => call[0] === 'fill').length, 1);
});


test('blend mode numbers map to Canvas compositing with a safe fallback', () => {
  assert.equal(blendModeName(0), 'source-over');
  assert.equal(blendModeName(1), 'multiply');
  assert.equal(blendModeName(2), 'screen');
  assert.equal(blendModeName(3), 'overlay');
  assert.equal(blendModeName(4), 'darken');
  assert.equal(blendModeName(5), 'lighten');
  assert.equal(blendModeName(6), 'color-dodge');
  assert.equal(blendModeName(7), 'color-burn');
  assert.equal(blendModeName(8), 'hard-light');
  assert.equal(blendModeName(9), 'soft-light');
  assert.equal(blendModeName(10), 'difference');
  assert.equal(blendModeName(11), 'exclusion');
  assert.equal(blendModeName(12), 'hue');
  assert.equal(blendModeName(13), 'saturation');
  assert.equal(blendModeName(14), 'color');
  assert.equal(blendModeName(15), 'luminosity');
  assert.equal(blendModeName(16), 'source-over');
  assert.equal(blendModeName(-1), 'source-over');
  assert.equal(blendModeName(1.5), 'source-over');
  assert.equal(blendModeName(undefined), 'source-over');
});

test('fill and stroke use their own alpha and the command blend mode', async () => {
  const { canvas, calls } = createFakeCanvas();
  const renderer = createPsPageRenderer({ canvas, dpi: 72 });
  const state = baseState({ fillAlpha: 0.4, strokeAlpha: 0.6, blendMode: 1 });
  renderer.begin();
  await renderer.apply([
    { opcode: 0, args: [0, 0], state },
    { opcode: 1, args: [10, 10], state },
    { opcode: 6, args: [], state },
    { opcode: 0, args: [0, 0], state },
    { opcode: 1, args: [10, 0], state },
    { opcode: 8, args: [], state },
  ]);
  const fill = calls.find((call) => call[0] === 'fill');
  const stroke = calls.find((call) => call[0] === 'stroke');
  assert.deepEqual(fill.slice(-2), [0.4, 'multiply']);
  assert.deepEqual(stroke.slice(-2), [0.6, 'multiply']);
});

test('text render modes 0..7 paint with the matching fill/stroke alpha and clip', async () => {
  const expectedFill = [1, 0, 1, 0, 1, 0, 1, 0];
  const expectedStroke = [0, 1, 1, 0, 0, 1, 1, 0];
  const expectedClip = [0, 0, 0, 0, 1, 1, 1, 1];
  for (let mode = 0; mode <= 7; mode += 1) {
    const { canvas, calls } = createFakeCanvas();
    const renderer = createPsPageRenderer({ canvas, dpi: 72 });
    const state = baseState({
      text: [1, 24, mode, 0, 0, 100, 0],
      fillAlpha: 0.25,
      strokeAlpha: 0.75,
      blendMode: 6,
    });
    renderer.begin();
    await renderer.apply([
      { opcode: 10, args: [], state },
      { opcode: 12, args: [1, 1, 0, 0, 1, 10, 20, 0x41], state },
      { opcode: 11, args: [], state },
    ]);
    const fills = calls.filter((call) => call[0] === 'fillText');
    const strokes = calls.filter((call) => call[0] === 'strokeText');
    const clips = calls.filter((call) => call[0] === 'clip');
    assert.equal(fills.length, expectedFill[mode], `mode ${mode} fill count`);
    assert.equal(strokes.length, expectedStroke[mode], `mode ${mode} stroke count`);
    assert.equal(clips.length, expectedClip[mode], `mode ${mode} clip count`);
    for (const fill of fills) {
      assert.deepEqual(fill.slice(-2), [0.25, 'color-dodge']);
    }
    for (const stroke of strokes) {
      assert.deepEqual(stroke.slice(-2), [0.75, 'color-dodge']);
    }
    if (clips.length) {
      assert.equal(clips[0][1], 'nonzero');
    }
  }
});

test('text clip modes apply one union path at EndText for multiple glyphs', async () => {
  const { canvas, calls } = createFakeCanvas();
  const renderer = createPsPageRenderer({ canvas, dpi: 72 });
  const state = baseState({ text: [1, 18, 7, 0, 0, 100, 0] });
  renderer.begin();
  await renderer.apply([
    { opcode: 10, args: [], state },
    { opcode: 12, args: [1, 1, 0, 0, 1, 10, 20, 0x41], state },
    { opcode: 12, args: [1, 1, 0, 0, 1, 30, 20, 0x42], state },
    { opcode: 11, args: [], state },
  ]);
  const clips = calls.filter((call) => call[0] === 'clip');
  const rects = calls.filter((call) => call[0] === 'rect');
  assert.equal(clips.length, 1);
  assert.equal(rects.length, 2);
  assert.equal(calls.filter((call) => call[0] === 'fillText').length, 0);
  assert.equal(calls.filter((call) => call[0] === 'strokeText').length, 0);
});
