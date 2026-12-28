// Windfoil WebGL2 renderer prototype (GLSL ES 3.00 port of the wgpu WGSL
// shader in crates/torcular-gpu/src/windfoil.rs).
//
// Usage:
//   import { createWindfoilWebGL2 } from './windfoil-webgl2.js';
//
//   const canvas = document.querySelector('canvas');   // or OffscreenCanvas
//   const renderer = createWindfoilWebGL2(canvas);     // or an existing WebGL2 context
//   const renderer = createWindfoilWebGL2(canvas, { preserveDrawingBuffer: true });
//
//   const target = renderer.createTarget(width, height); // optional offscreen FBO
//   const frame = renderer.render({
//     width, height,              // default: target size or canvas drawing buffer
//     target,                     // default: null -> default canvas framebuffer
//     curves,                     // Float32Array, RGBA32F texels (4 floats each):
//                                 //   [q1.x,q1.y,q2.x,q2.y, q3.x,q3.y,0,0] per piece
//     rows,                       // Uint32Array, RGBA32UI texels (4 u32 each):
//                                 //   [start,count,bits(density),bits(bxmin),
//                                 //    bits(bxmax),0,0,0] per band row
//     instances,                  // Float32Array, 16 floats per instance:
//                                 //   bbox[4], color[4], band[4], flags[4]
//     clearColor: [1, 1, 1, 1],   // premultiplied RGBA clear; null skips clear
//     readback: true,             // default true; false skips gl.readPixels
//     flipY: true,                // default true -> row 0 is the top row
//   });
//   frame.rgba has width * height * 4 premultiplied RGBA8 bytes.
//
// Tables can also be uploaded once with renderer.setTables(curves, rows) and
// renderer.setInstances(instances); render() then reuses them.  The textures
// use texelFetch (nearest, clamp) and do not need float-render extensions;
// only the default RGBA8 target is rendered to.  gl_VertexID builds the
// instanced triangle-strip quad, so no vertex quad buffer is needed.

export const WINDIFOIL_MAX_TEXTURE_SIDE = 4096;
export const WINDIFOIL_INSTANCE_FLOATS = 16;

export const WINDIFOIL_VERTEX_SHADER = `#version 300 es
precision highp float;
precision highp int;

layout(location = 0) in vec4 a_bbox;
layout(location = 1) in vec4 a_color;
layout(location = 2) in vec4 a_band;
layout(location = 3) in vec4 a_flags;

uniform vec2 u_res;

const float KERNEL_SKIRT_PX = 0.625;

flat out vec4 v_bbox;
flat out vec4 v_color;
flat out vec4 v_band;
flat out float v_fill_rule;

void main() {
    int vi = gl_VertexID;
    vec2 uv = vec2(float(vi & 1), float(vi >> 1));
    vec2 em = mix(
        a_bbox.xy - vec2(KERNEL_SKIRT_PX),
        a_bbox.zw + vec2(KERNEL_SKIRT_PX),
        uv
    );
    vec2 ndc = em / u_res * 2.0 - 1.0;
    gl_Position = vec4(ndc.x, -ndc.y, 0.0, 1.0);
    v_bbox = a_bbox;
    v_color = a_color;
    v_band = a_band;
    v_fill_rule = a_flags.x;
}
`;

