import assert from 'node:assert/strict';
import test from 'node:test';

import { MemoryCacheProvider } from '../examples/cache-provider.js';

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
