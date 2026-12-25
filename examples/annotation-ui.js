// Pure helpers for the viewer annotation editor and XFDF panel.
// No DOM access: viewer.js owns the elements, Node tests drive these helpers.

export const ANNOTATION_TYPES = [
  { value: 'highlight', label: 'Highlight' },
  { value: 'underline', label: 'Underline' },
  { value: 'strikeout', label: 'Strikeout' },
  { value: 'squiggly', label: 'Squiggly' },
  { value: 'ink', label: 'Ink' },
  { value: 'freetext', label: 'Free text' },
  { value: 'caret', label: 'Caret' },
  { value: 'textstamp', label: 'Text stamp' },
  { value: 'square', label: 'Square' },
  { value: 'circle', label: 'Circle' },
];

const HIDDEN_SUBTYPES = new Set(['link', 'widget', 'popup']);

function finiteNumber(value, name, { min = -Infinity, max = Infinity, exclusiveMin = false } = {}) {
  const number = Number(value);
  if (!Number.isFinite(number)) throw new Error(`${name} must be a finite number`);
  if (exclusiveMin ? number <= min : number < min) throw new Error(`${name} is too small`);
  if (number > max) throw new Error(`${name} is too large`);
  return number;
}

export function hexToRgb(hex) {
  const text = String(hex ?? '').trim();
  const match = /^#?([0-9a-f]{6})$/i.exec(text);
  if (!match) throw new Error('color must be #rrggbb');
  const value = Number.parseInt(match[1], 16);
  return [((value >> 16) & 0xff) / 255, ((value >> 8) & 0xff) / 255, (value & 0xff) / 255];
}

export function rgbToHex(color) {
  const values = normalizeColor(color);
  return `#${values
    .map((component) => Math.round(component * 255).toString(16).padStart(2, '0'))
    .join('')}`;
}

export function normalizeColor(color, name = 'color') {
  if (!Array.isArray(color) || color.length !== 3) {
    throw new Error(`${name} must be [r, g, b]`);
  }
  return color.map((component, index) =>
    finiteNumber(component, `${name}[${index}]`, { min: 0, max: 1 }),
  );
}

export function rectValues(rect, name = 'rect') {
  const values = Array.isArray(rect)
    ? rect
    : rect && typeof rect === 'object'
      ? [rect.left, rect.top, rect.width, rect.height]
      : null;
  if (!values || values.length !== 4) throw new Error(`${name} must be [left, top, width, height]`);
  const [left, top, width, height] = values.map((value, index) =>
    finiteNumber(value, `${name}[${index}]`),
  );
  return [left, top, width, height];
}

export function parseRectText(text) {
  const parts = String(text ?? '')
    .split(/[\s,]+/)
    .filter(Boolean)
    .map((part) => Number(part));
  if (parts.length !== 4 || parts.some((value) => !Number.isFinite(value))) {
    throw new Error('rect must be four numbers: left,top,width,height');
  }
  return parts;
}

export function formatRectText(rect) {
  const [left, top, width, height] = rectValues(rect);
  const format = (value) => String(Math.round(value * 100) / 100);
  return [left, top, width, height].map(format).join(',');
}

export function parseInkStrokes(text) {
  const source = String(text ?? '').trim();
  if (!source) throw new Error('ink needs at least one stroke');
  const strokes = [];
  for (const segment of source.split(/[;\n]+/)) {
    const trimmed = segment.trim();
    if (!trimmed) continue;
    const points = [];
    for (const token of trimmed.split(/\s+/)) {
      const pair = token.split(',');
      if (pair.length !== 2) throw new Error('ink points must be x,y pairs');
      const x = Number(pair[0]);
      const y = Number(pair[1]);
      if (!Number.isFinite(x) || !Number.isFinite(y)) {
        throw new Error('ink points must be finite numbers');
      }
      points.push([x, y]);
    }
    if (points.length < 2) throw new Error('each ink stroke needs at least two points');
    strokes.push(points);
  }
  if (strokes.length === 0) throw new Error('ink needs at least one stroke');
  return strokes;
}

export function displayToUserMatrixFromGeometry(geometry) {
  if (!geometry || !Array.isArray(geometry.view) || geometry.view.length !== 4) {
    throw new Error('page geometry is missing');
  }
  const [left, bottom, right, top] = geometry.view.map((value) => Number(value));
  const rotate = ((Math.round(Number(geometry.rotate) || 0) % 360) + 360) % 360;
  switch (rotate) {
    case 90:
      return [0, 1, 1, 0, bottom, left];
    case 180:
      return [-1, 0, 0, 1, right, bottom];
    case 270:
      return [0, -1, -1, 0, top, right];
    case 0:
      return [1, 0, 0, -1, left, top];
    default:
      throw new Error(`unsupported page rotation ${rotate}`);
  }
}