export const WINDIFOIL_FRAGMENT_SHADER = `#version 300 es
precision highp float;
precision highp int;

uniform vec2 u_res;
uniform uint u_curves_w;
uniform uint u_rows_w;
uniform highp sampler2D u_curves;
uniform highp usampler2D u_rows;

const uint SORT_MIN = 4u;
const float GUARD_PX = 3.7;

flat in vec4 v_bbox;
flat in vec4 v_color;
flat in vec4 v_band;
flat in float v_fill_rule;

layout(location = 0) out vec4 o_color;

vec4 wselect(vec4 a, vec4 b, bvec4 cond) {
    return vec4(
        cond.x ? b.x : a.x,
        cond.y ? b.y : a.y,
        cond.z ? b.z : a.z,
        cond.w ? b.w : a.w
    );
}

vec4 load_curve_texel(uint index) {
    uint x = index % u_curves_w;
    uint y = index / u_curves_w;
    return texelFetch(u_curves, ivec2(int(x), int(y)), 0);
}

uvec4 load_row_texel(uint index) {
    uint x = index % u_rows_w;
    uint y = index / u_rows_w;
    return texelFetch(u_rows, ivec2(int(x), int(y)), 0);
}

float tri_wave(float t) {
    return 1.0 - abs(1.0 - (t - 2.0 * floor(t * 0.5)));
}

vec4 shade(vec4 color, float cov) {
    float a = color.a * cov;
    return vec4(color.rgb * a, a);
}

vec4 fold_shade(float f, float fill_rule, vec4 color) {
    float cov = fill_rule > 0.5 ? tri_wave(f) : min(abs(f), 1.0);
    return shade(color, cov);
}

float integrate_inside(vec2 a2, vec2 a1, float x0, float ta, float tb, float hx) {
    if (tb <= ta) {
        return 0.0;
    }
    float tm = 0.5 * (ta + tb);
    float d = 0.5 * (tb - ta);
    float x_mid = (a2.x * tm + a1.x) * tm + x0 + hx;
    vec2 dmid = 2.0 * a2 * tm + a1;
    return 2.0 * d * x_mid * dmid.y
        + (2.0 * d * d * d / 3.0) * (a2.x * dmid.y + 2.0 * a2.y * dmid.x);
}

float integrate_piece(vec2 q1, vec2 q2, vec2 q3, float lo, float hi, float hx) {
    vec2 a2 = q1 - 2.0 * q2 + q3;
    vec2 a1 = 2.0 * (q2 - q1);
    bool y_rising = q3.y >= q1.y;
    bool x_rising = q3.x >= q1.x;
    vec4 A2 = a2.yyxx;
    vec4 A1 = a1.yyxx;
    vec4 V = vec4(y_rising ? lo : hi, y_rising ? hi : lo, -hx, hx);
    bvec4 R = bvec4(y_rising, y_rising, x_rising, x_rising);
    vec4 SG = wselect(vec4(-1.0), vec4(1.0), R);
    vec4 C = q1.yyxx - V;
    bvec4 sat0 = greaterThanEqual(C * SG, vec4(0.0));
    bvec4 sat1 = lessThanEqual((q3.yyxx - V) * SG, vec4(0.0));
    vec4 disc = max(A1 * A1 - 4.0 * A2 * C, vec4(0.0));
    vec4 sq = sqrt(disc);
    vec4 qq = -0.5 * (A1 + wselect(-sq, sq, greaterThanEqual(A1, vec4(0.0))));
    bvec4 use_r1 = equal(lessThan(A1, vec4(0.0)), R);
    vec4 num = wselect(C, qq, use_r1);
    vec4 den = wselect(qq, A2, use_r1);
    bvec4 valid = notEqual(den, vec4(0.0));
    vec4 den_safe = wselect(vec4(1.0), den, valid);
    vec4 t_raw = clamp(
        wselect(vec4(0.0), num / den_safe, valid),
        vec4(0.0),
        vec4(1.0)
    );
    vec4 T = wselect(wselect(t_raw, vec4(1.0), sat1), vec4(0.0), sat0);
    if (T.y <= T.x) {
        return 0.0;
    }
    vec2 tc = clamp(T.zw, T.xx, T.yy);
    float t1 = x_rising ? tc.x : tc.y;
    float t2 = max(x_rising ? tc.y : tc.x, t1);
    float acc = integrate_inside(a2, a1, q1.x, t1, t2, hx);
    vec2 rab = x_rising ? vec2(t2, T.y) : vec2(T.x, t1);
    float d = max(rab.y - rab.x, 0.0);
    float tm = 0.5 * (rab.x + rab.y);
    acc = acc + d * (2.0 * a2.y * tm + a1.y) * (2.0 * hx);
    return acc;
}

float clipped_dy(float y1, float y3, float wlo, float whi) {
    return clamp(y3, wlo, whi) - clamp(y1, wlo, whi);
}

float integrate_band(uint start, uint count, vec2 rc, float wlo, float whi, float sx) {
    float acc = 0.0;
    float hx = sx * 0.5;
    bool sorted = count > SORT_MIN;
    float coord_ulp = max(abs(rc.x), abs(rc.y)) * 1.2e-7;
    for (uint i = 0u; i < count; i = i + 1u) {
        uint piece = start + i;
        vec4 t0 = load_curve_texel(piece * 2u);
        vec4 t1 = load_curve_texel(piece * 2u + 1u);
        vec2 q1 = t0.xy - rc;
        vec2 q3 = t1.xy - rc;
        float x_hull_max = max(q1.x, q3.x);
        if (x_hull_max <= -hx) {
            if (sorted) {
                break;
            }
            continue;
        }
        float py_lo = min(q1.y, q3.y);
        float py_hi = max(q1.y, q3.y);
        float lo = max(wlo, py_lo);
        float hi = min(whi, py_hi);
        if (hi <= lo) {
            continue;
        }
        float x_hull_min = min(q1.x, q3.x);
        if (x_hull_min >= hx) {
            acc = acc + sx * clipped_dy(q1.y, q3.y, wlo, whi);
            continue;
        }
        if (x_hull_max - x_hull_min + (py_hi - py_lo) <= coord_ulp * 16.0) {
            float xm = clamp((q1.x + q3.x) * 0.5, -hx, hx) + hx;
            acc = acc + xm * clipped_dy(q1.y, q3.y, wlo, whi);
            continue;
        }
        vec2 q2 = t0.zw - rc;
        acc = acc + integrate_piece(q1, q2, q3, lo, hi, hx);
    }
    return acc;
}

uint band_index(float dy, float invH, uint R) {
    return uint(clamp(floor(dy * invH), 0.0, float(R) - 1.0));
}

vec2 band_edges(float base, uint ri, float bandH) {
    return base + vec2(float(ri), float(ri) + 1.0) * bandH;
}

float overlap1d(float a0, float a1, float b0, float b1) {
    return max(min(a1, b1) - max(a0, b0), 0.0);
}

float integrate_face(vec4 band, float y0, vec2 rc, vec2 s) {
    uint rowBase = uint(band.x);
    uint R = uint(band.y);
    float bandH = band.z;
    float invH = band.w;
    float sy2 = s.y * 0.5;
    float dy0 = y0 - rc.y;
    uint ri0 = band_index(-dy0 - sy2, invH, R);
    uint ri1 = band_index(-dy0 + sy2, invH, R);
    float f_int = 0.0;
    for (uint ri = ri0; ri <= ri1; ri = ri + 1u) {
        float w_lo = -sy2;
        float w_hi = sy2;
        if (R > 1u) {
            vec2 e = band_edges(dy0, ri, bandH);
            w_lo = max(w_lo, e.x);
            w_hi = min(w_hi, e.y);
        }
        if (w_hi <= w_lo) {
            continue;
        }
        uvec4 row = load_row_texel((rowBase + ri) * 2u);
        f_int = f_int + integrate_band(row.x, row.y, rc, w_lo, w_hi, s.x);
    }
    return f_int;
}

float profile_face(vec4 band, vec4 bbox, vec2 rc, vec2 s) {
    vec2 pixLo = rc - s * 0.5;
    vec2 pixHi = rc + s * 0.5;
    if (overlap1d(pixLo.x, pixHi.x, bbox.x, bbox.z) <= 0.0) {
        return 0.0;
    }
    uint rowBase = uint(band.x);
    uint R = uint(band.y);
    float bandH = band.z;
    float invH = band.w;
    float y0 = bbox.y;
    uint ri0 = band_index(pixLo.y - y0, invH, R);
    uint ri1 = band_index(pixHi.y - y0, invH, R);
    float ink = 0.0;
    for (uint ri = ri0; ri <= ri1; ri = ri + 1u) {
        uvec4 t0 = load_row_texel((rowBase + ri) * 2u);
        uvec4 t1 = load_row_texel((rowBase + ri) * 2u + 1u);
        vec2 e = band_edges(y0, ri, bandH);
        float oy = overlap1d(pixLo.y, pixHi.y, e.x, e.y);
        float ox = overlap1d(
            pixLo.x,
            pixHi.x,
            uintBitsToFloat(t0.w),
            uintBitsToFloat(t1.x)
        );
        ink = ink + uintBitsToFloat(t0.z) * oy * ox;
    }
    return ink;
}

void main() {
    vec2 rc = vec2(gl_FragCoord.x, u_res.y - gl_FragCoord.y);
    vec2 s = max(fwidth(rc), vec2(1e-9));
    float f;
    if (all(greaterThanEqual(s * GUARD_PX, v_bbox.zw - v_bbox.xy))) {
        f = profile_face(v_band, v_bbox, rc, s) / (s.x * s.y);
    } else {
        f = integrate_face(v_band, v_bbox.y, rc, s) / (s.x * s.y);
    }
    o_color = fold_shade(f, v_fill_rule, v_color);
}
`;

