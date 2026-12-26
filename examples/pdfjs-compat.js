// pdf.js-compatible JavaScript API over the Torcular wasm bindings.
//
// Import this file next to the generated `pkg/torcular_web.js` bundle:
//
//   import * as pdfjsLib from './pdfjs-compat.js';
//   const pdf = await pdfjsLib.getDocument({ data }).promise;
//   const page = await pdf.getPage(1);
//   const viewport = page.getViewport({ scale: 1.5 });
//   await page.render({ canvasContext, viewport }).promise;
//
// The exported surface follows pdfjs-dist: getDocument / PDFDocumentLoadingTask,
// PDFDocumentProxy, PDFPageProxy, PageViewport, RenderTask, getPage,
// getViewport, render, getTextContent, getAnnotations, getMetadata,
// getOutline, getPageLabels and getAttachments.  Rendering uses Torcular's
// CPU rasteriser (straight-alpha RGBA written with putImageData), never
// Canvas2D fillText.

import { installPsJitHost } from './ps-jit-host.mjs';
import init, { TorcularDocument } from './pkg/torcular_web.js';

installPsJitHost();
export const version = '0.1.0';
export const build = 'torcular-pdfjs-compat';

export const GlobalWorkerOptions = {
  workerSrc: '',
  workerPort: null,
};

export const AnnotationMode = Object.freeze({
  DISABLE: 0,
  ENABLE: 1,
  ENABLE_FORMS: 2,
  ENABLE_STORAGE: 3,
});

export const VerbosityLevel = Object.freeze({
  ERRORS: 0,
  WARNINGS: 1,
  INFOS: 5,
});

export const PasswordResponses = Object.freeze({
  NEED_PASSWORD: 1,
  INCORRECT_PASSWORD: 2,
});

export class PasswordException extends Error {
  constructor(message, code) {
    super(message);
    this.name = 'PasswordException';
    this.code = code;
  }
}

export class InvalidPDFException extends Error {
  constructor(message) {
    super(message);
    this.name = 'InvalidPDFException';
  }
}

export class RenderingCancelledException extends Error {
  constructor(message = 'Rendering cancelled', type = 'canvas') {
    super(message);
    this.name = 'RenderingCancelledException';
    this.type = type;
  }
}

let enginePromise = null;
function ensureEngine() {
  if (!enginePromise) {
    enginePromise = Promise.resolve().then(() => init());
  }
  return enginePromise;
}

function toError(error) {
  if (error instanceof Error) return error;
  if (typeof error === 'string') return new Error(error);
  if (error && typeof error.message === 'string') return new Error(error.message);
  return new Error(String(error));
}

function isPasswordError(error) {
  return /password|encrypted/i.test(toError(error).message);
}

function copyBytes(source) {
  if (source instanceof Uint8Array) return source.slice();
  if (source instanceof ArrayBuffer) return new Uint8Array(source.slice(0));
  if (ArrayBuffer.isView(source)) {
    return new Uint8Array(
      source.buffer.slice(source.byteOffset, source.byteOffset + source.byteLength),
    );
  }
  throw new TypeError(
    'getDocument: data must be a Uint8Array, ArrayBuffer or ArrayBufferView',
  );
}

async function fetchBytes(url, task, headers) {
  const response = await fetch(url, headers ? { headers } : undefined);
  if (!response.ok) {
    throw new Error(`Failed to fetch PDF: HTTP ${response.status} ${response.statusText}`);
  }
  const total = Number(response.headers.get('Content-Length')) || 0;
  if (response.body && typeof response.body.getReader === 'function') {
    const reader = response.body.getReader();
    const chunks = [];
    let loaded = 0;
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      chunks.push(value);
      loaded += value.length;
      task._reportProgress(loaded, total);
    }
    const bytes = new Uint8Array(loaded);
    let offset = 0;
    for (const chunk of chunks) {
      bytes.set(chunk, offset);
      offset += chunk.length;
    }
    return bytes;
  }
  const bytes = new Uint8Array(await response.arrayBuffer());
  task._reportProgress(bytes.length, total || bytes.length);
  return bytes;
}

