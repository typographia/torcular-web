/**
 * Torcular PDF Engine — TypeScript SDK
 *
 * Typed facade over the wasm-bindgen bindings (`pkg/torcular_web.js`).
 * Method names here are exactly the runtime names, so a tsconfig `paths`
 * remap to this file turns the whole API from `Array<any>`/`any` payloads
 * into precise types without a runtime wrapper:
 *
 * ```jsonc
 * {
 *   "compilerOptions": {
 *     "paths": { "torcular_web": ["./node_modules/torcular-web/sdk/torcular"] }
 *   }
 * }
 * ```
 *
 * @module torcular
 *
 * Editing methods marked `@requires edit` are compiled only when the Rust
 * crate is built with the `edit` Cargo feature.  The default reader build
 * omits these methods and the `edit` feature is off by default; `xfa` and
 * `js-qjs` stay independent optional features.
 */

// ---------------------------------------------------------------------------
// Payload types
// ---------------------------------------------------------------------------

/** Display-space rectangle in PDF points, top-left origin (`/Rotate` applied). */
export interface Rect {
  left: number;
  top: number;
  right: number;
  bottom: number;
}

/** Flat display-space quad `[left, top, width, height]` in PDF points, top-left origin. */
export type DisplayQuad = [number, number, number, number];

/** A display-space point `[x, y]` in PDF points, top-left origin. */
export type DisplayPoint = [number, number];

/** Raster size `[width, height]` at the requested DPI. */
export type PixelSize = Uint32Array;

/** Tile grid `[columns, rows]` covering a page at the requested DPI. */
export type TileGrid = Uint32Array;

/** Missing byte range `[start, length]` (PdfLoader diagnostics). */
export type MissingRange = [number, number];

/**
 * A case-insensitive search hit with glyph-exact highlight geometry.
 * `text` is the whole matching line; `left/top/width/height` bound that
 * line in display-space points; `matchStart`/`matchLength` locate the
 * match inside `text`.
 */
export interface SearchHit {
  page: number;
  text: string;
  left: number;
  top: number;
  width: number;
  height: number;
  matchStart: number;
  matchLength: number;
  /** Char offsets of the hit in the page's logical character stream. */
  charIndices?: number[];
}

/** A text line for a DOM selection layer, in display-space points. */
export interface TextLine {
  text: string;
  left: number;
  top: number;
  width: number;
  height: number;
  /** Baseline origin of the line. */
  originX: number;
  originY: number;
  orientation: string;
  fontSize: number;
  rtl: boolean;
}

/**
 * One bidi span of a `TextItem`: text, origin, advance, the owning line and
 * its character range in that line (`spanStart`..`spanEnd`).
 */
export interface TextItemSpan {
  text: string;
  originX: number;
  originY: number;
  advanceX: number;
  advanceY: number;
  angle: number;
  fontSize: number;
  rtl: boolean;
  vertical: boolean;
  line: number;
  spanStart: number;
  spanEnd: number;
  /** Present on the first span of a line. */
  lineText?: string;
  /** Present on the last span of a line. */
  eol?: boolean;
}

/**
 * Item-level text layer entry (display-space points, origin top-left):
 * one shaped text item with its full matrix, so slanted/sheared text keeps
 * its angle and vertical runs stay vertical.
 */
export interface TextItem {
  text: string;
  originX: number;
  originY: number;
  advanceX: number;
  advanceY: number;
  angle: number;
  fontSize: number;
  fontName: string;
  /** Full text rendering matrix `[a, b, c, d, e, f]` in PDF user space. */
  matrix: [number, number, number, number, number, number];
  vertical: boolean;
  rtl: boolean;
  textObject: number;
  showObject: number;
  glyphStart: number;
  glyphLen: number;
  line: number;
  column: number;
  eol: boolean;
  /** Present on the first item of a line. */
  lineText?: string;
  /** Ordered bidi spans; present when the item has line spans. */
  spans?: TextItemSpan[];
  /** Marked-content id when the text is tagged. */
  mcid?: number;
}

/** One signature field with its verification outcome. */
export interface SignatureInfo {
  name: string;
  signed: boolean;
  coversDocument: boolean;
  byteRange: number[];
  subFilter?: string;
  filter?: string;
  signerName?: string;
  signingTime?: string;
  reason?: string;
  location?: string;
  contactInfo?: string;
  contentsLength: number;
  verified: boolean;
  status: string;
  error?: string;
  signerSubject?: string;
  signerIssuer?: string;
  digestAlgorithm?: string;
  signedAttributes: boolean;
  trusted: boolean;
  trustError?: string;
  signerSha256?: string;
  /** CMS signature-time-stamp result; null when the signature has none. */
  signatureTimestampVerified?: boolean | null;
  signatureTimestampError?: string;
  signatureTimestampSignerSha256?: string;
  /** Unix seconds from a document timestamp TSTInfo; null otherwise. */
  timestampTime?: number | null;
  /** PAdES level derived from timestamp, DSS, and archive-timestamp coverage. */
  ltvLevel: 'B-B' | 'B-T' | 'B-LT' | 'B-LTA' | 'invalid';
  ltvReady: boolean;
  dssPresent: boolean;
  archiveChainValid: boolean;
  archiveCoversSignature: boolean;
}

/** One XFA packet (`template`, `datasets`, `config`, 鈥?; `bytes` is XML length. */
export interface XfaPacket {
  name: string;
  bytes: number;
}

/** A static dataset leaf (`form1.address.city`). */
export interface XfaValue {
  path: string;
  value: string;
}

/** An annotation as data (appearance streams already painted by `render_tile`). */
export interface Annotation {
  /** Object id `[object, generation]`; null for an inline dictionary. */
  id: [number, number] | null;
  page: number;
  subtype: string;
  rect: Rect;
  quadPoints: number[] | null;
  contents: string | null;
  author: string | null;
  subject: string | null;
  name: string | null;
  opacity: number | null;
  flags: number;
  hasAppearance: boolean;
  color: string | null;
  fillColor: string | null;
  uri: string | null;
  /** Explicit `/BS /W` or `/Border[2]` border width in points. */
  borderWidth: number | null;
  /** Canonical `/BS /S` border style (`solid`, `dashed`, `beveled`, `inset`, `underline`). */
  borderStyle: string | null;
  /** Dash pattern from `/BS /D` or `/Border[3]`, in points. */
  borderDash: number[];
  /** Horizontal/vertical corner radii from `/Border[0]` and `/Border[1]`. */
  borderRadii: [number, number] | null;
  modificationDate: string | null;
}

/** Link annotation with display-space rectangle. */
export interface LinkInfo {
  rect: Rect;
  target: LinkTarget;
}

/** Where a link points. */
export interface LinkTarget {
  kind: 'page' | 'uri' | 'unknown';
  /** 1-based page number when `kind === 'page'`. */
  page?: number;
  /** Destination point/zoom, when present. */
  dest?: number[];
  /** Absolute URL when `kind === 'uri'`. */
  uri?: string;
}

/** An outline (bookmark) node. */
export interface OutlineNode {
  title: string;
  /** 1-based page number; URI/Launch bookmarks carry `action` instead. */
  page?: number;
  count?: number;
  style?: number;
  color?: string | null;
  action?: { kind: string; uri?: string } | null;
  children: OutlineNode[];
}

/** Editable outline entry with its indirect object id. */
export interface OutlineEntry {
  id: [number, number];
  title: string;
  page: number | null;
  open: boolean;
  style: number | null;
  color: [number, number, number] | null;
  action: string | null;
  uri: string | null;
  children: OutlineEntry[];
}

export type OutlineEdit =
  | {
      op: 'add';
      parent?: [number, number] | null;
      index?: number;
      title: string;
      page?: number;
      uri?: string;
      style?: number;
      color?: [number, number, number];
      open?: boolean;
    }
  | {
      op: 'update';
      id: [number, number];
      title?: string;
      page?: number;
      uri?: string;
      clearDestination?: boolean;
      style?: number;
      color?: [number, number, number];
      open?: boolean;
    }
  | { op: 'remove'; id: [number, number] }
  | { op: 'move'; id: [number, number]; parent?: [number, number] | null; index?: number };

export interface OutlineEditReport {
  added: number;
  updated: number;
  removed: number;
  moved: number;
  total: number;
  addedIds: [number, number][];
}

export interface OutlineEditResult {
  bytes: Uint8Array;
  report: OutlineEditReport;
}

/** Page label entry from `/PageLabels`. */
export interface PageLabel {
  /** 1-based page. */
  page: number;
  label: string;
}

/** An embedded-file entry (metadata only, no payload bytes). */
export interface AttachmentInfo {
  name: string;
  description: string | null;
  size: number | null;
  created: string | null;
  modified: string | null;
  mimeType: string | null;
}

/** Optional metadata when adding/replacing an embedded file. */
export interface AttachmentEditOptions {
  description?: string;
  mimeType?: string;
  created?: string;
  modified?: string;
  /** PDF 2.0 `/AFRelationship`: `Source` | `Data` | `Alternative` |
   * `Supplement` | `EncryptedPayload` | `FormData` | `Schema` | `Unspecified`. */
  afRelationship?: string;
}

