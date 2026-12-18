let unsaved = false;
const query = new URLSearchParams(location.search);
const embeddedMode = query.get("nyatiMode");
const hosted = embeddedMode === "embed" || embeddedMode === "popup";
const outlink = query.get("outlink") === "1";
const outlinkToken = outlink ? new URLSearchParams(location.hash.slice(1)).get("token") : null;
const outlinkClient = outlink ? crypto.randomUUID() : null;
let outlinkSequence = 0n;
if (outlink && location.hash) history.replaceState(null, "", location.pathname + location.search);

export function isOutlink() { return outlink; }

async function outlinkRequest(path, options = {}) {
  if (!outlink || !outlinkToken || !/^[a-f0-9]{32,128}$/i.test(outlinkToken)) {
    throw new Error("Outlink 연결 주소를 다시 열어주세요.");
  }
  const response = await fetch("/outlink/" + path, {
    ...options,
    cache: "no-store", credentials: "omit",
    headers: { ...options.headers, Authorization: "Bearer " + outlinkToken, "X-Outlink-Client": outlinkClient },
  });
  if (!response.ok) {
    const error = new Error("Outlink 요청 실패 (" + response.status + ")");
    error.status = response.status;
    throw error;
  }
  return response;
}

export async function outlinkProject() {
  const response = await outlinkRequest("project");
  return new Uint8Array(await response.arrayBuffer());
}

export async function outlinkPreview() {
  const response = await outlinkRequest("preview");
  return new Uint8Array(await response.arrayBuffer());
}

export async function outlinkStatus() {
  try {
    await outlinkRequest("status");
    return true;
  } catch {
    return false;
  }
}

export async function outlinkWrite(ntdr, png, finish) {
  const prefix = new Uint8Array(16);
  const lengths = new DataView(prefix.buffer);
  lengths.setBigUint64(0, BigInt(ntdr.length), true);
  lengths.setBigUint64(8, BigInt(png.length), true);
  const sequence = String(++outlinkSequence);
  await outlinkRequest(finish ? "finish" : "update", {
    method: "POST", headers: { "X-Outlink-Sequence": sequence }, body: new Blob([prefix, ntdr, png], { type: "application/octet-stream" }),
  });
}

const framed = window.parent !== window;
let integration;
let embedUi = {};
let hostToolbarHandler;
const hostCommands = new Map([
  ["request-complete", "host-complete"],
  ["request-project-download", "project-download"],
  ["request-png-download", "png-download"],
  ["request-png-copy", "png-copy"],
]);

