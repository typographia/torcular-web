import assert from 'node:assert/strict';
import test from 'node:test';

import {
  baseMatrix,
  createPsPageRenderer,
  decodeFontText,
  decodeTextCode,
  fontCodeShape,
  multiplyMatrix,
  translateMatrix,
} from '../examples/ps-renderer.js';

function createFakeCanvas(width = 100, height = 200, { measureWidth = null } = {}) {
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
    rect(...args) {
      calls.push(['rect', ...args, transform.slice()]);
    },
    fill() {},
    stroke() {},
    clip(rule) {
      clip += 1;
      calls.push(['clip', rule, clip]);
    },
    setLineDash() {},
    fillText(text, x, y) {
      calls.push([
        'fillText',
        text,
        x,
        y,
        this.font,
        this.textBaseline,
        clip,
        this.globalAlpha,
        this.globalCompositeOperation,
        transform.slice(),
      ]);
    },
    strokeText(text, x, y) {
      calls.push(['strokeText', text, x, y, transform.slice()]);
    },
    drawImage() {},
  };
  if (measureWidth !== null) {
    ctx.measureText = (text) => ({ width: measureWidth(text) });
  }
  return {
    canvas: { width, height, getContext: () => ctx },
    calls,
    ctx,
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

function assertMatrixClose(actual, expected) {
  assert.equal(actual.length, 6);
  for (let index = 0; index < 6; index += 1) {
    assert.ok(
      Math.abs(actual[index] - expected[index]) < 1e-9,
      `matrix[${index}]: ${actual[index]} != ${expected[index]}`,
    );
  }
}

test('font code shapes decode CP1252, two-byte, Shift-JIS and GBK codes', () => {
  // Shape 1 keeps the simple-font WinAnsi/CP1252 mapping.
  assert.equal(decodeFontText(0x41, null), 'A');
  assert.equal(decodeFontText(0x93, { codeBytes: 1 }), '\u201C');
  assert.equal(decodeFontText(0x80, { codeBytes: 1 }), '\u20AC');
  assert.equal(decodeFontText(0x81, { codeBytes: 1 }), '');
  assert.equal(decodeFontText(0x0a, { codeBytes: 1 }), '');
  assert.equal(decodeTextCode(0x93), '\u201C');

  // Shape 2 is fixed two-byte big-endian (UTF-16BE identity for now).
  assert.equal(decodeFontText(0x4e2d, { codeBytes: 2 }), '\u4E2D');
  assert.equal(decodeFontText(0x0041, { codeBytes: 2 }), 'A');
  assert.equal(decodeFontText(0x0000, { codeBytes: 2 }), '');

  // Shape 3 is mixed one/two-byte Shift-JIS.
  assert.equal(decodeFontText(0x82a0, { codeBytes: 3 }), '\u3042');
  assert.equal(decodeFontText(0x82a2, { codeBytes: 3 }), '\u3044');
  assert.equal(decodeFontText(0x41, { codeBytes: 3 }), 'A');
  assert.equal(decodeFontText(0xb1, { codeBytes: 3 }), '\uFF71');
  assert.equal(decodeFontText(0x0a, { codeBytes: 3 }), '');

  // Shape 4 is mixed one/two-byte GBK.
  assert.equal(decodeFontText(0xc4e3, { codeBytes: 4 }), '\u4F60');
  assert.equal(decodeFontText(0xbac3, { codeBytes: 4 }), '\u597D');
  assert.equal(decodeFontText(0x41, { codeBytes: 4 }), 'A');
  assert.equal(decodeFontText(0x0a, { codeBytes: 4 }), '');

  // Aliases/clamping for metadata objects.
  assert.equal(decodeFontText(0x82a0, { codeShape: 3 }), '\u3042');
  assert.equal(fontCodeShape({ codeBytes: 9 }), 4);
  assert.equal(fontCodeShape({ codeBytes: 0 }), 1);
  assert.equal(fontCodeShape(null), 1);
});

test('font textMap overrides decode shape and empty mappings', () => {
  assert.equal(
    decodeFontText(0x41, { codeBytes: 1, textMap: { 65: 'B' } }),
    'B',
  );
  assert.equal(
    decodeFontText(0x0041, { codeBytes: 2, textMap: { 65: '\u03A9' } }),
    '\u03A9',
  );
  assert.equal(
    decodeFontText(0x10041, { codeBytes: 2, textMap: { 65601: '\u03A9' } }),
    '\u03A9',
  );
  assert.equal(
    decodeFontText(0x41, { codeBytes: 1, textMap: { 65: '' } }),
    '',
  );
  assert.equal(
    decodeFontText(0x41, { codeBytes: 1, textMap: { 66: 'X' } }),
    'A',
  );
});

test('renderer draws textMap-mapped ShowText glyphs', async () => {
  const { canvas, calls } = createFakeCanvas(100, 200);
  const vm = {
    fontInfo: () => ({
      id: 1,
      codeBytes: 1,
      vertical: false,
      textMap: { 65: '\u03A9' },
    }),
  };
  const renderer = createPsPageRenderer({ canvas, vm, dpi: 72 });
  const base = baseMatrix({ width: 100, height: 200, dpi: 72 });
  const state = baseState({ text: [1, 12, 0, 0, 0, 100, 0, 1, 0, 0, 1, 10, 20] });
  renderer.begin();
  await renderer.apply([{ opcode: 12, args: [1, 1, 0, 0, 1, 10, 20, 0x41], state }]);
  const texts = calls.filter((call) => call[0] === 'fillText');
  assert.deepEqual(texts.map((call) => call[1]), ['\u03A9']);
  assertMatrixClose(texts[0][9], multiplyMatrix(base, [1, 0, 0, 1, 10, 20]));
});

test('renderer loads embedded font programs through FontFace', async () => {
  const previousFontFace = globalThis.FontFace;
  const previousDocument = globalThis.document;
  const added = [];
  class FakeFontFace {
    constructor(family, data) {
      this.family = family;
      this.data = data;
    }
    async load() {
      return this;
    }
  }
  globalThis.FontFace = FakeFontFace;
  globalThis.document = {
    fonts: {
      add: (face) => added.push(face),
    },
  };
  try {
    const { canvas, calls } = createFakeCanvas(100, 200);
    const vm = {
      fontInfo: () => ({
        id: 1,
        codeBytes: 1,
        vertical: false,
        textMap: { 65: '\u03A9' },
        fontData: new Uint8Array([1, 2, 3]),
        fontFormat: 'truetype',
      }),
    };
    const renderer = createPsPageRenderer({ canvas, vm, dpi: 72 });
    const state = baseState({ text: [1, 12, 0, 0, 0, 100, 0, 1, 0, 0, 1, 10, 20] });
    renderer.begin();
    await renderer.apply([{ opcode: 12, args: [1, 1, 0, 0, 1, 10, 20, 0x41], state }]);
    assert.equal(added.length, 1);
    assert.equal(added[0].family, 'torcular-font-1');
    const texts = calls.filter((call) => call[0] === 'fillText');
    assert.deepEqual(texts.map((call) => call[1]), ['\u03A9']);
    assert.equal(texts[0][4], '12px torcular-font-1');
  } finally {
    if (previousFontFace === undefined) delete globalThis.FontFace;
    else globalThis.FontFace = previousFontFace;
    if (previousDocument === undefined) delete globalThis.document;
    else globalThis.document = previousDocument;
  }
});

test('renderer batches contiguous embedded-font glyphs into shaped strings', async () => {
  const previousFontFace = globalThis.FontFace;
  const previousDocument = globalThis.document;
  class FakeFontFace {
    async load() {
      return this;
    }
  }
  globalThis.FontFace = FakeFontFace;
  globalThis.document = { fonts: { add() {} } };
  try {
    const { canvas, calls } = createFakeCanvas(100, 200, {
      measureWidth: (text) => ({ A: 7.2, B: 8.4, AB: 15.6 })[text] ?? 0,
    });
    const vm = {
      fontInfo: () => ({
        id: 1,
        codeBytes: 1,
        vertical: false,
        fontData: new Uint8Array([1, 2, 3]),
      }),
      fontWidth: (_id, code) => ({ 0x41: 0.6, 0x42: 0.7 })[code],
    };
    const renderer = createPsPageRenderer({ canvas, vm, dpi: 72 });
    const base = baseMatrix({ width: 100, height: 200, dpi: 72 });
    const state = baseState();
    renderer.begin();
    await renderer.apply([
      { opcode: 12, args: [1, 1, 0, 0, 1, 10, 20, 0x41], state },
      { opcode: 12, args: [1, 1, 0, 0, 1, 17.2, 20, 0x42], state },
    ]);
    let texts = calls.filter((call) => call[0] === 'fillText');
    assert.deepEqual(texts.map((call) => call[1]), ['AB']);
    assert.equal(texts[0][4], '12px torcular-font-1');
    assertMatrixClose(texts[0][9], multiplyMatrix(base, [1, 0, 0, 1, 10, 20]));

    calls.length = 0;
    await renderer.apply([
      { opcode: 12, args: [1, 1, 0, 0, 1, 10, 20, 0x41], state },
      { opcode: 12, args: [1, 1, 0, 0, 1, 17.2, 20, 0x42], state },
      { opcode: 12, args: [1, 1, 0, 0, 1, 40, 20, 0x41], state },
    ]);
    texts = calls.filter((call) => call[0] === 'fillText');
    assert.deepEqual(texts.map((call) => call[1]), ['AB', 'A']);
    assertMatrixClose(texts[1][9], multiplyMatrix(base, [1, 0, 0, 1, 40, 20]));
  } finally {
    if (previousFontFace === undefined) delete globalThis.FontFace;
    else globalThis.FontFace = previousFontFace;
    if (previousDocument === undefined) delete globalThis.document;
    else globalThis.document = previousDocument;
  }
});

test('renderer scales shaped embedded-font runs to the VM advance', async () => {
  const previousFontFace = globalThis.FontFace;
  const previousDocument = globalThis.document;
  class FakeFontFace {
    async load() {
      return this;
    }
  }
  globalThis.FontFace = FakeFontFace;
  globalThis.document = { fonts: { add() {} } };
  try {
    const { canvas, calls } = createFakeCanvas(100, 200, {
      measureWidth: (text) => (text === 'fi' ? 13 : 6),
    });
    const vm = {
      fontInfo: () => ({
        id: 1,
        codeBytes: 1,
        vertical: false,
        fontData: new Uint8Array([1, 2, 3]),
      }),
      fontWidth: (_id, code) => (code === 0x66 ? 0.6 : 0.4),
    };
    const renderer = createPsPageRenderer({ canvas, vm, dpi: 72 });
    const base = baseMatrix({ width: 100, height: 200, dpi: 72 });
    const state = baseState();
    renderer.begin();
    await renderer.apply([
      { opcode: 12, args: [1, 1, 0, 0, 1, 10, 20, 0x66], state },
      { opcode: 12, args: [1, 1, 0, 0, 1, 17.2, 20, 0x69], state },
    ]);
    const texts = calls.filter((call) => call[0] === 'fillText');
    assert.deepEqual(texts.map((call) => call[1]), ['fi']);
    const ratio = 12 / 13;
    assertMatrixClose(
      texts[0][9],
      multiplyMatrix(base, [ratio, 0, 0, 1, 10, 20]),
    );
  } finally {
    if (previousFontFace === undefined) delete globalThis.FontFace;
    else globalThis.FontFace = previousFontFace;
    if (previousDocument === undefined) delete globalThis.document;
    else globalThis.document = previousDocument;
  }
});

test('renderer falls back to per-glyph text when shaped width diverges', async () => {
  const previousFontFace = globalThis.FontFace;
  const previousDocument = globalThis.document;
  class FakeFontFace {
    async load() {
      return this;
    }
  }
  globalThis.FontFace = FakeFontFace;
  globalThis.document = { fonts: { add() {} } };
  try {
    const { canvas, calls } = createFakeCanvas(100, 200, {
      measureWidth: (text) => (text === 'AB' ? 99 : 7.2),
    });
    const vm = {
      fontInfo: () => ({
        id: 1,
        codeBytes: 1,
        vertical: false,
        fontData: new Uint8Array([1, 2, 3]),
      }),
      fontWidth: (_id, code) => (code === 0x41 ? 0.6 : 0.7),
    };
    const renderer = createPsPageRenderer({ canvas, vm, dpi: 72 });
    const state = baseState();
    renderer.begin();
    await renderer.apply([
      { opcode: 12, args: [1, 1, 0, 0, 1, 10, 20, 0x41], state },
      { opcode: 12, args: [1, 1, 0, 0, 1, 17.2, 20, 0x42], state },
    ]);
    const texts = calls.filter((call) => call[0] === 'fillText');
    assert.deepEqual(texts.map((call) => call[1]), ['A', 'B']);
    const base = baseMatrix({ width: 100, height: 200, dpi: 72 });
    assertMatrixClose(texts[0][9], multiplyMatrix(base, [1, 0, 0, 1, 10, 20]));
    assertMatrixClose(texts[1][9], multiplyMatrix(base, [1, 0, 0, 1, 17.2, 20]));
  } finally {
    if (previousFontFace === undefined) delete globalThis.FontFace;
    else globalThis.FontFace = previousFontFace;
    if (previousDocument === undefined) delete globalThis.document;
    else globalThis.document = previousDocument;
  }
});

test('renderer decodes ShowText per cached font metadata', async () => {
  const infoCalls = [];
  const infos = new Map([
    [1, { id: 1, codeBytes: 1, vertical: false }],
    [2, { id: 2, codeBytes: 2, vertical: false }],
    [3, { id: 3, codeBytes: 3, vertical: false }],
    [4, { id: 4, codeBytes: 4, vertical: false }],
    [5, { id: 5, codeBytes: 1, vertical: true }],
  ]);
  const vm = {
    fontInfo(id) {
      infoCalls.push(id);
      return infos.get(id) ?? null;
    },
  };
  const { canvas, calls } = createFakeCanvas();
  const renderer = createPsPageRenderer({
    canvas,
    vm,
    dpi: 72,
    fontResolver: (id) => (id === 3 ? 'Test JP' : null),
  });
  const state = baseState();
  renderer.begin();
  const show = (fontId, code, e = 10, f = 20) => ({
    opcode: 12,
    args: [fontId, 1, 0, 0, 1, e, f, code],
    state,
  });
  await renderer.apply([
    show(1, 0x93),
    show(2, 0x4e2d),
    show(3, 0x82a0),
    show(3, 0x82a2),
    show(4, 0xc4e3),
    show(5, 0x41),
    show(6, 0x41),
  ]);
  const texts = calls.filter((call) => call[0] === 'fillText');
  assert.deepEqual(
    texts.map((call) => call[1]),
    ['\u201C', '\u4E2D', '\u3042', '\u3044', '\u4F60', 'A', 'A'],
  );
  assert.equal(texts[2][4], '12px Test JP');
  assert.equal(texts[0][4], '12px sans-serif');
  assert.deepEqual(infoCalls, [1, 2, 3, 4, 5, 6]);
});

test('font metadata failures fall back to simple one-byte decoding', async () => {
  const { canvas, calls } = createFakeCanvas();
  const vm = {
    fontInfo() {
      throw new Error('bridge unavailable');
    },
  };
  const renderer = createPsPageRenderer({ canvas, vm, dpi: 72 });
  renderer.begin();
  await renderer.apply([
    {
      opcode: 12,
      args: [7, 1, 0, 0, 1, 10, 20, 0x93],
      state: baseState(),
    },
  ]);
  const texts = calls.filter((call) => call[0] === 'fillText');
  assert.equal(texts.length, 1);
  assert.equal(texts[0][1], '\u201C');
  assert.equal(texts[0][4], '12px sans-serif');
});

test('vertical font metadata keeps the VM-provided glyph origin unshifted', async () => {
  const { canvas, calls } = createFakeCanvas(100, 200);
  const vm = {
    fontInfo(id) {
      return id === 5
        ? { id: 5, codeBytes: 1, vertical: true }
        : { id, codeBytes: 1, vertical: false };
    },
  };
  const renderer = createPsPageRenderer({ canvas, vm, dpi: 72 });
  const base = baseMatrix({ width: 100, height: 200, dpi: 72 });
  assert.deepEqual(renderer.baseMatrix(), base);
  const state = baseState({ text: [5, 20, 0, 0, 0, 100, 0] });
  renderer.begin();
  await renderer.apply([
    { opcode: 12, args: [5, 1, 0, 0, 1, 10, 100, 0x41], state },
    { opcode: 12, args: [5, 1, 0, 0, 1, 10, 80, 0x42], state },
    { opcode: 12, args: [1, 1, 0, 0, 1, 10, 100, 0x43], state },
  ]);
  const texts = calls.filter((call) => call[0] === 'fillText');
  assert.deepEqual(texts.map((call) => call[1]), ['A', 'B', 'C']);
  const first = multiplyMatrix(base, [1, 0, 0, 1, 10, 100]);
  const second = multiplyMatrix(base, [1, 0, 0, 1, 10, 80]);
  assertMatrixClose(texts[0][9], first);
  assertMatrixClose(texts[1][9], second);
  assertMatrixClose(texts[2][9], first);
  assert.equal(texts[0][5], 'alphabetic');
});

test('text clip boxes use host glyph metrics when available', async () => {
  const { canvas, calls, ctx } = createFakeCanvas(100, 200);
  ctx.measureText = () => ({
    width: 10,
    actualBoundingBoxLeft: 1,
    actualBoundingBoxRight: 7,
    actualBoundingBoxAscent: 9,
    actualBoundingBoxDescent: 2,
  });
  const vm = {
    fontInfo: () => ({ id: 1, codeBytes: 1, vertical: false }),
  };
  const renderer = createPsPageRenderer({ canvas, vm, dpi: 72 });
  const state = baseState({ text: [1, 12, 4, 0, 0, 100, 0] });
  renderer.begin();
  await renderer.apply([
    { opcode: 10, args: [], state },
    { opcode: 12, args: [1, 1, 0, 0, 1, 10, 20, 0x41], state },
    { opcode: 11, args: [], state },
  ]);
  assert.equal(calls.filter((call) => call[0] === 'clip').length, 1);
  const rects = calls.filter((call) => call[0] === 'rect');
  assert.equal(rects.length, 1);
  assert.deepEqual(rects[0].slice(1, 5), [-1, -9, 8, 11]);
});

test('wide codes decode exactly above 0xffff and 0xffffff', () => {
  assert.equal(decodeFontText(0x1f600, { codeBytes: 1 }), '\u{1F600}');
  assert.equal(decodeFontText(0x1f600, { codeBytes: 2 }), '\u{1F600}');
  assert.equal(decodeFontText(0x1f600, { codeBytes: 4 }), '\u{1F600}');
  assert.equal(decodeFontText(0x10041, { codeBytes: 2 }), '\u{10041}');
  assert.equal(decodeFontText(0x9439fc36, { codeBytes: 4 }), '\u{1F600}');
  assert.equal(decodeFontText(0x95328236, { codeBytes: 4 }), '\u{20000}');
  assert.equal(decodeFontText(0x01020304, { codeBytes: 4 }).length > 0, true);
});

test('renderer draws ShowTextWide with exact code and text-matrix snapshot', async () => {
  const { canvas, calls } = createFakeCanvas(100, 200);
  const infos = new Map([
    [1, { id: 1, codeBytes: 2, vertical: false }],
    [2, { id: 2, codeBytes: 4, vertical: false }],
  ]);
  const vm = {
    fontInfo: (id) => infos.get(id) ?? null,
  };
  const renderer = createPsPageRenderer({ canvas, vm, dpi: 72 });
  const base = baseMatrix({ width: 100, height: 200, dpi: 72 });
  const ctm = [1, 0, 0, 1, 5, 6];
  const firstState = baseState({
    ctm,
    text: [1, 12, 0, 0, 0, 100, 0, 1, 0, 0, 1, 30, 40],
  });
  const secondState = baseState({
    ctm,
    text: [2, 10, 0, 0, 0, 100, 0, 2, 0, 0, 2, -10, 20],
  });
  renderer.begin();
  await renderer.apply([
    { opcode: 37, args: [1, 0x0001, 0xf600, 0, 0, 0, 0, 0], state: firstState },
    { opcode: 37, args: [2, 0x9532, 0x8236, 0, 0, 0, 0, 0], state: secondState },
  ]);
  const texts = calls.filter((call) => call[0] === 'fillText');
  assert.deepEqual(texts.map((call) => call[1]), ['\u{1F600}', '\u{20000}']);
  assertMatrixClose(
    texts[0][9],
    multiplyMatrix(multiplyMatrix(base, ctm), [1, 0, 0, 1, 30, 40]),
  );
  assertMatrixClose(
    texts[1][9],
    multiplyMatrix(multiplyMatrix(base, ctm), [2, 0, 0, 2, -10, 20]),
  );
});

test('renderer uses SetTextMatrix snapshots for each wide glyph', async () => {
  const { canvas, calls } = createFakeCanvas(100, 200);
  const vm = {
    fontInfo: () => ({ id: 1, codeBytes: 4, vertical: false }),
  };
  const renderer = createPsPageRenderer({ canvas, vm, dpi: 72 });
  const base = baseMatrix({ width: 100, height: 200, dpi: 72 });
  const state = baseState({
    text: [1, 12, 0, 0, 0, 100, 0, 9, 9, 9, 9, 999, 999],
  });
  renderer.begin();
  await renderer.apply([
    { opcode: 15, args: [1, 0, 0, 1, 30, 40, 0, 0], state },
    { opcode: 37, args: [1, 0x0102, 0x0304, 0, 0, 0, 0, 0], state },
    { opcode: 15, args: [1, 0, 0, 1, 60, 70, 0, 0], state },
    { opcode: 37, args: [1, 0x0102, 0x0305, 0, 0, 0, 0, 0], state },
  ]);
  const texts = calls.filter((call) => call[0] === 'fillText');
  assert.equal(texts.length, 2);
  assertMatrixClose(texts[0][9], multiplyMatrix(base, [1, 0, 0, 1, 30, 40]));
  assertMatrixClose(texts[1][9], multiplyMatrix(base, [1, 0, 0, 1, 60, 70]));
});

test('normal ShowText keeps using its argument matrix', async () => {
  const { canvas, calls } = createFakeCanvas(100, 200);
  const vm = { fontInfo: () => ({ id: 1, codeBytes: 1, vertical: false }) };
  const renderer = createPsPageRenderer({ canvas, vm, dpi: 72 });
  const base = baseMatrix({ width: 100, height: 200, dpi: 72 });
  const state = baseState({
    text: [1, 12, 0, 0, 0, 100, 0, 9, 9, 9, 9, 999, 999],
  });
  renderer.begin();
  await renderer.apply([
    { opcode: 12, args: [1, 1, 0, 0, 1, 10, 20, 0x41], state },
  ]);
  const texts = calls.filter((call) => call[0] === 'fillText');
  assert.equal(texts.length, 1);
  assert.equal(texts[0][1], 'A');
  assertMatrixClose(texts[0][9], multiplyMatrix(base, [1, 0, 0, 1, 10, 20]));
});

test('vertical text clip modes keep the VM glyph matrix and render modes', async () => {
  const { canvas, calls } = createFakeCanvas(100, 200);
  const vm = {
    fontInfo: () => ({ id: 5, codeBytes: 1, vertical: true }),
  };
  const renderer = createPsPageRenderer({ canvas, vm, dpi: 72 });
  const base = baseMatrix({ width: 100, height: 200, dpi: 72 });
  const state = baseState({ text: [5, 18, 7, 0, 0, 100, 0] });
  renderer.begin();
  await renderer.apply([
    { opcode: 10, args: [], state },
    { opcode: 12, args: [5, 1, 0, 0, 1, 10, 100, 0x41], state },
    { opcode: 12, args: [5, 1, 0, 0, 1, 10, 82, 0x42], state },
    { opcode: 11, args: [], state },
  ]);
  assert.equal(calls.filter((call) => call[0] === 'fillText').length, 0);
  assert.equal(calls.filter((call) => call[0] === 'strokeText').length, 0);
  assert.equal(calls.filter((call) => call[0] === 'clip').length, 1);
  const rects = calls.filter((call) => call[0] === 'rect');
  assert.equal(rects.length, 2);
  assertMatrixClose(
    rects[0][5],
    multiplyMatrix(base, [1, 0, 0, 1, 10, 100]),
  );
  assertMatrixClose(
    rects[1][5],
    multiplyMatrix(base, [1, 0, 0, 1, 10, 82]),
  );

  const fillState = baseState({ text: [5, 18, 4, 0, 0, 100, 0] });
  renderer.begin();
  await renderer.apply([
    { opcode: 10, args: [], fillState },
    { opcode: 12, args: [5, 1, 0, 0, 1, 10, 100, 0x41], state: fillState },
    { opcode: 11, args: [], state: fillState },
  ]);
  assert.equal(calls.filter((call) => call[0] === 'fillText').length, 1);
  assert.equal(calls.filter((call) => call[0] === 'clip').length, 2);
});