async function openEngine(bytes, password, task) {
  if (password !== undefined && password !== null) {
    try {
      return TorcularDocument.open_with_password(bytes, String(password));
    } catch (error) {
      if (isPasswordError(error)) {
        throw new PasswordException(
          toError(error).message,
          PasswordResponses.INCORRECT_PASSWORD,
        );
      }
      throw toError(error);
    }
  }
  try {
    return new TorcularDocument(bytes);
  } catch (error) {
    if (!isPasswordError(error)) throw toError(error);
    if (typeof task.onPassword !== 'function') {
      throw new PasswordException(toError(error).message, PasswordResponses.NEED_PASSWORD);
    }
    let reason = PasswordResponses.NEED_PASSWORD;
    for (let attempt = 0; attempt < 3; attempt += 1) {
      const entered = await new Promise((resolve) => {
        task.onPassword({ callback: resolve, reason });
      });
      if (entered === undefined || entered === null) {
        throw new PasswordException(toError(error).message, reason);
      }
      try {
        return TorcularDocument.open_with_password(bytes, String(entered));
      } catch (again) {
        if (!isPasswordError(again)) throw toError(again);
        reason = PasswordResponses.INCORRECT_PASSWORD;
        if (attempt === 2) {
          throw new PasswordException(toError(again).message, reason);
        }
      }
    }
  }
  throw new PasswordException('password required', PasswordResponses.NEED_PASSWORD);
}

let nextDocumentId = 1;

export class PDFDocumentLoadingTask {
  constructor(source) {
    this.docId = nextDocumentId++;
    this.onProgress = null;
    this.onPassword = null;
    this._doc = null;
    this._destroyed = false;
    this.promise = this._load(source);
  }

  _reportProgress(loaded, total) {
    if (typeof this.onProgress !== 'function') return;
    this.onProgress({
      loaded,
      total,
      percent: total ? Math.round((loaded / total) * 100) : NaN,
    });
  }

  async _load(source) {
    await ensureEngine();
    if (this._destroyed) throw new Error('Loading aborted');
    const options =
      source &&
      typeof source === 'object' &&
      !(source instanceof ArrayBuffer) &&
      !ArrayBuffer.isView(source) &&
      !(source instanceof URL)
        ? source
        : null;
    let bytes;
    if (options && options.data !== undefined) {
      bytes = copyBytes(options.data);
    } else if (typeof source === 'string' || source instanceof URL) {
      bytes = await fetchBytes(String(source), this);
    } else if (options && options.url) {
      bytes = await fetchBytes(options.url, this, options.httpHeaders);
    } else if (ArrayBuffer.isView(source) || source instanceof ArrayBuffer) {
      bytes = copyBytes(source);
    } else {
      throw new TypeError('getDocument: expected { data }, { url } or PDF bytes');
    }
    if (this._destroyed) throw new Error('Loading aborted');
    const engine = await openEngine(bytes, options?.password, this);
    if (this._destroyed) {
      engine.free?.();
      throw new Error('Loading aborted');
    }
    const document = new PDFDocumentProxy(this, engine, null);
    this._doc = document;
    return document;
  }

  destroy() {
    this._destroyed = true;
    if (this._doc) return this._doc.destroy();
    return Promise.resolve();
  }
}

export function getDocument(source) {
  return new PDFDocumentLoadingTask(source);
}

const TYPE_BY_SUBTYPE = {
  Text: 0,
  Link: 2,
  FreeText: 3,
  Line: 4,
  Square: 5,
  Circle: 6,
  Polygon: 7,
  PolyLine: 8,
  Highlight: 9,
  Underline: 10,
  Squiggly: 11,
  StrikeOut: 12,
  Stamp: 13,
  Caret: 14,
  Ink: 15,
  Popup: 16,
  FileAttachment: 17,
  Sound: 18,
  Movie: 19,
  Widget: 20,
  Screen: 21,
  PrinterMark: 22,
  TrapNet: 23,
  Watermark: 24,
  '3D': 25,
  Redact: 26,
};

const FIELD_TYPE_BY_NAME = {
  text: 'Tx',
  choice: 'Ch',
  button: 'Btn',
  signature: 'Sig',
  Tx: 'Tx',
  Ch: 'Ch',
  Btn: 'Btn',
  Sig: 'Sig',
};