export function installHostToolbar(handler) { hostToolbarHandler = handler; }
export function hostToolbarActive() { return integration?.hostToolbar === true; }
function integrationTarget() {
  if (embeddedMode === "embed" && framed) return window.parent;
  if (embeddedMode === "popup" && !framed) return window.opener;
  return null;
}
function integrationOrigin() {
  const value = query.get("hostOrigin");
  if (!value) return null;
  try {
    const parsed = new URL(value);
    if (parsed.origin !== value || parsed.username || parsed.password) return null;
    if (parsed.protocol === "https:" ||
        (parsed.protocol === "http:" && ["localhost", "127.0.0.1", "[::1]"].includes(parsed.hostname))) return value;
  } catch {}
  return null;
}
function integrationSession() {
  const value = query.get("session");
  return value && /^[a-f0-9]{32,128}$/i.test(value) ? value : null;
}
function envelope(type, extra = {}) {
  return { channel: "nyatidraw", version: 1, session: integration.session, type, ...extra };
}
function sendIntegration(type, extra = {}, transfer = []) {
  integration.target.postMessage(envelope(type, extra), integration.origin, transfer);
}
function hostedRecoverySlot(origin, key) {
  return `hosted-v1:${JSON.stringify([origin, key])}`;
}
function validateRecoveryKey(data, field) {
  if (!Object.hasOwn(data, field)) return undefined;
  const key = data[field];
  if (typeof key !== "string" || key.length !== 32 || /[^0-9a-f]/.test(key)) {
    throw new Error("작업 복구 연결 설정이 올바르지 않습니다.");
  }
  return key;
}
const uiKeys = ["toolbar", "tools", "brush", "colors", "layers", "history", "navigator"];
function validateIntegrationConfig(config) {
  if (!config || typeof config !== "object" || Array.isArray(config)) throw new Error("초기 설정이 없습니다.");
  if (Object.keys(config).some(key => !["canvas", "tool", "size", "color", "opacity", "ui", "hostToolbar", "exportFormat", "animation"].includes(key))) throw new Error("알 수 없는 초기 설정입니다.");
  if (Object.hasOwn(config, "exportFormat") && !["png", "webp"].includes(config.exportFormat)) throw new Error("지원하지 않는 그림 반환 형식입니다.");
  if (Object.hasOwn(config, "animation") && (typeof config.animation !== "boolean" || (config.animation && config.exportFormat !== "webp"))) throw new Error("움직이는 그림은 WebP 반환에서만 지원합니다.");
  const { canvas, tool = "pen", size = 10, color = "#000000", opacity = 1, ui = {} } = config;
  if (Object.hasOwn(config, "hostToolbar") &&
      (typeof config.hostToolbar !== "boolean" || (config.hostToolbar && !(embeddedMode === "embed" && hostToolbarHandler)))) {
    throw new Error("호스트 도구 모음 설정이 올바르지 않습니다.");
  }
  if (canvas && Object.keys(canvas).some(key => !["width", "height", "background"].includes(key))) throw new Error("알 수 없는 캔버스 설정입니다.");
  if (!canvas || !Number.isInteger(canvas.width) || !Number.isInteger(canvas.height) ||
      canvas.width < 1 || canvas.height < 1 || canvas.width > 4096 || canvas.height > 4096 ||
      canvas.width * canvas.height > 16777216) throw new Error("캔버스 크기는 1~4096 픽셀 범위여야 합니다.");
  const background = Object.hasOwn(canvas, "background") ? canvas.background : "transparent";
  if (background !== "white" && background !== "transparent") throw new Error("캔버스 배경 설정이 올바르지 않습니다.");
  if (!["pen", "pencil2h", "pencil2b", "brush", "eraser"].includes(tool)) throw new Error("도구 설정이 올바르지 않습니다.");
  const maxSize = tool.startsWith("pencil") ? 200 : 2000;
  if (typeof size !== "number" || !Number.isFinite(size) || size < 0.1 || size > maxSize) throw new Error("브러시 크기가 올바르지 않습니다.");
  if (typeof color !== "string" || !/^#[a-f0-9]{6}$/i.test(color)) throw new Error("색상 설정이 올바르지 않습니다.");
  if (typeof opacity !== "number" || !Number.isFinite(opacity) || opacity < 0.01 || opacity > 1) throw new Error("불투명도 설정이 올바르지 않습니다.");
  if (!ui || typeof ui !== "object" || Array.isArray(ui) ||
      Object.keys(ui).some(key => !uiKeys.includes(key) || typeof ui[key] !== "boolean")) throw new Error("화면 설정이 올바르지 않습니다.");
  if (embeddedMode === "embed") {
    embedUi = ui;
    document.documentElement.classList.add("nyati-embed");
    for (const key of uiKeys) document.documentElement.dataset[`nyati${key[0].toUpperCase()}${key.slice(1)}`] = String(ui[key] !== false);
  }
  return [String(canvas.width), String(canvas.height), tool, String(Math.round(size * 10) / 10), color, String(opacity), background];
}
export function isHosted() { return hosted; }
export function embedPrefersHistory() { return embeddedMode === "embed" && embedUi.layers === false && embedUi.history !== false; }
export function canStartStandalone() { return !outlink && !query.has("nyatiMode") && !framed; }
export function recoveryRequested() { return canStartStandalone() || integration?.recoverySlot !== undefined; }
export function beginIntegration() {
  return new Promise((resolve, reject) => {
    const target = integrationTarget();
    const origin = integrationOrigin();
    const session = integrationSession();
    if (!hosted || !target || !origin || !session) {
      reject(new Error("연결 주소가 올바르지 않습니다. 호스트에서 편집기를 다시 열어주세요."));
      return;
    }
    integration = { target, origin, session, pending: null };
    const timeout = setTimeout(() => {
      window.removeEventListener("message", onInit);
      reject(new Error("호스트 연결 시간이 초과되었습니다. 호스트 페이지에서 다시 열어주세요."));
    }, 15000);
    function onInit(event) {
      if (event.source !== target || event.origin !== origin) return;
      const data = event.data;
      if (!data || data.channel !== "nyatidraw" || data.version !== 1 || data.session !== session || data.type !== "init") return;
      clearTimeout(timeout);
      window.removeEventListener("message", onInit);
      try {
        const key = validateRecoveryKey(data, "recoveryKey");
        const recentKey = validateRecoveryKey(data, "recentKey");
        if (recentKey !== undefined) {
          if (!key || recentKey === key) throw new Error("최근 프로젝트 연결 설정이 올바르지 않습니다.");
          integration.library = `recent-v1:${JSON.stringify([origin, recentKey])}`;
        }
        const config = validateIntegrationConfig(data.config);
        integration.initializedConfig = true;
        integration.hostToolbar = data.config.hostToolbar === true;
        integration.webp = data.config.exportFormat === "webp";
        integration.animation = data.config.animation === true;
        if (key !== undefined) integration.recoverySlot = hostedRecoverySlot(origin, key);
        window.addEventListener("message", onIntegrationMessage);
        resolve(config);
      } catch (error) {
        sendIntegration("error", { message: String(error.message || error) });
        reject(error);
      }
    }
    window.addEventListener("message", onInit);
    sendIntegration("ready", {
      supportsRecovery: true,
      supportsRecentProjects: true,
      supportsCanvasBackground: true,
      supportsWebP: true,
      supportsAnimatedWebP: true,
      ...(embeddedMode === "embed" && hostToolbarHandler ? { supportsHostToolbar: true } : {}),
    });
  });
}
function onIntegrationMessage(event) {
  if (!integration || event.source !== integration.target || event.origin !== integration.origin) return;
  const data = event.data;
  if (!data || data.channel !== "nyatidraw" || data.version !== 1 || data.session !== integration.session) return;
  const pending = integration.pending;
  if (hostToolbarActive() && integration.initialized && !pending && hostCommands.has(data.type)) {
    hostToolbarHandler(data.type);
    return;
  }
  if (!pending || data.requestId !== pending.requestId) return;
  if (data.type === "ack") pending.finish(null, data.attached === true);
  else if (data.type === "error" && typeof data.message === "string") pending.finish(new Error(data.message.slice(0, 500)));
}
export function integrationInitialized() {
  integration.initialized = true;
  sendIntegration("initialized", hostToolbarActive() ? { capabilities: [...hostCommands.values()] } : {});
}
export function integrationError(message) {
  if (integration) sendIntegration("error", { message: String(message).slice(0, 500) });
}
export function integrationUsesWebp() { return integration?.webp === true; }
export function integrationUsesAnimation() { return integration?.animation === true; }
export function integrationCompleteWebp(pixels, width, height) {
  return sendWorkerWebp({ kind: "export-webp", pixels, width, height }, pixels, width, height);
}
export function integrationCompleteAnimation(packet, width, height, looping) {
  return sendWorkerWebp({ kind: "export-animated-webp", packet, looping }, packet, width, height);
}
async function sendWorkerWebp(payload, source, width, height) {
  let bytes;
  try {
    ({ bytes } = await runImageExport(payload, [source.buffer]));
  } catch (error) {
    integrationError(`WebP 인코딩 실패: ${error.message ?? error}`);
    throw error;
  }
  return integrationSend("complete", bytes, width, height, "image/webp");
}
export function integrationSend(type, bytes, width, height, mime = "image/png") {
  return new Promise((resolve, reject) => {
    if (!integration || integration.pending || !["complete", "cancel"].includes(type)) {
      reject(new Error("호스트 연결이 준비되지 않았습니다.")); return;
    }
    const requestId = crypto.randomUUID();
    const timeoutMs = type === "complete" && integration.recoverySlot !== undefined ? 125000 : 15000;
    const timeout = setTimeout(() => finish(new Error("호스트 응답 시간이 초과되었습니다. 다시 시도하거나 그림을 내려받아주세요.")), timeoutMs);
    async function finish(error, attached = false) {
      clearTimeout(timeout);
      integration.pending = null;
      if (error) {
        reject(error);
        return;
      }
      if (attached && type === "complete") await retireHostedRecovery();
      setUnsaved(false);
      try { sendIntegration("closed", { requestId }); } catch {}
      if (embeddedMode === "popup") window.close();
      resolve(true);
    }
    integration.pending = { requestId, finish };
    try {
      if (type === "complete") sendIntegration(type, { requestId, mime, filename: `drawing.${mime === "image/webp" ? "webp" : "png"}`, width, height, bytes: bytes.buffer }, [bytes.buffer]);
      else sendIntegration(type, { requestId });
    } catch (error) { finish(error); }
  });
}
const timingEnabled = new URLSearchParams(location.search).has("timings");
export function monotonicNow() {
  return performance.now();
}
export function recordWork(kind, started) {
  if (timingEnabled) console.debug("NyatiDraw timing " + JSON.stringify({
    kind, ms: performance.now() - started,
  }));
}
export function backgroundTurn(delay) {
  return new Promise((resolve) => {
    setTimeout(() => {
      if (delay === 0 || document.hidden || !window.requestIdleCallback) {
        resolve();
      } else {
        window.requestIdleCallback(resolve, { timeout: 250 });
      }
    }, delay);
  });
}
window.addEventListener("beforeunload", (event) => {
  if (!unsaved) return;
  event.preventDefault();
  event.returnValue = "";
});
export function setUnsaved(value) {
  unsaved = value;
}

let workspaceClaimed = false;
let recoveryRetired = false;
export async function claimWorkspace() {
  if (!recoveryRequested()) throw new Error("이 편집 세션에는 복구 작업 공간이 없습니다.");
  if (!navigator.locks)
    throw new Error(
      "안전한 작업 복구를 지원하는 최신 Chrome 또는 Edge를 이용해주세요.",
    );
  const lockName = integration?.recoverySlot ?? "nyatidraw-web-workspace-v1";
  return new Promise((resolve, reject) => {
    navigator.locks
      .request(lockName, { ifAvailable: true }, (lock) => {
        if (!lock) {
          resolve(false);
          return;
        }
        workspaceClaimed = true;
        resolve(true);
        // The document owns this lock until it closes, including during checkpoint cleanup.
        return new Promise(() => {});
      })
      .catch(reject);
  });
}
let workerAssets;
function recoveryAssets() {
  if (!workerAssets) {
    const manifest = JSON.parse(document.getElementById("worker-assets").textContent);
    if (manifest.protocol !== 2 || !/^recovery-[a-f0-9]+\.js$/.test(manifest.entry)
        || !/^storage-[a-f0-9]+\.js$/.test(manifest.storage)) {
      throw new Error("저장 Worker 버전이 맞지 않습니다. 새로고침해주세요.");
    }
    workerAssets = manifest;
  }
  return workerAssets;
}
async function recoveryStorage() {
  const assets = recoveryAssets();
  return import(new URL(`./worker/${assets.storage}`, document.baseURI).href);
}
export function recentProjectsEnabled() { return integration?.library !== undefined; }
export function setFinalCheckpoint(saved) {
  integration.finalCheckpoint = saved ? recoveryId : undefined;
}

async function chooseRecentProject(projects) {
  const dialog = document.getElementById("recent-projects");
  const list = dialog.querySelector("ol");
  const dateFormat = new Intl.DateTimeFormat("ko-KR", { dateStyle: "medium", timeStyle: "medium" });
  for (const [index, project] of projects.entries()) {
    const item = document.createElement("li");
    const button = document.createElement("button");
    button.type = "button";
    button.value = String(index);
    button.textContent = `${index + 1}. ${dateFormat.format(project.savedAt)} · 복사본 열기`;
    item.append(button);
    list.append(item);
  }
  dialog.returnValue = "";
  try {
    return await new Promise(resolve => {
      dialog.onclick = event => {
        const button = event.target.closest("button");
        if (button) dialog.close(button.value);
      };
      dialog.onclose = () => resolve(projects[dialog.returnValue]);
      dialog.showModal();
    });
  } finally {
    dialog.onclick = dialog.onclose = null;
    list.replaceChildren();
  }
}
export async function loadWorkspace() {
  if (!canStartStandalone() && !(integration?.recoverySlot && workspaceClaimed)) {
    throw new Error("복구 작업 공간에 접근할 수 없습니다.");
  }
  const storage = await recoveryStorage();
  return storage.loadWorkspace(integration?.recoverySlot ?? null);
}
export async function openRecentProject() {
  if (!recentProjectsEnabled() || !workspaceClaimed) return null;
  const storage = await recoveryStorage();
  const projects = await storage.recentProjects(integration.library);
  if (!projects.length) throw new Error("최근 프로젝트가 없습니다.");
  const project = await chooseRecentProject(projects);
  if (!project) return null;
  const bytes = await storage.loadWorkspace(project.slot);
  if (!bytes) throw new Error("최근 프로젝트가 만료되었거나 삭제되었습니다.");
  return bytes;
}
async function retireHostedRecovery() {
  const slot = integration?.recoverySlot;
  if (!slot || !workspaceClaimed) return;
  recoveryRetired = true;
  let timeout;
  const deadline = new Promise(resolve => { timeout = setTimeout(resolve, 3000); });
  const retire = async () => {
    await recoverySave?.catch(() => {});
    if (recoveryBroken) return;
    const storage = await recoveryStorage();
    if (recentProjectsEnabled()) {
      if (integration.finalCheckpoint === recoveryId) {
        await storage.archiveHostedWorkspace(slot, integration.library);
      }
    } else {
      await storage.removeHostedWorkspace(slot);
    }
  };
  // Attachment already succeeded. A retired key may leave a bounded orphan if storage is unavailable.
  try { await Promise.race([retire(), deadline]); }
  catch {}
  finally { clearTimeout(timeout); }
}
let recoveryWorker;
let recoveryInFlight;
let recoveryId = 0;
let recoveryBroken;
let recoverySave;
function breakRecovery(error) {
  recoveryBroken = error;
  recoveryWorker?.terminate();
  recoveryInFlight?.reject(error);
  recoveryInFlight = null;
}
export function saveInWorker(packet, download) {
  if (recoverySave) return Promise.reject(new Error("저장 요청이 이미 진행 중입니다."));
  const save = saveCheckpoint(packet, download);
  recoverySave = save;
  const settled = () => { if (recoverySave === save) recoverySave = undefined; };
  void save.then(settled, settled);
  return save;
}
async function saveCheckpoint(packet, download) {
  if (!workspaceClaimed || recoveryRetired) throw new Error("복구 작업 공간에 저장할 수 없습니다.");
  if (recoveryBroken) throw recoveryBroken;
  const assets = recoveryAssets();
  if (recoveryRetired) throw new Error("편집 세션이 종료되어 복구 저장을 마쳤습니다.");
  if (!recoveryWorker) {
    recoveryWorker = new Worker(new URL(`./worker/${assets.entry}`, document.baseURI), {
      type: "module", name: "NyatiDraw recovery",
    });
    recoveryWorker.onerror = (event) => breakRecovery(new Error(event.message || "저장 Worker 실행 실패"));
    recoveryWorker.onmessageerror = () => breakRecovery(new Error("저장 Worker 응답 오류"));
    recoveryWorker.onmessage = ({ data }) => {
      const pending = recoveryInFlight;
      if (!pending || pending.id !== data.id) {
        breakRecovery(new Error("저장 Worker 응답 순서 오류"));
        return;
      }
      recoveryInFlight = null;
      if (data.error) pending.reject(new Error(data.error));
      else {
        if (timingEnabled && data.metrics) {
          const { encodeStart, encodeEnd, ...metrics } = data.metrics;
          metrics.mainFramesDuringEncode = pending.frames.filter(time => time >= encodeStart && time <= encodeEnd).length;
          console.debug("NyatiDraw worker " + JSON.stringify(metrics));
        }
        pending.resolve(data.bytes);
      }
    };
  }
  const id = ++recoveryId;
  return new Promise((resolve, reject) => {
    const timeout = setTimeout(() => breakRecovery(new Error("저장 Worker 응답 시간이 초과되었습니다. 작업 파일을 내려받아주세요.")), 120000);
    let frame;
    const frames = [];
    const finish = () => { clearTimeout(timeout); if (frame) cancelAnimationFrame(frame); };
    recoveryInFlight = { id, frames,
      resolve: (value) => { finish(); resolve(value); },
      reject: (error) => { finish(); reject(error); },
    };
    if (timingEnabled) {
      const sampleFrame = () => {
        frames.push(performance.timeOrigin + performance.now());
        if (recoveryInFlight?.id === id && frames.length < 1024) frame = requestAnimationFrame(sampleFrame);
      };
      frame = requestAnimationFrame(sampleFrame);
    }
    try {
      recoveryWorker.postMessage({
        id, packet, download, timings: timingEnabled, slot: integration?.recoverySlot ?? null,
        ...(recentProjectsEnabled() ? { library: integration.library } : {}),
      }, [packet.buffer]);
    }
    catch (error) { breakRecovery(error); }
  });
}
let imageExportRunning = false;
async function runImageExport(payload, transfer) {
  if (imageExportRunning) throw new Error("이미지 내보내기가 이미 진행 중입니다.");
  imageExportRunning = true;
  let worker;
  try {
    const assets = recoveryAssets();
    worker = new Worker(new URL(`./worker/${assets.entry}`, document.baseURI), {
      type: "module", name: "NyatiDraw image export",
    });
    return await new Promise((resolve, reject) => {
      const timeout = setTimeout(() => finish(new Error("이미지 내보내기 시간이 초과되었습니다.")), 120000);
      const finish = (error, data) => {
        clearTimeout(timeout);
        if (error) reject(error); else resolve(data);
      };
      worker.onerror = (event) => finish(new Error(event.message || "Export Worker 실행 실패"));
      worker.onmessageerror = () => finish(new Error("Export Worker 응답 오류"));
      worker.onmessage = ({ data }) => {
        if (data.id !== 1) finish(new Error("Export Worker 응답 번호 오류"));
        else finish(data.error ? new Error(data.error) : null, data);
      };
      worker.postMessage({ id: 1, ...payload }, transfer);
    });
  } finally {
    worker?.terminate();
    imageExportRunning = false;
  }
}
export async function exportPngInWorker(pixels, width, height, outputWidth, outputHeight) {
  return (await runImageExport({ kind: "export-png", pixels, width, height, outputWidth, outputHeight }, [pixels.buffer])).bytes;
}
export async function exportSpriteSheetInWorker(packet, columns) {
  const files = (await runImageExport({ kind: "export-spritesheet", packet, columns }, [packet.buffer])).files;
  if (!Array.isArray(files) || files.length !== 2) throw new Error("스프라이트 시트 응답 오류");
  const basename = `sheet-${crypto.randomUUID()}`;
  const manifest = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(files[1]));
  manifest.image = `${basename}.png`;
  return [files[0], new TextEncoder().encode(JSON.stringify(manifest, null, 2) + "\n"), `${basename}.png`, `${basename}.json`];
}

