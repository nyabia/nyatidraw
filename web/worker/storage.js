const WORKSPACE = "workspace";
const HOSTED = "hosted";
const RETENTION_MS = 30 * 24 * 60 * 60 * 1000;
const MAX_HOSTED_CHECKPOINTS = 16;
const MAX_RECENT_PROJECTS = 2;

function database(hosted) {
  return new Promise((resolve, reject) => {
    // An already-open editor still requests version 1 on every autosave.
    const request = indexedDB.open(hosted ? "nyatidraw-hosted-v1" : "nyatidraw-web-v1", 1);
    request.onupgradeneeded = () => {
      const store = request.result.createObjectStore(hosted ? HOSTED : WORKSPACE);
      if (hosted) store.createIndex("savedAt", "savedAt");
    };
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
    request.onblocked = () => {
      request.onsuccess = () => request.result.close();
      reject(new Error("다른 탭에서 저장소를 사용 중입니다. 해당 탭을 닫아주세요."));
    };
  });
}
export async function loadWorkspace(slot) {
  const hosted = slot !== null;
  const db = await database(hosted);
  try {
    return await new Promise((resolve, reject) => {
      const name = hosted ? HOSTED : WORKSPACE;
      const request = db.transaction(name, "readonly").objectStore(name).get(slot ?? "current");
      request.onsuccess = () => {
        const record = request.result;
        if (!hosted || record === undefined) {
          resolve(record ?? null);
        } else if (!Number.isFinite(record?.savedAt) || !(record.bytes instanceof Uint8Array)) {
          reject(new Error("저장된 그림의 복구 정보를 읽을 수 없습니다. 기존 데이터는 유지됩니다."));
        } else {
          resolve(record.savedAt >= Date.now() - RETENTION_MS ? record.bytes : null);
        }
      };
      request.onerror = () => reject(request.error);
    });
  } finally { db.close(); }
}
export async function storeWorkspace(bytes, slot, library = null) {
  if (slot !== null) {
    await storeHostedWorkspace(bytes, slot, library);
    return;
  }
  const db = await database(false);
  try {
    await write(db, WORKSPACE, (store) => {
      const previous = store.get("current");
      previous.onsuccess = () => {
        const oldBytes = previous.result;
        if (oldBytes && String.fromCharCode(...oldBytes.slice(0, 8)) === "NYWEB001") {
          store.put(oldBytes, "legacy-before-ntdr");
        }
        store.put(bytes, "current");
      };
    });
  } finally { db.close(); }
}

function write(db, name, update) {
  return new Promise((resolve, reject) => {
    const tx = db.transaction(name, "readwrite", { durability: "strict" });
    let reason;
    tx.oncomplete = resolve;
    tx.onabort = () => reject(reason ?? tx.error ?? new Error("브라우저 저장이 취소되었습니다."));
    update(tx.objectStore(name), error => { reason = error; tx.abort(); });
  });
}

// Draft keys are strings. Completed projects use ordered compound keys so the
// picker can read dates without deserializing either NTDR file.
function libraryRange(library) {
  return IDBKeyRange.bound([library], [library, []], false, true);
}

function writeCheckpoint(db, bytes, slot, library, quotaError) {
  return write(db, HOSTED, (store, abort) => {
    const savedAt = Date.now();
    const put = () => store.put({ bytes, savedAt, library }, slot);
    function save() {
      if (!quotaError) { put(); return; }
      const oldest = store.openKeyCursor(libraryRange(library));
      oldest.onsuccess = () => {
        if (!oldest.result) { abort(quotaError); return; }
        store.delete(oldest.result.primaryKey);
        put();
      };
    }
    const existing = store.getKey(slot);
    existing.onsuccess = () => {
      if (existing.result !== undefined) {
        save();
        return;
      }
      const expired = store.index("savedAt").getAllKeys(IDBKeyRange.upperBound(savedAt - RETENTION_MS, true));
      expired.onsuccess = () => {
        for (const key of expired.result) store.delete(key);
        const drafts = store.count(IDBKeyRange.upperBound([], true));
        drafts.onsuccess = () => {
          if (drafts.result < MAX_HOSTED_CHECKPOINTS) save();
          else abort(new Error("연결된 그림의 복구 저장 한도에 도달했습니다. 작업 파일을 내려받아주세요."));
        };
      };
    };
  });
}