function defaultBorderStyle(source) {
  const defaultWidth =
    source.subtype === 'Link' || source.subtype === 'Widget' ? 0 : 1;
  const styleMap = { solid: 0, dashed: 1, beveled: 2, inset: 3, underline: 4 };
  const style = Object.prototype.hasOwnProperty.call(styleMap, source.borderStyle)
    ? styleMap[source.borderStyle]
    : 0;
  let dashArray = Array.isArray(source.borderDash) && source.borderDash.length > 0
    ? source.borderDash.slice()
    : null;
  if (dashArray === null && style === 1) {
    dashArray = [3];
  }
  return {
    width: source.borderWidth ?? defaultWidth,
    rawWidth: source.borderWidth ?? 1,
    style,
    dashArray,
    horizontalCornerRadius: Array.isArray(source.borderRadii) ? source.borderRadii[0] : 0,
    verticalCornerRadius: Array.isArray(source.borderRadii) ? source.borderRadii[1] : 0,
  };
}

function normalizedUrl(uri) {
  if (!uri) return null;
  try {
    return new URL(uri).href;
  } catch {
    return uri;
  }
}

function colorBytes(color) {
  if (!Array.isArray(color) || color.length < 3) return null;
  return Uint8ClampedArray.from(
    color.slice(0, 3).map((value) => Math.max(0, Math.min(255, Math.round(value * 255)))),
  );
}

function simpleDirection(text) {
  if (!text) return 'ltr';
  for (const character of text) {
    const code = character.codePointAt(0);
    if (
      (code >= 0x0590 && code <= 0x08ff) ||
      (code >= 0xfb1d && code <= 0xfdff) ||
      (code >= 0xfe70 && code <= 0xfefc)
    ) {
      return 'rtl';
    }
    if (/[A-Za-z]/.test(character)) return 'ltr';
  }
  return 'ltr';
}

function referenceId(id) {
  if (!Array.isArray(id) || id.length < 2) return null;
  const [num, gen] = id;
  return gen ? `${num}R${gen}` : `${num}R`;
}

function genericFontFamily(fontName) {
  const name = String(fontName || '').toLowerCase();
  if (/mono|courier|consol|menlo/.test(name)) return 'monospace';
  if (/serif|times|georgia|roman|song|ming|kai|fangsong/.test(name)) return 'serif';
  return 'sans-serif';
}

export class PageViewport {
  constructor({
    viewBox,
    userUnit = 1,
    scale,
    rotation,
    offsetX = 0,
    offsetY = 0,
    dontFlip = false,
  }) {
    this.viewBox = viewBox;
    this.userUnit = userUnit;
    this.scale = scale;
    this.rotation = rotation;
    this.offsetX = offsetX;
    this.offsetY = offsetY;
    const totalScale = scale * userUnit;
    const centerX = (viewBox[2] + viewBox[0]) / 2;
    const centerY = (viewBox[3] + viewBox[1]) / 2;
    let normalized = rotation % 360;
    if (normalized < 0) normalized += 360;
    let rotateA;
    let rotateB;
    let rotateC;
    let rotateD;
    switch (normalized) {
      case 180:
        rotateA = -1;
        rotateB = 0;
        rotateC = 0;
        rotateD = 1;
        break;
      case 90:
        rotateA = 0;
        rotateB = 1;
        rotateC = 1;
        rotateD = 0;
        break;
      case 270:
        rotateA = 0;
        rotateB = -1;
        rotateC = -1;
        rotateD = 0;
        break;
      case 0:
        rotateA = 1;
        rotateB = 0;
        rotateC = 0;
        rotateD = -1;
        break;
      default:
        throw new Error(
          'PageViewport: Invalid rotation, must be a multiple of 90 degrees.',
        );
    }
    if (dontFlip) {
      rotateC = -rotateC;
      rotateD = -rotateD;
    }
    let offsetCanvasX;
    let offsetCanvasY;
    let width;
    let height;
    if (rotateA === 0) {
      offsetCanvasX = Math.abs(centerY - viewBox[1]) * totalScale + offsetX;
      offsetCanvasY = Math.abs(centerX - viewBox[0]) * totalScale + offsetY;
      width = (viewBox[3] - viewBox[1]) * totalScale;
      height = (viewBox[2] - viewBox[0]) * totalScale;
    } else {
      offsetCanvasX = Math.abs(centerX - viewBox[0]) * totalScale + offsetX;
      offsetCanvasY = Math.abs(centerY - viewBox[1]) * totalScale + offsetY;
      width = (viewBox[2] - viewBox[0]) * totalScale;
      height = (viewBox[3] - viewBox[1]) * totalScale;
    }
    this.transform = [
      rotateA * totalScale,
      rotateB * totalScale,
      rotateC * totalScale,
      rotateD * totalScale,
      offsetCanvasX - rotateA * totalScale * centerX - rotateC * totalScale * centerY,
      offsetCanvasY - rotateB * totalScale * centerX - rotateD * totalScale * centerY,
    ];
    this.width = width;
    this.height = height;
  }