export interface AttachmentEditReport {
  added: number;
  removed: number;
  total: number;
  names: string[];
}

export interface AttachmentEditResult {
  bytes: Uint8Array;
  report: AttachmentEditReport;
}

/** A form widget (a field may have several, one per page placement). */
export interface WidgetInfo {
  rect: Rect;
  page: number;
  onState: string | null;
  currentState: string | null;
  /** Widget `/MK /R` rotation in degrees (0, 90, 180, 270) when known. */
  rotation?: number;
  /** Widget annotation `/F` flags, when known or edited. */
  annotationFlags?: number;
  /** Caption/mark colour from `/MK /C`. */
  textColor?: number[] | null;
  /** Background colour from `/MK /BG`. */
  backgroundColor?: number[] | null;
  /** Border colour from `/MK /BC`. */
  borderColor?: number[] | null;
  /** Border width from `/BS /W` or `/Border[2]`. */
  lineWidth?: number | null;
  /** Canonical border style from `/BS /S`. */
  borderStyle?: string | null;
}

/** An AcroForm field. */
export interface SubmitFormRequest {
  url: string;
  contentType: string;
  body: Uint8Array;
}

interface FormField {
  name: string;
  fieldType: string;
  value: string;
  defaultValue: string | null;
  options: string[] | null;
  optionLabels: string[] | null;
  selectedIndices: number[] | null;
  readOnly: boolean;
  required: boolean;
  flags: number;
  maxLen: number | null;
  alignment: string | null;
  actions: Record<string, string[]> | null;
  /** User-space points rectangle (`left/bottom/right/top`). */
  rect: Rect | null;
  /** Alternate user-facing name (`/TU`), when present. */
  userName?: string | null;
  /** Submission mapping name (`/TM`), when present. */
  submitName?: string | null;
  /** Border width from `/BS /W` or `/Border[2]`, when explicit. */
  lineWidth?: number | null;
  /** Canonical border style from `/BS /S`. */
  borderStyle?: string | null;
  /** Text colour (`[r, g, b]` in 0..1) from `/DA`. */
  textColor?: number[] | null;
  /** Background colour from `/MK /BG`. */
  fillColor?: number[] | null;
  /** Border colour from `/MK /BC`. */
  borderColor?: number[] | null;
  widgets: WidgetInfo[];
}

/** One `{name, value}` assignment for `save_with_form_values`. */
export interface FormAssignment {
  name: string;
  value: string;
}

/** Summary of a form edit spec write (`editFormSpec`). */
export interface FormEditReport {
  fields: number;
  added: number;
  removed: number;
  values: number;
  names: string[];
}

export interface FormEditResult {
  bytes: Uint8Array;
  report: FormEditReport;
}

/**
 * Optional edits to one existing annotation (`edit_annotation`).
 *
 * `color` is the annotation `/C` colour; for FreeText it is the text colour
 * (`/DA`), while `background` edits `/C` and `borderColor` `/MK /BC`.
 * `width` is the stroke/border width (`/BS /W`); `strokes` replaces an Ink
 * annotation's `/InkList` in display space.  Caret and Stamp edits rebuild
 * their generated appearance (a raw Stamp keeps its supplied artwork).
 */
export interface AnnotationEdit {
  contents?: string;
  color?: [number, number, number];
  opacity?: number;
  width?: number;
  style?: string;
  flags?: number;
  /** Display-space `[left, top, width, height]`. */
  rect?: DisplayQuad;
  fontSize?: number;
  /** Replacement display-space Ink strokes (Ink only). */
  strokes?: DisplayPoint[][];
  /** FreeText background `/C` colour. */
  background?: [number, number, number];
  /** Border colour (`/MK /BC`) for FreeText and Stamps. */
  borderColor?: [number, number, number];
  /** FreeText `/Q` alignment: 0 left, 1 centre, 2 right. */
  align?: 0 | 1 | 2;
  regenerateAppearance?: boolean;
}

/** Annotation subtypes `add_markup` can create. */
export type MarkupSubtype =
  | 'highlight'
  | 'underline'
  | 'strikeout'
  | 'squiggly'
  | 'square'
  | 'circle'
  | 'line'
  | 'polygon'
  | 'polyline';
/** What a destructive edit did.  `savedIncrementally` is false when the
 * writer had to rewrite the file (redaction removes objects). */
/** Canonical content manifest for the opened file. */
export interface Manifest {
  fileSha256: string;
  rootSha256: string;
  version: string;
  bytes: number;
  pages: { index: number; contentSha256: string }[];
}

/** One accessibility node (a structure element or its content). */
export interface A11yNode {
  role: string;
  alt: string | null;
  actualText: string | null;
  title: string | null;
  lang: string | null;
  page: number | null;
  mcid: number | null;
  kids: A11yNode[];
}

/** Severity of one static accessibility finding. */
export type A11ySeverity = 'error' | 'warning' | 'info';

/** One static accessibility finding with a stable `a11y.*` code. */
export interface A11yIssue {
  code: string;
  severity: A11ySeverity;
  message: string;
  /** Zero-based page index when page-scoped. */
  page: number | null;
  role: string | null;
}

/** Accessibility report over the structure tree and static checks. */
export interface A11yReport {
  language: string | null;
  title: string | null;
  /** 0..=100 summary score (warnings cost 5, errors 20). */
  score: number;
  figuresWithoutAlt: number;
  issues: A11yIssue[];
  nodes: A11yNode[];
}

/** One image XObject; `pixels` is RGBA8 when the codec could decode it. */
export interface ExtractedImage {
  page: number;
  name: string;
  width: number;
  height: number;
  bpc: number;
  colourSpace: string;
  filter: string | null;
  isMask: boolean;
  pixels?: Uint8Array;
}

export interface EditReport {
  pagesTouched: number;
  operationsRemoved: number;
  annotationsRemoved: number;
  thumbnailsRemoved: number;
  vectorPathsRemoved: number;
  vectorPathsClipped: number;
  imagePixelsRedacted: number;
  layersRemoved: number;
  objectsRemoved: number;
  savedIncrementally: boolean;
  /** The input was encrypted and decrypted with `options.inputPassword`. */
  inputEncrypted: boolean;
  /** The output was encrypted by `options.protect`. */
  outputEncrypted: boolean;
}

export type PreflightProfile = 'audit' | 'pdfa-1' | 'pdfa-2' | 'pdfa-3';

export interface PreflightFinding {
  code: string;
  severity: 'error' | 'warning' | 'info';
  message: string;
  /** 1-based page when the finding is page-scoped. */
  page: number | null;
  /** Indirect object `[object, generation]` when known. */
  object: [number, number] | null;
}

export interface PreflightReport {
  profile: PreflightProfile;
  status: 'pass' | 'warn' | 'fail';
  version: string;
  pageCount: number;
  objectCount: number;
  fileSize: number;
  encrypted: boolean;
  linearized: boolean;
  tagged: boolean;
  hasXfa: boolean;
  errors: number;
  warnings: number;
  findings: PreflightFinding[];
}

/** Result kind of a faux-redaction audit finding. */
export type RedactionFindingKind = 'covered-text' | 'unapplied-mark';

/** One faux-redaction audit finding. */
export interface RedactionFinding {
  /** 1-based page number. */
  page: number;
  kind: RedactionFindingKind;
  /** Cover rectangle `[left, bottom, right, top]` in PDF user-space points. */
  rect: [number, number, number, number];
  /** Extractable text hidden under the cover. */
  coveredText: string;
}

/** Result of `flattenAnnotations()`. */
export interface FlattenResult {
  bytes: Uint8Array;
  /** Number of annotation appearances burned into page content. */
  flattened: number;
}

export interface OptimizeOptions {
  /** Remove unreachable objects (default true). */
  garbageCollect?: boolean;
  /** Collapse identical indirect streams (default true). */
  deduplicateStreams?: boolean;
  /** Flate-compress unfiltered streams when smaller (default true). */
  compressStreams?: boolean;
  /** Write object streams and xref streams (default true). */
  objectStreams?: boolean;
  /** Emit a linearized (fast-web-view) layout (default false; may grow size). */
  linearize?: boolean;
  /** Return the original bytes when the rewrite would be larger (default true). */
  keepOriginalIfLarger?: boolean;
  /** Re-encode eligible embedded images as JPEG when strictly smaller (default false). */
  compressImages?: boolean;
  /** JPEG quality 25..=95 for `compressImages` (default 75). */
  imageQuality?: number;
  /** Longest-side pixel cap for recompressed images (optional). */
  maxImageDimension?: number;
  /** Drop page `/Thumb` thumbnail streams (default true). */
  removeThumbnails?: boolean;
  /** Drop image XObject `/Alternate` references (default true). */
  removeAlternateImages?: boolean;
  /** Merge multi-fragment page `/Contents` arrays into one stream (default true). */
  mergeContentStreams?: boolean;
  /** Password or owner password for decrypting an encrypted input. */
  inputPassword?: string;
  /** Re-encrypt the output with these Standard AES-256 settings. */
  protect?: ProtectOptions;
}

/** Serialized size of one object in the optimized graph. */
export interface ObjectSpace {
  object: number;
  generation: number;
  kind: string;
  bytes: number;
}

