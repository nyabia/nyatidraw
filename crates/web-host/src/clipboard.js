let localCopy;
if (typeof window !== "undefined") {
  for (const event of ["blur", "copy", "cut"]) {
    window.addEventListener(event, () => { localCopy = undefined; });
  }
}

export function rememberLocalCopy(epoch) {
  localCopy = epoch;
}

export function prefersLocalCopy(epoch) {
  return localCopy === epoch;
}

export async function readImageClipboard(file) {
  if (!file) {
    if (!navigator.clipboard?.read) throw "그림을 복사한 뒤 캔버스에서 Ctrl+V 또는 기기의 붙여넣기를 사용하세요.";
    try {
      const items = await navigator.clipboard.read();
      for (const item of items) {
        const type = ["image/png", "image/jpeg", "image/webp", "image/bmp"].find(t => item.types.includes(t));
        if (type) {
          file = await item.getType(type);
          break;
        }
      }
    } catch {
      throw "클립보드를 열지 못했습니다. 캔버스에서 Ctrl+V 또는 기기의 붙여넣기를 사용하세요.";
    }
  }
  if (!file) throw "클립보드에 붙여넣을 그림이 없습니다.";
  if (file.size > 72 * 1024 * 1024) throw "클립보드 이미지가 너무 큽니다.";
  return new Uint8Array(await file.arrayBuffer());
}

export function writePngClipboard(bytes) {
  if (!navigator.clipboard?.write || typeof ClipboardItem === "undefined") {
    return Promise.reject(new Error("이 브라우저는 이미지 클립보드 복사를 지원하지 않습니다."));
  }

  try {
    const item = new ClipboardItem({
      "image/png": Promise.resolve(new Blob([bytes], { type: "image/png" })),
    });
    return navigator.clipboard.write([item]).then(() => { localCopy = undefined; });
  } catch (error) {
    return Promise.reject(error);
  }
}
