// Transparent DOM text layer over the canvas raster.
//
// The wasm core returns text lines in display-space points with a top-left
// origin (the canvas' coordinate system, page rotation included): the line
// bbox, the first run's baseline origin, the font size and the text axis.  This module positions a span so its *baseline* lands on the PDF
// baseline, using the substitute font's measured ascent, and rotates it for
// non-zero text axes.  Selection and Ctrl/Cmd+C then work natively; the copy
// button uses the same line list.  Invisible OCR text (render mode 3) is
// included by the core, so scanned PDFs with a text layer are selectable.

const FONT_FAMILY = 'sans-serif';
const measureCanvas = document.createElement('canvas');
const measure = measureCanvas.getContext('2d');
let measuredFont = '';
let measuredAscent = 0;

function useFont(fontSize) {
  const font = `${fontSize}px ${FONT_FAMILY}`;
  if (font !== measuredFont) {
    measure.font = font;
    measuredFont = font;
    // fontBoundingBoxAscent is the line box's ascent, which is what
    // positions the inline baseline.  Fall back to the usual 0.8 em.
    measuredAscent =
      measure.measureText('Hg').fontBoundingBoxAscent || fontSize * 0.8;
  }
  return measuredAscent;
}

function widthOf(text, fontSize) {
  useFont(fontSize);
  return measure.measureText(text).width;
}

function flattenItems(items) {
  // Items carry their ordered bidi spans; legacy callers without spans fall
  // back to the item itself.  The item array is paint order, so the first
  // appearance of a line is its reading order.
  const pieces = [];
  for (const item of items || []) {
    if (Array.isArray(item.spans) && item.spans.length) {
      for (const span of item.spans) {
        pieces.push({
          ...span,
          line: span.line ?? item.line ?? 0,
          spanStart: span.spanStart ?? 0,
        });
      }
    } else {
      pieces.push({ ...item, spanStart: item.column ?? 0 });
    }
  }
  return pieces;
}

function groupItems(items) {
  // Group in first-seen line order (reading order), then order each line by
  // the span's character offset inside the bidi-reordered line text.
  const groups = new Map();
  for (const item of flattenItems(items)) {
    const line = item.line ?? 0;
    let group = groups.get(line);
    if (!group) {
      group = [];
      groups.set(line, group);
    }
    group.push(item);
  }
  const ordered = [];
  for (const group of groups.values()) {
    group.sort(
      (a, b) =>
        (a.spanStart ?? a.column ?? 0) - (b.spanStart ?? b.column ?? 0),
    );
    ordered.push(...group);
  }
  return ordered;
}

export function buildTextLayer(layer, canvas, items, pageWidth, pageHeight) {
  layer.replaceChildren();
  if (!items || items.length === 0) return 0;
  const width = canvas.clientWidth;
  const height = canvas.clientHeight;
  if (!width || !height || !pageWidth || !pageHeight) return 0;
  const sx = width / pageWidth;
  const sy = height / pageHeight;
  // The core attaches each item's logical line and column.  Paint order is
  // not reading order for RTL or mixed-direction lines, so sort by those.
  const ordered = groupItems(items);
  let count = 0;
  let lastLine = null;
  for (const item of ordered) {
    if (!item.text || !item.text.trim()) continue;
    if (lastLine !== null && item.line !== lastLine) {
      // A real element, not CSS: selection copy keeps the line break.
      layer.appendChild(document.createElement('br'));
    }
    lastLine = item.line;
    const span = document.createElement('span');
    span.textContent = item.text;
    const fontSize = (item.fontSize > 0 ? item.fontSize : 10) * sy;
    const ascent = useFont(fontSize);
    const originX = item.originX * sx;
    const originY = item.originY * sy;
    const targetWidth = Math.hypot(item.advanceX * sx, item.advanceY * sy);
    const measuredWidth = widthOf(item.text, fontSize);
    const scaleX = targetWidth > 0 && measuredWidth > 0 ? targetWidth / measuredWidth : 1;
    const angle = item.angle || 0;
    if (item.rtl && Math.abs(angle) < 1) {
      // The item origin is the visual left edge of the run; the logical
      // text is right-aligned inside the advance box.
      span.style.left = originX + 'px';
      span.style.top = originY - ascent + 'px';
      span.style.width = targetWidth + 'px';
      span.style.textAlign = 'right';
      span.style.direction = 'rtl';
    } else {
      const radians = (angle * Math.PI) / 180;
      span.style.left = originX + ascent * Math.sin(radians) + 'px';
      span.style.top = originY - ascent * Math.cos(radians) + 'px';
      const transforms = [];
      if (angle !== 0) transforms.push('rotate(' + angle + 'deg)');
      if (Math.abs(scaleX - 1) > 0.01) transforms.push('scaleX(' + scaleX + ')');
      if (transforms.length) span.style.transform = transforms.join(' ');
      span.style.transformOrigin = '0 0';
    }
    span.style.fontFamily = FONT_FAMILY;
    span.style.fontSize = fontSize + 'px';
    layer.appendChild(span);
    count += 1;
  }
  return count;
}

export function pageText(items) {
  const groups = new Map();
  for (const item of flattenItems(items)) {
    const line = item.line ?? 0;
    let group = groups.get(line);
    if (!group) {
      group = [];
      groups.set(line, group);
    }
    group.push(item);
  }
  const lines = [];
  for (const group of groups.values()) {
    group.sort(
      (a, b) =>
        (a.spanStart ?? a.column ?? 0) - (b.spanStart ?? b.column ?? 0),
    );
    const first = group.find((item) => item.lineText) ?? group[0];
    lines.push(first.lineText ?? group.map((item) => item.text ?? '').join(''));
  }
  return lines.join('\n');
}
