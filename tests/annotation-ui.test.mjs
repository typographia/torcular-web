import assert from 'node:assert/strict';
import test from 'node:test';

import {
  annotationCapabilities,
  annotationHasId,
  annotationRectText,
  annotationSummary,
  buildAnnotationCreateRequest,
  buildAnnotationDeleteRequest,
  buildAnnotationEditRequest,
  displayPointToUser,
  displayRectToUser,
  displayToUserMatrixFromGeometry,
  formatRectText,
  hexToRgb,
  parseInkStrokes,
  parseRectText,
  rgbToHex,
  stampNameFromText,
  userBounds,
  visibleAnnotations,
} from '../examples/annotation-ui.js';

const IDENTITY_FLIP = [1, 0, 0, -1, 0, 792];
const GEOMETRY = { view: [0, 0, 612, 792], rotate: 0 };

test('display geometry matrices invert viewer display space for every rotation', () => {
  assert.deepEqual(displayToUserMatrixFromGeometry(GEOMETRY), IDENTITY_FLIP);
  assert.deepEqual(displayToUserMatrixFromGeometry({ ...GEOMETRY, rotate: 90 }), [
    0, 1, 1, 0, 0, 0,
  ]);
  assert.deepEqual(displayToUserMatrixFromGeometry({ ...GEOMETRY, rotate: 180 }), [
    -1, 0, 0, 1, 612, 0,
  ]);
  assert.deepEqual(displayToUserMatrixFromGeometry({ ...GEOMETRY, rotate: 270 }), [
    0, -1, -1, 0, 792, 612,
  ]);
  assert.throws(() => displayToUserMatrixFromGeometry({ view: [0, 0, 1, 1], rotate: 45 }));
  assert.throws(() => displayToUserMatrixFromGeometry(null));
});

test('display rects and points convert to normalized user space', () => {
  const rect = [10, 20, 30, 40];
  assert.deepEqual(displayRectToUser(IDENTITY_FLIP, rect), [10, 732, 40, 772]);
  assert.deepEqual(
    displayRectToUser(displayToUserMatrixFromGeometry({ ...GEOMETRY, rotate: 90 }), rect),
    [20, 10, 60, 40],
  );
  assert.deepEqual(
    displayRectToUser(displayToUserMatrixFromGeometry({ ...GEOMETRY, rotate: 180 }), rect),
    [572, 20, 602, 60],
  );
  assert.deepEqual(
    displayRectToUser(displayToUserMatrixFromGeometry({ ...GEOMETRY, rotate: 270 }), rect),
    [732, 572, 772, 602],
  );
  assert.deepEqual(displayPointToUser(IDENTITY_FLIP, [10, 20]), [10, 772]);
  assert.deepEqual(displayRectToUser(IDENTITY_FLIP, { left: 10, top: 20, width: 30, height: 40 }), [
    10, 732, 40, 772,
  ]);
  assert.throws(() => displayRectToUser(IDENTITY_FLIP, [10, 20, 0, 40]));
  assert.equal(formatRectText({ left: 10.123, top: 20, width: 30.456, height: 40 }), '10.12,20,30.46,40');
  assert.deepEqual(parseRectText('10, 20 30,40'), [10, 20, 30, 40]);
  assert.throws(() => parseRectText('1,2,3'));
});

test('colour, stroke, bounds and stamp-name helpers validate input', () => {
  assert.deepEqual(hexToRgb('#ff8000').map((value) => Math.round(value * 255)), [255, 128, 0]);
  assert.equal(rgbToHex([1, 0.5, 0]), '#ff8000');
  assert.throws(() => hexToRgb('red'));
  assert.throws(() => rgbToHex([1, 2, 0]));
  assert.deepEqual(parseInkStrokes('10,20 30,40; 1,2 3,4'), [
    [
      [10, 20],
      [30, 40],
    ],
    [
      [1, 2],
      [3, 4],
    ],
  ]);
  assert.throws(() => parseInkStrokes('10,20'));
  assert.throws(() => parseInkStrokes('10 20, 30,40'));
  assert.deepEqual(userBounds([[10, 20], [40, 20]], 1), [10, 19, 40, 21]);
  assert.equal(stampNameFromText('APPROVED for review'), 'Approved');
  assert.equal(stampNameFromText('  '), 'Draft');
});

