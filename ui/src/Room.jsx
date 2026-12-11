import React, { useEffect, useRef, useState } from 'react'
import { hueOf } from './moods.js'
import { createRoom, supportsHtmlInCanvas, PX_PER_M, ROOM } from './room3d.js'
import { useDesk } from './store.jsx'
import { TYPES, PanelBody, usePanelHead } from './registry.jsx'

// The 3D view: the same panels as the standard view, hung on the walls of a room.

const HIC = supportsHtmlInCanvas() && !new URLSearchParams(location.search).has('css')
const BACK = -ROOM.d / 2 + 0.01, LEFT = -ROOM.w / 2 + 0.01, RIGHT = ROOM.w / 2 - 0.01
const Y = 1.62

// The places a panel can hang: three on the back wall, two on each side wall. Sizes in metres; a
// panel takes its slot's size, and its CSS size follows.
const SLOTS = [
  { id: 'back-l', name: 'Back wall, left', center: [-2.6, Y, BACK], yaw: 0, w: 1.6, h: 2.0 },
  { id: 'back-c', name: 'Back wall, middle', center: [0.15, Y, BACK], yaw: 0, w: 3.2, h: 2.0 },
  { id: 'back-r', name: 'Back wall, right', center: [2.95, Y, BACK], yaw: 0, w: 1.7, h: 2.0 },
  { id: 'left-b', name: 'Left wall, far', center: [LEFT, Y, -1.75], yaw: Math.PI / 2, w: 3.0, h: 2.0 },
  { id: 'left-f', name: 'Left wall, near', center: [LEFT, Y - 0.05, 1.55], yaw: Math.PI / 2, w: 2.3, h: 1.6 },
  { id: 'right-b', name: 'Right wall, far', center: [RIGHT, Y, -1.75], yaw: -Math.PI / 2, w: 3.0, h: 2.0 },
  { id: 'right-f', name: 'Right wall, near', center: [RIGHT, Y - 0.05, 1.55], yaw: -Math.PI / 2, w: 2.3, h: 1.6 },
].map((q) => ({ ...q, px: [Math.round(q.w * PX_PER_M), Math.round(q.h * PX_PER_M)] }))
const SLOT = Object.fromEntries(SLOTS.map((q) => [q.id, q]))

// One of every kind of panel, and where each hangs until moved. 'hidden' keeps a panel off the walls.
const PANELS = TYPES.map((t, i) => ({ id: t.type, key: String(i + 1), title: t.title, glow: t.glow, slot: t.slot }))
const DEFAULT_LAYOUT = Object.fromEntries(PANELS.map((p) => [p.id, p.slot]))
const LAYOUT_KEY = 'kc-room-walls'

function loadLayout() {
  try {
    const saved = JSON.parse(localStorage.getItem(LAYOUT_KEY) || '{}')
    const out = { ...DEFAULT_LAYOUT }
    for (const [id, slot] of Object.entries(saved)) if (id in out && (slot === 'hidden' || SLOT[slot])) out[id] = slot
    // Two panels in one slot (an old save): the later one comes off the wall.
    const used = new Set()
    for (const p of PANELS) { const q = out[p.id]; if (q !== 'hidden' && used.has(q)) out[p.id] = 'hidden'; used.add(q) }
    return out
  } catch { return { ...DEFAULT_LAYOUT } }
}

// Puts panel `id` in `slot`; whoever hung there takes the panel's old place (or comes off if it had none).
function place(layout, id, slot) {
  const out = { ...layout }
  const other = slot === 'hidden' ? null : PANELS.find((p) => p.id !== id && out[p.id] === slot)
  if (other) out[other.id] = out[id]
  out[id] = slot
  return out
}

const rgb = (hex) => { const v = parseInt(hex.slice(1), 16); return [(v >> 16 & 255) / 255, (v >> 8 & 255) / 255, (v & 255) / 255] }
const hslRgb = (h, s, l) => {
  const k = (n) => (n + h / 30) % 12, a = s * Math.min(l, 1 - l)
  const f = (n) => l - a * Math.max(-1, Math.min(k(n) - 3, Math.min(9 - k(n), 1)))
  return [f(0), f(8), f(4)]
}

function RoomPanel({ spec, hic, picked, setEl }) {
  const head = usePanelHead(spec.id, spec.id)
  return (
    <div ref={setEl} className={`dpanel dp-${spec.id} ${picked ? 'picked' : ''}`} style={{ width: `${spec.px[0]}px`, height: `${spec.px[1]}px` }}
         {...(hic ? { drawable: '' } : {})} data-panel={spec.id}>
      <header className="dp-head">
        <span className="dp-key">{spec.key}</span>
        <span className="dp-title">{head.title}</span>
        <span className="grow" />
        {(picked || head.status) && <span className="dp-status">{!picked && head.tone && <span className={`dot ${head.tone}`} />}{picked ? 'moving…' : head.status}</span>}
      </header>
      <div className="dp-body"><PanelBody type={spec.id} panelKey={spec.id} /></div>
    </div>
  )
}