function validMatrix(matrix) {
  return (
    Array.isArray(matrix) &&
    matrix.length === 6 &&
    matrix.every((value) => Number.isFinite(Number(value)))
  );
}

export function applyUserMatrix(matrix, point) {
  if (!validMatrix(matrix)) throw new Error('page matrix is not ready');
  const [x, y] = point;
  const [a, b, c, d, e, f] = matrix;
  return [a * x + b * y + e, c * x + d * y + f];
}

export function displayPointToUser(matrix, point) {
  if (!Array.isArray(point) || point.length !== 2) throw new Error('point must be [x, y]');
  const [x, y] = point.map((value) => finiteNumber(value, 'point'));
  return applyUserMatrix(matrix, [x, y]);
}

export function displayRectToUser(matrix, rect) {
  const [left, top, width, height] = rectValues(rect);
  if (width <= 0 || height <= 0) throw new Error('rect must have positive width and height');
  const corners = [
    displayPointToUser(matrix, [left, top]),
    displayPointToUser(matrix, [left + width, top]),
    displayPointToUser(matrix, [left, top + height]),
    displayPointToUser(matrix, [left + width, top + height]),
  ];
  const xs = corners.map((point) => point[0]);
  const ys = corners.map((point) => point[1]);
  return [Math.min(...xs), Math.min(...ys), Math.max(...xs), Math.max(...ys)];
}

export function userBounds(points, pad = 0) {
  if (!Array.isArray(points) || points.length === 0) throw new Error('annotation has no points');
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (const point of points) {
    const x = finiteNumber(point?.[0], 'point x');
    const y = finiteNumber(point?.[1], 'point y');
    minX = Math.min(minX, x);
    minY = Math.min(minY, y);
    maxX = Math.max(maxX, x);
    maxY = Math.max(maxY, y);
  }
  if (maxX <= minX) {
    minX -= pad;
    maxX += pad;
  }
  if (maxY <= minY) {
    minY -= pad;
    maxY += pad;
  }
  if (maxX <= minX) minX -= 0.5;
  if (maxX <= minX) maxX += 0.5;
  if (maxY <= minY) minY -= 0.5;
  if (maxY <= minY) maxY += 0.5;
  return [minX, minY, maxX, maxY];
}

export function stampNameFromText(text) {
  const raw = String(text ?? '').trim();
  if (!raw) return 'Draft';
  const word = raw.split(/\s+/)[0].replace(/[^A-Za-z0-9]/g, '');
  if (!word) return 'Draft';
  return word[0].toUpperCase() + word.slice(1).toLowerCase();
}

export function annotationCapabilities(subtype) {
  const key = String(subtype ?? '').trim().toLowerCase();
  const empty = {
    edit: true,
    delete: true,
    contents: false,
    color: false,
    opacity: false,
    width: false,
    rect: false,
    fontSize: false,
    strokes: false,
    background: false,
    borderColor: false,
    borderStyle: false,
    align: false,
    regenerate: false,
  };
  if (HIDDEN_SUBTYPES.has(key)) {
    return { ...empty, edit: false, delete: false };
  }
  switch (key) {
    case 'highlight':
    case 'underline':
    case 'strikeout':
    case 'squiggly':
    case 'square':
    case 'circle':
      return {
        ...empty,
        contents: true,
        color: true,
        opacity: true,
        width: true,
        rect: true,
        regenerate: true,
      };
    case 'freetext':
      return {
        ...empty,
        contents: true,
        color: true,
        opacity: true,
        width: true,
        rect: true,
        fontSize: true,
        background: true,
        borderColor: true,
        borderStyle: true,
        align: true,
        regenerate: true,
      };
    case 'ink':
      return {
        ...empty,
        color: true,
        opacity: true,
        width: true,
        rect: true,
        strokes: true,
        regenerate: true,
      };
    case 'caret':
      return {
        ...empty,
        contents: true,
        color: true,
        opacity: true,
        width: true,
        rect: true,
        regenerate: true,
      };
    case 'stamp':
      return {
        ...empty,
        contents: true,
        color: true,
        opacity: true,
        width: true,
        rect: true,
        regenerate: true,
      };
    case 'text':
      return {
        ...empty,
        contents: true,
        color: true,
        opacity: true,
        width: true,
        rect: true,
        regenerate: true,
      };
    default:
      return { ...empty, edit: false };
  }
}

