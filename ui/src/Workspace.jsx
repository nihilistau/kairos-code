import React, { useEffect, useRef, useState } from 'react'
import { useDesk } from './store.jsx'
import { TYPES, TYPE, PanelBody, usePanelHead } from './registry.jsx'
import { Menu, Item, SessionsBody } from './panels.jsx'
import { DEFAULT_FLAT, addPanel, removePanel, movePanel, nudgePanel, setPanel, resizeCols, resizePanels, sanitize, find, hasType } from './layout.js'

// The standard view: a sidebar of everything there is to open, and columns of panels that can be added,
// closed, folded, dragged to another place and resized. The layout is saved in this browser.

const KEY = 'kc-room-flat'
const load = () => { try { return sanitize(JSON.parse(localStorage.getItem(KEY)), TYPES.map((t) => t.type)) } catch { return sanitize(null, []) } }

// Drag a divider: calls onMove(fraction of `size()` moved since the last call).
function useDrag(onMove, size, axis) {
  return (e) => {
    e.preventDefault()
    let last = axis === 'x' ? e.clientX : e.clientY
    const total = size() || 1
    const move = (ev) => { const now = axis === 'x' ? ev.clientX : ev.clientY; onMove((now - last) / total, now - last); last = now }
    const up = () => { window.removeEventListener('pointermove', move); window.removeEventListener('pointerup', up); document.body.classList.remove('dragging') }
    window.addEventListener('pointermove', move); window.addEventListener('pointerup', up)
    document.body.classList.add('dragging')
  }
}

function FlatPanel({ panel, col, index, last, api, max, flash, drag, setDrag }) {
  const head = usePanelHead(panel.type, panel.key)
  const d = useDesk()
  const [over, setOver] = useState('')
  const t = TYPE[panel.type]
  const style = panel.collapsed ? {} : { flex: `${panel.h} 1 0` }
  const onDragOver = (e) => {
    if (!drag || drag === panel.key) return
    e.preventDefault()
    const r = e.currentTarget.getBoundingClientRect()
    setOver(e.clientY < r.top + r.height / 2 ? 'top' : 'bottom')
  }
  return (
    <section className={`fpanel fp-${panel.type} ${panel.collapsed ? 'collapsed' : ''} ${max ? 'max' : ''} ${flash ? 'flash' : ''} ${over ? `over-${over}` : ''} ${drag === panel.key ? 'dragged' : ''}`}
      style={{ ...style, '--glow': t.glow }} data-panel={panel.key}
      onDragOver={onDragOver} onDragLeave={() => setOver('')}
      onDrop={(e) => { e.preventDefault(); if (drag && drag !== panel.key) api.move(drag, col, index + (over === 'bottom' ? 1 : 0)); setOver(''); setDrag(null) }}>
      <header className="fp-head" draggable onDragStart={(e) => { e.dataTransfer.effectAllowed = 'move'; e.dataTransfer.setData('text/plain', panel.key); setDrag(panel.key) }}
        onDragEnd={() => setDrag(null)} onDoubleClick={() => api.max(max ? null : panel.key)} title="Drag to move; double-click to fill the window">
        <button className="fp-fold" title={panel.collapsed ? 'Unfold' : 'Fold'} onClick={() => api.set(panel.key, { collapsed: !panel.collapsed })}>{panel.collapsed ? '▸' : '▾'}</button>
        <span className="fp-title">{head.title}</span>
        {head.status && <span className={`pill ${head.tone}`}>{head.tone && <span className={`dot ${head.tone}`} />}{head.status}</span>}
        <span className="grow" />
        <button className="fp-btn" title={max ? 'Back to the layout' : 'Fill the window'} onClick={() => api.max(max ? null : panel.key)}>{max ? '⤡' : '⤢'}</button>
        <Menu align="right" className="fp-menu" label="⋯" title="Move or close">
          <Item onClick={() => api.nudge(panel.key, 'left')}>Move left</Item>
          <Item onClick={() => api.nudge(panel.key, 'right')}>Move right</Item>
          <Item onClick={() => api.nudge(panel.key, 'up')} disabled={index === 0}>Move up</Item>
          <Item onClick={() => api.nudge(panel.key, 'down')} disabled={last}>Move down</Item>
          <Item onClick={() => api.move(panel.key, -1)}>Into a new column</Item>
          {t.many && <Item onClick={() => api.add(panel.type, col, d.targets[panel.key])}>Another like this</Item>}
          <div className="menu-sep" />
          <Item onClick={() => api.close(panel.key)}>Close</Item>
        </Menu>
        <button className="fp-btn" title="Close" onClick={() => api.close(panel.key)}>✕</button>
      </header>
      {!panel.collapsed && <div className="fp-body"><PanelBody type={panel.type} panelKey={panel.key} /></div>}
    </section>
  )
}