export interface OptimizeReport {
  inputBytes: number;
  outputBytes: number;
  keptOriginal: boolean;
  removedObjects: number;
  deduplicatedObjects: number;
  compressedStreams: number;
  linearizedInput: boolean;
  objectStreams: boolean;
  linearizedOutput: boolean;
  /** Image streams re-encoded as smaller JPEGs. */
  imagesRecompressed: number;
  /** Page `/Thumb` entries removed. */
  removedThumbnails: number;
  /** Image `/Alternate` references removed. */
  removedAlternateImages: number;
  /** Page content stream fragments folded into merged page streams. */
  mergedContentFragments: number;
  /** The input was encrypted and decrypted with `inputPassword`. */
  inputEncrypted: boolean;
  /** The output was encrypted by `protect`. */
  outputEncrypted: boolean;
  /** Per-object serialized space accounting for the output graph, largest first. */
  objectSpaces: ObjectSpace[];
}

/** Advisory viewer permissions for `protect()`; all default true. */
export interface ProtectPermissions {
  allowPrinting?: boolean;
  allowHighQualityPrinting?: boolean;
  allowCopying?: boolean;
  allowModifying?: boolean;
  allowAnnotations?: boolean;
  allowFormFilling?: boolean;
  allowDocumentAssembly?: boolean;
}

/** Options for `protect()` (PDF 2.0 Standard AES-256). */
export interface ProtectOptions {
  /** User password; empty is allowed only with an owner password. */
  userPassword?: string;
  /** Owner password; defaults to `userPassword`. */
  ownerPassword?: string;
  /** Encrypt the metadata stream too (default true). */
  encryptMetadata?: boolean;
  permissions?: ProtectPermissions;
}

export interface ProtectReport {
  inputBytes: number;
  outputBytes: number;
  version: number;
  revision: number;
  keyBits: number;
  algorithm: string;
  encryptMetadata: boolean;
  permissions: Required<ProtectPermissions>;
}

export interface ProtectResult {
  bytes: Uint8Array;
  report: ProtectReport;
}

/** What `sanitize()` removes; defaults: metadata/embeddedFiles/xfa/javascript true, annotations false. */
export interface SanitizeOptions {
  metadata?: boolean;
  embeddedFiles?: boolean;
  xfa?: boolean;
  javascript?: boolean;
  annotations?: boolean;
  thumbnails?: boolean;
  /** Password or owner password for decrypting an encrypted input. */
  inputPassword?: string;
  /** Re-encrypt the output with these Standard AES-256 settings. */
  protect?: ProtectOptions;
}

export interface SanitizeReport {
  inputBytes: number;
  outputBytes: number;
  removedMetadata: number;
  removedEmbeddedFiles: number;
  removedXfa: number;
  removedJavascript: number;
  removedAnnotations: number;
  removedThumbnails: number;
  removedObjects: number;
  inputEncrypted: boolean;
  outputEncrypted: boolean;
}

export interface SanitizeResult {
  bytes: Uint8Array;
  report: SanitizeReport;
}

export interface OptimizeResult {
  bytes: Uint8Array;
  report: OptimizeReport;
}

/** A redaction region: `[page, left, bottom, right, top]` in PDF user space. */
export type RedactionRegion = [number, number, number, number, number];

/** Encrypted-input and re-encryption settings for `apply_redactions()`. */
export interface RedactOptions {
  /** Password or owner password for decrypting an encrypted input. */
  inputPassword?: string;
  /** Re-encrypt the output with these Standard AES-256 settings. */
  protect?: ProtectOptions;
}

/** Partial `/Info` update; unknown keys are ignored. */
export interface MetadataEdit {
  title?: string;
  author?: string;
  subject?: string;
  keywords?: string;
  creator?: string;
  producer?: string;
  creationDate?: string;
  modDate?: string;
}
/** Document metadata. */
export interface MetadataInfo {
  title: string | null;
  author: string | null;
  subject: string | null;
  keywords: string | null;
  creator: string | null;
  producer: string | null;
  created: string | null;
  modified: string | null;
  version: string;
  pageCount: number;
  encrypted: boolean;
}

/** Tagged-PDF structure tree element. */
export interface StructureElement {
  role: string;
  title: string | null;
  language: string | null;
  alt: string | null;
  actualText: string | null;
  page?: number;
  mcid?: number;
  kids: (StructureElement | { mcid: number; page: number } | { objectRef: string })[];
}

/** Tagged-PDF structure tree root. */
export interface StructureTree {
  kids: StructureElement[];
  roleMap: Record<string, string>;
}

/** A small page preview from `page_thumbnail`. */
export interface Thumbnail {
  width: number;
  height: number;
  /** Straight-alpha RGBA. */
  data: Uint8Array;
}

/** A rotated whole-page raster from `renderPageRotated`. */
/** Windfoil WebGL2 fill-table scene exported for a page at `dpi`. */
export interface WindfoilScene {
  width: number;
  height: number;
  /** RGBA32F texels: two texels per curve piece. */
  curves: Float32Array;
  /** RGBA32UI texels: two texels per band row. */
  rows: Uint32Array;
  /** 16 floats per fill instance (bbox/color/band/flags). */
  instances: Float32Array;
  /** Unsupported display ops that require the CPU fallback. */
  warnings: string[];
  /** True when no warning requires falling back. */
  supported: boolean;
}

export interface RenderedPage {
  width: number;
  height: number;
  /** Straight-alpha RGBA. */
  data: Uint8Array;
}

/** Page geometry for pdf.js-compatible viewports. */
export interface PageGeometry {
  /** CropBox `[xMin, yMin, xMax, yMax]` in PDF user space (before `/Rotate`). */
  view: [number, number, number, number];
  /** Normalized `/Rotate` in degrees (0, 90, 180 or 270). */
  rotate: number;
  /** `/UserUnit` scale factor. */
  userUnit: number;
  /** Indirect page object reference. */
  ref: { num: number; gen: number };
}

/** A host-supplied font for `set_host_fonts`. */
export interface HostFont {
  family: string;
  data: Uint8Array | ArrayBuffer;
  bold?: boolean;
  italic?: boolean;
}

/**
 * Cache budgets.  JS owns the eviction policy; wasm provides the mechanisms.
 * Pass any subset — omitted fields keep their current values.
 */
export interface CacheLimits {
  displayPages?: number;
  displayBytes?: number;
  textPages?: number;
  textBytes?: number;
  imageBytes?: number;
}

/** Cache kind accepted by `clearCache`. */
export type CacheKind = 'display' | 'raster' | 'images' | 'text' | 'annotations' | 'all';

/** Cache usage statistics (also reports the current limits). */
export interface CacheStats {
  fileBytes: number;
  fetchedBytes: number;
  windowBytes: number;
  displayPages: number;
  displayBytes: number;
  /** Display lists first parsed by thumbnail rendering and retained for full renders. */
  previewDisplayPages: number;
  previewDisplayBytes: number;
  imageCacheBytes: number;
  textPages: number;
  textBytes: number;
  displayMaxPages: number;
  displayMaxBytes: number;
  textMaxPages: number;
  textMaxBytes: number;
  imageCacheBudget: number;
  rasterBytes: number;
  fontEntries: number;
  fontBytes: number;
}

/** Result of a `calculate`/`format` field action. */
export interface FieldActionResult {
  /** Produced field value, when the action produces one. */
  value: string | null;
  /** `event.rc` decision (validate/keystroke). */
  rc: boolean;
}

/** Page `/AA /O` and `/AA /C` JavaScript sources. */
export interface PageActionScripts {
  open: string | null;
  close: string | null;
}

/** Catalog `/OpenAction`, catalog `/AA` and page `/AA` JavaScript sources. */
export interface DocumentActionScripts {
  open: string | null;
  events: Record<string, string>;
  pages: Record<string, PageActionScripts>;
}

/** One field write produced by a JavaScript action. */
export interface ActionFieldUpdate {
  name: string;
  value: string;
}

/**
 * One host-visible side effect requested by a script (`app.launchURL`,
 * `doc.submitForm`, `doc.print`, timers, …).  The engine records it and never
 * executes it; the embedder decides what to perform.
 */
export interface ActionEffect {
  kind: string;
  target: string | null;
  detail: string | null;
}

/** Full JavaScript action outcome (`runFieldActionResult` and friends). */
export interface ActionRunResult {
  accepted: boolean;
  rc: boolean;
  value: string | null;
  updates: ActionFieldUpdate[];
  alerts: string[];
  effects: ActionEffect[];
  /** True when the script called `doc.calculateNow()` or `doc.resetForm()`. */
  calculateNow: boolean;
  /** OCG visibility changes queued for the next save. */
  ocgMutations: ActionOcgMutation[];
}

/** One OCG visibility change requested by a JavaScript action. */
export interface ActionOcgMutation {
  name: string;
  state: boolean;
}

/** One calculated field from the document `/CO` chain. */
export interface CalculationOutcome {
  name: string;
  accepted: boolean;
  value: string | null;
  formatted: string | null;
  updates: ActionFieldUpdate[];
  alerts: string[];
}

// ---------------------------------------------------------------------------
// Classes
// ---------------------------------------------------------------------------

