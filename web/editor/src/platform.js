const slot = document.getElementById("drawing-canvas-slot");
const status = document.getElementById("startup-status");
const dialog = document.getElementById("project-dialog");
const bar = document.getElementById("integration");
const canvasDialog = document.getElementById("canvas-dimensions-dialog");
const dimensions = [...canvasDialog.querySelectorAll("input")];
const sizeTitle = canvasDialog.querySelector("h2");
const sizeHelp = canvasDialog.querySelector("#canvas-dimensions-help");
const sizeSource = canvasDialog.querySelector("[data-size-source]");
const sizeError = canvasDialog.querySelector("[data-error]");
const sizeMore = canvasDialog.querySelector("[data-more-presets]");
const sizeUndo = canvasDialog.querySelector('[data-size-action="undo"]');
const sizeScale = [...canvasDialog.querySelectorAll('[data-size-action="scale"]')];
const sizeCrop = canvasDialog.querySelector('[data-size-action="crop"]');
const sizeApply = canvasDialog.querySelector("[data-size-apply]");
const sizeFieldsets = [...canvasDialog.querySelectorAll("fieldset")];
const sizePresets = canvasDialog.querySelector("[data-presets]");
const noticeBox = document.getElementById("notice");
const hostAction = document.getElementById("host-action");
const copy = hostAction.querySelector('[data-action="host-copy"]');
const png = hostAction.querySelector('[data-action="host-png"]');
const download = hostAction.querySelector("a");
const shareFile = hostAction.querySelector("[data-share-file]");
let downloadExpiry;
let previousBounds = "";
let previousModal = "";
let viewportBox = [0, 0, 0, 0];
let quickTools = [];
let overlayBounds = [];

export function position_canvas(x, y, width, height) {
  const css = `left:${x}px;top:${y}px;width:${Math.max(0, width)}px;height:${Math.max(0, height)}px`;
  if (previousBounds !== css) {
    slot.style.cssText = css;
    document.body.style.setProperty("--drawing-top", `${y}px`);
    viewportBox = [x, y, width, height];
    previousBounds = css;
    updateCanvasClip();
  }
}

export function publish_protected_touch_bounds(width, height, edges) {
  const detail = [];
  if (edges.length) {
    // The GPUI platform attaches its chrome canvas directly to the body.
    // Use its client-space rectangle, not the separate drawing surface.
    const rect = document.querySelector("body > canvas").getBoundingClientRect();
    const sx = rect.width / width;
    const sy = rect.height / height;
    for (let i = 0; i < edges.length; i += 4) {
      detail.push([
        rect.left + edges[i] * sx, rect.top + edges[i + 1] * sy,
        rect.left + edges[i + 2] * sx, rect.top + edges[i + 3] * sy,
      ]);
    }
  }
  window.dispatchEvent(new CustomEvent("nyati-palm-regions", { detail }));
}

// GPUI maps pen to mouse, so defer its press only on a registered scrollport.
export function install_pen_scroll(route) {
  let active;
  const replayed = new WeakSet();
  const options = { capture: true, passive: false };
  const swallow = (event) => {
    event.preventDefault();
    event.stopImmediatePropagation();
  };
  const position = (canvas, event) => {
    const { left, top } = canvas.getBoundingClientRect();
    return [event.clientX - left, event.clientY - top];
  };
  const replay = (canvas, original) => {
    const event = new PointerEvent(original.type, {
      bubbles: true, cancelable: true,
      pointerId: original.pointerId, pointerType: "pen", isPrimary: true,
      clientX: original.clientX, clientY: original.clientY,
      button: original.button, buttons: original.buttons, pressure: original.pressure,
      altKey: original.altKey, ctrlKey: original.ctrlKey,
      shiftKey: original.shiftKey, metaKey: original.metaKey,
    });
    replayed.add(event);
    canvas.dispatchEvent(event);
  };
  const cancel = () => {
    if (!active) return;
    route(3, active.down.pointerId, 0, 0);
    active = undefined;
  };

  window.addEventListener("pointerdown", (event) => {
    const canvas = event.target;
    if (active || replayed.has(event) || event.pointerType !== "pen" ||
        !event.isPrimary || event.button !== 0 || !canvas.matches?.("body > canvas")) return;
    if (!route(0, event.pointerId, ...position(canvas, event))) return;
    active = { canvas, down: event };
    swallow(event);
    // Synthetic PointerEvents lack an active browser pointer; real Pencil
    // contacts (including ones that leave the iframe) stay with this canvas.
    try { canvas.setPointerCapture(event.pointerId); } catch {}
  }, options);

  for (const phase of ["pointermove", "pointerup", "pointercancel", "lostpointercapture"]) {
    window.addEventListener(phase, (event) => {
      if (!active || replayed.has(event) || event.pointerType !== "pen" ||
          event.pointerId !== active.down.pointerId) return;
      swallow(event);
      const { canvas, down } = active;
      if (phase === "pointermove") {
        route(1, event.pointerId, ...position(canvas, event));
      } else if (phase === "pointerup") {
        active = undefined;
        if (route(2, event.pointerId, ...position(canvas, event)) === 2) {
          replay(canvas, down);
          replay(canvas, event);
        }
      } else {
        cancel();
      }
    }, options);
  }
  window.addEventListener("blur", cancel);
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) cancel();
  });
  installHtmlPenScroll();
}

