// JS-side PDF byte readers.
//
// The engine does not fetch anything: `PdfLoader` in wasm is a sink that
// accepts sequential chunks (`append`) or out-of-order ranges (`append_at`).
// This module reads a browser `File` or an HTTP resource and feeds that sink.
// That is the *whole-file* interface: it parses once in `finish()`, with a
// progress bar and abort support.
//
// The bottom of this file has the true random-access interface: synchronous
// range reads from a `File` (`PdfFileRangeReader`) or over HTTP
// (`PdfUrlRangeReader`).  Pass one to `TorcularDocument.openRanged()` and the
// engine fetches only the header, cross-reference tail, page tree and the
// objects a page needs.

import { PdfLoader } from './pkg/torcular_web.js';

const DEFAULT_CHUNK = 1 << 20; // 1 MiB
const DEFAULT_CONCURRENCY = 4;

function checkAbort(signal) {
  if (signal?.aborted) {
    throw signal.reason ?? new DOMException('aborted', 'AbortError');
  }
}

function parseContentRange(value) {
  // `bytes 0-1023/4096` -> { start: 0, end: 1023, total: 4096 }
  const match = /^bytes\s+(\d+)-(\d+)\/(\d+|\*)$/.exec(value ?? '');
  if (!match) return null;
  return {
    start: Number(match[1]),
    end: Number(match[2]),
    total: match[3] === '*' ? null : Number(match[3]),
  };
}

/**
 * Streams bytes into a wasm `PdfLoader`.
 *
 *   const loader = new PdfStreamLoader();
 *   await loader.readFile(file, { onProgress: (loaded, total) => ... });
 *   const doc = loader.finish();            // or finishForEditing()
 */
export class PdfStreamLoader {
  constructor({ chunkSize = DEFAULT_CHUNK, concurrency = DEFAULT_CONCURRENCY } = {}) {
    this.sink = new PdfLoader();
    this.chunkSize = chunkSize;
    this.concurrency = Math.max(1, concurrency);
  }

  /** Signature report for the bytes assembled so far. */
  verifySignatures() {
    return this.sink.verify_signatures();
  }

  verifySignaturesWithTrust(fingerprints) {
    return this.sink.verify_signatures_with_trust(fingerprints);
  }

  verifySignaturesWithTrustPem(pem) {
    return this.sink.verify_signatures_with_trust_pem(pem);
  }

  /** Reads a `File`/`Blob` sequentially. */
  async readFile(file, { onProgress, signal } = {}) {
    this.sink.set_length(file.size);
    let offset = 0;
    while (offset < file.size) {
      checkAbort(signal);
      const end = Math.min(offset + this.chunkSize, file.size);
      const buffer = await file.slice(offset, end).arrayBuffer();
      checkAbort(signal);
      this.sink.append_at(offset, new Uint8Array(buffer));
      offset = end;
      onProgress?.(offset, file.size);
    }
    return this.sink;
  }

  /**
   * Reads a URL.  Uses `Range` requests when the server answers 206; a
   * server that ignores `Range` (200 with the whole body) is handled by
   * taking that body once.  Without a usable Content-Length the response
   * stream is consumed chunk by chunk.
   */
  async readUrl(url, { headers = {}, onProgress, signal, fetchImpl = fetch } = {}) {
    checkAbort(signal);
    let total = 0;
    try {
      const head = await fetchImpl(url, { method: 'HEAD', headers, signal });
      if (head.ok) {
        total = Number(head.headers.get('content-length')) || 0;
      }
    } catch (error) {
      if (signal?.aborted) throw error;
      // HEAD may be blocked; fall through to GET/Range.
    }

    if (total > 0) {
      this.sink.set_length(total);
      const ranges = [];
      for (let offset = 0; offset < total; offset += this.chunkSize) {
        ranges.push({ start: offset, end: Math.min(offset + this.chunkSize, total) - 1 });
      }
      let next = 0;
      let done = 0;
      const worker = async () => {
        while (next < ranges.length) {
          checkAbort(signal);
          const range = ranges[next++];
          const response = await fetchImpl(url, {
            headers: { ...headers, Range: `bytes=${range.start}-${range.end}` },
            signal,
          });
          if (response.status === 206) {
            const contentRange = parseContentRange(response.headers.get('content-range'));
            if (contentRange && contentRange.start !== range.start) {
              throw new Error(
                `server returned bytes from ${contentRange.start}, expected ${range.start}`,
              );
            }
            const body = new Uint8Array(await response.arrayBuffer());
            this.sink.append_at(range.start, body);
            done += body.length;
          } else if (response.ok) {
            // Range ignored: the response is the whole file.  Keep it once
            // and stop issuing further requests.
            const body = new Uint8Array(await response.arrayBuffer());
            if (body.length !== total) {
              throw new Error(`server sent ${body.length} bytes, expected ${total}`);
            }
            this.sink.append_at(0, body);
            done = total;
            next = ranges.length;
            onProgress?.(done, total);
            return;
          } else {
            throw new Error(`HTTP ${response.status} for range ${range.start}-${range.end}`);
          }
          onProgress?.(done, total);
        }
      };
      await Promise.all(
        Array.from({ length: Math.min(this.concurrency, ranges.length) }, () => worker()),
      );
      return this.sink;
    }

    // No Content-Length: stream the body (still JS-driven).
    const response = await fetchImpl(url, { headers, signal });
    if (!response.ok) {
      throw new Error(`HTTP ${response.status} ${response.statusText}`);
    }
    if (response.body) {
      const reader = response.body.getReader();
      let offset = 0;
      while (true) {
        checkAbort(signal);
        const { done, value } = await reader.read();
        if (done) break;
        this.sink.append_at(offset, value);
        offset += value.length;
        onProgress?.(offset, 0);
      }
      this.sink.set_length(offset);
      return this.sink;
    }
    const body = new Uint8Array(await response.arrayBuffer());
    this.sink.append_at(0, body);
    this.sink.set_length(body.length);
    onProgress?.(body.length, body.length);
    return this.sink;
  }

