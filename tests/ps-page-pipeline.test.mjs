import assert from 'node:assert/strict';
import test from 'node:test';

import { MemoryCacheProvider } from '../examples/cache-provider.js';
import {
  PAGE_CONTENT_PREFIX,
  createPageJumpScheduler,
  createPsPagePipeline,
} from '../examples/ps-page-cache.js';

class FakePsVm {
  constructor() {
    this.restored = null;
  }

  restorePageContent(bytes) {
    this.restored = [...bytes];
  }

  loadSource() {}

  pageProgramContent() {
    return new Uint8Array([1]);
  }

  pageContent() {
    return new Uint8Array([2]);
  }
}

function makeScheduler(cache, sourceKey = 'file:doc:1') {
  return createPageJumpScheduler({
    provider: cache,
    sourceKey,
    revision: 1,
    sides: ['original'],
    createVm: () => new FakePsVm(),
  });
}

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

test('page pipeline prefetches with bounded concurrency and priority order', async () => {
  const cache = new MemoryCacheProvider();
  const scheduler = makeScheduler(cache);
  const gates = new Map();
  const calls = [];
  const rendered = [];
  let active = 0;
  let maxActive = 0;
  const fetchPageContent = async (page) => {
    active += 1;
    maxActive = Math.max(maxActive, active);
    calls.push(page);
    const gate = deferred();
    gates.set(page, gate);
    try {
      await gate.promise;
      return {
        bytes: new Uint8Array([page]),
        geometry: { view: [0, 0, 10, 10], rotate: 0, userUnit: 1 },
      };
    } finally {
      active -= 1;
    }
  };
  const pipeline = createPsPagePipeline({
    scheduler,
    provider: cache,
    concurrency: 1,
    fetchPageContent,
    renderPage: async (page, vm) => {
      rendered.push(page);
      assert.ok(vm && vm.restored);
      return { page };
    },
  });

  const p3 = pipeline.prefetch(3, { priority: 5 });
  const p2 = pipeline.prefetch(2, { priority: 5 });
  const p4 = pipeline.schedule(4, { priority: 2, kind: 'visible' });
  const p1 = pipeline.schedule(1, { priority: 1, kind: 'visible' });
  await tick();
  assert.deepEqual(calls, [3], 'only one background fetch starts at a time');

  gates.get(3).resolve();
  await tick();
  assert.deepEqual(calls, [3, 1], 'priority 1 starts before priority 2/5');

  gates.get(1).resolve();
  await tick();
  assert.deepEqual(calls, [3, 1, 4], 'priority 2 starts next');

  gates.get(4).resolve();
  await tick();
  assert.deepEqual(calls, [3, 1, 4, 2], 'prefetch tail starts last');

  gates.get(2).resolve();
  const [r3, r2, r4, r1] = await Promise.all([p3, p2, p4, p1]);
  assert.equal(maxActive, 1);
  assert.equal(r3.prefetched, true);
  assert.equal(r2.prefetched, true);
  assert.equal(r4.result.page, 4);
  assert.equal(r1.result.page, 1);
  assert.deepEqual(rendered, [1, 4], 'prefetch tasks cache but do not render');
  assert.deepEqual(
    (await cache.stats(PAGE_CONTENT_PREFIX)).entries,
    4,
  );
  const metrics = pipeline.metrics();
  assert.equal(metrics.counters.prefetched, 2);
  assert.equal(metrics.counters.renders, 2);
  assert.equal(metrics.counters.cacheMisses, 4);
  assert.ok(metrics.lastPrefetch);
  assert.ok(metrics.lastRender);
});

test('page pipeline bounds concurrent background fetches to its limit', async () => {
  const cache = new MemoryCacheProvider();
  const scheduler = makeScheduler(cache);
  let active = 0;
  let maxActive = 0;
  const fetchPageContent = async (page) => {
    active += 1;
    maxActive = Math.max(maxActive, active);
    try {
      await new Promise((resolve) => setTimeout(resolve, 5));
      return new Uint8Array([page]);
    } finally {
      active -= 1;
    }
  };
  const pipeline = createPsPagePipeline({
    scheduler,
    provider: cache,
    concurrency: 2,
    fetchPageContent,
    renderPage: async () => ({ ok: true }),
  });
  const results = await Promise.all([
    pipeline.prefetch(1),
    pipeline.prefetch(2),
    pipeline.prefetch(3),
    pipeline.prefetch(4),
  ]);
  assert.equal(maxActive, 2);
  assert.deepEqual(results.map((result) => result.page).sort(), [1, 2, 3, 4]);
  for (const result of results) {
    assert.equal(result.cancelled, false);
    assert.equal(result.prefetched, true);
  }
  assert.equal(pipeline.metrics().counters.prefetched, 4);
  assert.equal((await cache.stats(PAGE_CONTENT_PREFIX)).entries, 4);
});

