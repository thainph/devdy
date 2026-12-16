/** Text for a native menu row: the menu library reads a single `&` as a mnemonic mark and drops it. */
export function menuText(text: string): string {
  return text.replace(/&/g, '&&')
}
