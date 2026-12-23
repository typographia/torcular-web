import assert from 'node:assert/strict';
import test from 'node:test';

import { MemoryCacheProvider } from '../examples/cache-provider.js';
import {
  baseMatrix,
  colorFromState,
  multiplyMatrix,
} from '../examples/ps-renderer.js';
import {
  PAGE_CONTENT_PREFIX,
  PAGE_SNAPSHOT_PREFIX,
  getCachedPageContent,
  getCachedPageSnapshot,
  pageContentCacheKey,
  pageSnapshotCacheKey,
  putCachedPageContent,
  putCachedPageSnapshot,
  createPageJumpScheduler,
} from '../examples/ps-page-cache.js';

test('flat K/V supports batch reads and prefix-scoped diagnostics', async () => {
  const cache = new MemoryCacheProvider();
  await cache.set('thumbnails|doc|1|120', {
    width: 120,
    height: 160,
    data: new Uint8Array(16),
  });
  await cache.set('thumbnails|doc|2|120', {
    width: 120,
    height: 160,
    data: new Uint8Array(16),
  });
  await cache.set('other|value', { data: new Uint8Array(8) });

  const values = await cache.getMany([
    'thumbnails|doc|1|120',
    'missing',
    'thumbnails|doc|2|120',
  ]);
  assert.equal(values.length, 3);
  assert.equal(values[1], null);
  assert.equal(values[0].width, 120);
  assert.equal(values[2].width, 120);

  assert.deepEqual(await cache.stats('thumbnails|'), {
    available: true,
    entries: 2,
    bytes: 32,
  });
  assert.equal(await cache.clear('thumbnails|'), true);
  assert.deepEqual(await cache.stats('thumbnails|'), {
    available: true,
    entries: 0,
    bytes: 0,
  });
  assert.equal((await cache.get('other|value')).data.byteLength, 8);
});

test('a provider without getMany can still be adapted by the viewer', async () => {
  const values = new Map([['a', 1], ['b', 2]]);
  const provider = {
    async get(key) {
      return values.get(key) ?? null;
    },
    async set(key, value) {
      values.set(key, value);
      return true;
    },
    async delete(key) {
      return values.delete(key);
    },
    async clear() {
      values.clear();
      return true;
    },
    async stats() {
      return { available: true, entries: values.size, bytes: 0 };
    },
  };
  const batch = await Promise.all(['a', 'missing', 'b'].map((key) => provider.get(key)));
  assert.deepEqual(batch, [1, null, 2]);
});

test('page content and snapshots reuse the unified CacheProvider prefixes', async () => {
  const cache = new MemoryCacheProvider();
  const contentKey = pageContentCacheKey('file:doc:1:2', 'original', 3);
  const snapshotKey = pageSnapshotCacheKey('file:doc:1:2', 'translated', 3);
  assert.ok(contentKey.startsWith(PAGE_CONTENT_PREFIX));
  assert.ok(snapshotKey.startsWith(PAGE_SNAPSHOT_PREFIX));
  assert.equal(await putCachedPageContent(cache, contentKey, new Uint8Array([1, 2, 3])), true);
  assert.equal(await putCachedPageSnapshot(cache, snapshotKey, new Uint8Array([4, 5])), true);
  assert.deepEqual([...(await getCachedPageContent(cache, contentKey))], [1, 2, 3]);
  assert.deepEqual([...(await getCachedPageSnapshot(cache, snapshotKey))], [4, 5]);
  assert.deepEqual(await cache.stats(PAGE_CONTENT_PREFIX), {
    available: true,
    entries: 1,
    bytes: 3,
  });
  assert.deepEqual(await cache.stats(PAGE_SNAPSHOT_PREFIX), {
    available: true,
    entries: 1,
    bytes: 2,
  });
  assert.equal(await cache.clear(PAGE_CONTENT_PREFIX), true);
  assert.equal(await getCachedPageContent(cache, contentKey), null);
  assert.deepEqual([...(await getCachedPageSnapshot(cache, snapshotKey))], [4, 5]);
});

class FakePsVm {
  constructor() {
    this.source = null;
    this.mode = null;
    this.restored = null;
    this.page = 0;
  }

  loadSource(source, mode) {
    this.source = source;
    this.mode = mode;
    return true;
  }

  pageProgramContent() {
    return new Uint8Array([this.source?.length || 0, this.mode || 0]);
  }

  pageContent() {
    return new Uint8Array([9, 9, this.source?.length || 0]);
  }

  restorePageContent(bytes) {
    this.restored = [...bytes];
    this.page += 1;
    return true;
  }
}

