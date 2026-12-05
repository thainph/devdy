/**
 * The browser's side of the Skills / Rules Import and Export (the desktop's
 * open / save dialogs): read a picked file, save the Host's bytes as a
 * download.
 */

/** A picked file's bytes, base64 (what `library_import` carries). */
export function readFileBase64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader()
    reader.onload = () => {
      const url = String(reader.result || '')
      const comma = url.indexOf(',')
      if (comma < 0) reject(new Error('unreadable'))
      else resolve(url.slice(comma + 1))
    }
    reader.onerror = () => reject(reader.error ?? new Error('unreadable'))
    reader.readAsDataURL(file)
  })
}

/** Save `data_base64` as `fileName` (the browser's downloads). */
export function downloadBase64(fileName: string, dataBase64: string, mime: string): void {
  const bin = atob(dataBase64)
  const bytes = new Uint8Array(bin.length)
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i)
  const url = URL.createObjectURL(new Blob([bytes], { type: mime }))
  const a = document.createElement('a')
  a.href = url
  a.download = fileName
  document.body.appendChild(a)
  a.click()
  a.remove()
  setTimeout(() => URL.revokeObjectURL(url), 1000)
}
