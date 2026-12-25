import assert from 'node:assert/strict';
import test from 'node:test';

import {
  applyAlphaMaskToRgba,
  baseMatrix,
  createPsPageRenderer,
  multiplyMatrix,
  scaleMatrix,
  translateMatrix,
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
    },
    fillRect() {},
    save() {
      stack.push({ clip, transform: transform.slice() });
    },
    restore() {
      const saved = stack.pop();
      if (saved) {
        clip = saved.clip;
        transform = saved.transform;
      }
    },
    beginPath() {},
    moveTo() {},
    lineTo() {},
    bezierCurveTo() {},
    closePath() {},
    rect() {},
    clip() {
      clip += 1;
      calls.push(['clip', clip]);
    },
    fill() {},
    stroke() {},
    setLineDash() {},
    fillText() {},
    strokeText() {},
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
  return { canvas: { width, height, getContext: () => ctx }, calls };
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
  ...overrides,
});

async function withImageGlobals(run) {
  const previousImageData = globalThis.ImageData;
  const previousCreateImageBitmap = globalThis.createImageBitmap;
  globalThis.ImageData = class ImageData {
    constructor(data, width, height) {
      this.data = data;
      this.width = width;
      this.height = height;
    }
  };
  globalThis.createImageBitmap = async (image) => ({
    width: image.width,
    height: image.height,
    data: new Uint8ClampedArray(image.data),
  });
  try {
    return await run();
  } finally {
    if (previousImageData === undefined) delete globalThis.ImageData;
    else globalThis.ImageData = previousImageData;
    if (previousCreateImageBitmap === undefined) {
      delete globalThis.createImageBitmap;
    } else {
      globalThis.createImageBitmap = previousCreateImageBitmap;
    }
  }
}

test('ImageMask stencils tint with the fill colour and preserve CTM/clip/blend', async () => {
  await withImageGlobals(async () => {
    const { canvas, calls } = createFakeCanvas();
    let infoCalls = 0;
    const vm = {
      imageInfo(id) {
        infoCalls += 1;
        return id === 5
          ? {
              id,
              width: 2,
              height: 1,
              components: 1,
              filter: 5,
              filterName: 'mask',
              imageMask: true,
              data: new Uint8Array([255, 128]),
            }
          : null;
      },
    };
    const renderer = createPsPageRenderer({ canvas, vm, dpi: 72 });
    const state = baseState({
      ctm: [2, 0, 0, 3, 10, 20],
      fill: [0.25, 0.5, 0.75, 3, 0, 0, 0, 0],
      fillAlpha: 0.25,
      blendMode: 10,
    });
    renderer.begin();
    await renderer.apply([
      { opcode: 4, args: [0, 0, 10, 10], state },
      { opcode: 9, args: [], state },
      { opcode: 13, args: [5, 2, 0, 0, 3, 10, 20, 0], state },
    ]);
    assert.equal(infoCalls, 1);
    const draws = calls.filter((call) => call[0] === 'drawImage');
    assert.equal(draws.length, 1);
    const bitmap = draws[0][1];
    assert.equal(bitmap.width, 2);
    assert.equal(bitmap.height, 1);
    assert.deepEqual(Array.from(bitmap.data), [64, 128, 191, 255, 64, 128, 191, 128]);
    assert.deepEqual(draws[0].slice(2, 6), [0, 0, 1, 1]);
    const expectedTransform = multiplyMatrix(
      multiplyMatrix(
        multiplyMatrix(baseMatrix({ width: 100, height: 200, dpi: 72 }), state.ctm),
        translateMatrix(0, 1),
      ),
      scaleMatrix(1, -1),
    );
    assert.deepEqual(draws[0][6], expectedTransform);
    assert.equal(draws[0][7], 1, 'clip state survives save/restore');
    assert.equal(draws[0][8], 0.25);
    assert.equal(draws[0][9], 'difference');
    assert.equal(renderer.stats().skippedImages, 0);
  });
});

