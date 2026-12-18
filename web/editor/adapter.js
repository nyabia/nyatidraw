async function editorAdapter(gpu, options) {
  if (options?.powerPreference !== "high-performance") return gpu.requestAdapter(options);
  const { powerPreference, ...defaults } = options;
  const adapter = await gpu.requestAdapter(defaults).catch(() => null);
  return adapter ?? gpu.requestAdapter({ ...defaults, powerPreference: "low-power" });
}