export default function Workspace({ registerAdd }) {
  const d = useDesk()
  const [layout, setLayout] = useState(load)
  const [max, setMax] = useState(null)
  const [flash, setFlash] = useState(null)
  const [drag, setDrag] = useState(null)
  const colsEl = useRef(null)
  const lay = useRef(layout)
  lay.current = layout
  useEffect(() => { try { localStorage.setItem(KEY, JSON.stringify(layout)) } catch {} }, [layout])
  useEffect(() => { if (max && !find(layout, max)) setMax(null) }, [layout, max])

  const show = (key) => { setFlash(key); setTimeout(() => setFlash((f) => (f === key ? null : f)), 1200) }
  const api = {
    set: (key, patch) => setLayout((l) => setPanel(l, key, patch)),
    move: (key, col, index) => setLayout((l) => movePanel(l, key, col, index)),
    nudge: (key, dir) => setLayout((l) => nudgePanel(l, key, dir)),
    close: (key) => { setLayout((l) => removePanel(l, key)); if (key !== 'code') d.dropTarget(key) },
    max: setMax,
    add: (type, col = -1, target) => {
      const [next, key] = addPanel(lay.current, type, col)
      setLayout(next)
      if (type === 'code' && target !== undefined) d.setTarget(key, target)
      show(key)
      return key
    },
  }
  useEffect(() => { registerAdd?.({ add: api.add, reset: () => { setLayout(sanitize(DEFAULT_FLAT, TYPES.map((t) => t.type))); setMax(null) }, has: (type) => hasType(lay.current, type), toggleSide: () => setLayout((l) => ({ ...l, side: { ...l.side, open: !l.side.open } })) }) })

  // Something asked for a panel: open one if there is none, unfold it, and show where it is.
  const wantedSeen = useRef(d.wanted?.n)
  useEffect(() => {
    const w = d.wanted
    if (!w || wantedSeen.current === w.n) return
    wantedSeen.current = w.n
    if (w.key === 'new') { api.add('code', -1, w.target); return }
    const l = lay.current
    let key = find(l, w.key) ? w.key : l.cols.flatMap((c) => c.panels).find((p) => p.type === w.type)?.key
    if (!key) {
      key = api.add(w.type, w.type === 'code' ? 0 : -1)
      if (w.type === 'code' && w.key in d.targets && key !== w.key) d.setTarget(key, d.targets[w.key])
    } else {
      if (key !== w.key && w.type === 'code' && w.key in d.targets) d.setTarget(key, d.targets[w.key])
      if (find(l, key).panel.collapsed) api.set(key, { collapsed: false })
      if (max && max !== key) setMax(null)
      show(key)
    }
  }, [d.wanted?.n])

  const side = layout.side
  const dragSide = useDrag((_, px) => setLayout((l) => ({ ...l, side: { ...l.side, w: Math.max(180, Math.min(520, l.side.w + px)) } })), () => 1, 'x')
  const text = { s: 12, m: 13.5, l: 15.5 }[d.settings.text] || 13.5
  const maxAt = max && find(layout, max)

  return (
    <div className={`flat ${drag ? 'dragging-panel' : ''}`} style={{ fontSize: `${text}px` }}>
      {side.open && (
        <>
          <aside className="flat-side" style={{ width: `${side.w}px` }}>
            <div className="side-h"><b>Sessions</b><span className="grow" />
              <button className="fp-btn" title="Hide the sidebar" onClick={() => setLayout({ ...layout, side: { ...side, open: false } })}>⟨</button></div>
            <SessionsBody />
          </aside>
          <div className="split x" onPointerDown={dragSide} />
        </>
      )}
      {!side.open && <button className="side-tab" title="Show the sidebar" onClick={() => setLayout({ ...layout, side: { ...side, open: true } })}>⟩</button>}
      <div className="flat-cols" ref={colsEl}>
        {maxAt
          ? <div className="fcol" style={{ flex: '1 1 0' }}><FlatPanel panel={{ ...maxAt.panel, collapsed: false }} col={maxAt.col} index={maxAt.index} api={api} max flash={false} drag={null} setDrag={setDrag} /></div>
          : layout.cols.map((c, ci) => (
            <React.Fragment key={c.id}>
              {drag && ci === 0 && <DropCol onDrop={() => { setLayout((l) => movePanel(l, drag, -1, 0, 0)); setDrag(null) }} />}
              <Column col={c} ci={ci} api={api} flash={flash} drag={drag} setDrag={setDrag} setLayout={setLayout} />
              {drag
                ? <DropCol onDrop={() => { setLayout((l) => movePanel(l, drag, -1, 0, ci + 1)); setDrag(null) }} />
                : ci < layout.cols.length - 1 && <ColSplit i={ci} el={colsEl} setLayout={setLayout} />}
            </React.Fragment>
          ))}
        {!layout.cols.length && <div className="flat-empty"><b>No panels</b><span className="muted">Add one with ＋ Panel at the top.</span></div>}
      </div>
    </div>
  )
}