function installHtmlPenScroll() {
  let active;
  let suppressClick;
  const options = { capture: true, passive: false };
  const cancel = () => { active = undefined; };
  const isPen = (event) => event.pointerType === "pen" && event.isPrimary;
  const isScrollable = (overflow) => overflow === "auto" || overflow === "scroll";

  window.addEventListener("pointerdown", (event) => {
    if (!isPen(event) || event.button !== 0) return;
    cancel();
    suppressClick = undefined;
    const target = event.target;
    if (!target.closest?.("dialog, #integration") ||
        target.closest("input, textarea, select, [contenteditable], [draggable=true]")) return;
    for (const port of event.composedPath()) {
      if (!(port instanceof HTMLElement)) break;
      const style = getComputedStyle(port);
      const x = isScrollable(style.overflowX) && port.scrollWidth > port.clientWidth;
      const y = isScrollable(style.overflowY) && port.scrollHeight > port.clientHeight;
      if (!x && !y) continue;
      active = { port, id: event.pointerId, x, y, startX: event.clientX, startY: event.clientY };
      break;
    }
  }, options);

  for (const phase of ["pointermove", "pointerup"]) {
    window.addEventListener(phase, (event) => {
      if (!active || !isPen(event) || event.pointerId !== active.id) return;
      const { port, x, y, startX, startY } = active;
      const dx = event.clientX - startX, dy = event.clientY - startY;
      if (Math.max(Math.abs(dx), Math.abs(dy)) >= 5) suppressClick = active.id;
      let axis = active.axis;
      if (!axis) {
        if (x && Math.abs(dx) >= 5 && (!y || Math.abs(dx) >= Math.abs(dy))) axis = "x";
        else if (y && Math.abs(dy) >= 5) axis = "y";
        if (axis && phase === "pointermove") {
          // HTML buttons keep real, trusted taps. Only a drag takes capture
          // away from a button so its release cannot activate the button.
          try { port.setPointerCapture(event.pointerId); } catch {}
        }
      }
      if (axis && port.isConnected) {
        if (axis === "x") port.scrollLeft += dx - (active.dx ?? 0);
        else port.scrollTop += dy - (active.dy ?? 0);
        active.axis = axis;
        active.dx = dx;
        active.dy = dy;
        event.preventDefault();
      }
      if (phase === "pointerup") cancel();
    }, options);
  }

  window.addEventListener("click", (event) => {
    if (isPen(event) && event.pointerId === suppressClick) {
      event.preventDefault();
      event.stopImmediatePropagation();
      suppressClick = undefined;
    }
  }, options);
  for (const phase of ["pointercancel", "lostpointercapture"]) {
    window.addEventListener(phase, (event) => {
      if (!active || !isPen(event) || event.pointerId !== active.id) return;
      // Transferring implicit capture from a button to its scrollport also
      // emits lostpointercapture on that button.
      if (phase === "pointercancel" || !active.port.hasPointerCapture(active.id)) cancel();
    }, options);
  }
  window.addEventListener("blur", cancel);
}

export function show_canvas(visible) {
  if (slot.hasAttribute("data-hidden") === !visible) return;
  if (!visible) slot.querySelector("canvas")?.dispatchEvent(new Event("nyati-hide-canvas"));
  // Zoom controls need the drawing surface bounds while its panel is hidden.
  slot.toggleAttribute("data-hidden", !visible);
}

export function canvas_dock_drag(active) {
  if (active && !slot.hasAttribute("data-dock-drag")) {
    slot.querySelector("canvas")?.dispatchEvent(new Event("nyati-hide-canvas"));
  }
  slot.toggleAttribute("data-dock-drag", active);
}

export function clip_for_overlays(edges) {
  const next = Array.from(edges);
  if (next.length === overlayBounds.length && next.every((v, i) => v === overlayBounds[i])) return;
  overlayBounds = next;
  updateCanvasClip();
}

export function clip_for_quick_tools(edges) {
  quickTools = Array.from(edges);
  updateCanvasClip();
}

