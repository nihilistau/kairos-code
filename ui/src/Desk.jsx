import React, { useEffect, useRef, useState } from 'react'
import { api } from './api.js'
import { hueOf } from './moods.js'
import { createRoom, supportsHtmlInCanvas, PX_PER_M, ROOM } from './room3d.js'
import { Panel, usePoll, ChatBody, PortraitBody, PlansBody, MailBody, TasksBody, GpuBody } from './panels.jsx'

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

// The panels and where they hang until moved. 'hidden' takes a panel off the walls.
const PANELS = [
  { id: 'portrait', key: '1', title: 'Shannon', glow: '#e8b64c', slot: 'back-l' },
  { id: 'chat', key: '2', title: 'Chat', glow: '#46d9e6', slot: 'back-c' },
  { id: 'plans', key: '3', title: 'Plans', glow: '#9f8cff', slot: 'left-b' },
  { id: 'tasks', key: '4', title: 'Kairos Code', glow: '#4ad98a', slot: 'left-f' },
  { id: 'mail', key: '5', title: 'Agents', glow: '#f59e0b', slot: 'right-b' },
  { id: 'gpu', key: '6', title: 'GPU', glow: '#e2685b', slot: 'right-f' },
]
const DEFAULT_LAYOUT = Object.fromEntries(PANELS.map((p) => [p.id, p.slot]))
const LAYOUT_KEY = 'kc-room-layout'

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

export default function Desk() {
  const canvas = useRef(null)
  const overlay = useRef(null)
  const els = useRef({})
  const roomRef = useRef(null)
  const [focused, setFocused] = useState(-1)
  const [touring, setTouring] = useState(false)
  const [err, setErr] = useState('')

  // The world side: profile, room, chat.
  const [profiles, setProfiles] = useState(null)
  const user = localStorage.getItem('kc-kairos-user') || profiles?.default_user || profiles?.users?.[0]?.name
  const profile = profiles?.users?.find((u) => u.name === user)
  const world = profile?.world
  const [room, setRoom] = useState(null)
  const [live, setLive] = useState(null)
  const [busy, setBusy] = useState(false)
  const [chatErr, setChatErr] = useState('')
  const [bust, setBust] = useState(0)

  useEffect(() => { api.profiles().then(setProfiles).catch((e) => setChatErr(`Kairos isn't answering (kc serve --kairos <url>): ${e.message}`)) }, [])
  const reload = () => world && user && api.room(world, user).then(setRoom).catch((e) => setChatErr(e.message))
  useEffect(() => { reload(); const t = setInterval(() => { if (!busy) reload() }, 30000); return () => clearInterval(t) }, [world, user])

  const send = async (text) => {
    if (!world || busy) return
    setBusy(true); setLive(null)
    try {
      await api.chat(world, user, text, (ev) => {
        if (ev.event === 'said') setRoom((r) => r && { ...r, rows: [...r.rows, ev.row] })
        else if (ev.event === 'speaker') setLive({ speaker: ev.id, name: ev.name, text: '' })
        else if (ev.event === 'delta') setLive((l) => l && { ...l, text: l.text + ev.text })
        else if (ev.event === 'replace') setLive((l) => l && { ...l, text: ev.text })
        else if (ev.event === 'done') {
          setRoom((r) => r && { ...r, rows: [...r.rows, ev.row], people: r.people.map((p) => (p.id === ev.row.speaker ? { ...p, mood: ev.mood } : p)) })
          setLive(null); setBust((b) => b + 1)
        } else if (ev.event === 'error') { setLive(null); setChatErr(ev.message) }
      })
    } catch (e) { setChatErr(e.message) } finally { setBusy(false) }
  }

  // The desk side: plans, mail, tasks, GPU.
  const [plans, plansErr] = usePoll(api.deskPlans, 20000)
  const [mail, mailErr] = usePoll(api.deskMail, 5000)
  const [tick, setTick] = useState(0)
  const [tasks, tasksErr] = usePoll(api.deskTasks, 4000, [tick])
  const [gpu, gpuErr] = usePoll(api.deskGpu, 2000)

  const focus = room?.people?.find((p) => p.id === (live?.speaker || room?.focus)) || room?.people?.find((p) => !p.you)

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
      ...PANELS.map((p) => ({ ...SLOT[p.slot], ...p, el: els.current[p.id], glow: rgb(p.glow) })),
      ...SLOTS.map((q) => ({ ...q, id: `ghost-${q.id}`, el: els.current[`ghost-${q.id}`], glow: [0.35, 0.45, 0.55], hidden: true })),
    ]
    try {
      roomRef.current = createRoom(canvas.current, { overlay: overlay.current, panels: entries.current, onFocus: setFocused, onPick: (i) => onPick(i) })
    } catch (e) { setErr(e.message) }
    const keys = (e) => {
      if (e.target.closest?.('input, textarea, select')) { if (e.key === 'Escape') e.target.blur(); return }
      const r = roomRef.current
      if (!r) return
      if (r.arranging) {
        if (e.key === 'Escape') { if (live$.current.picked) setPicked(null); else setArranging(false) }
        else if (e.key === 'a') setArranging(false)
        return
      }
      if (e.key === 'Escape' || e.key === '0') r.focus(-1)
      else if (new RegExp(`^[1-${PANELS.length}]$`).test(e.key)) r.focus(Number(e.key) - 1)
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
    const c = hslRgb(hueOf(focus?.mood), 0.6, 0.6)
    roomRef.current?.setGlow?.(1, c)
  }, [focus?.mood])

  const panelsJsx = PANELS.map((panel) => {
    const q = SLOT[layout[panel.id]] || SLOT[panel.slot]
    const spec = { ...panel, px: q.px }
    const ref = (el) => { if (el) els.current[spec.id] = el }
    const p = { spec, ref, hic: HIC, className: picked === panel.id ? 'picked' : '' }
    const moving = picked === panel.id ? 'moving…' : null
    switch (spec.id) {
      case 'portrait': return <Panel key={spec.id} {...p} title={focus?.name || 'Shannon'} className={`dp-portrait ${p.className}`} status={moving}>
        <PortraitBody world={world} person={focus} bust={bust} location={room?.location} speaking={!!live} /></Panel>
      case 'chat': return <Panel key={spec.id} {...p} title={`Chat${room ? ` · ${room.location.name}` : ''}`} status={moving || (busy ? 'speaking' : '')}>
        <ChatBody room={room} live={live} busy={busy} error={chatErr} onSend={send} /></Panel>
      case 'plans': return <Panel key={spec.id} {...p} title="Plans" status={moving}><PlansBody data={plans} error={plansErr} /></Panel>
      case 'tasks': return <Panel key={spec.id} {...p} title="Kairos Code" status={moving || (tasks ? (tasks.online ? 'serving' : 'offline') : '')}>
        <TasksBody data={tasks} error={tasksErr} onChanged={() => setTick((t) => t + 1)} /></Panel>
      case 'mail': return <Panel key={spec.id} {...p} title="Agents and mailboxes" status={moving}><MailBody data={mail} error={mailErr} /></Panel>
      case 'gpu': return <Panel key={spec.id} {...p} title="GPU" status={moving || (gpu?.gpus?.[0] ? `${Math.round(gpu.gpus[0].util)}%` : '')}>
        <GpuBody data={gpu} error={gpuErr} tasks={tasks} /></Panel>
      default: return null
    }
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
        <span className="hud-brand" title="Kairos + Kairos Code">Kairos</span>
        <span className="hud-sep" />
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
