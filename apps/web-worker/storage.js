const WORKSPACE = "workspace";
const HOSTED = "hosted";
const RETENTION_MS = 30 * 24 * 60 * 60 * 1000;
const MAX_HOSTED_CHECKPOINTS = 16;

function database(hosted) {
  return new Promise((resolve, reject) => {
    const request = indexedDB.open(hosted ? "nyatidraw-hosted-v1" : "nyatidraw-web-v1", 1);
    request.onupgradeneeded = () => {
      const store = request.result.createObjectStore(hosted ? HOSTED : WORKSPACE);
      if (hosted) store.createIndex("savedAt", "savedAt");
    };
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
    request.onblocked = () => reject(new Error("다른 탭에서 저장소를 사용 중입니다. 해당 탭을 닫아주세요."));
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
export async function storeWorkspace(bytes, slot) {
  if (slot !== null) {
    await storeHostedWorkspace(bytes, slot);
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

async function storeHostedWorkspace(bytes, slot) {
  const db = await database(true);
  try {
    await write(db, HOSTED, (store, abort) => {
      const savedAt = Date.now();
      const existing = store.getKey(slot);
      existing.onsuccess = () => {
        if (existing.result !== undefined) {
          store.put({ bytes, savedAt }, slot);
          return;
        }
        const cutoff = IDBKeyRange.upperBound(savedAt - RETENTION_MS, true);
        const expired = store.index("savedAt").getAllKeys(cutoff);
        expired.onsuccess = () => {
          for (const key of expired.result) store.delete(key);
          const count = store.count();
          count.onsuccess = () => {
            if (count.result < MAX_HOSTED_CHECKPOINTS) store.put({ bytes, savedAt }, slot);
            else abort(new Error("연결된 그림의 복구 저장 한도에 도달했습니다. 작업 파일을 내려받아주세요."));
          };
        };
      };
    });
  } finally { db.close(); }
}

export async function removeHostedWorkspace(slot) {
  const db = await database(true);
  try { await write(db, HOSTED, store => store.delete(slot)); }
  finally { db.close(); }
}
