// ORT-Web layout-detection channel.
//
// Browser/Node hosts that already loaded `onnxruntime-web` (or a compatible
// ORT module with `Tensor` and `InferenceSession`) call `detectPage`:
//
//   import { detectPage, loadSession } from './layout-ort-web.js';
//   const ort = await import('onnxruntime-web');
//   const session = await loadSession(ort, modelBytes);
//   const page = await detectPage({ ort, session, document, page: 1,
//                                   dpi: 150, labels });
//
// The preprocessing matches `torcular layout detect` (800x800 BGR without
// aspect ratio, `/255`, PaddleDetection tensors) and the output is the
// bottom-left page-point `LayoutAnalysis` contract consumed by
// `translate-dual --analysis`.  No dependency is imported here: the caller
// supplies the ORT-Web module so the rest of the engine keeps zero JS deps.

export const MODEL_INPUT_WIDTH = 800;
export const MODEL_INPUT_HEIGHT = 800;
const MAX_TILE = 4096;

/** Converts straight-alpha RGBA pixels to the model's 1x3x800x800 BGR tensor. */
export function imageTensor(rgba, width, height) {
  if (rgba.length < width * height * 4) {
    throw new Error(`imageTensor: need ${width * height * 4} RGBA bytes, got ${rgba.length}`);
  }
  const plane = MODEL_INPUT_WIDTH * MODEL_INPUT_HEIGHT;
  const output = new Float32Array(3 * plane);
  // PaddleDetection's image pipeline consumes BGR.
  const channels = [2, 1, 0];
  for (let channel = 0; channel < 3; channel += 1) {
    const channelPlane = bilinearFromChannel(
      rgba,
      width,
      height,
      MODEL_INPUT_WIDTH,
      MODEL_INPUT_HEIGHT,
      channels[channel],
      4,
    );
    output.set(channelPlane, channel * plane);
  }
  return output;
}

function bilinearFromChannel(source, width, height, targetWidth, targetHeight, channel, stride) {
  const output = new Float32Array(targetWidth * targetHeight);
  for (let y = 0; y < targetHeight; y += 1) {
    const sourceY = ((y + 0.5) * height) / targetHeight - 0.5;
    const y0 = Math.max(0, Math.floor(sourceY));
    const y1 = Math.min(height - 1, y0 + 1);
    const wy = Math.min(1, Math.max(0, sourceY - y0));
    for (let x = 0; x < targetWidth; x += 1) {
      const sourceX = ((x + 0.5) * width) / targetWidth - 0.5;
      const x0 = Math.max(0, Math.floor(sourceX));
      const x1 = Math.min(width - 1, x0 + 1);
      const wx = Math.min(1, Math.max(0, sourceX - x0));
      const top =
        source[(y0 * width + x0) * stride + channel] * (1 - wx) +
        source[(y0 * width + x1) * stride + channel] * wx;
      const bottom =
        source[(y1 * width + x0) * stride + channel] * (1 - wx) +
        source[(y1 * width + x1) * stride + channel] * wx;
      output[y * targetWidth + x] = (top * (1 - wy) + bottom * wy) / 255;
    }
  }
  return output;
}

function shapeRows(shape) {
  if (!shape || shape.length === 0) throw new Error('layout tensor has no shape');
  const rowWidth = shape[shape.length - 1];
  if (rowWidth !== 6 && rowWidth !== 7) {
    throw new Error(`layout tensor row width ${rowWidth}, expected 6 or 7`);
  }
  let rows = 1;
  for (let index = 0; index < shape.length - 1; index += 1) rows *= shape[index];
  return { rows, rowWidth };
}

/**
 * Decodes ORT-Web box rows into a portable `LayoutAnalysis` page (PDF points,
 * bottom-left origin, clamped boxes, reading order, confidence).
 */