test('mask tinting caches per fill colour and detects imageMask metadata', async () => {
  await withImageGlobals(async () => {
    const { canvas, calls } = createFakeCanvas();
    let infoCalls = 0;
    const vm = {
      imageInfo(id) {
        infoCalls += 1;
        return {
          id,
          width: 2,
          height: 1,
          components: 1,
          filter: 0,
          imageMask: true,
          data: new Uint8Array([255, 128]),
        };
      },
    };
    const renderer = createPsPageRenderer({ canvas, vm, dpi: 72 });
    const red = baseState({ fill: [1, 0, 0, 3, 0, 0, 0, 0] });
    const blue = baseState({ fill: [0, 0, 1, 3, 0, 0, 0, 0] });
    renderer.begin();
    await renderer.apply([
      { opcode: 13, args: [5, 1, 0, 0, 1, 0, 0, 0], state: red },
      { opcode: 13, args: [5, 1, 0, 0, 1, 0, 0, 0], state: red },
      { opcode: 13, args: [5, 1, 0, 0, 1, 0, 0, 0], state: blue },
    ]);
    assert.equal(infoCalls, 1, 'imageInfo is cached per image id');
    const draws = calls.filter((call) => call[0] === 'drawImage');
    assert.equal(draws.length, 3);
    assert.deepEqual(Array.from(draws[0][1].data.slice(0, 4)), [255, 0, 0, 255]);
    assert.strictEqual(draws[1][1], draws[0][1], 'same fill reuses the tinted bitmap');
    assert.deepEqual(Array.from(draws[2][1].data.slice(0, 4)), [0, 0, 255, 255]);
    assert.notStrictEqual(draws[2][1], draws[0][1]);
  });
});

test('imageDecoder still takes precedence over built-in mask tinting', async () => {
  const { canvas, calls } = createFakeCanvas();
  const bitmap = { width: 1, height: 1, kind: 'decoded-mask' };
  let imageInfoCalls = 0;
  const vm = {
    imageInfo() {
      imageInfoCalls += 1;
      return null;
    },
  };
  const renderer = createPsPageRenderer({
    canvas,
    vm,
    dpi: 72,
    imageDecoder: async () => bitmap,
  });
  renderer.begin();
  await renderer.apply([
    { opcode: 13, args: [5, 1, 0, 0, 1, 0, 0, 0], state: baseState() },
  ]);
  assert.equal(imageInfoCalls, 0);
  const draws = calls.filter((call) => call[0] === 'drawImage');
  assert.equal(draws.length, 1);
  assert.equal(draws[0][1], bitmap);
});

test('applyAlphaMaskToRgba applies coverage, matte and colour-key ranges', () => {
  const rgba = new Uint8ClampedArray([100, 110, 120, 255, 40, 50, 60, 255]);
  applyAlphaMaskToRgba(rgba, 2, 1, {
    kind: 'coverage',
    width: 2,
    height: 1,
    data: new Uint8Array([255, 128]),
    matte: null,
  });
  assert.equal(rgba[0], 100);
  assert.equal(rgba[1], 110);
  assert.equal(rgba[2], 120);
  assert.equal(rgba[3], 255);
  assert.equal(rgba[4], 40);
  assert.equal(rgba[5], 50);
  assert.equal(rgba[6], 60);
  assert.equal(rgba[7], 128);

  const matted = new Uint8ClampedArray([100, 110, 120, 255]);
  applyAlphaMaskToRgba(matted, 1, 1, {
    kind: 'coverage',
    width: 1,
    height: 1,
    data: new Uint8Array([128]),
    matte: [10, 20, 30],
  });
  assert.deepEqual(
    Array.from(matted),
    [
      Math.round(((100 - 10) * 255) / 128 + 10),
      Math.round(((110 - 20) * 255) / 128 + 20),
      Math.round(((120 - 30) * 255) / 128 + 30),
      128,
    ],
  );

  const keyed = new Uint8ClampedArray([
    5, 100, 80, 255, 200, 100, 80, 255, 5, 100, 100, 255,
  ]);
  applyAlphaMaskToRgba(keyed, 3, 1, {
    kind: 'ranges',
    bits: 8,
    components: 3,
    ranges: [0, 50, 0, 200, 0, 90],
    matte: null,
  });
  assert.equal(keyed[3], 0, 'sample inside the colour-key range is masked out');
  assert.equal(keyed[7], 255, 'sample outside the range stays opaque');
  assert.equal(keyed[11], 255);
});

test('codec alpha coverage masks the decoded raw bitmap', async () => {
  await withImageGlobals(async () => {
    const { canvas, calls } = createFakeCanvas();
    const vm = {
      imageInfo(id) {
        return {
          id,
          width: 2,
          height: 1,
          components: 3,
          filter: 0,
          data: new Uint8Array([10, 20, 30, 40, 50, 60]),
          alphaMask: {
            kind: 'coverage',
            width: 2,
            height: 1,
            data: new Uint8Array([255, 128]),
            matte: null,
          },
        };
      },
    };
    const renderer = createPsPageRenderer({ canvas, vm, dpi: 72 });
    renderer.begin();
    await renderer.apply([
      { opcode: 13, args: [1, 1, 0, 0, 1, 0, 0, 0], state: baseState() },
    ]);
    const draws = calls.filter((call) => call[0] === 'drawImage');
    assert.equal(draws.length, 1);
    assert.deepEqual(
      Array.from(draws[0][1].data),
      [10, 20, 30, 255, 40, 50, 60, 128],
    );
    assert.equal(renderer.stats().skippedImages, 0);
  });
});
