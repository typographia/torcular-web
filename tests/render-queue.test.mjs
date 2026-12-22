import assert from 'node:assert/strict';
import test from 'node:test';

import { PriorityQueue } from '../examples/render-queue.js';

test('lower priority jumps run before queued prefetch work', async () => {
  const queue = new PriorityQueue();
  const order = [];
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  const slow = (label, ms) => async () => {
    await new Promise((resolve) => setTimeout(resolve, ms));
    order.push(label);
  };

  const running = queue.enqueue(async () => {
    await gate;
    order.push('running');
  }, 5);
  const prefetch = queue.enqueue(slow('prefetch', 15), 5);
  const visible = queue.enqueue(slow('visible', 5), 2);
  const target = queue.enqueue(slow('target', 1), 0);
  release();
  await Promise.all([running, prefetch, visible, target]);

  assert.deepEqual(order, ['running', 'target', 'visible', 'prefetch']);
  assert.deepEqual(queue.stats(), { pending: 0, active: false, priorities: [] });
});

test('a task enqueued while one is running joins the next ordering', async () => {
  const queue = new PriorityQueue();
  const order = [];
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });

  const first = queue.enqueue(async () => {
    order.push('first');
    await gate;
  }, 5);
  const second = queue.enqueue(async () => {
    order.push('second');
  }, 2);

  // Enqueue a higher-priority jump after the queue has started the first job.
  await Promise.resolve();
  const jump = queue.enqueue(async () => {
    order.push('jump');
  }, 0);
  release();
  await Promise.all([first, second, jump]);

  assert.deepEqual(order, ['first', 'jump', 'second']);
});