// GPUI paints controls below the WebGPU drawing surface. Clip both paint and
// pointer hits, using window-local CSS pixels instead of the canvas bitmap size.
function updateCanvasClip() {
  const [sx, sy, w, h] = viewportBox;
  const rectangles = (edges) => {
    const result = [];
    for (let i = 0; i < edges.length; i += 4) {
      const l = Math.max(0, edges[i] - sx), t = Math.max(0, edges[i + 1] - sy);
      const r = Math.min(w, edges[i + 2] - sx), b = Math.min(h, edges[i + 3] - sy);
      if (r > l && b > t) result.push([l, t, r, b]);
    }
    return result;
  };
  const intersects = ([l, t, r, b], [x1, y1, x2, y2]) =>
    x1 < r && l < x2 && y1 < b && t < y2;
  const subtract = (rect, other) => {
    if (!intersects(rect, other)) return [rect];
    const [l, t, r, b] = rect;
    const [x1, y1, x2, y2] = other;
    const il = Math.max(l, x1), it = Math.max(t, y1);
    const ir = Math.min(r, x2), ib = Math.min(b, y2);
    return [[l, t, r, it], [l, ib, r, b], [l, it, il, ib], [ir, it, r, ib]]
      .filter(([x, y, xEnd, yEnd]) => xEnd > x && yEnd > y);
  };
  const overlays = rectangles(overlayBounds);
  const tools = rectangles(quickTools);
  const rectHoles = [];
  let holes = "";
  for (const rect of [...overlays, ...tools]) {
    const [l, t, r, b] = rect;
    const roundTool = tools.includes(rect) && Math.abs(r - l - (b - t)) <= 1 &&
      !overlays.some(other => intersects(rect, other)) &&
      !tools.some(other => other !== rect && intersects(rect, other));
    if (roundTool) {
      const radius = (r - l) / 2, y = (t + b) / 2;
      holes += `M${l} ${y}A${radius} ${radius} 0 1 0 ${r} ${y}A${radius} ${radius} 0 1 0 ${l} ${y}Z`;
    } else {
      // Keep holes disjoint so an even-odd clip never restores an overlapping area.
      let parts = [rect];
      for (const other of rectHoles) parts = parts.flatMap(part => subtract(part, other));
      rectHoles.push(...parts);
    }
  }
  for (const [l, t, r, b] of rectHoles) holes += `M${l} ${t}H${r}V${b}H${l}Z`;
  const clip = holes ? `path(evenodd, "M0 0H${w}V${h}H0Z${holes}")` : "";
  if (slot.style.clipPath !== clip) slot.style.clipPath = clip;
}

export function panel_visible(key) {
  const dataKey = "nyati" + key.charAt(0).toUpperCase() + key.slice(1);
  return document.documentElement.dataset[dataKey] !== "false";
}

export function startup_error(text) {
  status.hidden = false;
  status.querySelector("span").textContent = text;
}

export function dismiss_host_action() {
  clearTimeout(downloadExpiry);
  download.removeAttribute("href");
  download.ondragstart = null;
  shareFile.onclick = null;
  shareFile.hidden = true;
  hostAction.hidden = true;
}

export function prompt_clipboard() {
  const policy = document.permissionsPolicy ?? document.featurePolicy;
  const available = navigator.clipboard?.write && typeof ClipboardItem !== "undefined" &&
    (!policy?.features?.().includes("clipboard-write") || policy.allowsFeature("clipboard-write"));
  hostAction.querySelector("p").textContent = available
    ? "브라우저가 복사를 허용하려면 편집기에서 PNG 복사를 눌러주세요."
    : "이 브라우저나 페이지에서 이미지 복사가 허용되지 않습니다. PNG를 내려받아 주세요.";
  copy.hidden = !available;
  png.hidden = false;
  download.hidden = true;
  hostAction.hidden = false;
  (available ? copy : png).focus({ preventScroll: true });
}

document.addEventListener("nyati-download-link", ({ detail: { url, file } }) => {
  dismiss_host_action();
  const message = hostAction.querySelector("p");
  message.textContent = "다운로드가 안 되면 파일 이름을 누르거나 파일 앱으로 끌어 놓으세요.";
  copy.hidden = true;
  png.hidden = true;
  download.href = url;
  download.download = file.name;
  download.textContent = file.name;
  download.ondragstart = event => {
    event.dataTransfer.clearData();
    event.dataTransfer.items.add(file);
  };
  const data = { files: [file] };
  if (navigator.share && navigator.canShare?.(data)) {
    shareFile.hidden = false;
    shareFile.onclick = async () => {
      try {
        await navigator.share(data);
      } catch (error) {
        if (error.name !== "AbortError" && download.href === url) {
          message.textContent = "공유할 수 없습니다. 파일 이름을 눌러 내려받으세요.";
        }
      }
    };
  }
  download.hidden = false;
  hostAction.hidden = false;
  downloadExpiry = setTimeout(dismiss_host_action, 60000);
});