  get rawDims() {
    const dims = this.viewBox;
    return {
      pageWidth: dims[2] - dims[0],
      pageHeight: dims[3] - dims[1],
      pageX: dims[0],
      pageY: dims[1],
    };
  }

  clone({
    scale = this.scale,
    rotation = this.rotation,
    offsetX = this.offsetX,
    offsetY = this.offsetY,
    dontFlip = false,
  } = {}) {
    return new PageViewport({
      viewBox: this.viewBox.slice(),
      userUnit: this.userUnit,
      scale,
      rotation,
      offsetX,
      offsetY,
      dontFlip,
    });
  }

  convertToViewportPoint(x, y) {
    const [a, b, c, d, e, f] = this.transform;
    return [a * x + c * y + e, b * x + d * y + f];
  }

  convertToPdfPoint(x, y) {
    const [a, b, c, d, e, f] = this.transform;
    const determinant = a * d - b * c;
    const dx = x - e;
    const dy = y - f;
    return [(d * dx - c * dy) / determinant, (-b * dx + a * dy) / determinant];
  }
}

class RenderTask {
  constructor(run) {
    this._cancelled = false;
    this.promise = new Promise((resolve, reject) => {
      Promise.resolve().then(() => {
        if (this._cancelled) {
          reject(new RenderingCancelledException());
          return;
        }
        try {
          resolve(run(() => this._cancelled));
        } catch (error) {
          reject(toError(error));
        }
      });
    });
  }

  cancel() {
    this._cancelled = true;
  }
}

const MAX_TILE = 4096;

function renderPagePixels(engine, pageNumber, dpi) {
  const size = engine.page_size(pageNumber, dpi);
  const width = Number(size[0]);
  const height = Number(size[1]);
  if (width <= MAX_TILE && height <= MAX_TILE) {
    const data = engine.render_tile(pageNumber, dpi, 0, 0, Math.max(width, height));
    return { width, height, data };
  }
  const data = new Uint8Array(width * height * 4);
  const tile = 2048;
  const columns = Math.ceil(width / tile);
  const rows = Math.ceil(height / tile);
  for (let ty = 0; ty < rows; ty += 1) {
    for (let tx = 0; tx < columns; tx += 1) {
      const pixels = engine.render_tile(pageNumber, dpi, tx, ty, tile);
      const tw = Math.min(tile, width - tx * tile);
      const th = Math.min(tile, height - ty * tile);
      for (let row = 0; row < th; row += 1) {
        const source = row * tw * 4;
        const destination = ((ty * tile + row) * width + tx * tile) * 4;
        data.set(pixels.subarray(source, source + tw * 4), destination);
      }
    }
  }
  return { width, height, data };
}

function putPagePixels(canvasContext, width, height, pixels) {
  let imageData;
  if (typeof canvasContext.createImageData === 'function') {
    imageData = canvasContext.createImageData(width, height);
  } else if (typeof ImageData !== 'undefined') {
    imageData = new ImageData(new Uint8ClampedArray(pixels), width, height);
  } else {
    throw new Error('render: canvasContext cannot create ImageData');
  }
  imageData.data.set(pixels);
  canvasContext.putImageData(imageData, 0, 0);
}

export class PDFPageProxy {
  constructor(document, pageNumber, geometry) {
    this._document = document;
    this.pageNumber = pageNumber;
    this._geometry = geometry;
    this.rotate = geometry.rotate;
    this.view = geometry.view.slice();
    this.userUnit = geometry.userUnit;
    this.ref = geometry.ref;
  }

  getViewport({
    scale = 1,
    rotation = this.rotate,
    offsetX = 0,
    offsetY = 0,
    dontFlip = false,
  } = {}) {
    return new PageViewport({
      viewBox: this.view,
      userUnit: this.userUnit,
      scale,
      rotation,
      offsetX,
      offsetY,
      dontFlip,
    });
  }