test('a jump takes a reserved slot and cancels lower-priority prefetch work', async () => {
  const cache = new MemoryCacheProvider();
  const scheduler = makeScheduler(cache);
  const gates = new Map();
  const calls = [];
  const rendered = [];
  const fetchPageContent = (page) => {
    calls.push(page);
    const gate = deferred();
    gates.set(page, gate);
    return gate.promise.then(() => ({ bytes: new Uint8Array([page]) }));
  };
  const pipeline = createPsPagePipeline({
    scheduler,
    provider: cache,
    concurrency: 1,
    fetchPageContent,
    renderPage: async (page, vm, meta) => {
      rendered.push({ page, generation: meta.generation });
      return { page };
    },
  });

  const p2 = pipeline.prefetch(2);
  const p3 = pipeline.prefetch(3);
  const p4 = pipeline.prefetch(4);
  await tick();
  assert.deepEqual(calls, [2]);
  const jump = pipeline.jump(5, { generation: 9 });
  await tick();
  assert.deepEqual(calls, [2, 5], 'urgent fetch starts despite the busy background slot');

  const [r3, r4] = await Promise.all([p3, p4]);
  assert.equal(r3.cancelled, true);
  assert.equal(r4.cancelled, true);
  gates.get(2).resolve();
  const r2 = await p2;
  assert.equal(r2.cancelled, true);
  gates.get(5).resolve();
  const r5 = await jump;
  assert.equal(r5.cancelled, false);
  assert.equal(r5.page, 5);
  assert.deepEqual(rendered, [{ page: 5, generation: 9 }]);
  assert.equal((await cache.stats(PAGE_CONTENT_PREFIX)).entries, 1);
  assert.equal(pipeline.metrics().counters.cancelled, 3);
});

test('invalidate cancels in-flight work and advances scheduler cache keys', async () => {
  const cache = new MemoryCacheProvider();
  const scheduler = makeScheduler(cache);
  const gates = new Map();
  const rendered = [];
  const fetchPageContent = (page) => {
    const gate = deferred();
    gates.set(page, gate);
    return gate.promise.then(() => ({ bytes: new Uint8Array([page]) }));
  };
  const pipeline = createPsPagePipeline({
    scheduler,
    provider: cache,
    concurrency: 1,
    fetchPageContent,
    renderPage: async (page) => {
      rendered.push(page);
      return { page };
    },
  });
  const oldKey = scheduler.cacheKey('original', 1);
  const stale = pipeline.prefetch(1);
  await tick();
  assert.ok(gates.has(1));
  pipeline.invalidate(2);
  assert.equal(scheduler.epoch(), 1);
  assert.notEqual(scheduler.cacheKey('original', 1), oldKey);
  assert.equal(await scheduler.loadPage(1, 'original'), null);
  gates.get(1).resolve();
  const staleResult = await stale;
  assert.equal(staleResult.cancelled, true);
  assert.equal(
    (await cache.stats(PAGE_CONTENT_PREFIX)).entries,
    0,
    'a stale fetch must not populate the invalidated cache key',
  );

  const fresh = pipeline.jump(6, { generation: 3 });
  await tick();
  assert.ok(gates.has(6));
  gates.get(6).resolve();
  const freshResult = await fresh;
  assert.equal(freshResult.cancelled, false);
  assert.equal(freshResult.page, 6);
  assert.deepEqual(rendered, [6]);
  const metrics = pipeline.metrics();
  assert.equal(metrics.epoch, 1);
  assert.equal(metrics.counters.invalidations, 1);
  assert.equal(metrics.counters.cancelled, 1);
  assert.equal(metrics.counters.fetched, 1);
  assert.equal(metrics.counters.stored, 1);
});