/**
 * Incremental loader for streamed or range-fetched PDFs.  Feed bytes in any
 * order (`append` / `append_at`), declare the total size with `set_length`
 * (JS `File.size` or HTTP `Content-Length`), then `finish*` to parse.
 */
export class PdfLoader {
  constructor();
  free(): void;
  [Symbol.dispose](): void;
  /** Total bytes received so far. */
  len(): number;
  /** Whether the loader holds at least one byte. */
  is_empty(): boolean;
  /** Whether the declared byte range is fully received. */
  is_complete(): boolean;
  /** Total bytes received (alias of `len`, in received-range units). */
  received_bytes(): number;
  /** Missing byte ranges as `[[start, length], …]`, for diagnostics. */
  missing_ranges(): MissingRange[];
  /**
   * Ranges the viewer should fetch first; identical to missingRanges when
   * the file carries no linearization hints.  Each entry is a half-open
   * `[start, end]` number pair, at most `count` of them.
   */
  priority_ranges(count: number): [number, number][];
  /**
   * Whether the bytes received so far parse as a linearized PDF with a
   * decodable, non-empty first-page hint table.
   */
  has_linearization_hints(): boolean;
  /**
   * Declares the final file size.  Without it a prefix alone looks
   * complete: the loader cannot know that trailing bytes exist.
   */
  set_length(length: number): void;
  /** Appends the next sequential chunk.  Returns the new total length. */
  append(chunk: Uint8Array): number;
  /** Appends bytes at an absolute offset (out-of-order range responses). */
  append_at(offset: number, chunk: Uint8Array): void;
  /** Parses the received bytes.  Throws if ranges are still missing. */
  finish(): TorcularDocument;
  /** `finish` for a password-protected document. */
  finish_with_password(password: string): TorcularDocument;
  /** `finish` keeping the bytes so form values can be written back. */
  // @requires edit
  finish_for_editing(): TorcularDocument;
  /** `finish_for_editing` for a password-protected document. */
  // @requires edit
  finish_for_editing_with_password(password: string): TorcularDocument;
  /**
   * Parses only the shell (catalog + page tree); page objects are
   * resolved from the held bytes on demand.
   */
  finish_lazy(): TorcularDocument;
  /** Verifies the held file's signatures under the default (no-trust) policy. */
  verify_signatures(): SignatureInfo[];
  /** Verifies with a host pin list of signer SHA-256 fingerprints. */
  verify_signatures_with_trust(fingerprints: string[]): SignatureInfo[];
  /** Verifies with a host-supplied PEM root bundle. */
  verify_signatures_with_trust_pem(pem: string): SignatureInfo[];
}

/**
 * A parsed document held across calls so workers can render tiles without
 * re-parsing the file and without re-rasterising an unchanged page.
 */
export interface RenderProfile {
  calls: number;
  displayMs: number;
  displayBuildMs: number;
  rasterMs: number;
  copyMs: number;
  totalMs: number;
  pixels: number;
  bytes: number;
  lastDisplayMs: number;
  lastDisplayBuildMs: number;
  lastRasterMs: number;
  lastCopyMs: number;
  lastTotalMs: number;
  lastPixels: number;
  lastBytes: number;
}

/** Optional signature widget/dictionary fields for `sign()`. */
export interface SignFieldOptions {
  contact?: string;
  /** Name for a newly created signature field (`/Name` in `/Sig`). */
  name?: string;
  /** Visible widget rectangle `[left, bottom, right, top]` in PDF points. */
  rect?: [number, number, number, number];
  /** PAdES B-T local timestamp authority PKCS#8 PEM key (requires `tsaCert`). */
  tsaKey?: string;
  /** PAdES B-T local timestamp authority PEM certificate (requires `tsaKey`). */
  tsaCert?: string;
  /**
   * Extra certificate-chain entries embedded in the CMS (`chainPem` on the
   * Rust side), as one PEM string or an array of PEM strings.
   */
  chainPem?: string | string[];
}

/** Identity returned by a host identity-provider callback. */
export interface SigningIdentity {
  /** PKCS#8 PEM private key (RSA, P-256 or P-384). */
  keyPem?: string;
  /** Signer certificate PEM. */
  certPem?: string;
  /** Optional chain certificates (one PEM string or an array). */
  chainPem?: string | string[];
  /** Or a PKCS#12/PFX bundle with its signer key and certificate chain. */
  pkcs12?: Uint8Array | ArrayBuffer;
  /** Password for `pkcs12` (default empty). */
  password?: string;
}

/** Request passed to a `signWithIdentityProvider` callback. */
export interface SigningIdentityRequest {
  reason?: string;
  location?: string;
  field?: string;
}

export class TorcularDocument {
  /** Canonical manifest: file hash, per-page content hashes, root hash. */
  manifest(): Manifest;

  /** Accessibility report over the structure tree; null when untagged. */
  a11y_report(): A11yReport | null;

  /** Image XObjects on a page, decoded to RGBA8 through the one codec path. */
  page_images(page: number): ExtractedImage[];

  /**
   * Signs with a PEM key + certificate (PAdES-Basic); returns the saved PDF.
   * `options` may carry `contact`, `name` (new signature field name) and
   * `rect` (`[left, bottom, right, top]`, creating a visible widget).
   */
  // @requires edit
  sign(
    key_pem: string,
    cert_pem: string,
    reason: string | null,
    location: string | null,
    field: string | null,
    options?: SignFieldOptions,
  ): Uint8Array;

  /**
   * Appends a PAdES B-LTA document timestamp (`ETSI.RFC3161`) signed by the
   * supplied local TSA PKCS#8 key and certificate; returns the saved PDF.
   */
  // @requires edit
  addDocumentTimestamp(tsaKey: string, tsaCert: string): Uint8Array;

  /**
   * Signs with an identity parsed from a PKCS#12/PFX bundle (RSA, P-256 or
   * P-384); remaining bundle certificates are embedded as the CMS chain.
   */
  // @requires edit
  signWithPkcs12(
    pkcs12: Uint8Array,
    password: string | null,
    reason: string | null,
    location: string | null,
    field: string | null,
    options?: SignFieldOptions,
  ): Uint8Array;

  /**
   * Asks the host JavaScript callback for the signing identity (either
   * `{pkcs12, password?}` or `{keyPem, certPem, chainPem?}`) and signs.
   */
  // @requires edit
  signWithIdentityProvider(
    provider: (request: SigningIdentityRequest) => SigningIdentity,
    reason: string | null,
    location: string | null,
    field: string | null,
    options?: SignFieldOptions,
  ): Uint8Array;

  /**
   * Parses the PDF once and keeps it for later tile renders (read-only).
   */
  constructor(bytes: Uint8Array);
  free(): void;
  [Symbol.dispose](): void;

  /**
   * Parses a password-protected PDF with the user or owner password.
   * Tries an empty user password first, so unprotected files also open.
   */
  static open_with_password(bytes: Uint8Array, password: string): TorcularDocument;
  /**
   * Like the constructor, but keeps the original bytes so form values can
   * be written back with `save_with_form_values`.  Costs one extra copy of
   * the file in wasm memory; use the constructor for read-only viewing.
   */
  // @requires edit
  static open_for_editing(bytes: Uint8Array): TorcularDocument;
  /** `open_for_editing` for a password-protected document. */
  // @requires edit
  static open_for_editing_with_password(bytes: Uint8Array, password: string): TorcularDocument;
  /**
   * Opens a document lazily: only the catalog, page tree and page
   * dictionaries are parsed; page content, fonts, images and annotations
   * are fetched from the held bytes when a page is rendered or queried.
   * Encrypted documents fall back to the eager loader.
   */
  static open_lazy(bytes: Uint8Array): TorcularDocument;
  /**
   * Opens a document through a synchronous random-access callback.
   * The callback receives `(offset, length)` and must return exactly that
   * many bytes.  Only the header, cross-reference tail, page tree and the
   * objects a page needs are requested.  Must run where synchronous reads
   * are allowed (a worker with sync XHR / FileReaderSync / in-memory
   * ranges).  Encrypted documents are rejected — fall back to
   * `open_lazy`/the constructor there.
   */
  static openRanged(length: number, read: (offset: number, length: number) => Uint8Array): TorcularDocument;

  /**
   * Drops the cached raster of a page and bumps its damage token.
   */
  /**
   * Converts a page display list into windfoil WebGL2 tables at `dpi`.
   * Fill-only normal-blend pages return `supported: true`; unsupported ops
   * populate `warnings` so the caller can fall back to the CPU tile path.
   */
  windfoilScene(page: number, dpi: number): WindfoilScene;
  /**
   * Diagnostics collected while building the page's display list (image
   * decode limits, malformed resources, unsupported conversions).  Empty
   * before the page is rendered or when nothing was reported.
   */
  pageDiagnostics(page: number): string[];
  invalidate(page: number): void;
  /**
   * Releases the display list and full-page raster of a page without
   * changing its damage token.  Call this for pages that scrolled out of
   * the bounded render window; rendering again rebuilds the display list.
   */
  forget_page(page: number): void;
  /**
   * Drops decoded images whose display lists are gone, so their pixels do
   * not linger until the image-cache budget evicts them.
   */
  static pruneImageCache(): void;
  /**
   * Clears a named cache.  JS decides *when* to evict; this decides *how*.
   */
  clearCache(kind: CacheKind): void;
  /**
   * Configures cache budgets from JS.  Pass any subset of `CacheLimits`;
   * omitted fields keep their current values.
   */
  setCacheLimits(limits: CacheLimits): void;
  /**
   * Diagnostics for the bounded-memory viewer: file size, fetched bytes,
   * parse window, display-list pages, rasters and the current budgets.
   */
  debugStats(): CacheStats;
  /** Current size of the wasm linear memory in bytes. */
  static wasmMemoryBytes(): number;