function compileShader(gl, type, source, label) {
  const shader = gl.createShader(type);
  if (!shader) {
    throw new Error(`windfoil-webgl2: could not create ${label} shader`);
  }
  gl.shaderSource(shader, source);
  gl.compileShader(shader);
  if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
    const log = gl.getShaderInfoLog(shader) || 'unknown compile error';
    gl.deleteShader(shader);
    throw new Error(`windfoil-webgl2: ${label} shader compile failed:\n${log}`);
  }
  return shader;
}

function linkProgram(gl, vertexSource, fragmentSource) {
  const vertex = compileShader(gl, gl.VERTEX_SHADER, vertexSource, 'vertex');
  let fragment;
  try {
    fragment = compileShader(gl, gl.FRAGMENT_SHADER, fragmentSource, 'fragment');
    const program = gl.createProgram();
    if (!program) {
      throw new Error('windfoil-webgl2: could not create program');
    }
    gl.attachShader(program, vertex);
    gl.attachShader(program, fragment);
    gl.linkProgram(program);
    if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
      const log = gl.getProgramInfoLog(program) || 'unknown link error';
      gl.deleteProgram(program);
      throw new Error(`windfoil-webgl2: program link failed:\n${log}`);
    }
    return program;
  } finally {
    gl.deleteShader(vertex);
    if (fragment) {
      gl.deleteShader(fragment);
    }
  }
}