export default function Room() {
  const d = useDesk()
  const canvas = useRef(null)
  const overlay = useRef(null)
  const els = useRef({})
  const roomRef = useRef(null)
  const [focused, setFocused] = useState(-1)
  const [touring, setTouring] = useState(false)
  const [err, setErr] = useState('')
  const mood = d.kairos.person?.mood

  // Where each panel hangs, and arranging: pick a panel up, put it down on another panel (they swap)
  // or on an empty spot. Saved in this browser.
  const [layout, setLayout] = useState(loadLayout)
  const [arranging, setArranging] = useState(false)
  const [picked, setPicked] = useState(null)
  const live$ = useRef({})
  live$.current = { layout, picked }
  const occupied = new Set(Object.values(layout))

  const onPick = (i) => {
    const { layout: lay, picked: pk } = live$.current
    if (i < PANELS.length) {
      const id = PANELS[i].id
      if (!pk || pk === id) setPicked(pk === id ? null : id)
      else { setLayout(place(lay, pk, lay[id])); setPicked(null) }
    } else if (pk) {
      setLayout(place(lay, pk, SLOTS[i - PANELS.length].id)); setPicked(null)
    }
  }

  // The room itself, once the panels exist. Entries: the panels, then one empty spot per slot.
  const entries = useRef(null)
  useEffect(() => {
    entries.current = [
      ...PANELS.map((p) => ({ ...(SLOT[p.slot] || SLOTS[0]), ...p, hidden: !SLOT[p.slot], el: els.current[p.id], glow: rgb(p.glow) })),
      ...SLOTS.map((q) => ({ ...q, id: `ghost-${q.id}`, el: els.current[`ghost-${q.id}`], glow: [0.35, 0.45, 0.55], hidden: true })),
    ]
    try {
      roomRef.current = createRoom(canvas.current, { overlay: overlay.current, panels: entries.current, onFocus: setFocused, onPick: (i) => onPick(i) })
    } catch (e) { setErr(e.message) }
    const keys = (e) => {
      if (e.target.closest?.('input, textarea, select')) { if (e.key === 'Escape') e.target.blur(); return }
      if (e.ctrlKey || e.metaKey || e.altKey || document.querySelector('.modal')) return
      const r = roomRef.current
      if (!r) return
      if (r.arranging) {
        if (e.key === 'Escape') { if (live$.current.picked) setPicked(null); else setArranging(false) }
        else if (e.key === 'a') setArranging(false)
        return
      }
      if (e.key === 'Escape' || e.key === '0') r.focus(-1)
      else if (new RegExp(`^[1-${PANELS.length}]$`).test(e.key) && !entries.current[Number(e.key) - 1].hidden) r.focus(Number(e.key) - 1)
      else if (e.key === 't') { r.setTour(!r.touring); setTouring(r.touring) }
      else if (e.key === 'a') setArranging(true)
    }
    window.addEventListener('keydown', keys)
    return () => { window.removeEventListener('keydown', keys); roomRef.current?.destroy() }
  }, [])

  // Move the panels to their slots, show the empty spots while arranging, and save.
  useEffect(() => {
    const es = entries.current
    if (!es) return
    PANELS.forEach((p, i) => {
      const q = SLOT[layout[p.id]]
      es[i].hidden = !q
      if (q) Object.assign(es[i], { center: q.center, yaw: q.yaw, w: q.w, h: q.h })
    })
    SLOTS.forEach((q, j) => { es[PANELS.length + j].hidden = !arranging || occupied.has(q.id) })
    roomRef.current?.setArranging(arranging)
    roomRef.current?.refresh()
    localStorage.setItem(LAYOUT_KEY, JSON.stringify(layout))
  }, [layout, arranging])
  useEffect(() => { if (!arranging) setPicked(null) }, [arranging])

  // Her mood tints the chat panel's light.
  useEffect(() => {
    const c = hslRgb(hueOf(mood), 0.6, 0.6)
    roomRef.current?.setGlow?.(PANELS.findIndex((p) => p.id === 'chat'), c)
  }, [mood])

  // Something asked for a panel (a notification, a click in the sessions list): hang it if it is off the
  // walls, then walk up to it.
  const wantedSeen = useRef(d.wanted?.n)
  useEffect(() => {
    const w = d.wanted
    if (!w || wantedSeen.current === w.n) return
    wantedSeen.current = w.n
    if (w.key === 'new') d.setTarget('code', w.target)
    const i = PANELS.findIndex((p) => p.id === w.type)
    if (i < 0) return
    if (layout[w.type] === 'hidden') {
      const free = SLOTS.find((q) => !occupied.has(q.id))
      if (free) setLayout(place(layout, w.type, free.id))
    }
    setArranging(false)
    const t = setTimeout(() => roomRef.current?.focus(i), 60)
    return () => clearTimeout(t)
  }, [d.wanted?.n])

  const panelsJsx = PANELS.map((panel) => {
    const q = SLOT[layout[panel.id]] || SLOT[panel.slot] || SLOTS[0]
    return <RoomPanel key={panel.id} spec={{ ...panel, px: q.px }} hic={HIC} picked={picked === panel.id}
      setEl={(el) => { if (el) els.current[panel.id] = el }} />
  })
  const pickedTitle = PANELS.find((p) => p.id === picked)?.title
  const ghostsJsx = SLOTS.map((q) => (
    <div key={q.id} ref={(el) => { if (el) els.current[`ghost-${q.id}`] = el }} className="dghost"
         style={{ width: `${q.px[0]}px`, height: `${q.px[1]}px` }} {...(HIC ? { drawable: '' } : {})}>
      <b>Empty</b>
      <span>{q.name}</span>
      <em>{pickedTitle ? `Click to hang ${pickedTitle} here` : 'Pick up a panel, then click here'}</em>
    </div>
  ))
  const all = <>{panelsJsx}{ghostsJsx}</>

  return (
    <div className={`desk ${HIC ? 'hic' : 'css3d'} ${arranging ? 'arranging' : ''}`}>
      {HIC
        ? <canvas ref={canvas} className="desk-canvas" content="drawable">{all}</canvas>
        : <>
            <canvas ref={canvas} className="desk-canvas" />
            <div ref={overlay} className="desk-overlay">{all}</div>
          </>}
      {arranging && (
        <aside className="desk-arrange">
          <div className="da-head"><b>Arrange the walls</b><span className="muted">Click a panel, then another panel to swap them, or an empty spot to move it there.</span></div>
          {PANELS.map((p) => (
            <label key={p.id} className={`da-row ${picked === p.id ? 'on' : ''}`}>
              <span>{p.title}</span>
              <select value={layout[p.id]} onChange={(e) => setLayout(place(layout, p.id, e.target.value))}>
                {SLOTS.map((q) => <option key={q.id} value={q.id}>{q.name}{occupied.has(q.id) && layout[p.id] !== q.id ? ` (swap with ${PANELS.find((o) => layout[o.id] === q.id)?.title})` : ''}</option>)}
                <option value="hidden">Off the walls</option>
              </select>
            </label>
          ))}
          <div className="da-foot">
            <button className="hud-btn" onClick={() => { setLayout({ ...DEFAULT_LAYOUT }); setPicked(null) }}>Reset</button>
            <span className="grow" />
            <button className="hud-btn on" onClick={() => setArranging(false)}>Done</button>
          </div>
        </aside>
      )}
      <nav className="desk-hud">
        {PANELS.map((p, i) => layout[p.id] !== 'hidden' && (
          <button key={p.id} className={`hud-btn ${focused === i ? 'on' : ''}`} disabled={arranging} onClick={() => roomRef.current?.focus(focused === i ? -1 : i)} title={`${p.title} (${p.key})`}>
            <kbd>{p.key}</kbd>{p.title}
          </button>
        ))}
        <span className="hud-sep" />
        <button className={`hud-btn ${focused < 0 && !touring && !arranging ? 'on' : ''}`} onClick={() => { setArranging(false); roomRef.current?.setTour(false); setTouring(false); roomRef.current?.focus(-1) }} title="Drift (Esc)">Drift</button>
        <button className={`hud-btn ${touring ? 'on' : ''}`} disabled={arranging} onClick={() => { const r = roomRef.current; r?.setTour(!r.touring); setTouring(!!r?.touring) }} title="Tour the walls (T)">Tour</button>
        <button className={`hud-btn ${arranging ? 'on' : ''}`} onClick={() => { setTouring(false); setArranging(!arranging) }} title="Move panels between spots on the walls (A)">Arrange</button>
        <span className="hud-mode" title={HIC ? 'Panels are real HTML drawn into the WebGL room (HTML-in-Canvas).' : 'This browser has no HTML-in-Canvas; panels are placed with CSS 3D.'}>
          {HIC ? 'HTML-in-Canvas' : 'CSS 3D'}
        </span>
      </nav>
      {err && <div className="desk-err">{err}</div>}
    </div>
  )
}
