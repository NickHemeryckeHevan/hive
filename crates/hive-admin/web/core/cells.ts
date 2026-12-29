// Makes cells.css out of geometry.ts: `node cells.ts` writes it, `node cells.ts --check` only looks.
import { readFileSync, writeFileSync } from 'node:fs'
import { MOST_CELLS, widePlaces, phonePlaces, ringsFor, rowsFor } from './geometry.ts'

const phone = phonePlaces(MOST_CELLS)
const places = widePlaces(MOST_CELLS).map((w, i) => {
  const p = phone[i]
  return `.hive-admin .cell:nth-child(${i + 1}){--wx:${w.x};--wy:${w.y};--px:${p.x};--py:${p.y};--d:${w.ring}}`
})
const span = (name: string, sign: string, most: number) =>
  Array.from({ length: most }, (_, i) => `.hive-admin .cells[data-${name}="${i + 1}"]{--${sign}:${i + 1}}`)

/** Rows of 3, 2, 3, 2 where that many rings would give cells narrower than 104px. */
const narrow = Array.from({ length: ringsFor(MOST_CELLS) }, (_, i) => {
  const cells = `.hive-admin .cells[data-rings="${i + 1}"]`
  const width = Math.max(699, (2 * (i + 1) + 1) * 104 + 47)
  return `@media (max-width:${width}px){${cells}{--fit:min((100vw - 20px)/3,160px);--top:calc(var(--h)/2);width:calc(3*var(--w));height:calc((var(--rows) - 1)*var(--p) + var(--h))}${cells} .cell{--x:var(--px);--y:var(--py)}}`
})

const css = [
  '/* Made by cells.ts; change geometry.ts instead. The place of every cell, on a wide screen (w) and a phone (p). */',
  ...places,
  ...span('rings', 'r', ringsFor(MOST_CELLS)),
  ...span('rows', 'rows', rowsFor(MOST_CELLS)),
  ...narrow,
  '',
].join('\n')

const file = new URL('cells.css', import.meta.url)
if (process.argv.includes('--check')) {
  if (readFileSync(file, 'utf8') !== css) {
    console.error('cells.css is out of date: run `node cells.ts`')
    process.exit(1)
  }
} else {
  writeFileSync(file, css)
}
