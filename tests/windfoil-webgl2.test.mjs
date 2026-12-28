import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import {
  WINDIFOIL_FRAGMENT_SHADER,
  WINDIFOIL_INSTANCE_FLOATS,
  WINDIFOIL_MAX_TEXTURE_SIDE,
  WINDIFOIL_VERTEX_SHADER,
  windfoilTextureDims,
} from '../examples/windfoil-webgl2.js';

test('windfoil texture dims stay within the square table cap', () => {
  assert.deepEqual(windfoilTextureDims(0), { width: 1, height: 1 });
  assert.deepEqual(windfoilTextureDims(16), { width: 16, height: 1 });
  assert.deepEqual(windfoilTextureDims(WINDIFOIL_MAX_TEXTURE_SIDE + 1), {
    width: WINDIFOIL_MAX_TEXTURE_SIDE,
    height: 2,
  });
});

test('windfoil shaders are GLSL ES 3.00 and share one instance layout', () => {
  assert.equal(WINDIFOIL_INSTANCE_FLOATS, 16);
  assert.match(WINDIFOIL_VERTEX_SHADER, /^#version 300 es/);
  assert.match(WINDIFOIL_FRAGMENT_SHADER, /^#version 300 es/);
  assert.match(WINDIFOIL_FRAGMENT_SHADER, /u_curves/);
  assert.match(WINDIFOIL_FRAGMENT_SHADER, /u_rows/);
});

test('worker imports the windfoil WebGL2 renderer behind the opt-in flag', () => {
  const worker = readFileSync(new URL('../examples/worker.js', import.meta.url), 'utf8');
  assert.match(worker, /import \{ createWindfoilWebGL2 \} from '\.\/windfoil-webgl2\.js'/);
  assert.match(worker, /windfoilScene/);
  assert.match(worker, /renderer: 'windfoil'/);
  assert.match(worker, /windfoilFallback/);
});
