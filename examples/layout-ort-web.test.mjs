import assert from 'node:assert/strict';
import test from 'node:test';
import { decodeLayoutRows, detectPage, imageTensor } from './layout-ort-web.mjs';

test('imageTensor resizes BGR planes from RGBA', () => {
  const tensor = imageTensor(new Uint8Array([255, 0, 0, 255]), 1, 1);
  const plane = 800 * 800;
  assert.equal(tensor.length, 3 * plane);
  assert.equal(tensor[0], 0);
  assert.equal(tensor[plane], 0);
  assert.equal(tensor[2 * plane], 1);
});

test('decodeLayoutRows flips y, clamps, filters and sorts', () => {
  const page = decodeLayoutRows(
    [1, 2, 7],
    new Float32Array([
      0, 0.9, 20, 40, 220, 240, 2,
      1, 0.4, 0, 0, 10, 10, 1,
    ]),
    { labels: ['text', 'title'], page: 3, dpi: 144, widthPt: 200, heightPt: 200 },
  );
  assert.equal(page.page, 3);
  assert.equal(page.regions.length, 1);
  assert.deepEqual(page.regions[0], {
    label: 'text',
    bbox: [10, 80, 110, 180],
    order: 2,
    confidence: page.regions[0].confidence,
    lines: [],
  });
  assert.ok(Math.abs(page.regions[0].confidence - 0.9) < 1e-6);
  assert.throws(
    () => decodeLayoutRows([2, 5], new Float32Array(10), { widthPt: 10, heightPt: 10 }),
    /row width 5/,
  );
});

test('detectPage builds PaddleDetection feeds and decodes output', async () => {
  class Tensor {
    constructor(type, data, dims) {
      this.type = type;
      this.data = data;
      this.dims = dims;
    }
  }
  let received = null;
  const ort = { Tensor };
  const session = {
    async run(feeds) {
      received = feeds;
      return { boxes: new Tensor('float32', new Float32Array([0, 0.8, 2, 4, 4, 8, 0]), [1, 1, 7]) };
    },
  };
  const document = {
    page_size: () => new Uint32Array([10, 20]),
    render_tile: () => new Uint8Array(10 * 20 * 4).fill(255),
  };
  const page = await detectPage({
    ort,
    session,
    document,
    page: 1,
    dpi: 72,
    labels: ['text'],
  });
  assert.equal(received.im_shape.data[0], 800);
  assert.equal(received.image.data.length, 3 * 800 * 800);
  assert.equal(received.scale_factor.data[0], 800 / 20);
  assert.equal(received.scale_factor.data[1], 800 / 10);
  assert.equal(page.regions.length, 1);
  assert.equal(page.regions[0].label, 'text');
  assert.deepEqual(page.regions[0].bbox, [2, 12, 4, 16]);
});