  cleanup() {
    if (this._document._destroyed) return;
    const engine = this._document._engine;
    try {
      engine.forget_page(this.pageNumber);
    } catch {
      // A page whose document was destroyed has nothing left to release.
    }
  }

  render(params) {
    const { canvasContext, viewport } = params || {};
    if (!canvasContext || typeof canvasContext.putImageData !== 'function') {
      throw new TypeError('render: canvasContext is required');
    }
    if (!viewport || !Array.isArray(viewport.transform)) {
      throw new TypeError('render: viewport is required');
    }
    return new RenderTask((isCancelled) => {
      if (isCancelled()) throw new RenderingCancelledException();
      this._document._ensureAlive();
      const engine = this._document._engine;
      const dpi = 72 * viewport.scale;
      const rotation = ((viewport.rotation % 360) + 360) % 360;
      const intrinsic = ((this.rotate % 360) + 360) % 360;
      let rendered;
      if (rotation === intrinsic) {
        rendered = renderPagePixels(engine, this.pageNumber, dpi);
      } else {
        rendered = engine.renderPageRotated(this.pageNumber, dpi, rotation);
      }
      putPagePixels(
        canvasContext,
        Number(rendered.width),
        Number(rendered.height),
        rendered.data,
      );
      return undefined;
    });
  }

  getTextContent() {
    return Promise.resolve().then(() => {
      this._document._ensureAlive();
      const engine = this._document._engine;
      const rawItems = engine.page_text_items(this.pageNumber);
      const styles = Object.create(null);
      const styleKeys = new Map();
      let styleCounter = 0;
      const items = [];
      for (const item of rawItems) {
        const styleId = `${item.fontName || ''}|${item.vertical ? 1 : 0}`;
        let fontName = styleKeys.get(styleId);
        if (!fontName) {
          styleCounter += 1;
          fontName = `g_d0_f${styleCounter}`;
          styleKeys.set(styleId, fontName);
          styles[fontName] = {
            fontFamily: genericFontFamily(item.fontName),
            ascent: 0.8,
            descent: -0.2,
            vertical: Boolean(item.vertical),
          };
        }
        const transform = Array.isArray(item.matrix)
          ? item.matrix.slice(0, 6).map(Number)
          : [
              Number(item.fontSize) || 0,
              0,
              0,
              Number(item.fontSize) || 0,
              Number(item.originX) || 0,
              Number(item.originY) || 0,
            ];
        items.push({
          str: item.text ?? '',
          dir: item.rtl ? 'rtl' : 'ltr',
          width: Math.hypot(Number(item.advanceX) || 0, Number(item.advanceY) || 0),
          height: Number(item.fontSize) || 0,
          transform,
          fontName,
          hasEOL: Boolean(item.eol),
        });
      }
      return { items, styles, lang: null };
    });
  }