export function downloadBytes(bytes, filename, mime) {
  const file = new File([bytes], filename, { type: mime });
  const url = URL.createObjectURL(file);
  const link = document.createElement("a");
  link.href = url;
  link.download = file.name;
  document.body.append(link);
  link.click();
  link.remove();
  if (hostToolbarActive() || navigator.maxTouchPoints > 0) {
    document.dispatchEvent(new CustomEvent("nyati-download-link", { detail: { url, file } }));
  }
  setTimeout(() => URL.revokeObjectURL(url), 60000);
}
export function pickFile(pngOnly = false) {
  return new Promise((resolve, reject) => {
    const input = document.createElement("input");
    input.type = "file";
    input.accept = pngOnly ? ".png" : ".ntdr,.png,.nyatidraw-web";
    input.hidden = true;
    document.body.append(input);
    input.oncancel = () => {
      input.remove();
      resolve(null);
    };
    input.onchange = async () => {
      const file = input.files[0];
      if (!file) {
        input.remove();
        resolve(null);
        return;
      }
      const limitMiB = file.name.toLowerCase().endsWith(".png") ? 72 : 128;
      if (file.size > limitMiB * 1024 * 1024) {
        input.remove();
        reject(new Error(`이 파일은 웹판의 ${limitMiB} MiB 한도를 넘습니다.`));
        return;
      }
      try {
        resolve([file.name, new Uint8Array(await file.arrayBuffer())]);
      } catch (error) {
        reject(error);
      } finally {
        input.remove();
      }
    };
    input.click();
  });
}
let modalOpen = false;
let cancelCanvasGesture;
let updateBrushCursor;
let brushCursorDiameter = 0;
let previousFocus;
let canvasTool = "stroke";
let canvasInputMode = "auto";
let protectedTouchBounds = [];
window.addEventListener("nyati-palm-regions", (event) => {
  protectedTouchBounds = event.detail;
});
export function setCanvasInputMode(mode) {
  if (!["auto", "pen", "finger"].includes(mode) || mode === canvasInputMode) return;
  cancelCanvasGesture?.();
  canvasInputMode = mode;
}
export function setCanvasTool(tool) {
  canvasTool = tool;
  updateBrushCursor?.();
}
export function setBrushCursorDiameter(diameter) {
  if (diameter === brushCursorDiameter) return;
  brushCursorDiameter = diameter;
  updateBrushCursor?.();
}
function preferenceKey(key) {
  if (canStartStandalone()) return `nyatidraw-web-ui-v1-${key}`;
  if (key === "dock" && integration?.initializedConfig) {
    return `nyatidraw-web-ui-v1-dock:${integration.origin}`;
  }
  return null;
}
export function loadPreference(key) {
  const slot = preferenceKey(key);
  if (!slot) return null;
  const value = localStorage.getItem(slot);
  if (value !== null && value.length > 1024) throw new Error("저장된 화면 설정이 너무 큽니다.");
  return value;
}
export function storePreference(key, value) {
  const slot = preferenceKey(key);
  if (!slot) return;
  if (value.length > 1024) throw new Error("화면 설정 크기 한도를 넘었습니다.");
  localStorage.setItem(slot, value);
}
export function setModalOpen(open) {
  if (open && !modalOpen) previousFocus = document.activeElement;
  modalOpen = open;
  updateBrushCursor?.();
  if (open) {
    cancelCanvasGesture?.();
  } else {
    requestAnimationFrame(() => {
      if (!modalOpen && previousFocus?.isConnected) {
        previousFocus.focus({ preventScroll: true });
      }
    });
  }
}
export function mountCanvas() {
  const canvas = document.createElement("canvas");
  canvas.id = "drawing-canvas";
  canvas.tabIndex = 0;
  canvas.setAttribute("aria-label", "그리기 캔버스");
  const svg = "http://www.w3.org/2000/svg";
  const ring = document.createElementNS(svg, "svg");
  ring.id = "brush-hover";
  ring.setAttribute("aria-hidden", "true");
  ring.style.cssText = "position:absolute;inset:0;width:100%;height:100%;pointer-events:none;visibility:hidden";
  const group = document.createElementNS(svg, "g");
  for (const [color, width] of [["#161616", 3], ["white", 1]]) {
    const circle = document.createElementNS(svg, "circle");
    circle.setAttribute("fill", "none");
    circle.setAttribute("stroke", color);
    circle.setAttribute("stroke-width", width);
    group.appendChild(circle);
  }
  ring.appendChild(group);
  const attach = () => {
    const slot = document.getElementById("drawing-canvas-slot");
    if (slot && canvas.parentElement !== slot) {
      canvas.dispatchEvent(new Event("nyati-hide-canvas"));
      slot.append(canvas, ring);
    }
  };
  attach();
  const observer = new MutationObserver(attach);
  observer.observe(document.body, { childList: true, subtree: true });
  return () => {
    observer.disconnect();
    canvas.remove();
    ring.remove();
  };
}