export function windfoilTextureDims(texelCount) {
  const texels = Math.max(1, Math.floor(Number(texelCount) || 0));
  const width = Math.max(1, Math.min(texels, WINDIFOIL_MAX_TEXTURE_SIDE));
  const height = Math.max(1, Math.ceil(texels / width));
  return { width, height };
}

function asFloat32(values, label) {
  if (values instanceof Float32Array) {
    return values;
  }
  if (Array.isArray(values)) {
    return new Float32Array(values);
  }
  if (ArrayBuffer.isView(values)) {
    return new Float32Array(values);
  }
  throw new TypeError(`windfoil-webgl2: ${label} must be a Float32Array or array`);
}

function asUint32(values, label) {
  if (values instanceof Uint32Array) {
    return values;
  }
  if (Array.isArray(values) || ArrayBuffer.isView(values)) {
    return Uint32Array.from(values);
  }
  throw new TypeError(`windfoil-webgl2: ${label} must be a Uint32Array or array`);
}

function configureTableTexture(gl, texture) {
  gl.bindTexture(gl.TEXTURE_2D, texture);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_BASE_LEVEL, 0);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAX_LEVEL, 0);
}

/**
 * Creates a windfoil WebGL2 renderer on an existing WebGL2RenderingContext, or
 * obtains one from an HTMLCanvasElement / OffscreenCanvas.
 */
