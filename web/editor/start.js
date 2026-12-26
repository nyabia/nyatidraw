import { loadWasm } from "./wasm.js";

const status = document.getElementById("startup-status");
try {
  const wasm = new URL(document.getElementById("editor-bootstrap").dataset.wasm, document.baseURI);
  const bindings = import(document.getElementById("editor-bindings").href);
  const { browser_action, canvas_dialog_action, canvas_key, paste_image, replace_selection, run } = await loadWasm(wasm, bindings);
  // GPUI's touch IME diff drops a shared prefix when replacing a selection (100 → 150).
  document.addEventListener("beforeinput", event => {
    const field = event.target;
    if (!(field instanceof HTMLTextAreaElement) || event.inputType !== "insertText" ||
        event.isComposing || !event.cancelable || event.defaultPrevented || !event.data ||
        field.selectionStart === field.selectionEnd) return;
    if (replace_selection(event.data)) event.preventDefault();
  });
  window.addEventListener("paste", event => {
    if (!event.clipboardData || event.defaultPrevented ||
        event.target instanceof HTMLInputElement || event.target?.isContentEditable) return;
    const file = [...event.clipboardData.files].find(item => item.type.startsWith("image/"));
    if (!file || !paste_image(file, event.target?.id === "drawing-canvas")) return;
    event.preventDefault();
    event.stopImmediatePropagation();
  }, { capture: true });
  const canvasDialog = document.getElementById("canvas-dimensions-dialog");
  const sizeAction = (action, value = "") => canvas_dialog_action(action, value);
  canvasDialog.addEventListener("input", event => {
    if (!event.isComposing && event.target instanceof HTMLInputElement) {
      sizeAction(event.target.name, event.target.value);
    }
  });
  canvasDialog.querySelector("[data-more-presets]").addEventListener("change", event => {
    sizeAction("preset", event.target.value);
  });
  canvasDialog.addEventListener("compositionend", event => {
    if (event.target instanceof HTMLInputElement) sizeAction(event.target.name, event.target.value);
  });
  canvasDialog.addEventListener("click", event => {
    const button = event.target.closest("button[data-size-action]");
    if (button && !button.matches(":disabled")) sizeAction(button.dataset.sizeAction, button.dataset.sizeValue);
  });
  // Embedded hosts sandbox form submission, so both keyboard and button
  // activation use the explicit dialog command.
  canvasDialog.addEventListener("keydown", event => {
    if (event.key !== "Enter" || event.isComposing || event.repeat ||
        !(event.target instanceof HTMLInputElement)) return;
    event.preventDefault();
    if (!canvasDialog.querySelector("[data-size-apply]").disabled) sizeAction("apply");
  });
  canvasDialog.addEventListener("cancel", event => {
    event.preventDefault();
    sizeAction("cancel");
  });
  document.addEventListener("keydown", event => {
    if (event.isComposing || event.altKey || !(event.ctrlKey || event.metaKey) ||
        (event.code !== "KeyS" && event.key.toLowerCase() !== "s")) return;
    event.preventDefault();
    event.stopPropagation();
    if (!canvasDialog.open && !event.repeat) browser_action("save");
  }, { capture: true });
  function forwardCanvasKey(event) {
    if (event.target.id !== "drawing-canvas" || event.isComposing || event.code === "Space") return;
    const modifiers = Number(event.ctrlKey) | Number(event.shiftKey) << 1 |
      Number(event.altKey) << 2 | Number(event.metaKey) << 3;
    const key = /^Key[A-Z]$/.test(event.code) ? event.code.slice(3).toLowerCase() : event.key.toLowerCase();
    if (canvas_key(key, modifiers, event.repeat, event.type === "keyup")) {
      event.preventDefault();
      event.stopPropagation();
    }
  }
  document.addEventListener("keydown", forwardCanvasKey);
  document.addEventListener("keyup", forwardCanvasKey);
  document.body.addEventListener("click", event => {
    const button = event.target.closest("button[data-action]");
    if (!button || button.disabled) return;
    browser_action(button.dataset.action);
  });
  document.getElementById("project-dialog").addEventListener("cancel", event => {
    event.preventDefault();
    browser_action("close");
  });
  run();
} catch (error) {
  status.textContent = `편집기를 열지 못했습니다. ${error.message || error}`;
}
