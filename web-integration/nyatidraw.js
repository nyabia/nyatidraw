const CHANNEL = "nyatidraw";
const VERSION = 1;
const STARTUP_TIMEOUT_MS = 60000;
const ACCEPTANCE_TIMEOUT_MS = 12000;
const MAX_IMAGE_BYTES = 96 * 1024 * 1024;
const UI_KEYS = ["toolbar", "tools", "brush", "colors", "layers", "history", "navigator"];
const TOOLS = new Set(["pen", "pencil2h", "pencil2b", "brush", "eraser"]);

function editorUrl(value, mode, session) {
  const url = new URL(value ?? "../", import.meta.url);
  if ((url.protocol !== "https:" && !(url.protocol === "http:" && ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)))
      || url.origin === "null" || url.username || url.password) {
    throw new Error("The editor URL must be HTTPS or a localhost development URL without credentials.");
  }
  if (location.origin === "null" || (location.protocol !== "https:"
      && !(location.protocol === "http:" && ["localhost", "127.0.0.1", "[::1]"].includes(location.hostname)))) {
    throw new Error("Serve the host page over HTTPS or localhost; file: pages cannot embed NyatiDraw.");
  }
  url.searchParams.set("nyatiMode", mode);
  url.searchParams.set("hostOrigin", location.origin);
  url.searchParams.set("session", session);
  return url;
}

