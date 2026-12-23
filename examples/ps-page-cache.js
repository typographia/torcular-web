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

// Dual-VM page-jump scheduler.  The viewer owns one scheduler per document
// revision; `createVm` is normally `() => new TorcularPsVm()` from the wasm
// bundle.  Original and translated sides have independent VMs and cache keys;
// `invalidate()` advances an epoch so stale entries are never restored.
export function createPageJumpScheduler({
  provider,
  sourceKey,
  revision = 0,
  createVm,
  sides = ['original', 'translated'],
} = {}) {
  if (!provider || typeof provider.get !== 'function' || typeof provider.set !== 'function') {
    throw new TypeError('page scheduler needs a CacheProvider');
  }
  if (typeof createVm !== 'function') {
    throw new TypeError('page scheduler needs a createVm factory');
  }
  const sideNames = [...new Set(sides)];
  const states = new Map();
  let epoch = 0;
  let revisionValue = revision;

  const sideState = (side) => {
    const name = side || 'original';
    if (!sideNames.includes(name)) {
      sideNames.push(name);
    }
    let entry = states.get(name);
    if (!entry) {
      entry = { vm: createVm(), page: null };
      states.set(name, entry);
    }
    return entry;
  };

  const cacheKey = (side, page) =>
    pageContentCacheKey(`${sourceKey || 'unknown'}|r${revisionValue}|e${epoch}`, side, page);

  const load = async (page, side = 'original') => {
    const entry = sideState(side);
    const bytes = await getCachedPageContent(provider, cacheKey(side, page));
    if (!bytes) return null;
    entry.vm.restorePageContent(bytes);
    entry.page = page;
    return entry.vm;
  };

  const store = async (page, side = 'original', { full = false } = {}) => {
    const entry = sideState(side);
    const bytes = full ? entry.vm.pageContent() : entry.vm.pageProgramContent();
    await putCachedPageContent(provider, cacheKey(side, page), bytes);
    entry.page = page;
    return bytes;
  };

  // Compile a self-contained page PS program and store the minimal content
  // (page IR + context), which is the default page-jump entry.
  const compilePage = async (page, source, side = 'original', mode = 0) => {
    const entry = sideState(side);
    entry.vm.loadSource(source, mode);
    return store(page, side);
  };

  const vmFor = (side = 'original') => sideState(side).vm;

  return {
    loadPage: load,
    savePage: store,
    compilePage,
    vmFor,
    cacheKey,
    currentPage: (side = 'original') => sideState(side).page,
    invalidate(nextRevision = revisionValue) {
      revisionValue = nextRevision;
      epoch += 1;
      states.clear();
    },
    epoch: () => epoch,
    revision: () => revisionValue,
    sides: () => [...sideNames],
  };
}