export function decodeLayoutRows(shape, data, meta) {
  const { rows, rowWidth } = shapeRows(shape);
  const {
    labels = [],
    page = 1,
    dpi = 150,
    widthPt,
    heightPt,
    scoreThreshold = 0.5,
    count = null,
  } = meta;
  const limit = count === null ? rows : Math.min(rows, Math.max(0, Number(count)));
  if (data.length < rows * rowWidth) {
    throw new Error(`layout tensor has ${data.length} values, expected ${rows * rowWidth}`);
  }
  const pixelsPerPoint = dpi / 72;
  const regions = [];
  for (let row = 0; row < limit; row += 1) {
    const base = row * rowWidth;
    const score = data[base + 1];
    if (score < scoreThreshold) continue;
    const classId = Math.max(0, Math.trunc(data[base]));
    const readOrder = rowWidth >= 7 ? Math.round(data[base + 6]) : row;
    const left = Math.min(widthPt, Math.max(0, data[base + 2] / pixelsPerPoint));
    const right = Math.min(widthPt, Math.max(0, data[base + 4] / pixelsPerPoint));
    const topFromTop = Math.min(heightPt, Math.max(0, data[base + 3] / pixelsPerPoint));
    const bottomFromTop = Math.min(heightPt, Math.max(0, data[base + 5] / pixelsPerPoint));
    regions.push({
      label: labels[classId] ?? String(classId),
      bbox: [left, heightPt - bottomFromTop, right, heightPt - topFromTop],
      order: readOrder >= 0 ? readOrder : null,
      confidence: Math.min(1, Math.max(0, score)),
      lines: [],
    });
  }
  regions.sort((a, b) => {
    if (a.order !== b.order) {
      if (a.order === null) return 1;
      if (b.order === null) return -1;
      return a.order - b.order;
    }
    if (a.bbox[1] !== b.bbox[1]) return a.bbox[1] - b.bbox[1];
    return a.bbox[0] - b.bbox[0];
  });
  return { page, regions, tables: [] };
}

/** Creates an ORT-Web inference session from model bytes. */
export async function loadSession(ort, modelBytes, options = {}) {
  return ort.InferenceSession.create(modelBytes, {
    executionProviders: options.executionProviders ?? ['wasm'],
    ...options,
  });
}

/** Renders one TorcularDocument page and runs layout detection through ORT-Web. */
export async function detectPage({
  ort,
  session,
  document,
  page = 1,
  dpi = 150,
  labels = [],
  scoreThreshold = 0.5,
}) {
  const size = document.page_size(page, dpi);
  const width = size[0];
  const height = size[1];
  if (!(width > 0 && height > 0)) throw new Error(`page ${page}: empty raster`);
  const tile = Math.max(width, height);
  if (tile > MAX_TILE) {
    throw new Error(`page ${page}: ${width}x${height} exceeds the ${MAX_TILE}px tile limit`);
  }
  const rgba = document.render_tile(page, dpi, 0, 0, tile);
  const expected = width * height * 4;
  if (rgba.length !== expected) {
    throw new Error(`page ${page}: render_tile returned ${rgba.length}, expected ${expected}`);
  }
  const image = imageTensor(rgba, width, height);
  const feeds = {
    im_shape: new ort.Tensor(
      'float32',
      new Float32Array([MODEL_INPUT_HEIGHT, MODEL_INPUT_WIDTH]),
      [1, 2],
    ),
    image: new ort.Tensor('float32', image, [1, 3, MODEL_INPUT_HEIGHT, MODEL_INPUT_WIDTH]),
    scale_factor: new ort.Tensor(
      'float32',
      new Float32Array([MODEL_INPUT_HEIGHT / height, MODEL_INPUT_WIDTH / width]),
      [1, 2],
    ),
  };
  const outputs = await session.run(feeds);
  const values = Object.values(outputs);
  if (values.length === 0) throw new Error('ORT-Web model produced no outputs');
  const boxes = values[0];
  const countTensor = values.find(
    (tensor, index) => index > 0 && tensor?.type === 'int64' && tensor.data?.length,
  );
  const count = countTensor ? Number(countTensor.data[0]) : null;
  const pixelsPerPoint = dpi / 72;
  const pageResult = decodeLayoutRows(boxes.dims, boxes.data, {
    labels,
    page,
    dpi,
    widthPt: width / pixelsPerPoint,
    heightPt: height / pixelsPerPoint,
    scoreThreshold,
    count,
  });
  return pageResult;
}
