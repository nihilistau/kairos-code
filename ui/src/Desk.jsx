import React, { useEffect, useMemo, useRef, useState } from 'react'
import { api } from './api.js'
import { hueOf } from './moods.js'
import { createRoom, supportsHtmlInCanvas, PX_PER_M, ROOM } from './room3d.js'
import { Panel, usePoll, ChatBody, PortraitBody, WorldBody, PlansBody, MailBody, TasksBody, GpuBody } from './panels.jsx'

const HIC = supportsHtmlInCanvas() && !new URLSearchParams(location.search).has('css')
const BACK = -ROOM.d / 2 + 0.01, LEFT = -ROOM.w / 2 + 0.01, RIGHT = ROOM.w / 2 - 0.01
const Y = 1.62

// Where each panel hangs. Back wall: her portrait, the chat, the world. Left: plans and tasks.
// Right: agents' mailboxes and the GPU. Sizes in metres; the panel's CSS size follows.
const LAYOUT = [
  { id: 'portrait', key: '1', title: 'Shannon', center: [-2.35, Y, BACK], yaw: 0, w: 1.45, h: 2.0, glow: '#e8b64c' },
  { id: 'chat', key: '2', title: 'Chat', center: [0.4, Y, BACK], yaw: 0, w: 3.0, h: 2.0, glow: '#46d9e6' },
  { id: 'world', key: '3', title: 'World', center: [3.05, Y, BACK], yaw: 0, w: 1.6, h: 2.0, glow: '#7fb4ff' },
  { id: 'plans', key: '4', title: 'Plans', center: [LEFT, Y, -1.75], yaw: Math.PI / 2, w: 3.0, h: 2.0, glow: '#9f8cff' },
  { id: 'tasks', key: '5', title: 'Kairos Code', center: [LEFT, Y - 0.05, 1.55], yaw: Math.PI / 2, w: 2.3, h: 1.6, glow: '#4ad98a' },
  { id: 'mail', key: '6', title: 'Agents', center: [RIGHT, Y, -1.75], yaw: -Math.PI / 2, w: 3.0, h: 2.0, glow: '#f59e0b' },
  { id: 'gpu', key: '7', title: 'GPU', center: [RIGHT, Y - 0.05, 1.55], yaw: -Math.PI / 2, w: 2.3, h: 1.6, glow: '#e2685b' },
].map((p) => ({ ...p, px: [Math.round(p.w * PX_PER_M), Math.round(p.h * PX_PER_M)] }))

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
  const [model, setModel] = useState(null)

  useEffect(() => { api.profiles().then(setProfiles).catch((e) => setChatErr(`Kairos isn't answering (kc serve --kairos <url>): ${e.message}`)) }, [])
  const reload = () => world && user && api.room(world, user).then(setRoom).catch((e) => setChatErr(e.message))
  useEffect(() => { reload(); const t = setInterval(() => { if (!busy) reload() }, 30000); return () => clearInterval(t) }, [world, user])
  useEffect(() => {
    if (!profile?.model) return
    const check = () => api.pingModel(profile.model).then((r) => setModel({ ok: r.ok, name: profile.model })).catch(() => setModel({ ok: false, name: profile.model }))
    check(); const t = setInterval(check, 30000); return () => clearInterval(t)
  }, [profile?.model])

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

  // The room itself, once the panels exist.
  useEffect(() => {
    const panels = LAYOUT.map((p) => ({ ...p, el: els.current[p.id], glow: rgb(p.glow) }))
    try {
      roomRef.current = createRoom(canvas.current, { overlay: overlay.current, panels, onFocus: setFocused })
    } catch (e) { setErr(e.message) }
    const keys = (e) => {
      if (e.target.closest?.('input, textarea, select')) { if (e.key === 'Escape') e.target.blur(); return }
      const r = roomRef.current
      if (!r) return
      if (e.key === 'Escape' || e.key === '0') r.focus(-1)
      else if (/^[1-7]$/.test(e.key)) r.focus(Number(e.key) - 1)
      else if (e.key === 't') { r.setTour(!r.touring); setTouring(r.touring) }
    }
    window.addEventListener('keydown', keys)
    return () => { window.removeEventListener('keydown', keys); roomRef.current?.destroy() }
  }, [])

  // Her mood tints the chat panel's light.
  useEffect(() => {
    const c = hslRgb(hueOf(focus?.mood), 0.6, 0.6)
    LAYOUT[1].glowNow = c
    roomRef.current?.setGlow?.(1, c)
  }, [focus?.mood])

  const panelsJsx = LAYOUT.map((spec) => {
    const ref = (el) => { if (el) els.current[spec.id] = el }
    const p = { spec, ref, hic: HIC }
    switch (spec.id) {
      case 'portrait': return <Panel key={spec.id} {...p} title={focus?.name || 'Shannon'} className="dp-portrait">
        <PortraitBody world={world} person={focus} bust={bust} location={room?.location} speaking={!!live} /></Panel>
      case 'chat': return <Panel key={spec.id} {...p} title={`Chat${room ? ` · ${room.location.name}` : ''}`} status={busy ? 'speaking' : ''}>
        <ChatBody room={room} live={live} busy={busy} error={chatErr} onSend={send} /></Panel>
      case 'world': return <Panel key={spec.id} {...p} title={room?.world?.name ? `World · ${room.world.name}` : 'World'}><WorldBody room={room} model={model} /></Panel>
      case 'plans': return <Panel key={spec.id} {...p} title="Plans"><PlansBody data={plans} error={plansErr} /></Panel>
      case 'tasks': return <Panel key={spec.id} {...p} title="Kairos Code" status={tasks ? (tasks.online ? 'serving' : 'offline') : ''}>
        <TasksBody data={tasks} error={tasksErr} onChanged={() => setTick((t) => t + 1)} /></Panel>
      case 'mail': return <Panel key={spec.id} {...p} title="Agents and mailboxes"><MailBody data={mail} error={mailErr} /></Panel>
      case 'gpu': return <Panel key={spec.id} {...p} title="GPU" status={gpu?.gpus?.[0] ? `${Math.round(gpu.gpus[0].util)}%` : ''}>
        <GpuBody data={gpu} error={gpuErr} tasks={tasks} /></Panel>
      default: return null
    }
  })

  return (
    <div className={`desk ${HIC ? 'hic' : 'css3d'}`}>
      {HIC
        ? <canvas ref={canvas} className="desk-canvas" content="drawable">{panelsJsx}</canvas>
        : <>
            <canvas ref={canvas} className="desk-canvas" />
            <div ref={overlay} className="desk-overlay">{panelsJsx}</div>
          </>}
      <nav className="desk-hud">
        <span className="hud-brand" title="Kairos + Kairos Code">Kairos</span>
        <span className="hud-sep" />
        {LAYOUT.map((p, i) => (
          <button key={p.id} className={`hud-btn ${focused === i ? 'on' : ''}`} onClick={() => roomRef.current?.focus(focused === i ? -1 : i)} title={`${p.title} (${p.key})`}>
            <kbd>{p.key}</kbd>{p.title}
          </button>
        ))}
        <span className="hud-sep" />
        <button className={`hud-btn ${focused < 0 && !touring ? 'on' : ''}`} onClick={() => { roomRef.current?.setTour(false); setTouring(false); roomRef.current?.focus(-1) }} title="Drift (Esc)">Drift</button>
        <button className={`hud-btn ${touring ? 'on' : ''}`} onClick={() => { const r = roomRef.current; r?.setTour(!r.touring); setTouring(!!r?.touring) }} title="Tour the walls (T)">Tour</button>
        <span className="hud-mode" title={HIC ? 'Panels are real HTML drawn into the WebGL room (HTML-in-Canvas).' : 'This browser has no HTML-in-Canvas; panels are placed with CSS 3D.'}>
          {HIC ? 'HTML-in-Canvas' : 'CSS 3D'}
        </span>
      </nav>
      {err && <div className="desk-err">{err}</div>}
    </div>
  )
}
