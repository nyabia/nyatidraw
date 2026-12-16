const WORKSPACE = "workspace";
const HOSTED = "hosted";
const PROJECTS = "projects";
const RECENT_BY_LIBRARY = "recentByLibrary";
const RECENT_SLOT = "recent-project-v1:";
const RETENTION_MS = 30 * 24 * 60 * 60 * 1000;
const MAX_HOSTED_CHECKPOINTS = 16;
const MAX_RECENT_PROJECTS = 2;

function database(hosted) {
  return new Promise((resolve, reject) => {
    const request = indexedDB.open(hosted ? "nyatidraw-hosted-v1" : "nyatidraw-web-v1", hosted ? 2 : 1);
    request.onupgradeneeded = ({ oldVersion }) => {
      const db = request.result;
      if (oldVersion === 0) {
        const store = db.createObjectStore(hosted ? HOSTED : WORKSPACE);
        if (hosted) store.createIndex("savedAt", "savedAt");
      }
      if (hosted) {
        // Keep the NTDR bytes in place; completing a project only changes its metadata.
        db.createObjectStore(PROJECTS, { keyPath: "slot" })
          .createIndex(RECENT_BY_LIBRARY, ["library", "completedAt"]);
      }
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
      const tx = db.transaction(hosted ? [HOSTED, PROJECTS] : WORKSPACE, "readonly");
      function read(key) {
        const request = tx.objectStore(name).get(key);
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
      }
      if (!hosted) { read("current"); return; }
      const recent = slot.startsWith(RECENT_SLOT);
      const key = recent ? slot.slice(RECENT_SLOT.length) : slot;
      const project = tx.objectStore(PROJECTS).get(key);
      project.onsuccess = () => {
        const archived = project.result?.completedAt !== undefined;
        if (recent === archived) read(key);
        else resolve(null);
      };
      project.onerror = () => reject(project.error);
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
    await write(db, WORKSPACE, (tx) => {
      const store = tx.objectStore(WORKSPACE);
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

function write(db, stores, update) {
  return new Promise((resolve, reject) => {
    const tx = db.transaction(stores, "readwrite", { durability: "strict" });
    let reason;
    tx.oncomplete = resolve;
    tx.onabort = () => reject(reason ?? tx.error ?? new Error("브라우저 저장이 취소되었습니다."));
    update(tx, error => { reason = error; tx.abort(); });
  });
}

function writeHosted(db, update) {
  return write(db, [HOSTED, PROJECTS], (tx, abort) => {
    update(tx.objectStore(HOSTED), tx.objectStore(PROJECTS), abort);
  });
}

function libraryRange(library) {
  return IDBKeyRange.bound([library, -Infinity], [library, Infinity]);
}

function deleteHosted(store, projects, slot) {
  store.delete(slot);
  projects.delete(slot);
}

function writeCheckpoint(db, bytes, slot, library, quotaError) {
  return writeHosted(db, (store, projects, abort) => {
    const project = projects.get(slot);
    project.onsuccess = () => {
      if (project.result?.completedAt !== undefined) {
        abort(new Error("완료된 그림을 덮어쓸 수 없습니다."));
        return;
      }
      const savedAt = Date.now();
      function put() {
        store.put({ bytes, savedAt }, slot);
        if (library !== null) projects.put({ slot, library, savedAt });
        else if (project.result !== undefined) projects.delete(slot);
      }
      function save() {
        if (!quotaError) { put(); return; }
        const oldest = projects.index(RECENT_BY_LIBRARY).openKeyCursor(libraryRange(library));
        oldest.onsuccess = () => {
          if (!oldest.result) { abort(quotaError); return; }
          deleteHosted(store, projects, oldest.result.primaryKey);
          put();
        };
      }
      const existing = store.getKey(slot);
      existing.onsuccess = () => {
        if (existing.result !== undefined) {
          save();
          return;
        }
        const cutoff = IDBKeyRange.upperBound(savedAt - RETENTION_MS, true);
        const expired = store.index("savedAt").getAllKeys(cutoff);
        expired.onsuccess = () => {
          for (const key of expired.result) deleteHosted(store, projects, key);
          const total = store.count();
          const archived = projects.index(RECENT_BY_LIBRARY).count();
          archived.onsuccess = () => {
            if (total.result - archived.result < MAX_HOSTED_CHECKPOINTS) save();
            else abort(new Error("연결된 그림의 복구 저장 한도에 도달했습니다. 작업 파일을 내려받아주세요."));
          };
        };
      };
    };
  });
}

async function evictOlderRecent(db, library) {
  let evicted = false;
  await writeHosted(db, (store, projects) => {
    const recent = projects.index(RECENT_BY_LIBRARY).getAllKeys(libraryRange(library), 2);
    recent.onsuccess = () => {
      if (recent.result.length < 2) return;
      deleteHosted(store, projects, recent.result[0]);
      evicted = true;
    };
  });
  return evicted;
}

async function storeHostedWorkspace(bytes, slot, library) {
  if (slot.startsWith(RECENT_SLOT)) throw new Error("완료된 그림을 덮어쓸 수 없습니다.");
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
      const index = db.transaction(PROJECTS, "readonly").objectStore(PROJECTS).index(RECENT_BY_LIBRARY);
      const recent = index.getAll(libraryRange(library));
      recent.onsuccess = () => {
        const cutoff = Date.now() - RETENTION_MS;
        resolve(recent.result.reverse().filter(({ savedAt }) => savedAt >= cutoff)
          .map(({ slot, savedAt }) => ({ slot: RECENT_SLOT + slot, savedAt })));
      };
      recent.onerror = () => reject(recent.error);
    });
  } finally { db.close(); }
}

async function archiveCheckpoint(db, slot, library, limit) {
  let archived = false;
  await writeHosted(db, (store, projects) => {
    const project = projects.get(slot);
    project.onsuccess = () => {
      const record = project.result;
      const now = Date.now();
      const cutoff = now - RETENTION_MS;
      if (record?.library !== library || record.savedAt < cutoff) return;
      if (record.completedAt !== undefined) { archived = true; return; }
      const recent = projects.index(RECENT_BY_LIBRARY).getAll(libraryRange(library));
      recent.onsuccess = () => {
        const entries = recent.result;
        const completedAt = Math.max(now, (entries.at(-1)?.completedAt ?? 0) + 1);
        let keep = limit - 1;
        for (let i = entries.length - 1; i >= 0; i--) {
          const entry = entries[i];
          if (entry.savedAt < cutoff || keep-- <= 0) deleteHosted(store, projects, entry.slot);
        }
        projects.put({ ...record, completedAt });
        archived = true;
      };
    };
  });
  return archived;
}

export async function archiveHostedWorkspace(slot, library) {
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
  const db = await database(true);
  try {
    await writeHosted(db, (store, projects) => {
      const project = projects.get(slot);
      project.onsuccess = () => {
        if (project.result?.completedAt === undefined) deleteHosted(store, projects, slot);
      };
    });
  } finally { db.close(); }
}
