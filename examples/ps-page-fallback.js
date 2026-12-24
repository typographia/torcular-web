// Per-page PS -> worker fallback policy.
//
// A page that cannot be fetched as PSPC (unsupported PDF resource/operator) or
// cannot be restored/rendered must not stay blank or be retried on every
// prefetch/jump.  This tracker remembers failed pages for the current document
// revision, records the last error, and lets the viewer route that page to the
// existing worker raster path.  Clearing it is the caller's document-close job.

function pageKey(page) {
  return Number(page);
}

export function createPsPageFallback({
  deletePageContent = null,
  now = () =>
    typeof performance !== 'undefined' && typeof performance.now === 'function'
      ? performance.now()
      : Date.now(),
} = {}) {
  const pages = new Map();
  const counters = { pagesFallback: 0, retriesBlocked: 0 };
  let last = null;

  const markFailure = (page, error, phase = 'ps') => {
    const key = pageKey(page);
    const existing = pages.get(key);
    if (existing) {
      counters.retriesBlocked += 1;
      return null;
    }
    const entry = {
      page: key,
      error: String(error?.message ?? error ?? 'PS page failed'),
      phase: String(phase || 'ps'),
      at: now(),
    };
    pages.set(key, entry);
    last = entry;
    counters.pagesFallback += 1;
    if (typeof deletePageContent === 'function') {
      try {
        Promise.resolve(deletePageContent(key, entry)).catch(() => {});
      } catch {
        // cache invalidation is best-effort
      }
    }
    return entry;
  };

  return {
    shouldUsePs: (page) => !pages.has(pageKey(page)),
    has: (page) => pages.has(pageKey(page)),
    markFailure,
    lastErrorFor: (page) => pages.get(pageKey(page)) ?? null,
    metrics: () => ({
      pagesFallback: counters.pagesFallback,
      retriesBlocked: counters.retriesBlocked,
      lastPage: last?.page ?? null,
      lastError: last?.error ?? null,
      lastPhase: last?.phase ?? null,
      pages: [...pages.keys()],
    }),
    clear() {
      pages.clear();
      last = null;
      counters.pagesFallback = 0;
      counters.retriesBlocked = 0;
    },
  };
}

/// Runs one PS page and falls back to `renderWorker` on a fetch/render error.
/// A page already known bad skips PS entirely, so prefetch/jump traffic cannot
/// retry forever.  `renderWorker` receives the error/entry for the caller's
/// status and canvas handoff.
export async function runPageFallback({
  page,
  fallback,
  renderPs,
  renderWorker,
  phase = 'ps',
}) {
  if (fallback && !fallback.shouldUsePs(page)) {
    const prior = fallback.lastErrorFor(page);
    // Count the suppressed retry so metrics distinguish "known bad page"
    // traffic from a fresh failure.
    fallback.markFailure(page, prior?.error ?? 'known PS fallback', prior?.phase ?? phase);
    await renderWorker({ fallback: true, prior: true, error: prior?.error ?? null, entry: prior });
    return { fallback: true, first: false, prior: true, error: prior?.error ?? null, entry: prior };
  }
  try {
    const result = await renderPs();
    return { fallback: false, result };
  } catch (error) {
    const entry = fallback ? fallback.markFailure(page, error, phase) : null;
    await renderWorker({ fallback: true, first: Boolean(entry), error, entry });
    return { fallback: true, first: Boolean(entry), error, entry };
  }
}
