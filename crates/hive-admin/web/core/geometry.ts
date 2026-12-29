// Where the cells of the first screen go. Everything is counted in cells: x in cell widths and y in rows,
// from the cell in the middle. `cells.ts` turns this into the stylesheet, so no front measures anything.

/** More cells than this don't fit in the stylesheet. The server says so in its log. */
export const MOST_CELLS = 127

export interface Place { x: number; y: number; ring: number }

/** One step in each direction, clockwise, for cells that stand on a point. */
const STEPS = [[1, 0], [0.5, 1], [-0.5, 1], [-1, 0], [-0.5, -1], [0.5, -1]] as const

/** The middle, then ring after ring, clockwise from the top left: 1, 6, 12, 18… cells. */
export function widePlaces(count: number): Place[] {
  const places: Place[] = [{ x: 0, y: 0, ring: 0 }]
  for (let ring = 1; places.length < count; ring++) {
    let x = -ring / 2, y = -ring
    for (const [dx, dy] of STEPS) {
      for (let i = 0; i < ring; i++) {
        places.push({ x, y, ring })
        x += dx
        y += dy
      }
    }
  }
  return places.slice(0, count)
}

/** On a phone: rows of 3, 2, 3, 2… The first cell stands in the middle of the top row. */
export function phonePlaces(count: number): Place[] {
  const places: Place[] = []
  const xs = [0, -1, 1, -0.5, 0.5]
  for (let i = 0; i < count; i++) {
    const at = i % 5
    const y = Math.floor(i / 5) * 2 + (at > 2 ? 1 : 0)
    places.push({ x: xs[at], y, ring: y })
  }
  return places
}

/** How many rings there are around the middle. */
export const ringsFor = (count: number): number => Math.max(1, widePlaces(count).at(-1)?.ring ?? 0)

/** How many rows a phone shows. */
export const rowsFor = (count: number): number => (phonePlaces(count).at(-1)?.y ?? 0) + 1