test('create requests map viewer controls to annotate-spec and freetext messages', () => {
  const highlight = buildAnnotationCreateRequest({
    type: 'highlight',
    page: 1,
    matrix: IDENTITY_FLIP,
    rect: [10, 20, 30, 40],
    color: [1, 0, 0],
    opacity: 0.4,
    width: 2,
    contents: 'note',
    incremental: true,
  });
  assert.equal(highlight.type, 'annotate-spec');
  assert.equal(highlight.incremental, true);
  assert.deepEqual(highlight.spec.annotations[0], {
    type: 'highlight',
    page: 1,
    rects: [[10, 732, 40, 772]],
    color: [1, 0, 0],
    opacity: 0.4,
    width: 2,
    contents: 'note',
  });

  const ink = buildAnnotationCreateRequest({
    type: 'ink',
    page: 2,
    matrix: IDENTITY_FLIP,
    strokes: [
      [
        [10, 20],
        [40, 20],
      ],
    ],
    color: [0, 0, 1],
    opacity: 0.5,
    width: 2,
  });
  const inkEntry = ink.spec.annotations[0];
  assert.equal(inkEntry.type, 'ink');
  assert.equal(inkEntry.page, 2);
  assert.deepEqual(inkEntry.rect, [10, 771, 40, 773]);
  assert.deepEqual(inkEntry.strokes, [
    [
      [10, 772],
      [40, 772],
    ],
  ]);
  assert.equal(inkEntry.opacity, 0.5);

  const caret = buildAnnotationCreateRequest({
    type: 'caret',
    page: 1,
    matrix: IDENTITY_FLIP,
    rect: [10, 20, 12, 24],
    color: [0, 0, 0],
    opacity: 1,
    contents: 'caret note',
  });
  assert.deepEqual(caret.spec.annotations[0], {
    type: 'caret',
    page: 1,
    rect: [10, 748, 22, 772],
    color: [0, 0, 0],
    opacity: 1,
    contents: 'caret note',
  });

  const stamp = buildAnnotationCreateRequest({
    type: 'textstamp',
    page: 1,
    matrix: IDENTITY_FLIP,
    rect: [100, 100, 160, 50],
    stampText: 'APPROVED',
    color: [0.8, 0.1, 0.1],
    opacity: 1,
    width: 2,
  });
  const stampEntry = stamp.spec.annotations[0];
  assert.equal(stampEntry.type, 'textstamp');
  assert.equal(stampEntry.name, 'Approved');
  assert.equal(stampEntry.text, 'APPROVED');
  assert.deepEqual(stampEntry.rect, [100, 642, 260, 692]);

  const underline = buildAnnotationCreateRequest({
    type: 'underline',
    page: 1,
    matrix: IDENTITY_FLIP,
    rect: [10, 20, 30, 40],
    color: [0, 0, 0],
    opacity: 1,
    width: 1,
  });
  assert.deepEqual(underline.spec.annotations[0].rect, [10, 732, 40, 772]);
  assert.deepEqual(underline.spec.annotations[0].rects, [[10, 732, 40, 772]]);

  const square = buildAnnotationCreateRequest({
    type: 'square',
    page: 1,
    matrix: IDENTITY_FLIP,
    rect: [10, 20, 30, 40],
    color: [0, 1, 0],
    opacity: 0.5,
    width: 3,
  });
  assert.deepEqual(square.spec.annotations[0].rect, [10, 732, 40, 772]);

  const free = buildAnnotationCreateRequest({
    type: 'freetext',
    page: 1,
    rect: [72, 80, 200, 40],
    text: 'hello',
    fontSize: 14,
    color: [0, 0, 1],
    opacity: 0.4,
  });
  assert.deepEqual(free, {
    type: 'freetext',
    page: 1,
    rect: [72, 80, 200, 40],
    text: 'hello',
    fontSize: 14,
    color: [0, 0, 1],
    incremental: false,
  });
});

test('create request validation rejects bad geometry and inputs', () => {
  const base = {
    page: 1,
    matrix: IDENTITY_FLIP,
    rect: [10, 20, 30, 40],
    color: [1, 0, 0],
    opacity: 0.4,
    width: 2,
  };
  assert.throws(
    () => buildAnnotationCreateRequest({ ...base, type: 'freetext', text: '  ' }),
    /FreeText needs text/,
  );
  assert.throws(
    () => buildAnnotationCreateRequest({ ...base, type: 'ink', strokes: [[[1, 2]]] }),
    /at least two points/,
  );
  assert.throws(
    () => buildAnnotationCreateRequest({ ...base, type: 'highlight', rect: [10, 20, 0, 40] }),
    /positive/,
  );
  assert.throws(() => buildAnnotationCreateRequest({ ...base, type: 'highlight', matrix: null }), /matrix/);
  assert.throws(() => buildAnnotationCreateRequest({ ...base, type: 'highlight', color: [2, 0, 0] }), /too large/);
  assert.throws(
    () => buildAnnotationCreateRequest({ ...base, type: 'textstamp', stampText: 'café' }),
    /ASCII/,
  );
  assert.throws(() => buildAnnotationCreateRequest({ ...base, type: 'unknown' }), /unknown annotation type/);
  assert.throws(() => buildAnnotationCreateRequest({ ...base, type: 'highlight', page: 0 }), /too small/);
});

