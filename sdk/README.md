# Torcular Web SDK

A production PDF engine for browsers, compiled to WebAssembly.
Replaces pdf.js for rendering, text extraction, search, form filling
and annotation inspection.

`torcular.d.ts` is a typed facade over the wasm-bindgen bindings in
`pkg/torcular_web.js`; method names are exactly the runtime names, so
remapping the module in `tsconfig.json` types the whole API with no
runtime wrapper:

```jsonc
{
  "compilerOptions": {
    "paths": { "torcular_web": ["./sdk/torcular"] }
  }
}
```

## Quick Start

```js
import init, { TorcularDocument } from './pkg/torcular_web.js';

await init();

// Simple: open from bytes (read-only viewing)
const doc = new TorcularDocument(bytes);

// Password-protected
const doc = TorcularDocument.open_with_password(bytes, pw);

// Lazy: shell loading (recommended for large files — only the catalog
// and page tree are parsed up front; pages resolve on demand)
const doc = TorcularDocument.open_lazy(bytes);

// Sparse: true random access via HTTP Range requests (in a Worker;
// synchronous reads required, encrypted files not supported)
import { PdfUrlRangeReader } from './loader.js';
const reader = await PdfUrlRangeReader.create(url);
const doc = TorcularDocument.openRanged(reader.length, reader.read);

// Forms need editable opens (keeps one copy of the bytes in memory)
const editable = TorcularDocument.open_for_editing(bytes);
```

Incremental/streamed input (progressive download, out-of-order ranges):

```js
const loader = new PdfLoader();
loader.set_length(fileSize);                 // File.size / Content-Length
loader.append_at(offset, chunk);             // any order
const doc = loader.finish_lazy();            // or finish / finish_with_password
console.log(loader.missing_ranges());        // [[start, length], ...]
```

## Rendering

```js
const [width, height] = doc.page_size(1, 72.0);      // points at 72 dpi
const [cols, rows] = doc.tile_grid(1, 72.0, 256);    // tile grid
const pixels = doc.render_tile(1, 72.0, 0, 0, 256);  // straight-alpha RGBA

// Bound a pathological page (huge image, degenerate path):
try {
  doc.renderTileWithDeadline(1, 72.0, 0, 0, 256, 2000);  // 2 s budget
} catch {
  // deadline hit — show a placeholder or retry at a lower dpi
}
doc.forget_page(1);          // viewer released the page
doc.invalidate(1);           // force a re-render (bumps page_version)
```

## Search (glyph-exact highlights)

```js
const hits = doc.search("invoice");   // or doc.search("invoice", 3) for one page
// Each hit: { page, text, left, top, width, height, matchStart, matchLength }
// left/top/width/height bound the whole matching line, in display-space
// points (top-left origin, /Rotate applied); matchStart/matchLength locate
// the match inside `text`.
```

## Forms

```js
const fields = doc.form_fields();
// Each field: { name, fieldType, value, readOnly, rect, widgets, ... }

const out = editable.save_with_form_values(
  [{ name: "customer", value: "Acme" }],
  false, false,   // flatten, incremental
);                // → Uint8Array of the written PDF
```

## Cache Management

JS provides the eviction policy, wasm provides the mechanisms.

```js
doc.setCacheLimits({
  displayPages: 4,      // max page display lists
  displayBytes: 48e6,   // max display-list memory
  textPages: 8,         // max text search indices
  imageBytes: 64e6,     // max decoded-image memory
});

doc.clearCache("all");       // 'display' | 'raster' | 'images' | 'text' | 'annotations' | 'all'
doc.forget_page(5);          // release one page (viewer scrolled past it)
TorcularDocument.pruneImageCache();  // drop images whose pages are gone

const stats = doc.debugStats();      // plain object, typed as CacheStats
```

## Text Extraction

```js
const lines = doc.page_text_runs(1);
// Each line: { text, left, top, width, height, originX, originY,
//              orientation, fontSize, rtl }
// Invisible OCR text (render mode 3) is included — the selectable layer
// of a scanned document.
```

## Annotations, Links, Outline

```js
const annots = doc.annotations(1);   // { page, subtype, rect, quadPoints, contents, ... }
const links  = doc.links(1);         // { rect, target: { kind, page?, uri? } }
const outline = doc.outline();       // nested bookmark tree
const labels  = doc.page_labels();   // /PageLabels
const attachments = doc.attachments();
const meta = doc.metadata();
const structure = doc.structure();   // Tagged-PDF tree (accessibility)
```