  /** Number of pages in the document. */
  page_count(): number;
  /**
   * Extracts the 1-based pages in `spec` (e.g. `"1-3,7"`) into a new PDF
   * and returns its bytes.
   */
  // @requires edit
  extractPages(spec: string): Uint8Array;
  /**
   * Merges `other` after this document into a new PDF and returns its
   * bytes.  `other` is parsed with an empty password.
   */
  // @requires edit
  mergeWith(other: Uint8Array): Uint8Array;
  /**
   * Removes the 1-based pages in `spec` (e.g. `"4"` or `"1-3,7"`) and
   * returns the edited PDF bytes.  This handle is unchanged.
   */
  // @requires edit
  removePages(spec: string): Uint8Array;
  /**
   * Adds `deg` (a multiple of 90) to the 1-based page's `/Rotate` and
   * returns the edited PDF bytes.  This handle is unchanged.
   */
  // @requires edit
  rotatePage(page: number, deg: number): Uint8Array;
  /**
   * Moves the 1-based `from` page so it starts at `to` and returns the
   * edited PDF bytes.  This handle is unchanged.
   */
  // @requires edit
  movePage(from: number, to: number): Uint8Array;
  /**
   * Inserts a blank page before the 1-based `before` page (omit to append)
   * with `width` x `height` points (default 612x792) and returns the edited
   * PDF bytes.  This handle is unchanged.
   */
  // @requires edit
  insertBlankPage(before?: number | null, width?: number | null, height?: number | null): Uint8Array;
  /**
   * Appends pages from `other` (all pages, or a contiguous 1-based `spec`
   * such as `"1-2"`) and returns the edited PDF bytes.  This handle is unchanged.
   */
  // @requires edit
  importPages(other: Uint8Array, spec?: string | null): Uint8Array;
  /**
   * Replaces `/PageLabels` with explicit per-page labels (an empty array
   * removes the tree) and returns the edited PDF bytes.  This handle is unchanged.
   */
  // @requires edit
  setPageLabels(labels: string[]): Uint8Array;
  /**
   * Sets a page's `/Tabs` order (`"R"`, `"C"`, `"S"`, or long names) and
   * returns the edited PDF bytes.  This handle is unchanged.
   */
  // @requires edit
  setPageTabOrder(page: number, order: string): Uint8Array;
  /**
   * Sets a page `/AA` JavaScript action (`trigger`: `"open"` or `"close"`).
   * Pass `null`/empty `script` to remove; returns the edited PDF bytes.
   */
  // @requires edit
  setPageAction(page: number, trigger: string, script: string | null): Uint8Array;
  /**
   * Sets or removes `/Trans`/`/Dur` over a contiguous 1-based `spec` range
   * (omit for all pages).  `transition` null/`"none"` removes transitions;
   * defaults are `duration` 3 and `transDuration` 1.  Returns edited bytes.
   */
  // @requires edit
  setPageTransitions(
    spec: string | null,
    transition: string | null,
    duration?: number | null,
    transDuration?: number | null,
  ): Uint8Array;
  /**
   * Sets one page box (`"media"`, `"crop"`, `"trim"`, `"bleed"`, `"art"` or
   * the long `*Box` name) to `[left, bottom, right, top]` in PDF user space
   * over a contiguous 1-based `spec` range (omit/null for all pages).
   * Returns the edited PDF bytes.  This handle is unchanged.
   */
  // @requires edit
  setPageBox(
    box: string,
    spec: string | null,
    rect: [number, number, number, number],
  ): Uint8Array;
  /** Raster size `[width, height]` of a page (1-based) at `dpi`. */
  page_size(page: number, dpi: number): PixelSize;
  /**
   * Page geometry for pdf.js-compatible viewports: CropBox `view`,
   * normalized `rotate`, `userUnit` and indirect object `ref`.
   */
  pageGeometry(page: number): PageGeometry;
  /**
   * Damage token for a page: changes when the page's cached raster is
   * filled or dropped, so callers can keep their own tile copies.
   */
  page_version(page: number): number;
  /** Tile grid `[columns, rows]` covering a page at `dpi`. */
  tile_grid(page: number, dpi: number, tile: number): TileGrid;
  /**
   * Builds and caches a page's display list without rasterising it, and
   * returns its estimated byte size.  A viewer can pay the parse cost up
   * front, or use the size to decide whether a page needs a preview.
   */
  preparePage(page: number): number;
  /**
   * Rasterises the tile at column `tx`, row `ty` (tile size `tile` device
   * pixels) and returns straight-alpha RGBA bytes sized `tw*th*4` for the
   * (possibly clipped) edge tiles.  The page raster comes from the cache
   * when the page and dpi match; otherwise the page renders once.
   */
  render_tile(page: number, dpi: number, tx: number, ty: number, tile: number): Uint8Array;
  /**
   * `render_tile` with a wall-clock deadline: a pathological page (a huge
   * image, a degenerate path) aborts with a cancellation error once
   * `maxMs` elapses instead of blocking the worker.  Fast pages finish
   * inside the budget and never see it.
   */
  renderTileWithDeadline(
    page: number,
    dpi: number,
    tx: number,
    ty: number,
    tile: number,
    maxMs: number,
  ): Uint8Array;
  /**
   * `renderTileWithDeadline` plus a cross-thread cancellation flag: pass an
   * `Int32Array` view over a `SharedArrayBuffer` (length >= 1); a non-zero
   * slot aborts the raster with `render cancelled` before the deadline.
   */
  renderTileWithCancel(
    page: number,
    dpi: number,
    tx: number,
    ty: number,
    tile: number,
    maxMs: number,
    cancel: Int32Array,
  ): Uint8Array;
  /**
   * Rasterises an arbitrary device-pixel region of the page without
   * populating the full-page raster cache (used for progressive bands).
   */
  renderRegion(
    page: number,
    dpi: number,
    x: number,
    y: number,
    width: number,
    height: number,
  ): Uint8Array;
  /** `renderRegion` with a wall-clock deadline. */
  renderRegionWithDeadline(
    page: number,
    dpi: number,
    x: number,
    y: number,
    width: number,
    height: number,
    maxMs: number,
  ): Uint8Array;
  /** `renderRegionWithDeadline` plus a cross-thread cancellation flag. */
  renderRegionWithCancel(
    page: number,
    dpi: number,
    x: number,
    y: number,
    width: number,
    height: number,
    maxMs: number,
    cancel: Int32Array,
  ): Uint8Array;
  /**
   * Rasterises a whole page with a viewport rotation override (a multiple
   * of 90 degrees).  Used by pdf.js-compatible viewports when the caller
   * requests a rotation different from the page's intrinsic `/Rotate`.
   */
  renderPageRotated(page: number, dpi: number, rotation: number): RenderedPage;
  /** Number of page display lists built (not tile blits). */
  render_count(): number;
  /**
   * Timing breakdown for page/tile/region raster calls: cumulative and last
   * display-list build, raster, pixel-copy and total milliseconds, plus the
   * number of pixels/bytes returned.  Reset it before a page jump to measure
   * that jump in isolation.
   */
  renderProfile(): RenderProfile;
  /** Clears the `renderProfile` counters. */
  resetRenderProfile(): void;
  /**
   * Small page preview for a thumbnail sidebar: `{width, height, data}`.
   * `max_width` is clamped to 16..=1024 device pixels; the page keeps its
   * aspect ratio and `/Rotate` is applied.
   */
  page_thumbnail(page: number, max_width: number): Thumbnail;
  /**
   * Text lines of a page for a DOM selection layer, in display-space
   * points with the origin at the top-left; page `/Rotate` is applied.
   * Invisible OCR text (render mode 3) is included — it is the selectable
   * layer of a scanned document.
   */
  page_text_runs(page: number): TextLine[];
  /**
   * Item-level text layer: one shaped `TextItem` per paint-order text item
   * (display-space points, origin top-left, `/Rotate` applied) with line
   * metadata and its ordered bidi `spans`.
   */
  page_text_items(page: number): TextItem[];
  /**
   * Case-insensitive text search.  One `SearchHit` per matching text line
   * (display-space points).  Pass `page` to search one page; without it
   * every page is extracted — intentionally synchronous, belongs in a
   * worker for large documents.
   */
  search(query: string, page?: number | null): SearchHit[];

