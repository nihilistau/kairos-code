// The standard view's layout: columns of panels, each resizable, plus a sidebar. Kept as plain data so it
// saves to the browser and can be checked without one.
//
//   { side: { open, w }, cols: [{ id, w, panels: [{ key, type, h, collapsed }] }] }
//
// `w` and `h` are weights: a column's share of the width, a panel's share of its column's height.

export const DEFAULT_FLAT = {
  side: { open: true, w: 280 },
  cols: [
    { id: 'c1', w: 1.5, panels: [{ key: 'code', type: 'code', h: 1 }] },
    { id: 'c2', w: 1.1, panels: [{ key: 'mail', type: 'mail', h: 1.4 }, { key: 'activity', type: 'activity', h: 0.8 }] },
    { id: 'c3', w: 0.9, panels: [{ key: 'plans', type: 'plans', h: 1.2 }, { key: 'gpu', type: 'gpu', h: 0.8 }] },
  ],
}

const clone = (l) => ({ side: { ...l.side }, cols: l.cols.map((c) => ({ ...c, panels: c.panels.map((p) => ({ ...p })) })) })
const uid = (l, base) => {
  const used = new Set([...l.cols.map((c) => c.id), ...l.cols.flatMap((c) => c.panels.map((p) => p.key))])
  if (!used.has(base)) return base
  for (let n = 2; ; n++) if (!used.has(`${base}-${n}`)) return `${base}-${n}`
}
const tidy = (l) => { l.cols = l.cols.filter((c) => c.panels.length); return l }

export const find = (l, key) => {
  for (let c = 0; c < l.cols.length; c++) {
    const i = l.cols[c].panels.findIndex((p) => p.key === key)
    if (i >= 0) return { col: c, index: i, panel: l.cols[c].panels[i] }
  }
  return null
}
export const hasType = (l, type) => l.cols.some((c) => c.panels.some((p) => p.type === type))

// Adds a panel of `type` to column `col` (a new column on the right when there is no such column).
// Returns [layout, key].
export function addPanel(l, type, col = -1) {
  const out = clone(l)
  const key = uid(out, type)
  const panel = { key, type, h: 1 }
  if (col >= 0 && col < out.cols.length) out.cols[col].panels.push(panel)
  else out.cols.push({ id: uid(out, 'c1'), w: 1, panels: [panel] })
  return [out, key]
}

export function removePanel(l, key) {
  const out = clone(l)
  for (const c of out.cols) c.panels = c.panels.filter((p) => p.key !== key)
  return tidy(out)
}

// Moves a panel to `index` in column `col`; col === cols.length (or -1) makes a new column on the right,
// and `newColAt` makes a new column at that place instead.
export function movePanel(l, key, col, index = Infinity, newColAt = null) {
  const at = find(l, key)
  if (!at) return l
  const out = clone(l)
  const [panel] = out.cols[at.col].panels.splice(at.index, 1)
  if (newColAt != null || col < 0 || col >= out.cols.length) {
    const where = newColAt == null ? out.cols.length : Math.max(0, Math.min(newColAt, out.cols.length))
    out.cols.splice(where, 0, { id: uid(out, 'c1'), w: 1, panels: [{ ...panel, h: 1 }] })
  } else {
    const list = out.cols[col].panels
    const i = col === at.col && index > at.index ? index - 1 : index
    list.splice(Math.max(0, Math.min(i, list.length)), 0, panel)
  }
  return tidy(out)
}

// One step left, right, up or down.
export function nudgePanel(l, key, dir) {
  const at = find(l, key)
  if (!at) return l
  if (dir === 'up') return at.index > 0 ? movePanel(l, key, at.col, at.index - 1) : l
  if (dir === 'down') return at.index < l.cols[at.col].panels.length - 1 ? movePanel(l, key, at.col, at.index + 2) : l
  const alone = l.cols[at.col].panels.length === 1
  if (dir === 'left') {
    if (at.col > 0) return movePanel(l, key, at.col - 1)
    return alone ? l : movePanel(l, key, 0, 0, 0)
  }
  if (at.col < l.cols.length - 1) return movePanel(l, key, at.col + 1)
  return alone ? l : movePanel(l, key, -1)
}

export function setPanel(l, key, patch) {
  const out = clone(l)
  const at = find(out, key)
  if (at) Object.assign(at.panel, patch)
  return out
}

// Dragging the divider after column `i` by `frac` of the columns' total width; nothing gets thinner than `min`.
export function resizeCols(l, i, frac, min = 0.12) {
  if (i < 0 || i >= l.cols.length - 1) return l
  const out = clone(l)
  const total = out.cols.reduce((a, c) => a + c.w, 0)
  const a = out.cols[i], b = out.cols[i + 1]
  const lo = min * total
  const d = Math.max(lo - a.w, Math.min(frac * total, b.w - lo))
  a.w += d; b.w -= d
  return out
}

// The same for the divider after panel `i` in column `col`, among the panels that are open.
export function resizePanels(l, col, i, frac, min = 0.1) {
  const out = clone(l)
  const open = out.cols[col]?.panels.filter((p) => !p.collapsed) || []
  if (i < 0 || i >= open.length - 1) return l
  const total = open.reduce((a, p) => a + p.h, 0)
  const a = open[i], b = open[i + 1]
  const lo = min * total
  const d = Math.max(lo - a.h, Math.min(frac * total, b.h - lo))
  a.h += d; b.h -= d
  return out
}

// A saved layout, with anything this version doesn't know dropped.
export function sanitize(saved, types) {
  try {
    const cols = (saved?.cols || []).map((c, n) => ({
      id: String(c.id || `c${n + 1}`), w: Number(c.w) > 0 ? Number(c.w) : 1,
      panels: (c.panels || []).filter((p) => p && types.includes(p.type) && p.key)
        .map((p) => ({ key: String(p.key), type: p.type, h: Number(p.h) > 0 ? Number(p.h) : 1, ...(p.collapsed ? { collapsed: true } : {}) })),
    })).filter((c) => c.panels.length)
    const seen = new Set()
    for (const c of cols) c.panels = c.panels.filter((p) => !seen.has(p.key) && seen.add(p.key))
    if (!cols.some((c) => c.panels.length)) return clone(DEFAULT_FLAT)
    const side = { open: saved?.side?.open !== false, w: Math.max(180, Math.min(520, Number(saved?.side?.w) || 280)) }
    return tidy({ side, cols })
  } catch { return clone(DEFAULT_FLAT) }
}
