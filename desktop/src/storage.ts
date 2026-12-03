// The original server keeps its existing renderer keys when an installation upgrades.
let prefix = "";
export function selectStorage(key: string) {
  prefix = key === "legacy" ? "" : `vanta.server.${key}.`;
}
export function storageKey(key: string) { return prefix + key; }
