// Generic JS-side key/value cache provider for viewer resources.
//
// The viewer does not talk to IndexedDB directly.  It asks a host-provided
// provider for a flat key/value store; prefixes are a caller convention (for
// example "thumbnails|"), not a column or object-store namespace.  The default
// implementation uses IndexedDB, while an embedder can substitute CacheStorage,
// OPFS, a remote cache or an in-memory store without changing the viewer or the
// wasm engine.
//
// Interface (all methods return promises):
//
//   get(key) -> value | null
//   getMany(keys) -> (value | null)[]   // one transaction where supported
//   set(key, value) -> boolean
//   delete(key) -> boolean
//   clear(prefix = '') -> boolean
//   stats(prefix = '') -> { available, entries, bytes }
//
// Values must be structured-cloneable.  The thumbnail cache uses keys prefixed
// with "thumbnails|" and `{ width, height, data: Uint8Array }` values.

function estimatedBytes(value) {
  if (value == null) return 0;
  if (value.data?.byteLength) return value.data.byteLength;
  if (value.byteLength) return value.byteLength;
  if (typeof value.size === 'number') return value.size;
  if (typeof value === 'string') return value.length * 2;
  return 0;
}

function unavailable(keys = []) {
  return keys.map(() => null);
}

export class IndexedDbCacheProvider {
  constructor({ name = 'torcular-viewer-kv', version = 1, store = 'kv' } = {}) {
    this.name = name;
    this.version = version;
    this.store = store;
    this.dbPromise = null;
  }

  open() {
    if (this.dbPromise) return this.dbPromise;
    this.dbPromise = new Promise((resolve) => {
      if (typeof indexedDB === 'undefined') {
        resolve(null);
        return;
      }
      let request;
      try {
        request = indexedDB.open(this.name, this.version);
      } catch {
        resolve(null);
        return;
      }
      request.onupgradeneeded = () => {
        const db = request.result;
        if (!db.objectStoreNames.contains(this.store)) {
          db.createObjectStore(this.store);
        }
      };
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => resolve(null);
      request.onblocked = () => resolve(null);
    });
    return this.dbPromise;
  }

  async get(key) {
    const values = await this.getMany([key]);
    return values[0] ?? null;
  }

  async getMany(keys) {
    const db = await this.open();
    if (!db || keys.length === 0) return unavailable(keys);
    return new Promise((resolve) => {
      let result = keys.map(() => null);
      let remaining = keys.length;
      try {
        const transaction = db.transaction(this.store, 'readonly');
        const store = transaction.objectStore(this.store);
        keys.forEach((key, index) => {
          const request = store.get(key);
          request.onsuccess = () => {
            result[index] = request.result ?? null;
            remaining -= 1;
            if (remaining === 0) resolve(result);
          };
          request.onerror = () => {
            remaining -= 1;
            if (remaining === 0) resolve(result);
          };
        });
        transaction.onerror = () => resolve(result);
      } catch {
        resolve(result);
      }
    });
  }

  async set(key, value) {
    const db = await this.open();
    if (!db) return false;
    return new Promise((resolve) => {
      try {
        const transaction = db.transaction(this.store, 'readwrite');
        transaction.objectStore(this.store).put(value, key);
        transaction.oncomplete = () => resolve(true);
        transaction.onerror = () => resolve(false);
        transaction.onabort = () => resolve(false);
      } catch {
        resolve(false);
      }
    });
  }

  async delete(key) {
    const db = await this.open();
    if (!db) return false;
    return new Promise((resolve) => {
      try {
        const transaction = db.transaction(this.store, 'readwrite');
        transaction.objectStore(this.store).delete(key);
        transaction.oncomplete = () => resolve(true);
        transaction.onerror = () => resolve(false);
        transaction.onabort = () => resolve(false);
      } catch {
        resolve(false);
      }
    });
  }

  async clear(prefix = '') {
    const db = await this.open();
    if (!db) return false;
    return new Promise((resolve) => {
      try {
        const transaction = db.transaction(this.store, 'readwrite');
        const store = transaction.objectStore(this.store);
        if (!prefix) {
          store.clear();
        } else {
          const request = store.openCursor();
          request.onsuccess = () => {
            const cursor = request.result;
            if (!cursor) return;
            if (String(cursor.key).startsWith(prefix)) cursor.delete();
            cursor.continue();
          };
        }
        transaction.oncomplete = () => resolve(true);
        transaction.onerror = () => resolve(false);
        transaction.onabort = () => resolve(false);
      } catch {
        resolve(false);
      }
    });
  }

  async stats(prefix = '') {
    const db = await this.open();
    if (!db) return { available: false, entries: 0, bytes: 0 };
    return new Promise((resolve) => {
      try {
        const transaction = db.transaction(this.store, 'readonly');
        const request = transaction.objectStore(this.store).openCursor();
        let entries = 0;
        let bytes = 0;
        request.onsuccess = () => {
          const cursor = request.result;
          if (cursor) {
            if (!prefix || String(cursor.key).startsWith(prefix)) {
              entries += 1;
              bytes += estimatedBytes(cursor.value);
            }
            cursor.continue();
            return;
          }
          resolve({ available: true, entries, bytes });
        };
        request.onerror = () => resolve({ available: false, entries: 0, bytes: 0 });
      } catch {
        resolve({ available: false, entries: 0, bytes: 0 });
      }
    });
  }

  async close() {
    const db = await this.open();
    db?.close?.();
    this.dbPromise = null;
  }
}

export class MemoryCacheProvider {
  constructor() {
    this.values = new Map();
  }

  async get(key) {
    return this.values.get(key) ?? null;
  }

  async getMany(keys) {
    return keys.map((key) => this.values.get(key) ?? null);
  }

  async set(key, value) {
    this.values.set(key, value);
    return true;
  }

  async delete(key) {
    return this.values.delete(key);
  }

  async clear(prefix = '') {
    for (const key of [...this.values.keys()]) {
      if (!prefix || key.startsWith(prefix)) this.values.delete(key);
    }
    return true;
  }

  async stats(prefix = '') {
    let entries = 0;
    let bytes = 0;
    for (const [key, value] of this.values) {
      if (prefix && !key.startsWith(prefix)) continue;
      entries += 1;
      bytes += estimatedBytes(value);
    }
    return { available: true, entries, bytes };
  }

  async close() {
    this.values.clear();
  }
}

export function createCacheProvider(options = {}) {
  if (typeof indexedDB !== 'undefined') {
    return new IndexedDbCacheProvider(options);
  }
  return new MemoryCacheProvider();
}