test('pipeline records cache hit, worker fetch and render timings for jumps', async () => {
  const cache = new MemoryCacheProvider();
  const scheduler = makeScheduler(cache);
  let clock = 0;
  const fetchCalls = [];
  const fetchPageContent = async (page) => {
    fetchCalls.push(page);
    await Promise.resolve();
    return { bytes: new Uint8Array([page]), geometry: { view: [0, 0, 10, 20], rotate: 0, userUnit: 1 } };
  };
  const pipeline = createPsPagePipeline({
    scheduler,
    provider: cache,
    concurrency: 2,
    now: () => {
      clock += 1;
      return clock;
    },
    fetchPageContent,
    renderPage: async (page, vm, meta) => {
      await Promise.resolve();
      return { page, geometry: meta.geometry, cached: meta.cached };
    },
  });

  const miss = await pipeline.jump(3);
  assert.equal(miss.cancelled, false);
  assert.equal(miss.cached, false);
  assert.equal(fetchCalls.length, 1);
  assert.ok(miss.timings.cacheMs > 0);
  assert.ok(miss.timings.fetchMs > 0);
  assert.ok(miss.timings.storeMs > 0);
  assert.ok(miss.timings.restoreMs > 0);
  assert.ok(miss.timings.renderMs > 0);
  assert.ok(miss.timings.totalMs > 0);
  assert.equal(miss.result.page, 3);
  assert.equal(miss.result.geometry.width, undefined);
  assert.deepEqual(miss.geometry, { view: [0, 0, 10, 20], rotate: 0, userUnit: 1 });

  const hit = await pipeline.jump(3);
  assert.equal(hit.cancelled, false);
  assert.equal(hit.cached, true);
  assert.equal(fetchCalls.length, 1, 'a cache hit does not call the worker fetch');
  assert.equal(hit.timings.fetchMs, 0);
  assert.ok(hit.timings.cacheMs > 0);
  assert.ok(hit.timings.restoreMs > 0);
  assert.ok(hit.timings.renderMs > 0);
  assert.equal(hit.result.cached, true);

  const metrics = pipeline.metrics();
  assert.equal(metrics.counters.scheduled, 2);
  assert.equal(metrics.counters.cacheMisses, 1);
  assert.equal(metrics.counters.cacheHits, 1);
  assert.equal(metrics.counters.fetched, 1);
  assert.equal(metrics.counters.stored, 1);
  assert.equal(metrics.counters.renders, 2);
  assert.equal(metrics.lastJump.page, 3);
  assert.equal(metrics.lastJump.cached, true);
  assert.equal(metrics.lastJump.timings.fetchMs, 0);
  assert.ok(metrics.lastJump.timings.renderMs > 0);
  assert.ok(metrics.counters.fetchMs > 0);
  assert.ok(metrics.counters.cacheMs > 0);
  assert.ok(metrics.counters.renderMs > 0);
  assert.equal(metrics.history.length, 2);
  assert.equal(metrics.history[0].cached, false);
  assert.equal(metrics.history[1].cached, true);
});

test('a jump upgrades an in-flight prefetch for the same page without refetching', async () => {
  const cache = new MemoryCacheProvider();
  const scheduler = makeScheduler(cache);
  const gate = deferred();
  let fetches = 0;
  const rendered = [];
  const pipeline = createPsPagePipeline({
    scheduler,
    provider: cache,
    concurrency: 1,
    fetchPageContent: async (page) => {
      fetches += 1;
      await gate.promise;
      return new Uint8Array([page]);
    },
    renderPage: async (page, vm, meta) => {
      rendered.push({ page, kind: meta.kind });
      return { page };
    },
  });
  const prefetch = pipeline.prefetch(8);
  await tick();
  const jump = pipeline.jump(8, { generation: 4 });
  assert.equal(fetches, 1, 'the upgraded task reuses the in-flight fetch');
  gate.resolve();
  const [prefetchResult, jumpResult] = await Promise.all([prefetch, jump]);
  assert.equal(prefetchResult, jumpResult, 'deduped requests share one promise');
  assert.equal(jumpResult.cancelled, false);
  assert.equal(jumpResult.prefetched, false);
  assert.equal(jumpResult.kind, 'jump');
  assert.deepEqual(rendered, [{ page: 8, kind: 'jump' }]);
  const metrics = pipeline.metrics();
  assert.equal(metrics.counters.deduped, 1);
  assert.equal(metrics.counters.upgraded, 1);
  assert.equal(metrics.counters.fetched, 1);
  assert.equal(metrics.counters.renders, 1);
  assert.equal(metrics.lastJump.page, 8);
});


test('cancelPending(page predicate) cancels only matching queued PS work', async () => {
  const cache = new MemoryCacheProvider();
  const scheduler = makeScheduler(cache);
  const gates = new Map();
  const rendered = [];
  const fetchPageContent = (page) => {
    const gate = deferred();
    gates.set(page, gate);
    return gate.promise.then(() => new Uint8Array([page]));
  };
  const pipeline = createPsPagePipeline({
    scheduler,
    provider: cache,
    concurrency: 1,
    fetchPageContent,
    renderPage: async (page) => {
      rendered.push(page);
      return { page };
    },
  });
  const p1 = pipeline.schedule(1, { priority: 2, kind: 'visible' });
  const p2 = pipeline.schedule(2, { priority: 2, kind: 'visible' });
  const p3 = pipeline.schedule(3, { priority: 2, kind: 'visible' });
  await tick();
  assert.deepEqual([...gates.keys()], [1], 'only page 1 is fetching');
  const cancelled = pipeline.cancelPending((task) => task.page === 1 || task.page === 2);
  assert.equal(cancelled, 2);
  // Page 1 is mid-fetch; resolving it lets the cancelled task settle, then
  // page 3 (not cancelled) is the only render that proceeds.
  gates.get(1).resolve();
  const [r1, r2] = await Promise.all([p1, p2]);
  assert.equal(r1.cancelled, true);
  assert.equal(r2.cancelled, true);
  await tick();
  assert.ok(gates.has(3));
  gates.get(3).resolve();
  const r3 = await p3;
  assert.equal(r3.cancelled, false);
  assert.equal(r3.page, 3);
  assert.deepEqual(rendered, [3]);
});
