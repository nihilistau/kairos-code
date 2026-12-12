import React, { useEffect, useRef, useState } from 'react'
import { DeskProvider, useDesk } from './store.jsx'
import Room from './Room.jsx'
import Workspace from './Workspace.jsx'
import { TYPES } from './registry.jsx'
import { Menu, Item, NoteRow } from './panels.jsx'
import { ModelSettings } from './models.jsx'

// The window: a bar across the top (which view, what is running, notifications, settings) and under it
// either the 3D room or the standard layout. Both show the same panels from the same data.

function Pill({ tone, children, onClick, title }) {
  const C = onClick ? 'button' : 'span'
  return <C className={`pill top ${tone || ''}`} onClick={onClick} title={title}>{tone && <span className={`dot ${tone}`} />}{children}</C>
}

function TopBar({ view, setView, flat, onSettings }) {
  const d = useDesk()
  const g = d.gpu?.gpus?.[0]
  const online = d.tasks?.online
  return (
    <header className="topbar">
      <span className="brand" title="Kairos + Kairos Code">Kairos</span>
      <div className="seg" role="tablist" title="Switch between the 3D room and the standard layout (V)">
        <button className={view === 'room' ? 'on' : ''} onClick={() => setView('room')}>◈ Room</button>
        <button className={view === 'flat' ? 'on' : ''} onClick={() => setView('flat')}>▦ Layout</button>
      </div>
      <span className="top-sep" />
      {d.tasks && <Pill tone={online ? 'ok' : 'bad'} title={online ? 'kc serve is answering' : d.tasks.error}>{online ? 'serving' : 'offline'}</Pill>}
      {d.running.length > 0 && <Pill tone="live" onClick={() => d.open({ kind: 'task', id: d.running[0].id })} title="Tasks running now">{d.running.length} running</Pill>}
      {d.waiting.length > 0 && <Pill tone="ask" onClick={() => d.open({ kind: 'task', id: d.waiting[0].id })} title="Tasks waiting for your answer">{d.waiting.length} waiting for you</Pill>}
      {d.liveSessions.length > 0 && <Pill tone="live" onClick={() => d.open({ kind: 'session', project: d.liveSessions[0].project, id: d.liveSessions[0].id })} title="Sessions being written now">{d.liveSessions.length} live {d.liveSessions.length > 1 ? 'sessions' : 'session'}</Pill>}
      {d.liveTeams.length > 0 && <Pill tone="live" onClick={() => d.openTeam(d.liveTeams[0].id)} title="Teams with agents working">{d.liveTeams.length} {d.liveTeams.length > 1 ? 'teams' : 'team'} working</Pill>}
      {g && <Pill tone={g.util > 50 ? 'live' : ''} onClick={() => d.want('gpu', 'gpu')} title={g.name}>GPU {Math.round(g.util)}% · {((g.mem_used || 0) / 1024).toFixed(1)} GB</Pill>}
      <span className="grow" />
      {view === 'flat' && (
        <>
          <button className="ghost" title="Show or hide the sidebar" onClick={() => flat.current?.toggleSide()}>☰</button>
          <Menu align="right" label="＋ Panel" title="Add a panel to the layout">
            {TYPES.map((t) => {
              const there = !t.many && flat.current?.has(t.type)
              return <Item key={t.type} disabled={there} hint={there ? 'open' : t.about} onClick={() => flat.current?.add(t.type, -1, t.many ? null : undefined)}>{t.title}</Item>
            })}
          </Menu>
        </>
      )}
      <Menu align="right" className="bell" title="Notifications"
        label={<span onClick={() => setTimeout(d.readAll, 1500)}>🔔{d.unread > 0 && <i className="badge">{d.unread}</i>}</span>}>
        <div className="menu-h" data-keep>Notifications{d.notes.length > 0 && <button className="link small" onClick={d.clearNotes}>clear</button>}</div>
        {!d.notes.length && <div className="menu-empty">Nothing yet. Finished tasks, questions and team reports land here.</div>}
        <div className="notes">{d.notes.slice(0, 20).map((n) => <NoteRow key={n.id} n={n} />)}</div>
      </Menu>
      <button className="ghost" title="Settings" onClick={onSettings}>⚙</button>
    </header>
  )
}