  getAnnotations() {
    return Promise.resolve().then(() => {
      this._document._ensureAlive();
      const engine = this._document._engine;
      const matrix = this._document._displayToUserMatrix(this.pageNumber);
      const mapPoint = (x, y) => [
        matrix[0] * x + matrix[1] * y + matrix[4],
        matrix[2] * x + matrix[3] * y + matrix[5],
      ];
      const toUserRect = (rect) => {
        if (!rect) return [0, 0, 0, 0];
        const first = mapPoint(rect.left, rect.top);
        const second = mapPoint(rect.left + rect.width, rect.top + rect.height);
        return [
          Math.min(first[0], second[0]),
          Math.min(first[1], second[1]),
          Math.max(first[0], second[0]),
          Math.max(first[1], second[1]),
        ];
      };
      const fields = this._document._widgetFields(this.pageNumber);
      const links = new Map();
      for (const link of engine.links(this.pageNumber)) {
        const rect = toUserRect(link);
        links.set(
          rect.map((value) => value.toFixed(3)).join(','),
          link.target,
        );
      }
      const annotations = [];
      for (const source of engine.annotations(this.pageNumber)) {
        let rect = toUserRect(source.rect);
        const mappedQuads = source.quadPoints.map((point) =>
          mapPoint(point[0], point[1]),
        );
        let quadPoints = new Float32Array(mappedQuads.length * 2);
        if (mappedQuads.length >= 4) {
          let minX = Infinity;
          let minY = Infinity;
          let maxX = -Infinity;
          let maxY = -Infinity;
          for (const [x, y] of mappedQuads) {
            minX = Math.min(minX, x);
            minY = Math.min(minY, y);
            maxX = Math.max(maxX, x);
            maxY = Math.max(maxY, y);
          }
          const normalized = [];
          for (let index = 0; index + 3 < mappedQuads.length; index += 4) {
            let groupMinX = Infinity;
            let groupMinY = Infinity;
            let groupMaxX = -Infinity;
            let groupMaxY = -Infinity;
            for (let offset = 0; offset < 4; offset += 1) {
              const [x, y] = mappedQuads[index + offset];
              groupMinX = Math.min(groupMinX, x);
              groupMinY = Math.min(groupMinY, y);
              groupMaxX = Math.max(groupMaxX, x);
              groupMaxY = Math.max(groupMaxY, y);
            }
            normalized.push(
              groupMinX,
              groupMaxY,
              groupMaxX,
              groupMaxY,
              groupMinX,
              groupMinY,
              groupMaxX,
              groupMinY,
            );
          }
          quadPoints = Float32Array.from(normalized);
          if (
            ['Highlight', 'Underline', 'Squiggly', 'StrikeOut'].includes(
              source.subtype,
            )
          ) {
            rect = [minX, minY, maxX, maxY];
          }
        }
        const color = colorBytes(source.color) || Uint8ClampedArray.from([0, 0, 0]);
        const contents = source.contents ?? '';
        const annotation = {
          annotationType: TYPE_BY_SUBTYPE[source.subtype] ?? 0,
          subtype: source.subtype,
          id: referenceId(source.id),
          rect,
          annotationFlags: source.flags,
          flags: source.flags,
          borderStyle: defaultBorderStyle(source),
          color,
          backgroundColor: null,
          borderColor:
            source.subtype === 'Link' || source.subtype === 'Widget'
              ? color
              : null,
          rotation: 0,
          contentsObj: { str: contents, dir: simpleDirection(contents) },
          hasAppearance: Boolean(source.hasAppearance),
          modificationDate: source.modificationDate ?? null,
          creationDate: null,
          structParent: -1,
          noRotate: Boolean(source.flags & 16),
          noZoom: Boolean(source.flags & 8),
          noView: Boolean(source.flags & 32),
          hidden: Boolean(source.flags & 2),
          printable: Boolean(source.flags & 4),
          isEditable:
            source.subtype !== 'Link' &&
            source.subtype !== 'Widget' &&
            source.subtype !== 'Popup',
        };
        if (source.author && source.subtype !== 'Widget') {
          annotation.titleObj = {
            str: source.author,
            dir: simpleDirection(source.author),
          };
        }
        if (quadPoints.length) annotation.quadPoints = quadPoints;
        if (source.name) annotation.name = source.name;
        if (source.modificationDate) annotation.modificationDate = source.modificationDate;
        if (source.uri && source.subtype !== 'Widget') {
          annotation.url = normalizedUrl(source.uri);
          annotation.unsafeUrl = source.uri;
        }
        if (source.subtype === 'Link') {
          const target = links.get(rect.map((value) => value.toFixed(3)).join(','));
          if (target && target.type === 'page' && target.page) {
            const destinationPage = this._document._geometry(target.page);
            annotation.dest = [
              { num: destinationPage.ref.num, gen: destinationPage.ref.gen },
              { name: 'Fit' },
            ];
          } else if (target && target.type === 'uri' && target.uri) {
            annotation.url = normalizedUrl(target.uri);
            annotation.unsafeUrl = target.uri;
          }
        }
        if (source.subtype === 'Widget') {
          const entry = source.rect
            ? fields.find(
                (candidate) =>
                  Math.abs(candidate.rect.left - source.rect.left) <= 0.25 &&
                  Math.abs(candidate.rect.top - source.rect.top) <= 0.25 &&
                  Math.abs(candidate.rect.width - source.rect.width) <= 0.25 &&
                  Math.abs(candidate.rect.height - source.rect.height) <= 0.25,
              )
            : null;
          if (entry) {
            const info = entry.field;
            const flags = Number(info.flags) || 0;
            annotation.fieldName = info.name;
            annotation.fieldType = FIELD_TYPE_BY_NAME[info.fieldType] || info.fieldType;
            annotation.fieldValue =
              info.value ??
              (info.fieldType === 'text' || info.fieldType === 'choice' ? '' : null);
            annotation.defaultFieldValue = info.defaultValue ?? null;
            annotation.fieldFlags = flags;
            annotation.readOnly = Boolean(info.readOnly);
            annotation.required = Boolean(info.required);
            annotation.password = Boolean(flags & 0x2000);
            annotation.hidden = Boolean(source.flags & (2 | 32));
            if (info.fieldType === 'button') {
              annotation.pushButton = Boolean(flags & 0x10000);
              annotation.radioButton = Boolean(flags & 0x8000);
              annotation.checkBox = !annotation.pushButton && !annotation.radioButton;
              annotation.isTooltipOnly = false;
              if (
                (annotation.checkBox || annotation.radioButton) &&
                annotation.defaultFieldValue === null
              ) {
                annotation.defaultFieldValue = 'Off';
              }
            }
            if (info.fieldType === 'text') {
              const maxLen = Number(info.maxLen) || 0;
              const multiLine = Boolean(flags & 0x1000);
              annotation.maxLen = maxLen;
              annotation.multiLine = multiLine;
              annotation.comb =
                Boolean(flags & 0x1000000) &&
                !multiLine &&
                !annotation.password &&
                !(flags & 0x100000) &&
                maxLen !== 0;
              annotation.doNotScroll = Boolean(flags & 0x800000);
              annotation.textAlignment = info.alignment ?? null;
            }
            if (info.fieldType === 'choice') {
              const labels = info.optionLabels?.length ? info.optionLabels : info.options || [];
              const exports = info.options || [];
              annotation.options = labels.map((displayValue, index) => ({
                exportValue: exports[index] ?? displayValue,
                displayValue,
              }));
              annotation.combo = Boolean(flags & 0x20000);
              annotation.multiSelect = Boolean(flags & 0x200000);
              annotation.editable = Boolean(flags & 0x40000);
              annotation.multiLine = Boolean(flags & 0x1000);
              annotation.doNotScroll = Boolean(flags & 0x800000);
            }
          } else if (source.author) {
            annotation.fieldName = source.author;
          }
        }
        annotations.push(annotation);
      }
      return annotations;
    });
  }
}

