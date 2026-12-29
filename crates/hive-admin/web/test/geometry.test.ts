import assert from 'node:assert/strict'
import { test } from 'node:test'
import { MOST_CELLS, phonePlaces, ringsFor, rowsFor, widePlaces } from '../core/geometry.ts'

test('cells touch and never overlap', () => {
  for (const places of [widePlaces(MOST_CELLS), phonePlaces(MOST_CELLS)]) {
    assert.equal(places.length, MOST_CELLS)
    // A row is 0.866 of a width high, so neighbours are exactly one width apart.
    const gap = (a: number, b: number) =>
      Math.hypot(places[a].x - places[b].x, (places[a].y - places[b].y) * Math.sqrt(3) / 2)
    for (let i = 1; i < places.length; i++) {
      const gaps = places.slice(0, i).map((_, other) => gap(i, other))
      assert.ok(Math.abs(Math.min(...gaps) - 1) < 1e-9, `cell ${i}`)
    }
  }
})

test('rings hold 1, 6, 12 and 18 cells', () => {
  assert.deepEqual([1, 2, 7, 8, 19, 20, 37, 38].map(ringsFor), [1, 1, 1, 2, 2, 3, 3, 4])
  assert.deepEqual([1, 3, 4, 5, 6, 8, 9].map(rowsFor), [1, 1, 2, 2, 3, 3, 4])
})
