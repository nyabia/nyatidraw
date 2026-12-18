// Editor and recovery use separate, content-addressed files and cache namespaces.
async function openCache(url) {
  try {
    return await caches.open(`nyatidraw-wasm:${new URL(".", url).pathname}`);
  } catch {
    // Third-party storage can be disabled independently of the HTTP cache.
    return null;
  }
}

async function remember(cache, url, response) {
  await cache.put(url, response);
  for (const key of await cache.keys()) {
    if (key.url !== url.href) await cache.delete(key);
  }
}

async function source(url) {
  const cache = await openCache(url);
  const hit = await cache?.match(url).catch(() => undefined);
  if (hit) return { response: hit };
  const response = await fetch(url, { cache: "force-cache" });
  if (!response.ok) throw new Error(`WASM 다운로드 실패 (HTTP ${response.status})`);
  return { response, cache };
}

export async function loadWasm(url, bindings) {
  const [module, { response, cache }] = await Promise.all([bindings, source(url)]);
  const copy = cache && response.clone();
  await module.default({ module_or_path: response });
  // Cache only loadable binaries. Quota failures must not prevent drawing or saving.
  if (copy) remember(cache, url, copy).catch(() => {});
  return module;
}