function ColSplit({ i, el, setLayout }) {
  const start = useDrag((frac) => setLayout((l) => resizeCols(l, i, frac)), () => el.current?.clientWidth, 'x')
  return <div className="split x" onPointerDown={start} onDoubleClick={() => setLayout((l) => ({ ...l, cols: l.cols.map((c) => ({ ...c, w: 1 })) }))} title="Drag to resize; double-click to even out" />
}

function DropCol({ onDrop }) {
  const [over, setOver] = useState(false)
  return <div className={`dropcol ${over ? 'over' : ''}`} onDragOver={(e) => { e.preventDefault(); setOver(true) }} onDragLeave={() => setOver(false)} onDrop={(e) => { e.preventDefault(); onDrop() }} />
}

function Column({ col, ci, api, flash, drag, setDrag, setLayout }) {
  const el = useRef(null)
  const open = col.panels.filter((p) => !p.collapsed)
  return (
    <div className="fcol" ref={el} style={{ flex: `${col.w} 1 0` }}>
      {col.panels.map((p, i) => {
        const oi = open.indexOf(p)
        return (
          <React.Fragment key={p.key}>
            <FlatPanel panel={p} col={ci} index={i} last={i === col.panels.length - 1} api={api} flash={flash === p.key} drag={drag} setDrag={setDrag} />
            {oi >= 0 && oi < open.length - 1 && <RowSplit ci={ci} oi={oi} el={el} setLayout={setLayout} />}
          </React.Fragment>
        )
      })}
    </div>
  )
}

function RowSplit({ ci, oi, el, setLayout }) {
  const start = useDrag((frac) => setLayout((l) => resizePanels(l, ci, oi, frac)), () => el.current?.clientHeight, 'y')
  return <div className="split y" onPointerDown={start} />
}