export function display_recovery(description, available) {
  slot.setAttribute("aria-description", description);
  const recovery = document.getElementById("recovery-status");
  recovery.hidden = !description;
  recovery.textContent = description;
  status.querySelector("button").hidden = !available;
}

export function display_picker(x, y, image, color, visible) {
  const picker = document.getElementById("picker");
  picker.hidden = !visible;
  if (!visible) return;
  picker.style.left = `clamp(6px, ${x - 55}px, calc(100vw - 116px))`;
  picker.style.top = `clamp(6px, ${y >= 150 ? y - 144 : y + 26}px, calc(100vh - 140px))`;
  const preview = picker.querySelector("img");
  preview.hidden = !image;
  if (image) preview.src = image;
  picker.querySelector("span").textContent = color || "투명";
}

export function display_status(text, notice, modal, ready, busy, integrationBar) {
  status.hidden = ready;
  if (!ready) status.querySelector("span").textContent = text;
  bar.hidden = !integrationBar;
  document.body.classList.toggle("hosted", integrationBar);
  for (const control of bar.querySelectorAll("button")) control.disabled = !ready || busy;
  noticeBox.hidden = !notice;
  if (notice) noticeBox.querySelector("span").textContent = notice;
  if (previousModal === modal) return;
  previousModal = modal;
  if (!modal) {
    if (dialog.open) dialog.close();
    return;
  }
  const titles = { replace: "현재 그림을 바꿀까요?", cancel: "편집을 취소할까요?", help: "NyatiDraw" };
  dialog.querySelector("h2").textContent = titles[modal];
  for (const group of dialog.querySelectorAll("[data-group]")) group.hidden = group.dataset.group !== modal;
  if (!dialog.open) dialog.showModal();
  dialog.querySelector('[data-action="close"]').focus();
}

export function add_canvas_preset(index, name, ratio, width, height, more) {
  const dimensions = `${width} × ${height}`;
  const label = `${name} · ${ratio} (${dimensions})`;
  if (more) {
    const option = new Option(label, String(index));
    option.dataset.presetName = name;
    sizeMore.add(option);
    return;
  }
  const button = document.createElement("button");
  button.type = "button";
  button.dataset.sizeAction = "preset";
  button.dataset.sizeValue = index;
  button.dataset.presetName = name;
  button.setAttribute("aria-label", label);
  button.append(document.createElement("strong"), document.createElement("span"));
  button.firstChild.textContent = name;
  button.lastChild.textContent = ratio;
  if (width !== height) {
    const detail = document.createElement("small");
    detail.textContent = dimensions;
    button.append(detail);
  }
  sizePresets.append(button);
}

export function close_canvas_dialog() {
  if (canvasDialog.open) canvasDialog.close();
}

export function update_canvas_dialog(
  creating, width, height, source, selectedPreset, help, error, invalid,
  busy, canApply, canCrop, canUndo, canDouble, canTriple, canQuintuple,
) {
  const text = (element, value) => {
    if (element.textContent !== value) element.textContent = value;
  };
  dimensions.forEach((input, axis) => {
    const value = axis === 0 ? width : height;
    // Replacing an unchanged DOM value would disturb browser selection and composition.
    if (input.value !== value) input.value = value;
    input.setAttribute("aria-invalid", String(invalid));
  });
  text(sizeTitle, creating ? "새 그림" : "캔버스 크기");
  text(sizeApply, creating ? "새 그림 만들기" : "적용");
  text(sizeHelp, help);
  text(sizeSource, source);
  text(sizeError, error);
  sizeError.hidden = !error;
  if (sizeMore.dataset.selected !== selectedPreset) {
    sizeMore.dataset.selected = selectedPreset;
    sizeMore.selectedIndex = Math.max(0, Array.prototype.findIndex.call(
      sizeMore.options, option => option.dataset.presetName === selectedPreset,
    ));
  }
  sizeUndo.disabled = !canUndo;
  const scale = [canDouble, canTriple, canQuintuple];
  sizeScale.forEach((button, index) => { button.disabled = !scale[index]; });
  sizeCrop.hidden = creating;
  sizeCrop.disabled = !canCrop;
  sizeApply.disabled = !canApply;
  for (const fieldset of sizeFieldsets) fieldset.disabled = busy;
  for (const button of sizePresets.children) {
    button.setAttribute("aria-pressed", String(button.dataset.presetName === selectedPreset));
  }
  if (!canvasDialog.open) canvasDialog.showModal();
}
