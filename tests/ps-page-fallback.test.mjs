import assert from 'node:assert/strict';
import test from 'node:test';

import { createPsPageFallback, runPageFallback } from '../examples/ps-page-fallback.js';

test('a page-content fetch error falls back to the worker and records the page', async () => {
  const deleted = [];
  const fallback = createPsPageFallback({
    deletePageContent: (page) => deleted.push(page),
    now: () => 123,
  });
  const workerCalls = [];
  let psCalls = 0;
  const result = await runPageFallback({
    page: 4,
    fallback,
    phase: 'fetch',
    renderPs: async () => {
      psCalls += 1;
      throw new Error('pdf content operator "Tr" is not lowered');
    },
    renderWorker: async (meta) => workerCalls.push(meta),
  });
  assert.equal(result.fallback, true);
  assert.equal(result.first, true);
  assert.equal(psCalls, 1);
  assert.equal(workerCalls.length, 1);
  assert.equal(workerCalls[0].fallback, true);
  assert.match(workerCalls[0].error.message, /not lowered/);
  assert.deepEqual(deleted, [4]);
  assert.deepEqual(fallback.metrics(), {
    pagesFallback: 1,
    retriesBlocked: 0,
    lastPage: 4,
    lastError: 'pdf content operator "Tr" is not lowered',
    lastPhase: 'fetch',
    pages: [4],
  });
  assert.equal(fallback.shouldUsePs(4), false);
  assert.equal(fallback.shouldUsePs(5), true);
});

test('a PS restore/render error falls back and the page is not retried forever', async () => {
  const deleted = [];
  const fallback = createPsPageFallback({
    deletePageContent: (page) => deleted.push(page),
    now: () => 200,
  });
  const workerCalls = [];
  let psCalls = 0;
  const renderPs = async () => {
    psCalls += 1;
    throw new Error('PS render failed');
  };
  const renderWorker = async (meta) => workerCalls.push(meta);

  const first = await runPageFallback({
    page: 2,
    fallback,
    phase: 'render',
    renderPs,
    renderWorker,
  });
  assert.equal(first.fallback, true);
  assert.equal(first.first, true);
  assert.equal(psCalls, 1);
  assert.equal(workerCalls.length, 1);
  assert.deepEqual(deleted, [2]);

  const second = await runPageFallback({
    page: 2,
    fallback,
    phase: 'render',
    renderPs,
    renderWorker,
  });
  assert.equal(second.fallback, true);
  assert.equal(second.prior, true);
  assert.equal(psCalls, 1, 'a known-bad page skips the PS path');
  assert.equal(workerCalls.length, 2, 'the worker path is still requested');
  assert.equal(workerCalls[1].prior, true);
  assert.match(workerCalls[1].error, /PS render failed/);
  assert.deepEqual(deleted, [2], 'cache invalidation runs once per page');
  const metrics = fallback.metrics();
  assert.equal(metrics.pagesFallback, 1);
  assert.equal(metrics.retriesBlocked, 1);
  assert.equal(metrics.lastPhase, 'render');
});

test('a successful PS page does not touch the fallback or worker path', async () => {
  const fallback = createPsPageFallback();
  const workerCalls = [];
  const result = await runPageFallback({
    page: 1,
    fallback,
    renderPs: async () => ({ page: 1, ok: true }),
    renderWorker: async (meta) => workerCalls.push(meta),
  });
  assert.equal(result.fallback, false);
  assert.deepEqual(result.result, { page: 1, ok: true });
  assert.equal(workerCalls.length, 0);
  assert.equal(fallback.shouldUsePs(1), true);
  assert.equal(fallback.metrics().pagesFallback, 0);
});
