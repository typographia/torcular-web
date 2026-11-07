// Transparent DOM text layer over the canvas raster.
//
// The wasm core returns text lines in PDF points with a bottom-left origin.
// This module scales them to the canvas' CSS box and creates one span per
// line.  Selection and Ctrl/Cmd+C then work natively; the copy button uses
// the same line list.  Invisible OCR text (render mode 3) is included by the
// core, so scanned PDFs with a text layer are selectable.

export function buildTextLayer(layer, canvas, lines, pageWidth, pageHeight) {
  layer.replaceChildren();
  if (!lines || lines.length === 0) return 0;
  const width = canvas.clientWidth;
  const height = canvas.clientHeight;
  if (!width || !height || !pageWidth || !pageHeight) return 0;
  const sx = width / pageWidth;
  const sy = height / pageHeight;
  let count = 0;
  for (const line of lines) {
    if (!line.text || !line.text.trim()) continue;
    const span = document.createElement('span');
    span.textContent = line.text;
    const left = line.left * sx;
    const top = (pageHeight - line.top) * sy;
    const runWidth = Math.max(1, (line.right - line.left) * sx);
    const runHeight = Math.max(1, (line.top - line.bottom) * sy);
    span.style.left = `${left}px`;
    span.style.top = `${top}px`;
    span.style.width = `${runWidth}px`;
    span.style.height = `${runHeight}px`;
    span.style.fontSize = `${line.fontSize > 0 ? line.fontSize * sy : runHeight}px`;
    if (line.orientation) {
      // Approximate for 90/270: the AABB is axis-aligned, so the anchor is
      // the bbox corner rather than the rotated baseline start.
      span.style.transform = `rotate(${-line.orientation}deg)`;
    }
    layer.appendChild(span);
    count += 1;
  }
  return count;
}

export function pageText(lines) {
  return (lines || []).map((line) => line.text).join('\n');
}