function validateConfig(input = {}) {
  if (!input || typeof input !== "object" || Array.isArray(input)) throw new TypeError("config must be an object");
  const canvas = input.canvas ?? {};
  const ui = input.ui ?? {};
  if (!canvas || typeof canvas !== "object" || Array.isArray(canvas)) throw new TypeError("config.canvas must be an object");
  if (!ui || typeof ui !== "object" || Array.isArray(ui)) throw new TypeError("config.ui must be an object");
  const width = canvas.width ?? 1024;
  const height = canvas.height ?? 768;
  if (!Number.isInteger(width) || !Number.isInteger(height) || width < 1 || height < 1
      || width > 4096 || height > 4096 || width * height > 16777216) {
    throw new RangeError("Canvas must be 1–4096 px per side and at most 16,777,216 pixels.");
  }
  const background = canvas.background;
  if (background !== undefined && background !== "white" && background !== "transparent") {
    throw new RangeError("Canvas background must be white or transparent.");
  }
  const tool = input.tool ?? "pen";
  const size = input.size ?? 10;
  const color = input.color ?? "#000000";
  const opacity = input.opacity ?? 1;
  if (!TOOLS.has(tool)) throw new RangeError("Unknown initial tool.");
  const maxSize = tool.startsWith("pencil") ? 200 : 2000;
  if (typeof size !== "number" || !Number.isFinite(size) || size < 0.1 || size > maxSize) throw new RangeError(`Brush size must be 0.1–${maxSize}.`);
  if (typeof color !== "string" || !/^#[0-9a-fA-F]{6}$/.test(color)) throw new RangeError("Color must be #RRGGBB.");
  if (typeof opacity !== "number" || !Number.isFinite(opacity) || opacity < 0.01 || opacity > 1) throw new RangeError("Opacity must be 0.01–1.");
  for (const key of Object.keys(ui)) {
    if (!UI_KEYS.includes(key) || typeof ui[key] !== "boolean") throw new TypeError(`Unsupported UI setting: ${key}`);
  }
  if (input.exportFormat !== undefined && !["png", "webp"].includes(input.exportFormat)) throw new RangeError("exportFormat must be png or webp.");
  if (input.animation !== undefined && (typeof input.animation !== "boolean" || (input.animation && input.exportFormat !== "webp"))) throw new RangeError("animation requires a WebP result.");
  return {
    canvas: { width, height, ...(background === undefined ? {} : { background }) },
    tool, size, color, opacity,
    ...(input.exportFormat === "webp" ? { exportFormat: "webp" } : {}),
    ...(input.animation === true ? { animation: true } : {}),
    ui: Object.fromEntries(UI_KEYS.map(key => [key, ui[key] ?? true])),
  };
}

function validWebP(view, width, height, animation) {
  const size = view.byteLength;
  const le = p => view.getUint32(p, true);
  const u24 = p => le(p) & 0xffffff;
  const tag = p => view.getUint32(p);
  function lossless(p, end) {
    if (end - p < 14 || tag(p) !== 0x5650384c) return false;
    const n = le(p + 4), bits = le(p + 9);
    return n >= 5 && p + 8 + n + n % 2 === end && view.getUint8(p + 8) === 0x2f &&
      bits >>> 29 === 0 && (bits & 0x3fff) + 1 === width && ((bits >>> 14) & 0x3fff) + 1 === height;
  }
  if (tag(0) !== 0x52494646 || le(4) !== size - 8 || tag(8) !== 0x57454250) return false;
  if (tag(12) === 0x5650384c) return lossless(12, size);
  if (!animation || size < 44 || tag(12) !== 0x56503858 || le(16) !== 10 ||
      le(20) !== 0x12 || u24(24) + 1 !== width || u24(27) + 1 !== height ||
      tag(30) !== 0x414e494d || le(34) !== 6) return false;
  let frames = 0;
  for (let p = 44; p < size;) {
    if (size - p < 38 || tag(p) !== 0x414e4d46) return false;
    const end = p + 8 + le(p + 4);
    if (end > size || u24(p + 8) !== 0 || u24(p + 11) !== 0 ||
        u24(p + 14) + 1 !== width || u24(p + 17) + 1 !== height ||
        !u24(p + 20) || view.getUint8(p + 23) !== 2 || !lossless(p + 24, end)) return false;
    if (++frames > 256 || frames * width * height > 64000000) return false;
    p = end;
  }
  return frames >= 2;
}

function checkedImage(message, format, animation) {
  const { bytes, width, height, mime, requestId } = message;
  if (typeof requestId !== "string" || !/^[A-Za-z0-9_-]{1,128}$/.test(requestId)
      || mime !== `image/${format}` || !(bytes instanceof ArrayBuffer)
      || bytes.byteLength < (format === "png" ? 33 : 25) || bytes.byteLength > MAX_IMAGE_BYTES
      || !Number.isInteger(width) || !Number.isInteger(height)
      || width < 1 || height < 1 || width > 4096 || height > 4096
      || width * height > 16777216) {
    throw new Error(`Invalid ${format.toUpperCase()} result metadata.`);
  }
  const view = new DataView(bytes);
  if (format === "webp") {
    if (!validWebP(view, width, height, animation)) {
      throw new Error("Invalid lossless WebP header or dimensions.");
    }
  } else if (view.getUint32(0) !== 0x89504e47 || view.getUint32(4) !== 0x0d0a1a0a
      || view.getUint32(8) !== 13 || view.getUint32(12) !== 0x49484452
      || view.getUint32(16) !== width || view.getUint32(20) !== height) {
    throw new Error("Invalid PNG header or dimensions.");
  }
  return { requestId, mime, filename: `drawing.${format}`, width, height, bytes, blob: new Blob([bytes], { type: mime }) };
}

function acceptBeforeDeadline(callback) {
  const controller = new AbortController();
  let timer;
  const deadline = new Promise((_, reject) => {
    timer = setTimeout(() => {
      controller.abort();
      reject(new Error("Host acceptance timed out after 12 seconds. Try Done again or download from the editor."));
    }, ACCEPTANCE_TIMEOUT_MS);
  });
  return Promise.race([Promise.resolve().then(() => callback(controller.signal)), deadline])
    .finally(() => clearTimeout(timer));
}

function createSession({ mode, url, config, recoveryKey, onComplete, onCancel, onError, onClose, attach }) {
  if (typeof onComplete !== "function") throw new TypeError("onComplete(result) is required to accept the image.");
  if (onCancel != null && typeof onCancel !== "function") throw new TypeError("onCancel must be a function.");
  if (onError != null && typeof onError !== "function") throw new TypeError("onError must be a function.");
  if (onClose != null && typeof onClose !== "function") throw new TypeError("onClose must be a function.");
  if (recoveryKey !== undefined
      && (typeof recoveryKey !== "string" || recoveryKey.length !== 32 || /[^0-9a-f]/.test(recoveryKey))) {
    throw new TypeError("recoveryKey must contain exactly 32 lowercase hexadecimal characters.");
  }
  const session = [...crypto.getRandomValues(new Uint8Array(16))].map(x => x.toString(16).padStart(2, "0")).join("");
  const target = editorUrl(url, mode, session);
  const initial = validateConfig(config);
  const { background, ...canvas } = initial.canvas;
  const frameOrPopup = attach(target.href);
  if (!frameOrPopup) throw new Error("Popup blocked. Open it directly from a user click, and allow popups for this site.");
  const source = mode === "embed" ? frameOrPopup.contentWindow : frameOrPopup;
  if (!source) throw new Error("Could not access the editor window.");
  let state = "starting";
  let pendingRequestId = null;
  let acceptedRequestId = null;
  let recoveryEnabled = false;
  let attachmentConfirmed = false;
  let busy = false;
  let settleReady;
  let failReady;
  const ready = new Promise((resolve, reject) => { settleReady = resolve; failReady = reject; });
  const report = (error) => {
    if (state === "starting") {
      state = "failed";
      cleanup();
      failReady(error);
    }
    onError?.(error);
  };
  const post = (message) => {
    try { source.postMessage({ channel: CHANNEL, version: VERSION, session, ...message }, target.origin); }
    catch (error) { report(new Error(`Editor message channel unavailable: ${error.message}`)); }
  };
  const startupTimer = setTimeout(() => {
    if (state === "starting") report(new Error("Editor did not become ready. Check its URL, WebGPU support, and popup/COOP policy. The editor remains open for a manual download."));
  }, STARTUP_TIMEOUT_MS);
  const popupPoll = mode === "popup" ? setInterval(() => {
    if (frameOrPopup.closed && state !== "closed") {
      const wasStarting = state === "starting";
      state = "closed";
      cleanup();
      if (wasStarting) failReady(new Error("Editor window closed or its opener was isolated before it became ready. Check popup and COOP policy."));
      onClose?.({ reason: "window-closed" });
    }
  }, 500) : null;

  function cleanup() {
    clearTimeout(startupTimer);
    if (popupPoll) clearInterval(popupPoll);
    window.removeEventListener("message", onMessage);
  }

  async function acceptResult(message) {
    if (busy || state !== "active") return;
    let result;
    try { result = checkedImage(message, initial.exportFormat ?? "png", initial.animation); }
    catch (error) {
      post({ type: "error", requestId: message.requestId, message: error.message });
      report(error);
      return;
    }
    if (result.requestId === acceptedRequestId) {
      post({ type: "ack", requestId: result.requestId, ...(attachmentConfirmed ? { attached: true } : {}) });
      return;
    }
    busy = true;
    try {
      const accepted = await acceptBeforeDeadline(signal => onComplete({ ...result, signal }));
      if (state !== "active") return;
      acceptedRequestId = result.requestId;
      pendingRequestId = result.requestId;
      attachmentConfirmed = recoveryEnabled && accepted?.attached === true;
      post({ type: "ack", requestId: result.requestId, ...(attachmentConfirmed ? { attached: true } : {}) });
    } catch (error) {
      if (state !== "active") return;
      const reason = error instanceof Error ? error.message : String(error);
      post({ type: "error", requestId: result.requestId, message: reason.slice(0, 500) });
      report(new Error(`Host did not accept the image: ${reason}`));
    } finally { busy = false; }
  }

  function onMessage(event) {
    const message = event.data;
    if (event.source !== source || event.origin !== target.origin || !message
        || typeof message !== "object" || message.channel !== CHANNEL
        || message.version !== VERSION || message.session !== session
        || typeof message.type !== "string") return;
    if (message.type === "ready" && state === "starting") {
      if (initial.exportFormat === "webp" && message.supportsWebP !== true) {
        report(new Error("This editor does not support WebP results. Open a new session with PNG or update the editor."));
        return;
      }
      if (initial.animation && message.supportsAnimatedWebP !== true) {
        report(new Error("This editor does not support animated WebP. Open a new still-image session or update the editor."));
        return;
      }
      recoveryEnabled = recoveryKey !== undefined && message.supportsRecovery === true;
      const initialCanvas = message.supportsCanvasBackground === true && background !== undefined ? initial.canvas : canvas;
      post({ type: "init", config: { ...initial, canvas: initialCanvas }, ...(recoveryEnabled ? { recoveryKey } : {}) });
    } else if (message.type === "initialized" && state === "starting") {
      state = "active";
      clearTimeout(startupTimer);
      settleReady(handle);
    } else if (message.type === "complete") {
      void acceptResult(message);
    } else if (message.type === "cancel" && state === "active") {
      if (typeof message.requestId !== "string" || !/^[A-Za-z0-9_-]{1,128}$/.test(message.requestId) || busy) return;
      busy = true;
      acceptBeforeDeadline(signal => onCancel?.({ signal })).then(() => {
        if (state !== "active") return;
        pendingRequestId = message.requestId;
        post({ type: "ack", requestId: message.requestId });
      }, error => {
        if (state !== "active") return;
        const reason = error instanceof Error ? error.message : String(error);
        post({ type: "error", requestId: message.requestId, message: reason.slice(0, 500) });
        report(new Error(`Host did not accept cancellation: ${reason}`));
      }).finally(() => { busy = false; });
    } else if (message.type === "closed" && state === "active" && message.requestId === pendingRequestId) {
      state = "closed";
      cleanup();
      if (mode === "embed") frameOrPopup.remove();
      onClose?.({ reason: message.requestId === acceptedRequestId ? "completed" : "cancelled" });
    } else if (message.type === "error") {
      const error = new Error(typeof message.message === "string" ? message.message : "Editor reported an error.");
      report(error);
    }
  }

  window.addEventListener("message", onMessage);
  const handle = {
    mode,
    element: mode === "embed" ? frameOrPopup : null,
    window: mode === "popup" ? frameOrPopup : null,
    ready,
    dispose() {
      if (state === "closed") return;
      const wasStarting = state === "starting";
      state = "closed";
      cleanup();
      if (mode === "embed") frameOrPopup.remove();
      else frameOrPopup.close();
      if (wasStarting) failReady(new Error("Editor session disposed before it became ready."));
      onClose?.({ reason: "disposed" });
    },
  };
  return handle;
}

export function mountNyatiIframe(container, options = {}) {
  if (!(container instanceof Element)) throw new TypeError("container must be a DOM element.");
  return createSession({
    ...options,
    mode: "embed",
    url: options.editorUrl,
    attach(href) {
      const iframe = document.createElement("iframe");
      iframe.title = "NyatiDraw editor";
      iframe.src = href;
      iframe.setAttribute("sandbox", "allow-scripts allow-same-origin allow-downloads");
      iframe.style.cssText = "display:block;width:100%;height:100%;border:0";
      container.append(iframe);
      return iframe;
    },
  });
}

export function openNyatiPopup(options = {}) {
  return createSession({
    ...options,
    mode: "popup",
    url: options.editorUrl,
    attach(href) {
      const popup = window.open(href, "_blank", "popup,width=1280,height=900,resizable=yes,scrollbars=yes");
      popup?.focus();
      return popup;
    },
  });
}