function installPalmRejection(rejectTouchStart, listen) {
  const blockedPointers = new Map();
  const blockedClicks = new Map();
  const blockedTouches = new Map();
  const blockedLegacyClicks = new Map();
  const compatibilityHistories = [blockedClicks, blockedLegacyClicks];
  const compatibilitySources = [blockedPointers, blockedTouches, ...compatibilityHistories];
  const samePoint = (a, b) =>
    Math.abs(a.clientX - b.clientX) < 1 && Math.abs(a.clientY - b.clientY) < 1;
  const forgetCompatibilityClick = (point) => {
    for (const history of compatibilityHistories) {
      for (const [id, blocked] of history) {
        if (blocked && samePoint(point, blocked)) history.set(id, null);
      }
    }
  };
  const rememberClick = (history, id, point) => {
    history.set(id, point);
    // A rejected contact usually produces no click, so bound the history.
    if (history.size > 32) history.delete(history.keys().next().value);
  };
  const matchesBlockedClick = (event) => {
    for (const contacts of compatibilitySources) {
      for (const point of contacts.values()) {
        if (point && samePoint(event, point)) return true;
      }
    }
    return false;
  };
  const capture = { capture: true, passive: false };
  const swallow = (event) => {
    event.preventDefault();
    event.stopImmediatePropagation();
  };
  listen(window, "pointerdown", (event) => {
    if (event.pointerType !== "touch") return;
    blockedPointers.delete(event.pointerId);
    blockedClicks.delete(event.pointerId);
    if (!rejectTouchStart(event.target, event.clientX, event.clientY)) {
      forgetCompatibilityClick(event);
      return;
    }
    blockedPointers.set(event.pointerId, event);
    swallow(event);
  }, capture);
  for (const phase of ["pointermove", "pointerup", "pointercancel"]) {
    listen(window, phase, (event) => {
      if (event.pointerType !== "touch" || !blockedPointers.has(event.pointerId)) return;
      if (phase === "pointermove") {
        blockedPointers.set(event.pointerId, event);
      } else {
        blockedPointers.delete(event.pointerId);
        if (phase === "pointerup") rememberClick(blockedClicks, event.pointerId, event);
      }
      swallow(event);
    }, capture);
  }
  // WebKit may synthesize untyped mouse events unless the touch itself is canceled.
  for (const phase of ["touchstart", "touchmove", "touchend", "touchcancel"]) {
    listen(window, phase, (event) => {
      let blocked = 0;
      for (let i = 0; i < event.changedTouches.length; i++) {
        const touch = event.changedTouches[i];
        const id = touch.identifier;
        if (phase === "touchstart") {
          blockedTouches.delete(id);
          blockedLegacyClicks.delete(id);
          if (!rejectTouchStart(touch.target, touch.clientX, touch.clientY)) {
            forgetCompatibilityClick(touch);
            continue;
          }
        } else if (!blockedTouches.has(id)) {
          continue;
        }
        blocked++;
        if (phase === "touchend" || phase === "touchcancel") {
          blockedTouches.delete(id);
          if (phase === "touchend") rememberClick(blockedLegacyClicks, id, touch);
        } else {
          blockedTouches.set(id, touch);
        }
      }
      // TouchEvent cancellation applies to the whole batch; PointerEvents are
      // independent, so mixed batches still deliver the allowed contacts.
      if (blocked && blocked === event.changedTouches.length) swallow(event);
    }, capture);
  }
  for (const phase of ["mousedown", "mouseup", "click", "auxclick", "contextmenu"]) {
    listen(window, phase, (event) => {
      const touchPointer = event.pointerType === "touch";
      if ((touchPointer && (blockedPointers.has(event.pointerId) || blockedClicks.has(event.pointerId))) ||
          (!touchPointer && event.sourceCapabilities?.firesTouchEvents && matchesBlockedClick(event))) {
        swallow(event);
      }
    }, capture);
  }
}