async function evictOlderRecent(db, library) {
  let evicted = false;
  await write(db, HOSTED, store => {
    const recent = store.getAllKeys(libraryRange(library), 2);
    recent.onsuccess = () => {
      if (recent.result.length < 2) return;
      store.delete(recent.result[0]);
      evicted = true;
    };
  });
  return evicted;
}

async function storeHostedWorkspace(bytes, slot, library) {
  if (typeof slot !== "string") throw new Error("완료된 그림을 덮어쓸 수 없습니다.");
  const db = await database(true);
  try {
    let freedOlder = false;
    for (;;) {
      try {
        await writeCheckpoint(db, bytes, slot, library);
        return;
      } catch (error) {
        if (error?.name !== "QuotaExceededError" || library === null) throw error;
        // Allow engines that only credit committed deletions to reclaim the older copy.
        // The last copy is removed only in the transaction that saves its replacement draft.
        if (!freedOlder && await evictOlderRecent(db, library)) {
          freedOlder = true;
          continue;
        }
        await writeCheckpoint(db, bytes, slot, library, error);
        return;
      }
    }
  } finally { db.close(); }
}

export async function recentProjects(library) {
  const db = await database(true);
  try {
    return await new Promise((resolve, reject) => {
      const store = db.transaction(HOSTED, "readonly").objectStore(HOSTED);
      const recent = store.getAllKeys(libraryRange(library));
      recent.onsuccess = () => {
        const cutoff = Date.now() - RETENTION_MS;
        resolve(recent.result.reverse().filter(([, , savedAt]) => savedAt >= cutoff)
          .map(slot => ({ slot, savedAt: slot[2] })));
      };
      recent.onerror = () => reject(recent.error);
    });
  } finally { db.close(); }
}

async function archiveCheckpoint(db, slot, library, limit) {
  let archived = false;
  await write(db, HOSTED, store => {
    const project = store.get(slot);
    project.onsuccess = () => {
      const record = project.result;
      const now = Date.now();
      const cutoff = now - RETENTION_MS;
      if (record?.library !== library || record.savedAt < cutoff) return;
      const recent = store.getAllKeys(libraryRange(library));
      recent.onsuccess = () => {
        const entries = recent.result;
        const completedAt = Math.max(now, (entries.at(-1)?.[1] ?? 0) + 1);
        let keep = limit - 1;
        for (const key of entries.reverse()) {
          if (key[2] < cutoff || keep-- <= 0) store.delete(key);
        }
        store.delete(slot);
        store.add(record, [library, completedAt, record.savedAt, slot]);
        archived = true;
      };
    };
  });
  return archived;
}

export async function archiveHostedWorkspace(slot, library) {
  if (typeof slot !== "string" || typeof library !== "string") return false;
  const db = await database(true);
  try {
    try {
      return await archiveCheckpoint(db, slot, library, MAX_RECENT_PROJECTS);
    } catch (error) {
      if (error?.name !== "QuotaExceededError") throw error;
      try { return await archiveCheckpoint(db, slot, library, 1); }
      catch (retryError) {
        if (retryError?.name !== "QuotaExceededError") throw retryError;
        return false;
      }
    }
  } finally { db.close(); }
}

export async function removeHostedWorkspace(slot) {
  if (typeof slot !== "string") return;
  const db = await database(true);
  try { await write(db, HOSTED, store => store.delete(slot)); }
  finally { db.close(); }
}
