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
    const fontSize = (line.fontSize > 0 ? line.fontSize : line.top - line.bottom) * sy;
    const ascent = useFont(fontSize);
    const baselineX = line.originX * sx;
    const baselineY = line.originY * sy;
    const angle = (-line.orientation * Math.PI) / 180;
    // Place the span's top-left so its baseline starts at the PDF origin.
    span.style.left = `${baselineX + ascent * Math.sin(angle)}px`;
    span.style.top = `${baselineY - ascent * Math.cos(angle)}px`;
    span.style.fontFamily = FONT_FAMILY;
    span.style.fontSize = `${fontSize}px`;
    const transforms = [];
    if (line.orientation) {
      transforms.push(`rotate(${-line.orientation}deg)`);
    }
    if (line.rtl && line.orientation === 0) {
      // The baseline origin is the right edge for an RTL line; the span is
      // anchored at the line's left box edge and right-aligned inside it.
      span.style.left = `${line.left * sx}px`;
      span.style.width = `${line.width * sx}px`;
      span.style.textAlign = 'right';
      span.style.direction = 'rtl';
    } else {
      // The substitute face has different advances from the PDF font.  Scale
      // along the text axis so the last glyph lands on the PDF line's end.
      const targetWidth =
        line.orientation % 180 === 0 ? line.width * sx : line.height * sy;
      const measuredWidth = widthOf(line.text, fontSize);
      if (targetWidth > 0 && measuredWidth > 0) {
        const scaleX = targetWidth / measuredWidth;
        if (Math.abs(scaleX - 1) > 0.01) {
          transforms.push(`scaleX(${scaleX})`);
        }
      }
    }
    if (transforms.length) {
      span.style.transform = transforms.join(' ');
    }
    layer.appendChild(span);
    count += 1;
  }
  return count;
}

export function pageText(lines) {
  return (lines || []).map((line) => line.text).join('\n');
}