test('edit and delete requests validate annotation ids and changes', () => {
  const annotation = { id: [12, 0], page: 2, subtype: 'Highlight' };
  const edit = buildAnnotationEditRequest({
    annotation,
    changes: {
      contents: 'updated',
      color: [0, 1, 0],
      opacity: 0.6,
      width: 3,
      rect: [1, 2, 30, 40],
      fontSize: 14,
      regenerateAppearance: true,
    },
    incremental: true,
  });
  assert.deepEqual(edit, {
    type: 'edit-annotation',
    annotationId: [12, 0],
    page: 2,
    edits: {
      contents: 'updated',
      color: [0, 1, 0],
      opacity: 0.6,
      width: 3,
      rect: [1, 2, 30, 40],
      fontSize: 14,
      regenerateAppearance: true,
    },
    incremental: true,
  });
  assert.throws(() => buildAnnotationEditRequest({ annotation, changes: {} }), /no annotation changes/);
  assert.throws(
    () => buildAnnotationEditRequest({ annotation: { id: [1], page: 1 }, changes: { contents: 'x' } }),
    /\[object, generation\]/,
  );
  assert.throws(
    () => buildAnnotationEditRequest({ annotation, changes: { opacity: 2 } }),
    /too large/,
  );
  assert.throws(
    () => buildAnnotationEditRequest({ annotation, changes: { rect: [1, 2, 0, 4] } }),
    /positive/,
  );
  assert.deepEqual(buildAnnotationDeleteRequest([12, 3], true), {
    type: 'annotate-spec',
    spec: { deletes: [[12, 3]] },
    incremental: true,
  });
  assert.throws(() => buildAnnotationDeleteRequest([12]), /\[object, generation\]/);
});

test('edit requests carry strokes, FreeText colours/alignment and validate ids', () => {
  const annotation = { id: [12, 0], page: 1, subtype: 'Ink' };
  const edit = buildAnnotationEditRequest({
    annotation,
    changes: {
      strokes: [
        [
          [10, 20],
          [30, 40],
        ],
      ],
      background: [1, 1, 0],
      borderColor: [1, 0, 0],
      align: 1,
      style: 'D',
    },
  });
  assert.deepEqual(edit.edits, {
    strokes: [
      [
        [10, 20],
        [30, 40],
      ],
    ],
    background: [1, 1, 0],
    borderColor: [1, 0, 0],
    align: 1,
    style: 'D',
  });
  assert.throws(
    () => buildAnnotationEditRequest({ annotation, changes: { strokes: [[[1, 2]]] } }),
    /two points/,
  );
  assert.throws(
    () => buildAnnotationEditRequest({ annotation, changes: { align: 3 } }),
    /too large/,
  );
  assert.throws(
    () => buildAnnotationEditRequest({ annotation, changes: { background: [2, 0, 0] } }),
    /too large/,
  );
  assert.equal(annotationHasId({ id: [12, 0] }), true);
  assert.equal(annotationHasId({ id: [12] }), false);
  assert.equal(annotationHasId({ id: [12.5, 0] }), false);
  assert.equal(annotationHasId({}), false);
});

test('capabilities, visibility and summaries drive the sidebar editor', () => {
  const text = annotationCapabilities('FreeText');
  assert.equal(text.edit, true);
  assert.equal(text.contents, true);
  assert.equal(text.fontSize, true);
  assert.equal(text.color, true);
  assert.equal(text.opacity, true);
  assert.equal(text.width, true);
  assert.equal(text.background, true);
  assert.equal(text.borderColor, true);
  assert.equal(text.borderStyle, true);
  assert.equal(text.align, true);
  const ink = annotationCapabilities('Ink');
  assert.equal(ink.rect, true);
  assert.equal(ink.strokes, true);
  assert.equal(ink.color, true);
  assert.equal(ink.opacity, true);
  assert.equal(ink.width, true);
  for (const subtype of ['Stamp', 'Caret']) {
    const caps = annotationCapabilities(subtype);
    assert.equal(caps.color, true, subtype);
    assert.equal(caps.opacity, true, subtype);
    assert.equal(caps.width, true, subtype);
    assert.equal(caps.rect, true, subtype);
    assert.equal(caps.contents, true, subtype);
  }
  assert.equal(annotationCapabilities('Link').edit, false);
  assert.equal(annotationCapabilities('Widget').delete, false);

  const visible = visibleAnnotations([
    { page: 1, subtype: 'Highlight', contents: 'note' },
    { page: 1, subtype: 'Link' },
    { page: 1, subtype: 'Widget' },
    { page: 1, subtype: 'Popup' },
    { page: 2, subtype: 'Caret' },
  ]);
  assert.deepEqual(visible.map((annotation) => annotation.subtype), ['Highlight', 'Caret']);
  assert.equal(annotationSummary({ subtype: 'Highlight', contents: 'line one\nline two' }), 'Highlight — line one line two');
  const long = 'x'.repeat(80);
  assert.ok(annotationSummary({ subtype: 'FreeText', contents: long }).endsWith('...'));
  assert.equal(annotationRectText({ rect: { left: 1, top: 2, width: 3, height: 4 } }), '1,2,3,4');
});