export function visibleAnnotations(annotations) {
  if (!Array.isArray(annotations)) return [];
  return annotations.filter(
    (annotation) =>
      !HIDDEN_SUBTYPES.has(String(annotation?.subtype ?? '').trim().toLowerCase()),
  );
}

export function annotationHasId(annotation) {
  const id = annotation?.id;
  return (
    Array.isArray(id) &&
    id.length === 2 &&
    Number.isInteger(id[0]) &&
    Number.isInteger(id[1]) &&
    id[0] >= 0 &&
    id[0] <= 0xffffffff &&
    id[1] >= 0 &&
    id[1] <= 65535
  );
}

export function annotationSummary(annotation) {
  const subtype = String(annotation?.subtype ?? 'Annotation');
  const contents = String(annotation?.contents ?? '')
    .replace(/\s+/g, ' ')
    .trim();
  if (!contents) return subtype;
  return `${subtype} — ${contents.length > 60 ? `${contents.slice(0, 57)}...` : contents}`;
}

function annotationId(id, name = 'id') {
  if (!Array.isArray(id) || id.length !== 2) throw new Error(`${name} must be [object, generation]`);
  const object = finiteNumber(id[0], `${name}[0]`, { min: 0, max: 0xffffffff });
  const generation = finiteNumber(id[1], `${name}[1]`, { min: 0, max: 65535 });
  if (!Number.isInteger(object) || !Number.isInteger(generation)) {
    throw new Error(`${name} must contain integers`);
  }
  return [object, generation];
}

export function buildAnnotationCreateRequest(options = {}) {
  const type = String(options.type ?? '').trim().toLowerCase();
  const page = finiteNumber(options.page, 'page', { min: 1, max: 1000000 });
  if (!Number.isInteger(page)) throw new Error('page must be a positive integer');
  const incremental = Boolean(options.incremental);

  if (type === 'freetext') {
    const rect = rectValues(options.rect);
    const [left, top, width, height] = rect;
    if (width <= 0 || height <= 0) throw new Error('freetext rect must be positive');
    const text = String(options.text ?? '');
    if (!text.trim()) throw new Error('FreeText needs text');
    const color = normalizeColor(options.color);
    const fontSize = finiteNumber(options.fontSize ?? 12, 'fontSize', {
      min: 0,
      exclusiveMin: true,
    });
    return {
      type: 'freetext',
      page,
      rect: [left, top, width, height],
      text,
      fontSize,
      color,
      incremental,
    };
  }

  const matrix = options.matrix;
  if (!validMatrix(matrix)) throw new Error('page matrix is not ready');
  const color = normalizeColor(options.color);
  const opacity = finiteNumber(options.opacity ?? 0.4, 'opacity', { min: 0, max: 1 });
  const width = finiteNumber(options.width ?? 2, 'width', { min: 0, max: 100, exclusiveMin: true });
  const contents = options.contents === undefined ? undefined : String(options.contents);
  let entry;
  if (type === 'ink') {
    const strokes = options.strokes;
    if (!Array.isArray(strokes) || strokes.length === 0) throw new Error('ink needs strokes');
    const userStrokes = strokes.map((stroke, index) => {
      if (!Array.isArray(stroke) || stroke.length < 2) {
        throw new Error(`ink stroke ${index} needs at least two points`);
      }
      return stroke.map((point) => displayPointToUser(matrix, point));
    });
    const rect = userBounds(userStrokes.flat(), Math.max(width / 2, 0.5));
    entry = { type, page, rect, strokes: userStrokes, color, width, opacity };
  } else if (
    type === 'highlight' ||
    type === 'underline' ||
    type === 'strikeout' ||
    type === 'squiggly'
  ) {
    const userRect = displayRectToUser(matrix, options.rect);
    entry = { type, page, rects: [userRect], color, opacity, width };
    if (type !== 'highlight') entry.rect = userRect;
    if (contents !== undefined) entry.contents = contents;
  } else if (type === 'square' || type === 'circle') {
    const userRect = displayRectToUser(matrix, options.rect);
    entry = { type, page, rect: userRect, color, opacity, width };
    if (contents !== undefined) entry.contents = contents;
  } else if (type === 'caret') {
    const userRect = displayRectToUser(matrix, options.rect);
    entry = { type: 'caret', page, rect: userRect, color, opacity };
    if (contents !== undefined) entry.contents = contents;
  } else if (type === 'textstamp' || type === 'stamp') {
    const userRect = displayRectToUser(matrix, options.rect);
    const text = String(options.stampText ?? options.text ?? '').trim();
    if (!text) throw new Error('stamp needs label text');
    if (!/^[\x20-\x7e]+$/.test(text)) throw new Error('stamp text must be printable ASCII');
    const name = String(options.stampName || stampNameFromText(text));
    if (!name || /\s/.test(name)) throw new Error('stamp name must not contain spaces');
    entry = { type: 'textstamp', page, rect: userRect, name, text, color, width };
    if (contents !== undefined) entry.contents = contents;
  } else {
    throw new Error(`unknown annotation type ${type}`);
  }
  return {
    type: 'annotate-spec',
    spec: { annotations: [entry] },
    incremental,
  };
}