export class PDFDocumentProxy {
  constructor(loadingTask, engine, contentLength) {
    this.loadingTask = loadingTask;
    this._engine = engine;
    this._contentLength = contentLength;
    this._destroyed = false;
    this._pageCache = new Map();
    this._geometryCache = new Map();
    this._matrices = null;
    this._widgetFieldIndex = null;
    this._outlineCache = null;
  }

  get numPages() {
    return this._engine.page_count();
  }

  _ensureAlive() {
    if (this._destroyed) throw new Error('Document has been destroyed');
  }

  _displayToUserMatrix(pageNumber) {
    this._ensureAlive();
    if (!this._matrices) {
      this._matrices = this._engine.page_display_to_user_matrices().map((entry) =>
        Array.from(entry, Number),
      );
    }
    return this._matrices[pageNumber - 1];
  }

  _geometry(pageNumber) {
    this._ensureAlive();
    let geometry = this._geometryCache.get(pageNumber);
    if (!geometry) {
      const raw = this._engine.pageGeometry(pageNumber);
      geometry = {
        view: raw.view.map(Number),
        rotate: Number(raw.rotate),
        userUnit: Number(raw.userUnit),
        ref: { num: Number(raw.ref.num), gen: Number(raw.ref.gen) },
      };
      this._geometryCache.set(pageNumber, geometry);
    }
    return geometry;
  }

  _widgetFields(pageNumber) {
    if (!this._widgetFieldIndex) {
      const index = [];
      for (const field of this._engine.form_fields()) {
        for (const widget of field.widgets || []) {
          if (!widget.page || !widget.displayRect) continue;
          index.push({ page: widget.page, field, rect: widget.displayRect });
        }
      }
      this._widgetFieldIndex = index;
    }
    return this._widgetFieldIndex.filter((entry) => entry.page === pageNumber);
  }

  getPage(pageNumber) {
    return Promise.resolve().then(() => {
      this._ensureAlive();
      if (
        !Number.isInteger(pageNumber) ||
        pageNumber < 1 ||
        pageNumber > this.numPages
      ) {
        throw new Error(`Invalid page request: ${pageNumber}`);
      }
      const cached = this._pageCache.get(pageNumber);
      if (cached) return cached;
      const page = new PDFPageProxy(this, pageNumber, this._geometry(pageNumber));
      this._pageCache.set(pageNumber, page);
      return page;
    });
  }

