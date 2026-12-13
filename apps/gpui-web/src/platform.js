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
const sizeMore = canvasDialog.querySelector('[data-size-action="more"]');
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

export function position_canvas(x, y, width, height) {
  const css = `left:${x}px;top:${y}px;width:${Math.max(0, width)}px;height:${Math.max(0, height)}px`;
  if (previousBounds !== css) {
    slot.style.cssText = css;
    document.body.style.setProperty("--drawing-top", `${y}px`);
    viewportBox = [x, y, width, height];
    previousBounds = css;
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
  if (!active && slot.style.clipPath) slot.style.clipPath = "";
}

export function clip_for_menu(x, y, width, height) {
  const [sx, sy, w, h] = viewportBox;
  const l = Math.max(0, x - sx), t = Math.max(0, y - sy);
  const r = Math.min(w, x + width - sx), b = Math.min(h, y + height - sy);
  const clip = r <= l || b <= t ? "" :
    `polygon(evenodd, 0 0,100% 0,100% 100%,0 100%,0 0,${l}px ${t}px,${l}px ${b}px,${r}px ${b}px,${r}px ${t}px,${l}px ${t}px)`;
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

export function add_canvas_preset(index, name, label, more) {
  const button = document.createElement("button");
  button.type = "button";
  button.dataset.sizeAction = "preset";
  button.dataset.sizeValue = index;
  button.dataset.presetName = name;
  button.toggleAttribute("data-extra", more);
  button.textContent = label;
  sizePresets.append(button);
}

export function close_canvas_dialog() {
  if (canvasDialog.open) canvasDialog.close();
}

export function update_canvas_dialog(
  creating, width, height, source, selectedPreset, help, error, invalid, more,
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
  text(sizeMore, more ? "접기" : "더 보기");
  text(sizeHelp, help);
  text(sizeSource, source);
  text(sizeError, error);
  sizeError.hidden = !error;
  sizeMore.setAttribute("aria-expanded", String(more));
  sizeUndo.disabled = !canUndo;
  const scale = [canDouble, canTriple, canQuintuple];
  sizeScale.forEach((button, index) => { button.disabled = !scale[index]; });
  sizeCrop.hidden = creating;
  sizeCrop.disabled = !canCrop;
  sizeApply.disabled = !canApply;
  for (const fieldset of sizeFieldsets) fieldset.disabled = busy;
  for (const button of sizePresets.children) {
    button.hidden = button.hasAttribute("data-extra") && !more;
    button.setAttribute("aria-pressed", String(button.dataset.presetName === selectedPreset));
  }
  if (!canvasDialog.open) canvasDialog.showModal();
}
