import assert from 'node:assert/strict';
import test from 'node:test';

import { MemoryCacheProvider } from '../examples/cache-provider.js';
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