  getMetadata() {
    return Promise.resolve().then(() => {
      this._ensureAlive();
      const metadata = this._engine.metadata();
      const info = {
        PDFFormatVersion: metadata.version ?? null,
        IsLinearized: false,
        EncryptFilterName: null,
      };
      if (metadata.title) info.Title = metadata.title;
      if (metadata.author) info.Author = metadata.author;
      if (metadata.subject) info.Subject = metadata.subject;
      if (metadata.keywords) info.Keywords = metadata.keywords;
      if (metadata.creator) info.Creator = metadata.creator;
      if (metadata.producer) info.Producer = metadata.producer;
      if (metadata.creationDate) info.CreationDate = metadata.creationDate;
      if (metadata.modificationDate) info.ModDate = metadata.modificationDate;
      info.IsAcroFormPresent = this._engine.form_fields().length > 0;
      info.IsXFAPresent = false;
      info.IsSignaturesPresent = false;
      const hasStructTree = this._engine.structure() !== null;
      return {
        info,
        metadata: null,
        contentLength: this._contentLength,
        hasStructTree,
      };
    });
  }

  getOutline() {
    return Promise.resolve().then(() => {
      this._ensureAlive();
      if (!this._outlineCache) this._outlineCache = this._engine.outline();
      const convert = (node) => {
        const style = Number(node.style) || 0;
        let dest = null;
        if (node.page) {
          const geometry = this._geometry(node.page);
          dest = [{ num: geometry.ref.num, gen: geometry.ref.gen }, { name: 'Fit' }];
        }
        const color = Array.isArray(node.color) ? colorBytes(node.color) : null;
        return {
          title: node.title || '',
          bold: Boolean(style & 2),
          italic: Boolean(style & 1),
          color,
          dest,
          url: null,
          unsafeUrl: null,
          newWindow: false,
          count: Number(node.count) || 0,
          action: node.action ?? null,
          items: (node.children || []).map(convert),
        };
      };
      return this._outlineCache.map(convert);
    });
  }

  getPageLabels() {
    return Promise.resolve().then(() => {
      this._ensureAlive();
      if (!this._engine.hasPageLabels()) return null;
      const entries = this._engine.page_labels();
      if (!entries || entries.length === 0) return null;
      const labels = Array.from({ length: this.numPages }, (_, index) => String(index + 1));
      for (const entry of entries) {
        if (entry.page >= 1 && entry.page <= labels.length) {
          labels[entry.page - 1] = entry.label;
        }
      }
      return labels;
    });
  }

  getAttachments() {
    return Promise.resolve().then(() => {
      this._ensureAlive();
      const entries = this._engine.attachments();
      if (!entries || entries.length === 0) return null;
      const result = {};
      for (const entry of entries) {
        result[entry.name] = {
          filename: entry.name,
          contentLength: entry.size ?? 0,
        };
      }
      return result;
    });
  }

  getDestination() {
    return Promise.resolve(null);
  }

  getPageIndex(ref) {
    return Promise.resolve().then(() => {
      this._ensureAlive();
      if (!ref || typeof ref !== 'object') return -1;
      for (let page = 1; page <= this.numPages; page += 1) {
        const geometry = this._geometry(page);
        if (geometry.ref.num === Number(ref.num)) return page - 1;
      }
      return -1;
    });
  }

  cleanup() {
    return Promise.resolve().then(() => {
      if (this._destroyed) return;
      this._engine.clearCache('all');
    });
  }

  destroy() {
    if (this._destroyed) return Promise.resolve();
    this._destroyed = true;
    this._pageCache.clear();
    this._geometryCache.clear();
    this._matrices = null;
    try {
      this._engine.free();
    } catch {
      // Already freed by a previous destroy or wasm trap.
    }
    return Promise.resolve();
  }
}

export default {
  version,
  build,
  GlobalWorkerOptions,
  AnnotationMode,
  VerbosityLevel,
  PasswordResponses,
  PasswordException,
  InvalidPDFException,
  RenderingCancelledException,
  PageViewport,
  PDFDocumentLoadingTask,
  PDFDocumentProxy,
  PDFPageProxy,
  getDocument,
};