  /**
   * Page annotations as data.  `rect` and `quadPoints` are display-space
   * points (`/Rotate` applied).  Appearance streams are already painted
   * by `render_tile`.
   */
  annotations(page?: number | null): Annotation[];
  /**
   * Link annotations with display-space rectangles.  Pass `page` to
   * restrict the result.
   */
  links(page?: number | null): LinkInfo[];
  /** Nested outline (bookmark) tree. */
  outline(): OutlineNode[];
  /** Outline tree with object ids for editing. */
  // @requires edit
  outlineEntries(): OutlineEntry[];
  /** Applies a JSON array of outline edits; requires an editing open. */
  // @requires edit
  editOutline(spec: string, incremental?: boolean): OutlineEditResult;
  /** Whether the catalog carries an explicit `/PageLabels` tree. */
  hasPageLabels(): boolean;
  /** Page labels (`/PageLabels`) with 1-based pages. */
  page_labels(): PageLabel[];
  /** Embedded files (`/EmbeddedFiles`): metadata only, no payload bytes. */
  attachments(): AttachmentInfo[];
  /** Adds or replaces an embedded file; requires an editing open. */
  // @requires edit
  addAttachment(
    name: string,
    data: Uint8Array | ArrayBuffer,
    options?: AttachmentEditOptions,
    incremental?: boolean,
  ): AttachmentEditResult;
  /** Removes embedded files by display name; requires an editing open. */
  // @requires edit
  removeAttachment(name: string, incremental?: boolean): AttachmentEditResult;
/** Document metadata. */
  metadata(): MetadataInfo;
  /** Tagged-PDF structure tree, when present. */
  structure(): StructureTree | null;

  /** AcroForm fields as plain objects. */
  form_fields(): FormField[];
  /**
   * Builds a submit-form request from a `/S /SubmitForm` action carried
   * by the named field's `/A`, or the document-level AcroForm submit
   * action when `field_name` is null (ISO 32000-1 Table 238).  Returns
   * `{ url, contentType, body }`; the caller performs the POST — the
   * engine only encodes the field values (FDF by default, HTML or XFDF
   * per the action's /Format).
   */
  buildSubmitFormRequest(
    field_name: string | null,
  ): SubmitFormRequest;
  /**
   * Writes the document with the given assignments, new widget
   * appearances, optionally flattened.  `incremental` appends a revision
   * instead of rewriting the whole file.  Requires
   * `open_for_editing`/`open_for_editing_with_password`; returns the PDF
   * bytes for download or storage.
   */
  // @requires edit
  save_with_form_values(
    assignments: FormAssignment[],
    flatten: boolean,
    incremental: boolean,
  ): Uint8Array;
  /**
   * Applies a JSON form edit spec (QuickJS mutation schema: `fields` array of
   * `{name, add_field?, remove_field?, flags?, user_name?, submit_name?,
   * line_width?, border_style?, annotation_flags?, max_len?, alignment?,
   * default_value?, default_appearance?, text_font?, text_size?, text_color?,
   * fill_color?, stroke_color?, border_color?, rich_value?, clear_rich_text?,
   * items?, selected_indices?, export_values?, captions?, icons?,
   * icon_artworks?, actions?, widgets?}` plus optional `values` map/array).
   * `add_field.page` is zero-based.  Bakes appearances in the same
   * transaction; `flatten` bakes fields into page content.  Requires an
   * editing open; returns the saved bytes and counts.
   */
  // @requires edit
  editFormSpec(spec: string, flatten?: boolean, incremental?: boolean): FormEditResult;
  /**
   * Applies document-level JavaScript edits and returns the saved PDF bytes.
   * Spec: `{ "actions": [{ "trigger": "WillSave" | "WillClose" | "DidSave" |
   * "WillPrint" | "DidPrint", "script": string, "remove"?: boolean }],
   * "scripts": [{ "name": string, "script": string, "remove"?: boolean }] }`.
   * Actions write catalog `/AA`; scripts write `/Names /JavaScript`.  Requires
   * an editing open.
   */
  // @requires edit
  editDocumentJavaScript(spec: string, incremental?: boolean): Uint8Array;
  /** Set/remove structure element `/Alt` from `[{page, mcid, alt}]`; `alt: null` removes. @requires edit */
  setStructureAltText(spec: string, incremental?: boolean): Uint8Array;
  /** Add a coarse Document/P structure tree to an untagged PDF. @requires edit */
  autoTag(incremental?: boolean): Uint8Array;
  /**
   * Serialises the current AcroForm field values and supported annotations as
   * XFDF.  Fields without a value are omitted; read-only fields are kept.
   * `<annots>` is emitted only when the document has supported annotations
   * (`Text`, `Link`, `Highlight`, `Underline`, `StrikeOut`, `Squiggly`,
   * `Square`, `Circle`, `Line`, `Polygon`, `PolyLine`, `Ink`, `Caret`,
   * `Stamp`, `FreeText`).  Uses the same field pass as `form_fields()`, so the
   * JS view and the XML cannot drift.  Does not require editing mode.
   */
  /**
   * Updates `/Info` and, when `sync_xmp` is set, regenerates the XMP packet so
   * the two agree.  Returns the saved PDF; requires an editing open.
   */
  /**
   * Adds a standard markup or geometry annotation by name.  `rects` are
   * display-space `[left, top, width, height]` quads; markup subtypes turn
   * them into `/QuadPoints`, the rest use their bounding box.
   */
  /**
   * Applies an annotation spec (creations, edits, deletes) and returns the
   * saved bytes.  Schema: `torcular_write::annot_spec` (`annotations`,
   * `edits` with an `id` pair, `deletes`).  Creations include markup/shapes/
   * ink/caret/stamp/`freetext` and `link` (`uri` or 1-based `destPage`);
   * FreeText edits accept `fontSize`/`background`/`borderColor`/`align` and
   * rebuild `/AP /N`, and other style/geometry edits regenerate supported
   * appearances automatically.
   */
  // @requires edit
  annotate_spec(spec: string, incremental?: boolean): Uint8Array;
  /** One [a, b, c, d, e, f] display->user matrix per page (ux = a*dx + b*dy + e). */
  page_display_to_user_matrices(): number[][];
  /**
   * XFA reading API (available when the crate is built with the `xfa`
   * feature).  Dynamic XFA scripts are not executed in wasm; run them in the
   * host realm through `set_js_provider`.
   */
  xfa_kind(): 'static' | 'dynamic' | 'unknown' | null;
  xfa_packet_names(): string[];
  xfa_packets(): XfaPacket[];
  xfa_packet(name: string): string | null;
  xfa_values(): XfaValue[];
  xfa_page_count(): number | null;

  // @requires edit
  add_markup(
    page: number,
    subtype: MarkupSubtype,
    rects: DisplayQuad[],
    color: [number, number, number],
    opacity: number,
    contents: string | null,
    incremental: boolean,
  ): Uint8Array;
  // @requires edit
  set_metadata(edits: MetadataEdit, sync_xmp: boolean, incremental: boolean): Uint8Array;