export function buildAnnotationEditRequest({ annotation, changes, incremental = false } = {}) {
  if (!annotation) throw new Error('no annotation selected');
  const id = annotationId(annotation.id, 'annotation id');
  const page = finiteNumber(annotation.page, 'page', { min: 1, max: 1000000 });
  if (!Number.isInteger(page)) throw new Error('page must be a positive integer');
  if (!changes || typeof changes !== 'object') throw new Error('no annotation changes');
  const edits = {};
  if (changes.contents !== undefined) {
    if (typeof changes.contents !== 'string') throw new Error('contents must be a string');
    edits.contents = changes.contents;
  }
  if (changes.color !== undefined) edits.color = normalizeColor(changes.color);
  if (changes.opacity !== undefined) {
    edits.opacity = finiteNumber(changes.opacity, 'opacity', { min: 0, max: 1 });
  }
  if (changes.width !== undefined) {
    edits.width = finiteNumber(changes.width, 'width', { min: 0, max: 100 });
  }
  if (changes.rect !== undefined) {
    const rect = rectValues(changes.rect);
    if (rect[2] <= 0 || rect[3] <= 0) throw new Error('rect must have positive width and height');
    edits.rect = rect;
  }
  if (changes.fontSize !== undefined) {
    edits.fontSize = finiteNumber(changes.fontSize, 'fontSize', {
      min: 0,
      exclusiveMin: true,
    });
  }
  if (changes.style !== undefined) {
    if (typeof changes.style !== 'string') throw new Error('style must be a string');
    edits.style = changes.style;
  }
  if (changes.strokes !== undefined) {
    if (!Array.isArray(changes.strokes) || changes.strokes.length === 0) {
      throw new Error('strokes must be a non-empty array');
    }
    edits.strokes = changes.strokes.map((stroke, strokeIndex) => {
      if (!Array.isArray(stroke) || stroke.length < 2) {
        throw new Error(`stroke ${strokeIndex} needs at least two points`);
      }
      return stroke.map((point) => {
        if (!Array.isArray(point) || point.length !== 2) {
          throw new Error('stroke points must be [x, y]');
        }
        return [
          finiteNumber(point[0], `stroke ${strokeIndex} x`),
          finiteNumber(point[1], `stroke ${strokeIndex} y`),
        ];
      });
    });
  }
  if (changes.background !== undefined) {
    edits.background = normalizeColor(changes.background, 'background');
  }
  if (changes.borderColor !== undefined) {
    edits.borderColor = normalizeColor(changes.borderColor, 'borderColor');
  }
  if (changes.align !== undefined) {
    const align = finiteNumber(changes.align, 'align', { min: 0, max: 2 });
    if (!Number.isInteger(align)) throw new Error('align must be 0, 1 or 2');
    edits.align = align;
  }
  if (changes.regenerateAppearance !== undefined) {
    edits.regenerateAppearance = Boolean(changes.regenerateAppearance);
  }
  if (Object.keys(edits).length === 0) throw new Error('no annotation changes');
  return {
    type: 'edit-annotation',
    annotationId: id,
    page,
    edits,
    incremental: Boolean(incremental),
  };
}

export function buildAnnotationDeleteRequest(id, incremental = false) {
  return {
    type: 'annotate-spec',
    spec: { deletes: [annotationId(id)] },
    incremental: Boolean(incremental),
  };
}

export function annotationRectText(annotation) {
  if (!annotation?.rect) return '';
  return formatRectText(annotation.rect);
}