export function createWindfoilWebGL2(targetOrGl, options = {}) {
  let gl;
  if (targetOrGl && typeof targetOrGl.getContext === 'function') {
    gl = targetOrGl.getContext('webgl2', {
      alpha: true,
      depth: false,
      stencil: false,
      antialias: false,
      premultipliedAlpha: true,
      preserveDrawingBuffer: options.preserveDrawingBuffer === true,
    });
    if (!gl) {
      throw new Error('windfoil-webgl2: WebGL2 context unavailable');
    }
  } else {
    gl = targetOrGl;
  }
  if (
    !gl ||
    typeof gl.createShader !== 'function' ||
    typeof gl.createVertexArray !== 'function' ||
    typeof gl.texImage3D !== 'function'
  ) {
    throw new TypeError('windfoil-webgl2: expected a WebGL2RenderingContext or canvas');
  }

  const program = linkProgram(gl, WINDIFOIL_VERTEX_SHADER, WINDIFOIL_FRAGMENT_SHADER);
  const attrib = {
    bbox: gl.getAttribLocation(program, 'a_bbox'),
    color: gl.getAttribLocation(program, 'a_color'),
    band: gl.getAttribLocation(program, 'a_band'),
    flags: gl.getAttribLocation(program, 'a_flags'),
  };
  if (attrib.bbox < 0 || attrib.color < 0 || attrib.band < 0 || attrib.flags < 0) {
    gl.deleteProgram(program);
    throw new Error('windfoil-webgl2: vertex attributes not found');
  }
  const uniform = {
    res: gl.getUniformLocation(program, 'u_res'),
    curvesW: gl.getUniformLocation(program, 'u_curves_w'),
    rowsW: gl.getUniformLocation(program, 'u_rows_w'),
    curves: gl.getUniformLocation(program, 'u_curves'),
    rows: gl.getUniformLocation(program, 'u_rows'),
  };
  if (!uniform.res || !uniform.curvesW || !uniform.rowsW || !uniform.curves || !uniform.rows) {
    gl.deleteProgram(program);
    throw new Error('windfoil-webgl2: uniforms not found');
  }

  const vao = gl.createVertexArray();
  const instanceBuffer = gl.createBuffer();
  const curvesTexture = gl.createTexture();
  const rowsTexture = gl.createTexture();
  if (!vao || !instanceBuffer || !curvesTexture || !rowsTexture) {
    gl.deleteProgram(program);
    throw new Error('windfoil-webgl2: could not allocate GL resources');
  }

  gl.bindVertexArray(vao);
  gl.bindBuffer(gl.ARRAY_BUFFER, instanceBuffer);
  const stride = WINDIFOIL_INSTANCE_FLOATS * 4;
  const locations = [attrib.bbox, attrib.color, attrib.band, attrib.flags];
  for (let index = 0; index < locations.length; index += 1) {
    gl.enableVertexAttribArray(locations[index]);
    gl.vertexAttribPointer(locations[index], 4, gl.FLOAT, false, stride, index * 16);
    gl.vertexAttribDivisor(locations[index], 1);
  }
  gl.bindVertexArray(null);

  gl.useProgram(program);
  gl.uniform1i(uniform.curves, 0);
  gl.uniform1i(uniform.rows, 1);

  for (const texture of [curvesTexture, rowsTexture]) {
    configureTableTexture(gl, texture);
    gl.texImage2D(
      gl.TEXTURE_2D,
      0,
      texture === curvesTexture ? gl.RGBA32F : gl.RGBA32UI,
      1,
      1,
      0,
      texture === curvesTexture ? gl.RGBA : gl.RGBA_INTEGER,
      texture === curvesTexture ? gl.FLOAT : gl.UNSIGNED_INT,
      null,
    );
  }
  gl.bindTexture(gl.TEXTURE_2D, null);

  let curvesW = 1;
  let rowsW = 1;
  let instanceCount = 0;
  let tablesReady = false;
  let disposed = false;

  function assertLive() {
    if (disposed) {
      throw new Error('windfoil-webgl2: renderer has been disposed');
    }
  }

  function setTables(curves, rows) {
    assertLive();
    if (curves === undefined || rows === undefined) {
      throw new TypeError('windfoil-webgl2: setTables needs both curves and rows');
    }
    const curveData = asFloat32(curves, 'curves');
    const rowData = asUint32(rows, 'rows');
    if (curveData.length % 4 !== 0) {
      throw new RangeError('windfoil-webgl2: curves length must be a multiple of 4');
    }
    if (rowData.length % 4 !== 0) {
      throw new RangeError('windfoil-webgl2: rows length must be a multiple of 4');
    }
    const curveDims = windfoilTextureDims(Math.max(1, curveData.length / 4));
    const rowDims = windfoilTextureDims(Math.max(1, rowData.length / 4));
    const maxSide = gl.getParameter(gl.MAX_TEXTURE_SIZE) || WINDIFOIL_MAX_TEXTURE_SIDE;
    if (
      curveDims.width > maxSide ||
      curveDims.height > maxSide ||
      rowDims.width > maxSide ||
      rowDims.height > maxSide
    ) {
      throw new RangeError('windfoil-webgl2: table exceeds WebGL2 texture limits');
    }
    const paddedCurves = new Float32Array(curveDims.width * curveDims.height * 4);
    paddedCurves.set(curveData);
    const paddedRows = new Uint32Array(rowDims.width * rowDims.height * 4);
    paddedRows.set(rowData);

    gl.pixelStorei(gl.UNPACK_ALIGNMENT, 4);
    gl.activeTexture(gl.TEXTURE0);
    configureTableTexture(gl, curvesTexture);
    gl.texImage2D(
      gl.TEXTURE_2D,
      0,
      gl.RGBA32F,
      curveDims.width,
      curveDims.height,
      0,
      gl.RGBA,
      gl.FLOAT,
      paddedCurves,
    );
    gl.activeTexture(gl.TEXTURE1);
    configureTableTexture(gl, rowsTexture);
    gl.texImage2D(
      gl.TEXTURE_2D,
      0,
      gl.RGBA32UI,
      rowDims.width,
      rowDims.height,
      0,
      gl.RGBA_INTEGER,
      gl.UNSIGNED_INT,
      paddedRows,
    );
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, null);
    gl.activeTexture(gl.TEXTURE1);
    gl.bindTexture(gl.TEXTURE_2D, null);

    curvesW = curveDims.width;
    rowsW = rowDims.width;
    tablesReady = true;
    return { curvesW, rowsW };
  }

  function setInstances(instances) {
    assertLive();
    const data = asFloat32(instances, 'instances');
    if (data.length % WINDIFOIL_INSTANCE_FLOATS !== 0) {
      throw new RangeError('windfoil-webgl2: instances length must be a multiple of 16');
    }
    gl.bindBuffer(gl.ARRAY_BUFFER, instanceBuffer);
    gl.bufferData(gl.ARRAY_BUFFER, data, gl.DYNAMIC_DRAW);
    gl.bindBuffer(gl.ARRAY_BUFFER, null);
    instanceCount = data.length / WINDIFOIL_INSTANCE_FLOATS;
    return instanceCount;
  }

  function createTarget(width, height) {
    assertLive();
    const w = Math.floor(Number(width));
    const h = Math.floor(Number(height));
    if (!(w > 0 && h > 0)) {
      throw new RangeError('windfoil-webgl2: target size must be positive');
    }
    const maxSide = gl.getParameter(gl.MAX_TEXTURE_SIZE) || WINDIFOIL_MAX_TEXTURE_SIDE;
    if (w > maxSide || h > maxSide) {
      throw new RangeError('windfoil-webgl2: target exceeds WebGL2 texture limits');
    }
    const texture = gl.createTexture();
    const framebuffer = gl.createFramebuffer();
    if (!texture || !framebuffer) {
      gl.deleteTexture(texture);
      gl.deleteFramebuffer(framebuffer);
      throw new Error('windfoil-webgl2: could not allocate render target');
    }
    const previousFramebuffer = gl.getParameter(gl.FRAMEBUFFER_BINDING);
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, texture);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, w, h, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
    gl.bindTexture(gl.TEXTURE_2D, null);
    gl.bindFramebuffer(gl.FRAMEBUFFER, framebuffer);
    gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, texture, 0);
    const status = gl.checkFramebufferStatus(gl.FRAMEBUFFER);
    gl.bindFramebuffer(gl.FRAMEBUFFER, previousFramebuffer);
    if (status !== gl.FRAMEBUFFER_COMPLETE) {
      gl.deleteFramebuffer(framebuffer);
      gl.deleteTexture(texture);
      throw new Error(`windfoil-webgl2: framebuffer incomplete (0x${status.toString(16)})`);
    }
    return { framebuffer, texture, width: w, height: h };
  }

  function disposeTarget(target) {
    if (!target) {
      return;
    }
    gl.deleteFramebuffer(target.framebuffer);
    gl.deleteTexture(target.texture);
    target.framebuffer = null;
    target.texture = null;
  }

  function render(renderOptions = {}) {
    assertLive();
    if (typeof gl.isContextLost === 'function' && gl.isContextLost()) {
      throw new Error('windfoil-webgl2: WebGL2 context lost');
    }
    const hasCurves = renderOptions.curves !== undefined;
    const hasRows = renderOptions.rows !== undefined;
    if (hasCurves || hasRows) {
      if (!hasCurves || !hasRows) {
        throw new TypeError('windfoil-webgl2: render needs both curves and rows');
      }
      setTables(renderOptions.curves, renderOptions.rows);
    }
    if (renderOptions.instances !== undefined) {
      setInstances(renderOptions.instances);
    }

    const target = renderOptions.target || null;
    let width;
    let height;
    if (target) {
      if (renderOptions.width !== undefined && renderOptions.width !== target.width) {
        throw new RangeError('windfoil-webgl2: render width does not match target');
      }
      if (renderOptions.height !== undefined && renderOptions.height !== target.height) {
        throw new RangeError('windfoil-webgl2: render height does not match target');
      }
      width = target.width;
      height = target.height;
    } else {
      width = Math.floor(renderOptions.width ?? gl.drawingBufferWidth);
      height = Math.floor(renderOptions.height ?? gl.drawingBufferHeight);
      if (!(width > 0 && height > 0)) {
        throw new RangeError('windfoil-webgl2: render size must be positive');
      }
      const canvas = gl.canvas;
      if (canvas && (canvas.width !== width || canvas.height !== height)) {
        canvas.width = width;
        canvas.height = height;
      }
    }

    gl.bindFramebuffer(gl.FRAMEBUFFER, target ? target.framebuffer : null);
    gl.viewport(0, 0, width, height);
    gl.disable(gl.DEPTH_TEST);
    gl.disable(gl.CULL_FACE);
    gl.disable(gl.SCISSOR_TEST);
    gl.colorMask(true, true, true, true);

    const clearColor = renderOptions.clearColor === undefined
      ? [1, 1, 1, 1]
      : renderOptions.clearColor;
    if (clearColor !== null) {
      gl.clearColor(clearColor[0], clearColor[1], clearColor[2], clearColor[3]);
      gl.clear(gl.COLOR_BUFFER_BIT);
    }

    if (instanceCount > 0) {
      if (!tablesReady) {
        throw new Error('windfoil-webgl2: tables must be uploaded before drawing');
      }
      gl.useProgram(program);
      gl.enable(gl.BLEND);
      gl.blendEquationSeparate(gl.FUNC_ADD, gl.FUNC_ADD);
      gl.blendFuncSeparate(
        gl.ONE,
        gl.ONE_MINUS_SRC_ALPHA,
        gl.ONE,
        gl.ONE_MINUS_SRC_ALPHA,
      );
      gl.activeTexture(gl.TEXTURE0);
      gl.bindTexture(gl.TEXTURE_2D, curvesTexture);
      gl.activeTexture(gl.TEXTURE1);
      gl.bindTexture(gl.TEXTURE_2D, rowsTexture);
      gl.uniform1i(uniform.curves, 0);
      gl.uniform1i(uniform.rows, 1);
      gl.uniform2f(uniform.res, width, height);
      gl.uniform1ui(uniform.curvesW, curvesW);
      gl.uniform1ui(uniform.rowsW, rowsW);
      gl.bindVertexArray(vao);
      gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, instanceCount);
      gl.bindVertexArray(null);
    }

    if (renderOptions.readback === false) {
      gl.bindFramebuffer(gl.FRAMEBUFFER, null);
      return { width, height, rgba: null };
    }
    const raw = new Uint8Array(width * height * 4);
    gl.readPixels(0, 0, width, height, gl.RGBA, gl.UNSIGNED_BYTE, raw);
    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    if (renderOptions.flipY === false) {
      return { width, height, rgba: raw };
    }
    const rgba = new Uint8Array(raw.length);
    const rowBytes = width * 4;
    for (let y = 0; y < height; y += 1) {
      const source = (height - 1 - y) * rowBytes;
      rgba.set(raw.subarray(source, source + rowBytes), y * rowBytes);
    }
    return { width, height, rgba };
  }

  function dispose() {
    if (disposed) {
      return;
    }
    disposed = true;
    gl.deleteProgram(program);
    gl.deleteVertexArray(vao);
    gl.deleteBuffer(instanceBuffer);
    gl.deleteTexture(curvesTexture);
    gl.deleteTexture(rowsTexture);
  }

  return {
    gl,
    program,
    setTables,
    setInstances,
    createTarget,
    disposeTarget,
    render,
    dispose,
  };
}

export const createWindfoilRenderer = createWindfoilWebGL2;
