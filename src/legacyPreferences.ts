// Tezcatl was called Blackglass; its preferences were saved under blackglass.* keys.
export function copyLegacyPreferences(storage: Storage) {
  for (let i = 0; i < storage.length; i++) {
    const key = storage.key(i)
    if (!key?.startsWith('blackglass.')) continue
    const next = `tezcatl.${key.slice('blackglass.'.length)}`
    const value = storage.getItem(key)
    if (storage.getItem(next) === null && value !== null) storage.setItem(next, value)
  }
}