test('dual-VM page scheduler keys per side and invalidates by revision/epoch', async () => {
  const cache = new MemoryCacheProvider();
  const created = [];
  const scheduler = createPageJumpScheduler({
    provider: cache,
    sourceKey: 'file:doc:1',
    revision: 7,
    createVm: () => {
      const vm = new FakePsVm();
      created.push(vm);
      return vm;
    },
  });
  await scheduler.compilePage(3, '1 2 add showpage', 'original', 0);
  assert.equal(created.length, 1);
  assert.ok(scheduler.cacheKey('original', 3).includes('|r7|e0|'));
  assert.ok(scheduler.cacheKey('translated', 3).includes('|translated|'));
  const loaded = await scheduler.loadPage(3, 'original');
  assert.ok(loaded);
  assert.equal(loaded.page, 1);
  assert.equal(await scheduler.loadPage(4, 'original'), null);
  assert.equal(scheduler.currentPage('original'), 3);

  await scheduler.savePage(3, 'translated', { full: true });
  assert.equal(created.length, 2, 'each side owns an independent VM');
  const oldKey = scheduler.cacheKey('original', 3);
  scheduler.invalidate(8);
  assert.equal(scheduler.revision(), 8);
  assert.equal(scheduler.epoch(), 1);
  assert.notEqual(scheduler.cacheKey('original', 3), oldKey);
  assert.equal(await scheduler.loadPage(3, 'original'), null);
  await scheduler.compilePage(3, '1 2 add', 'original', 0);
  assert.equal(created.length, 3, 'invalidate drops the old VMs');
});

test('PS Canvas2D base matrix maps crop boxes and page rotation', () => {
  const crop = { view: [10, 20, 110, 220], rotate: 0, userUnit: 1 };
  const upright = baseMatrix({ width: 100, height: 200, dpi: 72, geometry: crop });
  // Crop origin (10,20) maps to the canvas bottom-left; y is flipped.
  assert.deepEqual(
    [upright[0] * 10 + upright[4], upright[3] * 20 + upright[5]],
    [0, 200],
  );
  assert.deepEqual(
    [upright[0] * 110 + upright[4], upright[3] * 220 + upright[5]],
    [100, 0],
  );
  // /Rotate 90 uses display space (y-bottom, x-left); the crop moves onto a
  // 200x100 canvas with the user bottom-left at the canvas top-left.
  const map = (matrix) => (point) => [
    matrix[0] * point[0] + matrix[2] * point[1] + matrix[4],
    matrix[1] * point[0] + matrix[3] * point[1] + matrix[5],
  ];
  const r90 = map(baseMatrix({
    width: 200,
    height: 100,
    dpi: 72,
    geometry: { ...crop, rotate: 90 },
  }));
  assert.deepEqual(r90([10, 20]), [0, 0]);
  assert.deepEqual(r90([110, 20]), [0, 100]);
  assert.deepEqual(r90([10, 220]), [200, 0]);
  assert.deepEqual(r90([110, 220]), [200, 100]);

  // /Rotate 180 uses display space (right-x, y-bottom).
  const r180 = map(baseMatrix({
    width: 100,
    height: 200,
    dpi: 72,
    geometry: { ...crop, rotate: 180 },
  }));
  assert.deepEqual(r180([10, 20]), [100, 0]);
  assert.deepEqual(r180([110, 220]), [0, 200]);

  // /Rotate 270 uses display space (top-y, right-x).
  const r270 = map(baseMatrix({
    width: 200,
    height: 100,
    dpi: 72,
    geometry: { ...crop, rotate: 270 },
  }));
  assert.deepEqual(r270([10, 20]), [200, 100]);
  assert.deepEqual(r270([110, 220]), [0, 0]);
  assert.deepEqual(r270([10, 220]), [0, 100]);
});

test('PS renderer composes matrices and converts colour state', () => {
  const identity = multiplyMatrix([1, 0, 0, 1, 13, 7], [1, 0, 0, 1, -13, -7]);
  assert.deepEqual(identity, [1, 0, 0, 1, 0, 0]);
  // Gray/RGB state is direct 0..1; CMYK converts with the additive black.
  assert.deepEqual(colorFromState([0.5, 0.25, 0.75, 3, 0, 0, 0, 0]), [
    127.5, 63.75, 191.25,
  ]);
  assert.deepEqual(colorFromState([0, 0, 0, 4, 0, 1, 0, 0]), [255, 0, 255]);
});

test('the page scheduler reloads a cached PSPC page through a fresh VM', async () => {
  const cache = new MemoryCacheProvider();
  const make = () => ({
    restorePageContent(bytes) {
      this.restored = [...bytes];
    },
    loadSource() {},
    pageProgramContent() {
      return new Uint8Array([4, 2]);
    },
    pageContent() {
      return new Uint8Array([9, 9]);
    },
  });
  const writer = createPageJumpScheduler({
    provider: cache,
    sourceKey: 'file:doc:2',
    revision: 3,
    createVm: make,
  });
  await writer.compilePage(2, '1 2 add', 'original', 0);
  const readerVm = make();
  const reader = createPageJumpScheduler({
    provider: cache,
    sourceKey: 'file:doc:2',
    revision: 3,
    createVm: () => readerVm,
  });
  const loaded = await reader.loadPage(2, 'original');
  assert.equal(loaded, readerVm);
  assert.deepEqual(readerVm.restored, [4, 2]);
  assert.equal(await reader.loadPage(2, 'translated'), null);
});