const touchEditSlop = 5;
const minTouchViewSpan = 16;
const touchZoomGate = 0.06;
const touchTwistGate = Math.PI / 15;
const touchTwistTravel = 8;
const fullTurn = 2 * Math.PI;

function samePenSample(a, b) {
  return a.timeStamp === b.timeStamp && a.clientX === b.clientX && a.clientY === b.clientY &&
    a.pressure === b.pressure && a.buttons === b.buttons;
}

export class PenStroke {
  #last;
  #batch = null;
  #pressure = 0;

  constructor(down) {
    this.#last = down;
  }

  acceptMove(event) {
    if (event.timeStamp < this.#last.timeStamp || samePenSample(event, this.#last)) return false;
    this.#last = event;
    this.#batch = null;
    return true;
  }

  // Rounded timestamps can hide real motion. Trim only an exact suffix/prefix match.
  #overlap(samples, start) {
    const previous = this.#batch;
    if (!previous) return samePenSample(samples[start], this.#last) ? 1 : 0;

    const limit = Math.min(previous.length, samples.length - start);
    for (let count = limit; count > 0; count--) {
      if (!samePenSample(samples[start + count - 1], this.#last)) continue;
      let i = 0;
      while (i < count && samePenSample(previous[previous.length - count + i], samples[start + i])) i++;
      if (i === count) return count;
    }
    return 0;
  }

  // Coalesced lists are chronological, but consecutive lists can overlap.
  firstNewMove(samples) {
    const time = this.#last.timeStamp;
    let start = 0;
    while (start < samples.length && samples[start].timeStamp < time) start++;
    if (samples[start]?.timeStamp === time) start += this.#overlap(samples, start);
    if (start < samples.length) {
      this.#last = samples.at(-1);
      this.#batch = samples;
    }
    return start;
  }

  pressure(phase, event) {
    if (event.pressure > 0) this.#pressure = event.pressure;
    if (event.pressure === 0 && (phase === "end" || (phase === "move" && (event.buttons & 1)))) {
      return this.#pressure;
    }
    return event.pressure;
  }
}

export function bindCanvas(canvas, callback) {
  const controller = new AbortController();
  const listen = (target, type, handler, options) => target.addEventListener(type, handler, {
    ...(typeof options === "boolean" ? { capture: options } : options),
    signal: controller.signal,
  });
  if (timingEnabled) {
    const dispatch = callback;
    callback = (...args) => {
      const started = monotonicNow();
      try {
        return dispatch(...args);
      } finally {
        if (["begin", "end"].includes(args[0])) recordWork(args[0], started);
      }
    };
  }
  let active = null;
  let activePointerType = null;
  let lastPenActivity = -Infinity;
  let penContact = null;
  let penPosition = null;
  let penReportedHover = false;
  const penTouchGuardMs = 700;
  let mode = null;
  let strokeMoveSource = null;
  let penStroke = null;
  let mouseGridOrigin = null;
  const canvasTouches = new Map();
  let pendingTouch = null;
  let touchView = null;
  let space = false;
  let alt = false;
  const ring = document.getElementById("brush-hover");
  const ringCenter = ring.firstElementChild;
  let drawnDiameter = 0;
  let cursorFrame = 0;
  const drawBrushCursor = () => {
    cursorFrame = 0;
    if (!penPosition || modalOpen || canvasTool !== "stroke" || !brushCursorDiameter || space || alt ||
        (mode !== null && mode !== "stroke") ||
        document.elementFromPoint(penPosition.clientX, penPosition.clientY) !== canvas) {
      ring.style.visibility = "hidden";
      return;
    }
    const rect = canvas.getBoundingClientRect();
    const diameter = Math.max(2, brushCursorDiameter);
    if (diameter !== drawnDiameter) {
      for (const circle of ringCenter.children) circle.setAttribute("r", diameter / 2);
      drawnDiameter = diameter;
    }
    ringCenter.setAttribute("transform", `translate(${penPosition.clientX - rect.left} ${penPosition.clientY - rect.top})`);
    ring.style.visibility = "visible";
  };
  updateBrushCursor = () => {
    if (!cursorFrame && (penPosition || ring.style.visibility === "visible")) {
      cursorFrame = requestAnimationFrame(drawBrushCursor);
    }
  };
  const leavePen = () => {
    penPosition = null;
    penReportedHover = false;
    if (penContact === null) lastPenActivity = -Infinity;
    updateBrushCursor();
  };
  let pickerEvent = null;
  let pickerFrame = 0;
  let pickerTime = 0;
  const clearPicker = () => {
    cancelAnimationFrame(pickerFrame);
    pickerFrame = 0;
    pickerEvent = null;
  };
  const flushPicker = () => {
    pickerFrame = 0;
    if (active === null || mode !== "pick" || !pickerEvent) return;
    if (performance.now() - pickerTime < 33) {
      pickerFrame = requestAnimationFrame(flushPicker);
      return;
    }
    pickerTime = performance.now();
    const event = pickerEvent;
    pickerEvent = null;
    send("pickMove", event);
  };
  const local = (event, rect = canvas.getBoundingClientRect()) => [
    event.clientX - rect.left,
    event.clientY - rect.top,
  ];
  // Last CanvasInput argument; view-only callbacks omit it.
  const mouseGridFlag = 1;
  const shiftFlag = 2;
  const send = (phase, event, rect = canvas.getBoundingClientRect()) => {
    const [x, y] = local(event, rect);
    const pen = event.pointerType === "pen";
    if (phase === "begin" && canvasTool === "stroke" && event.pointerType === "mouse") {
      mouseGridOrigin = rect;
    }
    const mouseGrid = Number.isInteger(event.clientX) && Number.isInteger(event.clientY) &&
      mouseGridOrigin !== null && mouseGridOrigin.left === rect.left &&
      mouseGridOrigin.top === rect.top;
    if (!mouseGrid || phase === "end") mouseGridOrigin = null;
    const pressure = pen ? (penStroke?.pressure(phase, event) ?? event.pressure) : 1;
    callback(
      phase,
      x,
      y,
      pressure,
      event.timeStamp,
      pen,
      (mouseGrid ? mouseGridFlag : 0) | (event.shiftKey ? shiftFlag : 0),
    );
  };
  const releaseActivePointer = (
    phase = mode === "rotate" ? "rotateCancel" : mode === "pan" ? "panEnd" : "cancel",
    timeStamp = 0,
  ) => {
    clearPicker();
    mouseGridOrigin = null;
    const captured = active;
    active = null;
    activePointerType = null;
    mode = null;
    strokeMoveSource = null;
    penStroke = null;
    try {
      callback(phase, 0, 0, 0, timeStamp, false);
    } finally {
      if (canvas.hasPointerCapture(captured)) canvas.releasePointerCapture(captured);
    }
  };
  const releaseCapture = (id) => {
    if (canvas.hasPointerCapture(id)) canvas.releasePointerCapture(id);
  };
  const sampleTouchView = () => {
    const view = touchView;
    view.frame = 0;
    const a = canvasTouches.get(view.first);
    const b = canvasTouches.get(view.second);
    const rect = canvas.getBoundingClientRect();
    const x = (a.clientX + b.clientX) / 2 - rect.left;
    const y = (a.clientY + b.clientY) / 2 - rect.top;
    const dx = b.clientX - a.clientX;
    const dy = b.clientY - a.clientY;
    const span = Math.hypot(dx, dy);
    if (!Number.isFinite(x) || !Number.isFinite(y) || !Number.isFinite(span)) return;

    if (!view.startSpan) {
      if (span < minTouchViewSpan) return;
      view.startSpan = span;
      view.previous = [dx, dy];
      callback("touchViewBegin", x, y, 1, 0, false);
      return;
    }

    const zoom = span / view.startSpan;
    if (view.decision === "pending" && Math.abs(zoom - 1) >= touchZoomGate) {
      view.decision = "zoom";
    }
    if (span >= minTouchViewSpan) {
      if (view.previous && view.decision !== "zoom") {
        const [px, py] = view.previous;
        const dot = px * dx + py * dy;
        const cross = px * dy - py * dx;
        // A chord crossing the minimum-span circle is a finger crossover, not a twist.
        const crossed = dot < 0 && Math.abs(cross) < minTouchViewSpan * Math.hypot(dx - px, dy - py);
        if (!crossed) view.twist += Math.atan2(cross, dot);
      }
      view.previous = [dx, dy];
      view.scale = Math.max(1 / 128, Math.min(128, zoom));
      if (view.decision === "pending") {
        const deadzone = Math.max(touchTwistGate, touchTwistTravel / view.startSpan);
        if (Math.abs(view.twist) >= deadzone) {
          view.decision = "rotate";
          view.deadzone = Math.sign(view.twist) * deadzone;
        }
      }
    } else {
      view.previous = null;
    }
    let angle = 0;
    if (view.decision === "rotate") {
      // Bound the accumulator without changing the resulting orientation.
      if (Math.abs(view.twist) > 4 * fullTurn) view.twist %= fullTurn;
      angle = view.twist - view.deadzone;
    }
    callback("touchViewMove", x, y, view.scale, angle, false);
  };
  const endTouchInput = (finish = false) => {
    pendingTouch = null;
    const view = touchView;
    if (!view) return;
    if (view.frame) {
      cancelAnimationFrame(view.frame);
      if (finish) sampleTouchView();
      if (touchView !== view) return;
    }
    touchView = null;
    if (view.startSpan) callback("touchViewEnd", 0, 0, 0, 0, false);
  };

  const sendStrokeMoves = (event) => {
    if (modalOpen || event.pointerId !== active || mode !== "stroke") return;
    if (penStroke && event.pressure === 0 && !(event.buttons & 1)) return;
    // Raw updates precede their duplicate pointermove; first delivery also permits fallback.
    strokeMoveSource ??= event.type;
    if (strokeMoveSource !== event.type) return;
    const samples = event.getCoalescedEvents?.();
    if (!samples?.length) {
      if (!penStroke || penStroke.acceptMove(event)) send("move", event);
      return;
    }
    if (samples.length > 256) {
      releaseActivePointer("overflow", event.timeStamp);
      return;
    }
    // The parent can have less precision than its samples; don't append it.
    const start = penStroke ? penStroke.firstNewMove(samples) : 0;
    if (start === samples.length) return;
    const rect = canvas.getBoundingClientRect();
    for (let i = start; i < samples.length; i++) {
      if (event.pointerId !== active || mode !== "stroke") break;
      send("move", samples[i], rect);
    }
  };
  listen(canvas, "contextmenu", (event) => event.preventDefault());
  const observePen = (event) => {
    if (event.pointerType !== "pen") return;
    const { pointerId, type, target, clientX, clientY } = event;
    if (type === "pointercancel" || type === "lostpointercapture") {
      if (penContact === pointerId) penContact = null;
      else if (type === "lostpointercapture") return;
      if (penPosition?.pointerId === pointerId) leavePen();
      if (penContact === null && !penPosition) lastPenActivity = -Infinity;
      return;
    }
    if (type === "pointerout") {
      if (target === canvas) leavePen();
      return;
    }
    const overCanvas = target === canvas &&
      (active !== pointerId || document.elementFromPoint(clientX, clientY) === canvas);
    if (type === "pointerup" && penContact === pointerId) penContact = null;
    if (overCanvas) {
      if (type === "pointerdown") penContact = pointerId;
      if (type === "pointermove" && event.buttons === 0) penReportedHover = true;
      // Without hover or a boundary event after lift, keep only the Auto canvas cooldown.
      penPosition = type === "pointerup" && !penReportedHover ? null : event;
      alt = event.altKey;
      lastPenActivity = performance.now();
      endTouchInput();
      if (activePointerType === "touch") releaseActivePointer();
      updateBrushCursor();
    } else if (penPosition?.pointerId === pointerId || type === "pointerup") {
      leavePen();
    }
  };
  for (const phase of ["pointerover", "pointerout", "pointerdown", "pointermove",
                       "pointerup", "pointercancel", "lostpointercapture"]) {
    listen(window, phase, observePen, true);
  }
  installPalmRejection((target, x, y) => {
    const penNear = penPosition !== null || penContact !== null;
    if (target === canvas) {
      return penNear || (canvasInputMode === "auto" &&
        performance.now() - lastPenActivity < penTouchGuardMs);
    }
    // The GPUI canvas owns the panel rectangles, not overlapping HTML shell controls.
    return penNear && target instanceof HTMLCanvasElement &&
      protectedTouchBounds.some(([left, top, right, bottom]) =>
        x >= left && x < right && y >= top && y < bottom);
  }, listen);
  // Chromium may report raw updates in parent coordinates inside an iframe.
  // Coalesced pointermove samples stay in the same space as down and up.
  if (!framed && window.isSecureContext && "onpointerrawupdate" in window) {
    listen(canvas, "pointerrawupdate", sendStrokeMoves);
  }
  const beginPointer = (event) => {
    document.activeElement?.blur();
    canvas.focus({ preventScroll: true });
    active = event.pointerId;
    activePointerType = event.pointerType;
    strokeMoveSource = null;
    mode =
      event.button !== 1 && space && event.shiftKey && !event.altKey
        ? "rotate"
        : event.button === 1 || space || canvasTool === "pan"
        ? "pan"
        : event.altKey || canvasTool === "pick" ? "pick" : "stroke";
    penStroke = activePointerType === "pen" && mode === "stroke" && canvasTool === "stroke"
      ? new PenStroke(event) : null;
    updateBrushCursor();
    if (activePointerType !== "touch") canvas.setPointerCapture(active);
    send(mode === "rotate" ? "rotateBegin" : mode === "pan" ? "panBegin" : mode === "pick" ? "pickBegin" : "begin", event);
  };
  listen(canvas, "pointerdown", (event) => {
    if (modalOpen || ![0, 1].includes(event.button)) return;
    if (event.pointerType !== "touch") {
      if (active !== null || !event.isPrimary) return;
      event.preventDefault();
      endTouchInput();
      beginPointer(event);
      return;
    }

    event.preventDefault();
    const id = event.pointerId;
    canvasTouches.set(id, event);
    // Keep even trailing contacts captured until their own up/cancel, including
    // if they leave the iframe after the pair or a provisional edit ends.
    canvas.setPointerCapture(id);
    if (active !== null || touchView) return;
    if (pendingTouch) {
      touchView = {
        first: pendingTouch.pointerId, second: id, frame: 0, startSpan: 0,
        scale: 1, twist: 0, deadzone: 0, decision: "pending", previous: null,
      };
      pendingTouch = null;
      sampleTouchView();
    } else if (canvasTouches.size === 1) {
      // A tap or movement commits single-finger input; a second finger before
      // then goes straight to navigation without any edit to undo.
      pendingTouch = event;
    }
  });
  listen(canvas, "pointermove", (event) => {
    if (event.pointerType === "touch" && canvasTouches.has(event.pointerId)) {
      canvasTouches.set(event.pointerId, event);
      if (touchView && (event.pointerId === touchView.first || event.pointerId === touchView.second)) {
        if (!touchView.frame) touchView.frame = requestAnimationFrame(sampleTouchView);
        return;
      }
      if (pendingTouch?.pointerId === event.pointerId && canvasInputMode !== "pen" &&
          Math.hypot(event.clientX - pendingTouch.clientX, event.clientY - pendingTouch.clientY) >= touchEditSlop) {
        const down = pendingTouch;
        pendingTouch = null;
        beginPointer(down);
      }
    }
    if (modalOpen || event.pointerId !== active) return;
    event.preventDefault();
    if (mode === "rotate") {
      send("rotateMove", event);
      return;
    }
    if (mode === "pan") {
      send("panMove", event);
      return;
    }
    if (mode === "pick") {
      pickerEvent = event;
      if (!pickerFrame) pickerFrame = requestAnimationFrame(flushPicker);
      return;
    }
    sendStrokeMoves(event);
  });
  const finishPointer = (event) => {
    clearPicker();
    send(mode === "rotate" ? "rotateEnd" : mode === "pan" ? "panEnd" : mode === "pick" ? "pickEnd" : "end", event);
    active = null;
    activePointerType = null;
    mode = null;
    strokeMoveSource = null;
    penStroke = null;
    updateBrushCursor();
    releaseCapture(event.pointerId);
  };
  listen(canvas, "pointerup", (event) => {
    if (!modalOpen && event.pointerId === active) finishPointer(event);
  });
  for (const phase of ["pointerup", "pointercancel", "lostpointercapture"]) {
    listen(window, phase, (event) => {
      const id = event.pointerId;
      if (!canvasTouches.has(id) || event.pointerType !== "touch") return;
      if (touchView && (id === touchView.first || id === touchView.second)) {
        endTouchInput(phase === "pointerup");
      } else if (pendingTouch?.pointerId === id) {
        if (phase === "pointerup" && !modalOpen && canvasInputMode !== "pen") {
          const down = pendingTouch;
          pendingTouch = null;
          beginPointer(down);
          if (active === id) finishPointer(event);
        } else {
          endTouchInput();
        }
      }
      canvasTouches.delete(id);
    }, true);
  }
  const cancel = () => {
    space = false;
    endTouchInput();
    if (active !== null) releaseActivePointer();
    updateBrushCursor();
  };
  cancelCanvasGesture = cancel;
  const cancelActivePointer = (event) => {
    if (event.pointerId !== active) return;
    cancel();
  };
  listen(canvas, "nyati-hide-canvas", () => {
    leavePen();
    cancel();
  });
  listen(canvas, "pointercancel", cancelActivePointer);
  listen(canvas, "lostpointercapture", cancelActivePointer);
  const loseInput = () => {
    alt = false;
    penContact = null;
    leavePen();
    cancel();
    for (const id of canvasTouches.keys()) releaseCapture(id);
    canvasTouches.clear();
  };
  listen(window, "blur", loseInput);
  listen(document, "visibilitychange", () => {
    if (document.hidden) loseInput();
  });
  listen(canvas, 
    "wheel",
    (event) => {
      event.preventDefault();
      if (modalOpen || active !== null || touchView) return;
      const [x, y] = local(event);
      callback("zoom", x, y, Math.max(-120, Math.min(120, event.deltaY)), 0, false);
    },
    { passive: false },
  );
  listen(window, "keydown", (event) => {
    if (modalOpen) {
      const key = event.key.toLowerCase();
      if (key === "escape") {
        event.preventDefault();
        event.stopPropagation();
        callback("dismissModal", 0, 0, 0, 0, false);
      } else if (
        (event.ctrlKey || event.metaKey) &&
        ["s", "z", "y"].includes(key)
      ) {
        event.preventDefault();
      }
      return;
    }
    if (
      ["INPUT", "SELECT", "TEXTAREA"].includes(event.target.tagName) ||
      event.target.isContentEditable
    )
      return;
    if (event.code === "Space") {
      space = true;
      updateBrushCursor();
      event.preventDefault();
      return;
    }
    const key = event.key.toLowerCase();
    if (key === "alt") {
      alt = true;
      updateBrushCursor();
    }
    if (key === "escape") {
      cancel();
      return;
    }
  });
  listen(window, "keyup", (event) => {
    if (event.code === "Space") space = false;
    if (event.key === "Alt") alt = false;
    updateBrushCursor();
  });
  const resize = new ResizeObserver(() => {
    mouseGridOrigin = null;
    callback("resize", 0, 0, 0, 0, false);
    updateBrushCursor();
  });
  resize.observe(canvas);
  const cursorUpdater = updateBrushCursor;
  return () => {
    controller.abort();
    resize.disconnect();
    if (cursorFrame) cancelAnimationFrame(cursorFrame);
    if (cancelCanvasGesture === cancel) cancelCanvasGesture = undefined;
    if (updateBrushCursor === cursorUpdater) updateBrushCursor = undefined;
  };
}