  /**
   * Applies redaction destructively.  `regions` are user-space rows; with
   * `from_annotations` the document's `/Redact` marks are used instead.
   */
  // @requires edit
  apply_redactions(
    regions: RedactionRegion[],
    from_annotations: boolean,
    incremental: boolean,
    options?: RedactOptions,
  ): { bytes: Uint8Array; report: EditReport };
  /**
   * Serialises the current AcroForm field values and supported annotations as
   * XFDF.  `<annots>` holds the standard annotation elements with PDF
   * user-space geometry (0-based `page`, `rect`, `name`, `title`, `subject`,
   * `color`, `opacity`, `flags`, markup `coords`/`quadpoints`, line/vertices/
   * inklist geometry, link `url`, and FreeText `da`/`font-size`/`alignment`).
   * `<annots>` is omitted when the document has no supported annotations, so
   * field-only output is unchanged.  Does not require editing mode.
   */
  // @requires edit
  export_xfdf(): string;
  /**
   * Parses an XFDF document, applies its field values and supported
   * annotations in one incremental saved revision, and returns the PDF bytes.
   * Unknown field names and unsupported annotation elements are ignored;
   * malformed XML throws.  Existing annotations are matched by `/NM` name and
   * page; annotations without a name create new ones.  The document must be
   * opened for editing (`open_for_editing` or
   * `open_for_editing_with_password`) — the same requirement as
   * `save_with_form_values`.  The save appends an incremental revision where
   * the source allows it.
   */
  // @requires edit
  import_xfdf(xml: string): Uint8Array;
  /**
   * Adds a `/Highlight` annotation and returns the saved PDF bytes.
   *
   * `rects` are flat `[left, top, width, height]` quads in display-space
   * points (top-left origin, page `/Rotate` applied) — the same space
   * `links()`, `annotations()` and the text layer use.  `contents` is
   * optional note text.  The result is the complete saved PDF (an
   * incremental revision when `incremental` is true and the source allows
   * it, otherwise a full rewrite).  Requires editing mode
   * (`open_for_editing`); this handle is unchanged.
   */
  // @requires edit
  add_highlight(
    page: number,
    rects: DisplayQuad[],
    contents: string | null,
    incremental: boolean,
  ): Uint8Array;
  /**
   * Adds an `/Ink` annotation and returns the saved PDF bytes.
   *
   * `strokes` is an array of strokes, each an array of `[x, y]` points in
   * display-space points (top-left origin, page `/Rotate` applied);
   * `color` is `[r, g, b]` in 0..1.  The result is the complete saved PDF
   * (incremental when `incremental` is true and possible, otherwise full).
   * Requires editing mode (`open_for_editing`); this handle is unchanged.
   */
  // @requires edit
  add_ink(
    page: number,
    strokes: DisplayPoint[][],
    color: [number, number, number],
    border_width: number,
    incremental: boolean,
  ): Uint8Array;
  /**
   * Adds a `/FreeText` annotation and returns the saved PDF bytes.
   *
   * `rect` is a flat `[left, top, width, height]` quad in display-space
   * points (top-left origin, page `/Rotate` applied).  The result is the
   * complete saved PDF (incremental when `incremental` is true and possible,
   * otherwise full).  Requires editing mode (`open_for_editing`); this
   * handle is unchanged.
   */
  // @requires edit
  add_free_text(
    page: number,
    rect: DisplayQuad,
    text: string,
    font_size: number,
    incremental: boolean,
  ): Uint8Array;
  /** Adds a `/FreeText` annotation with an explicit RGB text colour. */
  // @requires edit
  add_free_text_styled(
    page: number,
    rect: DisplayQuad,
    text: string,
    font_size: number,
    color: [number, number, number],
    incremental: boolean,
  ): Uint8Array;
  /** Adds a `/Caret` annotation; `rect` is display-space and `color` 0..1 RGB. */
  // @requires edit
  add_caret(
    page: number,
    rect: DisplayQuad,
    color: [number, number, number],
    opacity: number,
    contents: string | null,
    incremental: boolean,
  ): Uint8Array;
  /** Adds a `/Stamp` annotation with a generated bordered text label. */
  // @requires edit
  add_text_stamp(
    page: number,
    rect: DisplayQuad,
    name: string,
    text: string,
    color: [number, number, number],
    border_width: number,
    contents: string | null,
    incremental: boolean,
  ): Uint8Array;
  /** Edits one existing annotation addressed by `[object, generation]`. */
  // @requires edit
  edit_annotation(
    id: [number, number],
    page: number,
    edits: AnnotationEdit,
    incremental: boolean,
  ): Uint8Array;
  /**
   * Runs the PDF/A-lite preflight or structural audit; the profile defaults
   * to `pdfa-2`.  The document is not modified.
   */
  // @requires edit
  preflight(profile?: PreflightProfile): PreflightReport;
  /**
   * Audits the document for faux redactions: opaque covers over text that is
   * still extractable and unapplied `/Redact` annotations.  Read-only.
   */
  auditRedactions(): RedactionFinding[];
  /**
   * Burns visible annotation appearances into page content and removes them.
   * `spec` is a 1-based page spec (`1-3,7`); omitted flattens every page.
   * Requires `open_for_editing`/`open_for_editing_with_password`.
   */
  // @requires edit
  flattenAnnotations(spec?: string, incremental?: boolean): FlattenResult;
  /**
   * Rewrites and compacts the document and returns `{ bytes, report }`.
   * Options default to every optimization enabled and never return bytes
   * larger than the source unless `keepOriginalIfLarger` is false.
   * Requires `open_for_editing`/`open_for_editing_with_password`.
   */
  // @requires edit
  optimize(options?: OptimizeOptions): OptimizeResult;
  /**
   * Encrypts the document with the PDF 2.0 Standard handler (AES-256) and
   * returns `{ bytes, report }`.  Passwords and permissions come from the
   * caller; the wasm handle never opens dialogs or reads credential stores.
   * Requires `open_for_editing`/`open_for_editing_with_password`.
   */
  // @requires edit
  protect(options: ProtectOptions): ProtectResult;
  /**
   * Removes metadata and optional hidden data (embedded files, XFA,
   * JavaScript, annotations) and returns `{ bytes, report }`.
   * Requires `open_for_editing`/`open_for_editing_with_password`.
   */
  // @requires edit
  sanitize(options?: SanitizeOptions): SanitizeResult;
  /** Returns the current edited document bytes without a new mutation. */
  current_bytes(): Uint8Array;
  /**
   * JavaScript actions exposed by the catalog and pages as
   * `{open, events, pages}`; merely listing actions never executes them.
   */
  documentActions(): DocumentActionScripts;
  /** `actionScripts` alias for `documentActions`. */
  action_scripts(): DocumentActionScripts;
  /**
   * Explicitly runs a catalog `/AA` document event (`WillClose`, `WillSave`,
   * `DidSave`, `WillPrint`, `DidPrint`, `open`/`OpenAction` or raw keys).
   */
  runDocumentAction(event: string): ActionRunResult;
  /** `runDocumentEvent` alias for `runDocumentAction`. */
  run_document_event(event: string): ActionRunResult;
  /** Explicitly runs a catalog `/OpenAction` JavaScript when present. */
  runOpenAction(): ActionRunResult;
  /** Explicitly runs a 1-based page `/AA` `open`/`PageOpen` or `close`/`PageClose` action. */
  runPageAction(page: number, action: string): ActionRunResult;
  /** Convenience wrapper for the page-open `/AA /O` action. */
  run_page_open_action(page: number): ActionRunResult;
  /** Convenience wrapper for the page-close `/AA /C` action. */
  run_page_close_action(page: number): ActionRunResult;
  /**
   * Runs the document `/CO` calculation chain explicitly (also triggered
   * after an accepted field validate and by `doc.calculateNow()`), returning
   * one outcome per calculated field in order.
   */
  runCalculateNow(): CalculationOutcome[];
  /**
   * Runs one `/AA` action through the host provider (or the built-in
   * engine when the `js-qjs` feature is enabled).  Returns the produced
   * field value for `calculate`/`format` and the `event.rc` decision for
   * `validate`/`keystroke`.
   */
  run_field_action(field_name: string, action: string): FieldActionResult;
  /**
   * Runs one field action and returns the full `{accepted, rc, value,
   * updates, alerts}` result, including field-object writes.
   */
  run_field_action_result(field_name: string, action: string): ActionRunResult;
  /**
   * Validates a field and returns the full result; accepted rewritten
   * values and field updates are queued for the next save.
   */
  run_field_validate(field_name: string): ActionRunResult;
  /**
   * Runs a keystroke action with the edit the user is making.  Returns
   * whether the keystroke is accepted (`event.rc`).
   */
  run_field_keystroke(
    field_name: string,
    change: string,
    selection_start: number,
    selection_end: number,
  ): boolean;
  /**
   * Whether a JavaScript runtime is available: an installed host callback,
   * the compile-time `js-browser` browser-runtime feature, or the optional
   * `js-qjs` engine.
   */
  has_js_provider(): boolean;
  /**
   * Installs the host JavaScript realm.  `callback(program, action,
   * fieldName)` must evaluate `program` and return its completion value.
   * The program is self-contained: Torcular generated the AcroForm
   * environment, so the host decides only *where* JavaScript runs, not
   * what PDF semantics mean.  Do not call `eval` in the page realm for
   * untrusted documents; use an isolated realm with resource limits.
   * A wasm build with the `js-browser` feature uses indirect eval of the
   * browser realm when no callback is installed; `clear_js_provider`
   * restores that compile-time default.
   */
  set_js_provider(callback: (program: string, action: string, fieldName: string) => unknown): void;
  clear_js_provider(): void;
  /**
   * Registers explicit host bytes for an Acrobat host-file path (for
   * example `buttonImportIcon("/icons/logo.png", 1)`). No filesystem access
   * occurs; scripts resolve only registered paths. Optional `format` is a
   * `png`/`jpeg` or MIME hint; omitted formats are sniffed on save.
   */
  registerJsFile(path: string, data: Uint8Array, format?: string): void;
  /** Clears all paths registered with `registerJsFile`. */
  clearJsFiles(): void;
  /**
   * Registers embedder-supplied fonts, replacing any previous set.  Host
   * faces take precedence over bundled faces with the same family name.
   * A wasm build has no system fonts, so a browser should feed its
   * CJK-capable faces here; an empty array restores the bundled-only set.
   * All page caches are dropped and every page version is bumped.
   */
  set_host_fonts(fonts: HostFont[]): void;
}

// ---------------------------------------------------------------------------
// PostScript VM host
// ---------------------------------------------------------------------------