test('PS Canvas2D renderer consumes path, paint and text host commands', async () => {
  const { renderPageContent } = await import('../examples/ps-renderer.js');
  const calls = [];
  const ctx = {
    fillStyle: '',
    strokeStyle: '',
    globalAlpha: 0,
    lineWidth: 0,
    miterLimit: 0,
    lineCap: '',
    lineJoin: '',
    font: '',
    textBaseline: '',
    lineDashOffset: 0,
    setTransform(...args) { calls.push(['setTransform', ...args]); },
    fillRect(...args) { calls.push(['fillRect', ...args]); },
    save() { calls.push(['save']); },
    restore() { calls.push(['restore']); },
    beginPath() { calls.push(['beginPath']); },
    moveTo(...args) { calls.push(['moveTo', ...args]); },
    lineTo(...args) { calls.push(['lineTo', ...args]); },
    bezierCurveTo(...args) { calls.push(['bezierCurveTo', ...args]); },
    closePath() { calls.push(['closePath']); },
    rect(...args) { calls.push(['rect', ...args]); },
    fill(rule) { calls.push(['fill', rule, this.fillStyle, this.globalAlpha]); },
    stroke() { calls.push(['stroke', this.strokeStyle, this.lineWidth]); },
    clip(rule) { calls.push(['clip', rule]); },
    setLineDash(dash) { calls.push(['setLineDash', ...dash]); },
    fillText(text, x, y) { calls.push(['fillText', text, x, y, this.font]); },
    strokeText(text, x, y) { calls.push(['strokeText', text, x, y]); },
    drawImage() { calls.push(['drawImage']); },
  };
  const canvas = { width: 100, height: 200, getContext: () => ctx };
  const state = {
    ctm: [1, 0, 0, 1, 0, 0],
    lineWidth: 2,
    miterLimit: 10,
    lineCap: 0,
    lineJoin: 0,
    fillAlpha: 1,
    strokeAlpha: 1,
    fill: [1, 0, 0, 3, 0, 0, 0, 0],
    stroke: [0, 0, 1, 3, 0, 0, 0, 0],
    dash: [],
    dashPhase: 0,
    text: [1, 12, 0, 0, 0, 100, 0],
    page: [0, 0, 0, 100, 200, 72, 100, 200, 0, 0],
  };
  const vm = {
    runRenderCommands() {
      return {
        outcome: 0,
        steps: 5,
        commands: [
          { opcode: 0, args: [0, 0, 0, 0, 0, 0, 0, 0], state },
          { opcode: 1, args: [100, 100, 0, 0, 0, 0, 0, 0], state },
          { opcode: 20, args: [0, 0, 0, 0, 0, 0, 0, 0], state },
          { opcode: 21, args: [0, 0, 0, 0, 0, 0, 0, 0], state },
          { opcode: 6, args: [0, 0, 0, 0, 0, 0, 0, 0], state },
          { opcode: 12, args: [1, 1, 0, 0, 1, 10, 20, 65], state },
        ],
      };
    },
  };
  const result = await renderPageContent(vm, canvas, {
    dpi: 72,
    geometry: { view: [0, 0, 100, 200], rotate: 0, userUnit: 1 },
    width: 100,
    height: 200,
  });
  assert.equal(result.outcome, 0);
  assert.equal(result.commands, 6);
  assert.ok(calls.some((call) => call[0] === 'fillRect'));
  const fill = calls.find((call) => call[0] === 'fill');
  assert.deepEqual(fill, ['fill', 'nonzero', 'rgb(255, 0, 0)', 1]);
  const text = calls.find((call) => call[0] === 'fillText');
  assert.equal(text[1], 'A');
  assert.equal(text[4], '12px sans-serif');
  // save_state/restore_state pair plus each paint's local save/restore.
  assert.equal(calls.filter((call) => call[0] === 'save').length, 3);
  assert.equal(calls.filter((call) => call[0] === 'restore').length, 3);
  const saves = calls
    .map((call, index) => (call[0] === 'save' ? index : -1))
    .filter((index) => index >= 0);
  const restores = calls
    .map((call, index) => (call[0] === 'restore' ? index : -1))
    .filter((index) => index >= 0);
  assert.ok(saves[0] < restores[0], 'state save must close before paint');
});