  /** Parses the assembled bytes.  `password` may be empty/undefined.
   *  `lazy` keeps only the shell parsed and resolves page objects on demand;
   *  `editing`/`password` require the eager path. */
  finish({ password, editing = false, lazy = false } = {}) {
    if (lazy && !editing && !password) {
      return this.sink.finish_lazy();
    }
    if (editing) {
      return password
        ? this.sink.finish_for_editing_with_password(password)
        : this.sink.finish_for_editing();
    }
    return password ? this.sink.finish_with_password(password) : this.sink.finish();
  }
}

/** Synchronous random-access reads from a `File`/`Blob` in a worker.
 *
 *   const reader = new PdfFileRangeReader(file);
 *   const doc = TorcularDocument.openRanged(reader.length, (o, n) => reader.read(o, n));
 *
 * Sync reads are only available in workers (`FileReaderSync`), which is where
 * the viewer runs.  Unlike the streaming loader above, the file is never
 * uploaded to wasm in one piece: the engine asks for the xref and for the
 * objects a page actually needs.
 */
export class PdfFileRangeReader {
  constructor(file) {
    this.file = file;
    this.length = file.size;
    this.reader = new FileReaderSync();
  }

  read(offset, length) {
    if (offset < 0 || length < 0 || offset + length > this.length) {
      throw new RangeError(`read ${offset}+${length} outside 0..${this.length}`);
    }
    return new Uint8Array(
      this.reader.readAsArrayBuffer(this.file.slice(offset, offset + length)),
    );
  }
}

/** Synchronous HTTP range reads (a worker's sync XMLHttpRequest).
 *
 *   const reader = await PdfUrlRangeReader.create(url);
 *   const doc = TorcularDocument.openRanged(reader.length, reader.read);
 *
 * A server that ignores `Range` is handled by caching its one 200 response and
 * slicing locally; that loses the network benefit but keeps behaviour correct.
 */
export class PdfUrlRangeReader {
  constructor(url, { length, headers = {}, whole = null }) {
    this.url = url;
    this.length = length;
    this.headers = headers;
    this.whole = whole;
    this.read = this.read.bind(this);
  }

  static async create(url, { headers = {}, fetchImpl = fetch } = {}) {
    const head = await fetchImpl(url, { method: 'HEAD', headers });
    if (head.ok) {
      const length = Number(head.headers.get('content-length')) || 0;
      if (length > 0) return new PdfUrlRangeReader(url, { length, headers });
    }
    const probe = await fetchImpl(url, {
      headers: { ...headers, Range: 'bytes=0-0' },
    });
    if (!probe.ok) throw new Error(`HTTP ${probe.status} probing ${url}`);
    const total = parseContentRange(probe.headers.get('content-range'))?.total;
    if (total) return new PdfUrlRangeReader(url, { length: total, headers });
    if (probe.status === 200) {
      const body = new Uint8Array(await probe.arrayBuffer());
      return new PdfUrlRangeReader(url, {
        length: body.length,
        headers,
        whole: body,
      });
    }
    throw new Error('server did not report a Content-Length');
  }

  read(offset, length) {
    if (offset < 0 || length < 0 || offset + length > this.length) {
      throw new RangeError(`read ${offset}+${length} outside 0..${this.length}`);
    }
    if (this.whole) {
      return this.whole.subarray(offset, offset + length);
    }
    const request = new XMLHttpRequest();
    request.open('GET', this.url, false);
    for (const [key, value] of Object.entries(this.headers)) {
      request.setRequestHeader(key, value);
    }
    request.setRequestHeader('Range', `bytes=${offset}-${offset + length - 1}`);
    request.responseType = 'arraybuffer';
    request.send();
    if (request.status === 206) {
      return new Uint8Array(request.response);
    }
    if (request.status === 200) {
      this.whole = new Uint8Array(request.response);
      if (this.whole.length !== this.length) {
        throw new Error(
          `server sent ${this.whole.length} bytes, expected ${this.length} (Range ignored)`,
        );
      }
      return this.whole.subarray(offset, offset + length);
    }
    throw new Error(`HTTP ${request.status} reading bytes ${offset}-${offset + length - 1}`);
  }
}