export class TorcularPsVm {
    free(): void;
    [Symbol.dispose](): void;
    /**
     * Encodes a self-contained `PSVC` v21 checkpoint for the unit host.
     */
    checkpoint(): Uint8Array;
    clearBreakpoint(proc: number, pc: number): void;
    clearBreakpoints(): void;
    clearContextWatchpoint(name: string): void;
    clearContext(): void;
    clearFonts(): void;
    clearHostWatchpoint(name: string): void;
    clearHost(): void;
    clearImages(): void;
    clearWatchpoints(): void;
    currentSpan(): any;
    /** Registers or replaces a sandboxed virtual file in the VM file table. */
    defineFile(name: string, data: Uint8Array | number[], readable: boolean, writable: boolean): void;
    /** Registers glyph advances for a numeric font id.  `code_bytes` is an
     * optional fixed source-code width (1 for simple fonts, 2 for CID/two-
     * byte fonts); omitting it keeps the historical 1-byte behaviour.
     */
    defineFont(id: number, widths: Float32Array | number[], default_width: number, code_bytes?: number | null): void;
    /**
     * Registers a DCT/JPX/CCITT/JBIG2 payload or mask coverage for a numeric
     * image id.
     */
    defineImageFiltered(id: number, width: number, height: number, components: number, filter: number, data: Uint8Array | number[]): void;
    /**
     * Registers an 8-bit `/ImageMask` coverage stencil for a numeric image id.
     */
    defineImageMask(id: number, width: number, height: number, data: Uint8Array | number[]): void;
    /**
     * Registers 8-bit packed image samples for a numeric image id.
     */
    defineImage(id: number, width: number, height: number, components: number, data: Uint8Array | number[]): void;
    /** Exports the complete VM file table as standalone `PSFT` v1 bytes. */
    exportFileTable(): Uint8Array;
    /** Returns the current bytes of a sandboxed virtual file. */
    fileContents(name: string): Uint8Array | undefined;
    fileExists(name: string): boolean;
    fileNames(): string[];
    /** Imports and validates a standalone `PSFT` v1 file table. */
    importFileTable(bytes: Uint8Array | number[]): void;
    /** Reads a byte range from a sandboxed virtual file without a handle. */
    readFileAt(name: string, offset: number, max_len: number): Uint8Array;
    /** Removes a virtual file, returning whether it existed. */
    removeFile(name: string): boolean;
    /** Writes bytes into a writable sandboxed virtual file at an offset. */
    writeFileAt(name: string, offset: number, data: Uint8Array | number[]): void;
    /**
     * Source-code shape and writing mode for a registered font:
     * `{id, codeBytes, vertical, textMap?}`.  `codeBytes` is 1 fixed
     * one-byte, 2 fixed two-byte big-endian, 3 Shift-JIS mixed one/two-byte
     * or 4 GBK mixed one/two-byte; `vertical` selects vertical writing;
     * `textMap` is an optional sparse source-code → text object from
     * ToUnicode/Encoding overrides.  Returns null when the font id is not
     * registered.
     */
    fontInfo(id: number): any;
    /**
     * Reads one glyph advance (text-space units at font size 1).
     */
    fontWidth(id: number, code: number): number | undefined;
    gcSaves(): void;
    hostCommandCount(): number;
    /**
     * Returns the registered image samples for `id`.
     */
    imageData(id: number): Uint8Array | undefined;
    /**
     * Image geometry and payload for `id`: `{width, height, components,
     * filter, filterName, imageMask, data, alphaMask}`.  Raw samples are
     * 8-bit packed by component; mask data is 8-bit coverage (0 transparent,
     * 255 paints with the current fill colour); DCT/JPX/CCITT/JBIG2 data is
     * the encoded payload.  `alphaMask` is null or `{kind: "coverage",
     * width, height, data, matte}` / `{kind: "ranges", bits, components,
     * ranges, matte}` for raw `/SMask`/`/Matte` and `/Mask` metadata beside
     * a codec payload.
     */
    imageInfo(id: number): any;
    lastError(): any;
    /**
     * Loads a fresh PS program; `mode` is 0 = PostScript, 1 = Type4.
     */
    loadSource(source: string, mode: number): void;
    constructor();
    /**
     * Numeric operand values (top to bottom), for debugger UIs.
     */
    operands(): Array<any>;
    /**
     * Encodes a self-contained `PSPC` v20 page content (program IR + context
     * + compact VM snapshot).  Unlike `pageSnapshot`, this can be restored
     * without separately retaining the program IR.
     */
    pageContent(): Uint8Array;
    /**
     * Encodes minimal `PSPC` v20 page content: page program IR + context
     * registers only (no VM stacks/dicts/save snapshot).  Use this when the
     * page PS is self-contained and starts from a fresh VM.
     */
    pageProgramContent(): Uint8Array;
    /**
     * Encodes a compact `PSPS` v18 page snapshot.  The program IR is kept by
     * this VM and replaced by its 32-byte digest in the payload, so a page
     * jump snapshot stays small regardless of program size.
     */
    pageSnapshot(): Uint8Array;
    /**
     * Serializable tiling-pattern cell for `id` used by the Canvas2D
     * renderer, or null when the pattern id is not registered.
     */
    patternInfo(id: number): any;
    /**
     * Reads one page/render context register by name.
     */
    readContext(name: string): number;
    readControl(name: string): number;
    readDebug(name: string): number;
    /**
     * Reads one numeric host/device register by name.
     */
    readHost(name: string): number;
    readOpcodeCount(opcode: number): number;
    resetDebug(): void;
    restoreCheckpoint(bytes: Uint8Array | number[]): void;
    /**
     * Restores a self-contained `PSPC` v20 page content, replacing the loaded
     * program and VM state.  Debug counters and breakpoints are reset.
     */
    restorePageContent(bytes: Uint8Array | number[]): void;
    /**
     * Restores a compact page snapshot against the loaded program (digest
     * checked).  Debug counters and breakpoints are reset.
     */
    restorePageSnapshot(bytes: Uint8Array | number[]): void;
    runLimited(limit: number): number;
    /**
     * Drains pending commands together with the register snapshot captured at
     * the instruction that emitted them.  This is the render bridge: a plain
     * `takeHostCommands` stream cannot describe fill/stroke colour or line
     * state because the VM keeps those in its register banks.
     *
     * Each command is `{opcode, name, args, state}` where `state` is the
     * per-instruction snapshot (CTM, colour, line, dash, text, page).  Runs at
     * most `limit` instructions (`0` = until completion/boundary/breakpoint)
     * and returns `{outcome, steps, commands}`; `outcome` is 0 completed,
     * 1 page boundary, 2 breakpoint, 3 step limit.
     */
    runRenderCommands(limit: number): any;
    /**
     * 0 = Completed, 1 = PageBoundary, 2 = Breakpoint.
     */
    run(): number;
    samples(): Array<any>;
    saveFrameCount(): number;
    setBreakpoint(proc: number, pc: number): void;
    /**
     * Stops after an instruction changes one context register.
     */
    setContextWatchpoint(name: string): void;
    /**
     * Stops after an instruction changes one host/device register.
     */
    setHostWatchpoint(name: string): void;
    /**
     * Boxed shading geometry and stops for `id` used by the Canvas2D
     * renderer, or null when the shading id is not registered.
     */
    shadingInfo(id: number): any;
    /**
     * Serializable soft-mask group for `id` used by the Canvas2D renderer,
     * or null when the mask id is not registered.
     */
    softMaskInfo(id: number): any;
    /**
     * Every instruction's source span as `{proc, pc, start, end, line,
     * column}`.  The debugger uses it to map a clicked source line to IR
     * locations; a line can cover several instructions.  Empty procedures are
     * included in the scan (their range is read from the encoded IR table).
     */
    sourceMap(): Array<any>;
    sourceSpan(proc: number, pc: number): any;
    /**
     * 0 = Executed, 1 = PageBoundary, 2 = Completed, 3 = watchpoint.
     */
    step(): number;
    /**
     * Drains pending numeric host commands: `[{opcode, name, args:[...]}]`.
     */
    takeHostCommands(): Array<any>;
    traceCount(): number;
    trace(): Array<any>;
    /**
     * Writes one page/render context register by name.
     */
    writeContext(name: string, value: number): void;
    writeControl(name: string, value: number): void;
    /**
     * Writes one numeric host/device register by name.
     */
    writeHost(name: string, value: number): void;
}

// Low-level math exports used by the in-module wasm JIT (wasm→wasm imports).
export function __torcular_ps_atan2(y: number, x: number): number;
export function __torcular_ps_cos(x: number): number;
export function __torcular_ps_exp(x: number): number;
export function __torcular_ps_ln(x: number): number;
export function __torcular_ps_log(x: number): number;
export function __torcular_ps_pow(a: number, b: number): number;
export function __torcular_ps_sin(x: number): number;

// ---------------------------------------------------------------------------
// Module-level helpers
// ---------------------------------------------------------------------------

/** Page count of raw bytes without keeping a document alive. */
export function page_count(bytes: Uint8Array): number;

/** Renders a whole page straight onto a canvas (single-shot convenience). */
export function render_page_to_canvas(
  bytes: Uint8Array,
  page: number,
  dpi: number,
  canvas: HTMLCanvasElement,
): void;

/** Verifies the signatures of raw PDF bytes under the default (no-trust) policy. */
export function verify_signatures(bytes: Uint8Array): SignatureInfo[];

/** Like `verify_signatures`, with a host pin list of signer SHA-256 fingerprints. */
export function verify_signatures_with_trust(
  bytes: Uint8Array,
  fingerprints: string[],
): SignatureInfo[];

/** Like `verify_signatures`, verifying the chain against a PEM root bundle. */
export function verify_signatures_with_trust_pem(bytes: Uint8Array, pem: string): SignatureInfo[];

export type InitInput = RequestInfo | URL | Response | BufferSource | WebAssembly.Module;
export type InitOutput = { memory: WebAssembly.Memory };

/** Synchronous initialisation with a pre-provided module/bytes. */
export function initSync(module?: InitInput | Promise<InitInput>): InitOutput;

/** Default async initialisation (fetches/instantiates the wasm). */
export default function init(
  module_or_path?:
    | { module_or_path: InitInput | Promise<InitInput> }
    | InitInput
    | Promise<InitInput>,
): Promise<InitOutput>;
