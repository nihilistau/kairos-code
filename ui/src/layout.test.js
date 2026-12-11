import test from 'node:test'
import assert from 'node:assert/strict'
import { DEFAULT_FLAT, addPanel, removePanel, movePanel, nudgePanel, resizeCols, resizePanels, sanitize, find, setPanel } from './layout.js'
import { taskItems, fold, group } from './feed.js'

const keys = (l) => l.cols.map((c) => c.panels.map((p) => p.key))

test('add, move and remove panels', () => {
  let [l, key] = addPanel(DEFAULT_FLAT, 'code')
  assert.equal(key, 'code-2')
  assert.deepEqual(keys(l), [['code'], ['mail', 'activity'], ['plans', 'gpu'], ['code-2']])
  l = movePanel(l, 'code-2', 0, 0)
  assert.deepEqual(keys(l), [['code-2', 'code'], ['mail', 'activity'], ['plans', 'gpu']])
  l = movePanel(l, 'code-2', 0, 2)                       // down past its neighbour, same column
  assert.deepEqual(keys(l)[0], ['code', 'code-2'])
  l = nudgePanel(l, 'gpu', 'right')                      // out into a new column
  assert.deepEqual(keys(l), [['code', 'code-2'], ['mail', 'activity'], ['plans'], ['gpu']])
  l = nudgePanel(l, 'gpu', 'left')
  l = nudgePanel(l, 'gpu', 'up')
  assert.deepEqual(keys(l)[2], ['gpu', 'plans'])
  l = removePanel(removePanel(l, 'gpu'), 'plans')        // an emptied column goes
  assert.equal(l.cols.length, 2)
  assert.deepEqual(keys(DEFAULT_FLAT), [['code'], ['mail', 'activity'], ['plans', 'gpu']], 'the default is untouched')
})

test('resizing keeps the total and a minimum', () => {
  const total = (l) => l.cols.reduce((a, c) => a + c.w, 0)
  let l = resizeCols(DEFAULT_FLAT, 0, 0.1)
  assert.ok(Math.abs(total(l) - total(DEFAULT_FLAT)) < 1e-9)
  assert.ok(l.cols[0].w > DEFAULT_FLAT.cols[0].w)
  l = resizeCols(DEFAULT_FLAT, 0, 5)
  assert.ok(l.cols[1].w >= 0.12 * total(l) - 1e-9)
  l = resizePanels(DEFAULT_FLAT, 1, 0, -5)
  assert.ok(l.cols[1].panels[0].h > 0)
  assert.equal(resizePanels(DEFAULT_FLAT, 0, 0, 0.1), DEFAULT_FLAT, 'one panel has no divider')
})

test('a saved layout is cleaned', () => {
  const l = sanitize({ cols: [{ w: -1, panels: [{ key: 'x', type: 'gone' }, { key: 'code', type: 'code', collapsed: true }, { key: 'code', type: 'code' }] }, { panels: [] }] }, ['code'])
  assert.deepEqual(keys(l), [['code']])
  assert.equal(l.cols[0].w, 1)
  assert.equal(find(l, 'code').panel.collapsed, true)
  assert.deepEqual(keys(sanitize('junk', ['code'])), keys(DEFAULT_FLAT))
  assert.equal(find(setPanel(l, 'code', { collapsed: false }), 'code').panel.collapsed, false)
})

test('task events become rows', () => {
  const items = taskItems([
    { seq: 1, type: 'created', prompt: 'do it' },
    { seq: 2, type: 'text', text: 'Looking.' },
    { seq: 3, type: 'turn', turn: 1, prompt_tokens: 10 },
    { seq: 4, type: 'tool', name: 'read', summary: 'read a' },
    { seq: 5, type: 'tool_end', name: 'read', ok: true, preview: 'x' },
    { seq: 6, type: 'tool', name: 'bash', summary: 'cargo test' },
  ])
  const rows = fold(items, true)
  assert.deepEqual(rows.map((r) => r.kind), ['user', 'assistant', 'tool', 'tool'])
  assert.equal(rows[1].turn.turn, 1)
  assert.equal(rows[2].ok, true)
  assert.equal(rows[2].running, false)
  assert.equal(rows[3].running, true)
  assert.equal(fold(items, false)[3].running, false, 'nothing runs in a finished thread')
})

test('session items pair calls by id, and long runs group', () => {
  const items = [
    { i: 0, kind: 'tool', name: 'a', call: '1' }, { i: 1, kind: 'tool', name: 'a', call: '2' },
    { i: 2, kind: 'tool_end', call: '2', ok: false, preview: 'second' }, { i: 3, kind: 'tool_end', call: '1', ok: true, preview: 'first' },
    { i: 4, kind: 'tool', name: 'b', call: '3' }, { i: 5, kind: 'tool_end', call: '3', ok: true },
    { i: 6, kind: 'tool', name: 'c', call: '4' }, { i: 7, kind: 'tool_end', call: '4', ok: true },
    { i: 8, kind: 'assistant', text: 'done' },
  ]
  const rows = fold(items, false)
  assert.equal(rows[0].preview, 'first')
  assert.equal(rows[1].ok, false)
  const g = group(rows)
  assert.deepEqual(g.map((r) => r.kind), ['tools', 'assistant'])
  assert.equal(g[0].rows.length, 4)
})
