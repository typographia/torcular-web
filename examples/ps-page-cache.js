// Page content/snapshot cache helpers over the viewer's unified CacheProvider.
//
// The viewer already owns a flat async K/V cache (`state.cacheProvider`,
// exposed as `viewer.cache`) used by thumbnails.  Page content (`PSPC`) and
// compact page snapshots (`PSPS`) are just two more caller-owned prefixes on
// that same provider; no separate wasm cache is needed.

export const PAGE_CONTENT_PREFIX = 'ps-content|';
export const PAGE_SNAPSHOT_PREFIX = 'ps-snapshot|';

function key(prefix, sourceKey, side, page) {
  return `${prefix}${sourceKey || 'unknown'}|${side || 'original'}|${page}`;
}

export function pageContentCacheKey(sourceKey, side, page) {
  return key(PAGE_CONTENT_PREFIX, sourceKey, side, page);
}

export function pageSnapshotCacheKey(sourceKey, side, page) {
  return key(PAGE_SNAPSHOT_PREFIX, sourceKey, side, page);
}

function asBytes(value) {
  if (!value) return null;
  if (value instanceof Uint8Array) return value;
  if (value instanceof ArrayBuffer) return new Uint8Array(value);
  if (value.bytes instanceof Uint8Array) return value.bytes;
  if (value.data instanceof Uint8Array) return value.data;
  return null;
}

async function getBytes(provider, cacheKey) {
  try {
    return asBytes(await provider.get(cacheKey));
  } catch {
    return null;
  }
}

async function putBytes(provider, cacheKey, bytes) {
  try {
    return await provider.set(cacheKey, new Uint8Array(bytes));
  } catch {
    return false;
  }
}

export function getCachedPageContent(provider, cacheKey) {
  return getBytes(provider, cacheKey);
}

export function putCachedPageContent(provider, cacheKey, bytes) {
  return putBytes(provider, cacheKey, bytes);
}

export function getCachedPageSnapshot(provider, cacheKey) {
  return getBytes(provider, cacheKey);
}

export function putCachedPageSnapshot(provider, cacheKey, bytes) {
  return putBytes(provider, cacheKey, bytes);
}