function Settings({ onClose, flat, view }) {
  const d = useDesk()
  const s = d.settings
  const Check = ({ k, children, hint }) => (
    <label className="set-row"><input type="checkbox" checked={!!s[k]} onChange={(e) => d.set({ [k]: e.target.checked })} />
      <span><b>{children}</b>{hint && <em>{hint}</em>}</span></label>
  )
  const users = d.kairos.profiles?.users || []
  return (
    <div className="modal" onPointerDown={(e) => { if (e.target === e.currentTarget) onClose() }}>
      <div className="modal-box">
        <div className="modal-h"><b>Settings</b><span className="grow" /><button className="ghost" onClick={onClose}>✕</button></div>
        <div className="set-sec">View</div>
        <label className="set-row"><span><b>Open in</b><em>Which view shows when the app starts</em></span>
          <select value={s.view} onChange={(e) => d.set({ view: e.target.value })}><option value="room">3D room</option><option value="flat">Standard layout</option></select></label>
        <label className="set-row"><span><b>Text size</b><em>In the standard layout</em></span>
          <select value={s.text} onChange={(e) => d.set({ text: e.target.value })}><option value="s">Small</option><option value="m">Medium</option><option value="l">Large</option></select></label>
        <Check k="motion" hint="Pulses, travelling messages and working dots">Motion</Check>
        <ModelSettings />
        <div className="set-sec">Threads</div>
        <Check k="reasoning" hint="Show the model's reasoning where a session kept it">Reasoning</Check>
        <label className="set-row"><span><b>Folder for new tasks</b><em>Used when a task names none</em></span>
          <input value={s.cwd} onChange={(e) => d.set({ cwd: e.target.value })} placeholder="kc serve's own folder" /></label>
        <div className="set-sec">Notifications</div>
        <Check k="toasts" hint="Pop up when a task finishes, asks something, or a team reports">Pop-ups</Check>
        {users.length > 1 && <>
          <div className="set-sec">Kairos</div>
          <label className="set-row"><span><b>Who you are</b><em>The Kairos profile the chat uses</em></span>
            <select value={d.kairos.user || ''} onChange={(e) => d.set({ kairosUser: e.target.value })}>{users.map((u) => <option key={u.name}>{u.name}</option>)}</select></label>
        </>}
        <div className="set-sec">Layout</div>
        <div className="set-row"><span><b>Start over</b><em>Put the panels back where they began</em></span>
          <span className="set-btns">
            <button onClick={() => { if (view === 'flat') flat.current?.reset(); else { localStorage.removeItem('kc-room-flat') } }}>Standard layout</button>
            <button onClick={() => { localStorage.removeItem('kc-room-walls'); location.reload() }}>Room walls</button>
          </span></div>
      </div>
    </div>
  )
}

function Toasts() {
  const d = useDesk()
  if (!d.settings.toasts || !d.toasts.length) return null
  return (
    <div className="toasts">
      {d.toasts.map((n) => (
        <div key={n.id} className={`toast ${n.tone || ''}`}>
          <NoteRow n={n} /><button className="ghost" onClick={() => d.dismiss(n.id)}>✕</button>
        </div>
      ))}
    </div>
  )
}

function Shell() {
  const d = useDesk()
  const [view, setViewState] = useState(() => (new URLSearchParams(location.search).get('view') || localStorage.getItem('kc-room-view') || d.settings.view) === 'flat' ? 'flat' : 'room')
  const [settings, setSettings] = useState(false)
  const flat = useRef(null)
  const setView = (v) => { localStorage.setItem('kc-room-view', v); setViewState(v) }
  useEffect(() => {
    const keys = (e) => {
      if (e.target.closest?.('input, textarea, select') || e.ctrlKey || e.metaKey || e.altKey) return
      if (e.key === 'v') setView(view === 'room' ? 'flat' : 'room')
      else if (e.key === ',') setSettings(true)
      else if (e.key === 'Escape' && settings) setSettings(false)
    }
    window.addEventListener('keydown', keys)
    return () => window.removeEventListener('keydown', keys)
  }, [view, settings])
  return (
    <div className={`app v-${view} ${d.settings.motion ? '' : 'no-motion'}`}>
      <TopBar view={view} setView={setView} flat={flat} onSettings={() => setSettings(true)} />
      <main className="app-main">
        {view === 'room' ? <Room /> : <Workspace registerAdd={(a) => { flat.current = a }} />}
      </main>
      <Toasts />
      {settings && <Settings onClose={() => setSettings(false)} flat={flat} view={view} />}
    </div>
  )
}

export default function App() {
  return <DeskProvider><Shell /></DeskProvider>
}
