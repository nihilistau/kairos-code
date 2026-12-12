import React, { createContext, useContext, useEffect, useMemo, useRef, useState } from 'react'
import { api } from './api.js'
import { targetKey } from './feed.js'

// Everything the panels share, whichever view they are in: what the desk polls, Shannon's chat, which
// thread each code window shows, notifications and settings.

export function usePoll(fn, ms, deps = []) {
  const [data, setData] = useState(null)
  const [error, setError] = useState('')
  useEffect(() => {
    let gone = false
    const run = () => { if (!document.hidden) fn().then((d) => { if (!gone) { setData(d); setError('') } }).catch((e) => { if (!gone) setError(e.message) }) }
    run()
    const t = setInterval(run, ms)
    return () => { gone = true; clearInterval(t) }
  }, deps)
  return [data, error]
}

export function useSaved(key, initial) {
  const [v, setV] = useState(() => {
    try { const s = localStorage.getItem(key); return s == null ? initial : { ...initial, ...JSON.parse(s) } } catch { return initial }
  })
  useEffect(() => { try { localStorage.setItem(key, JSON.stringify(v)) } catch {} }, [key, v])
  return [v, setV]
}

const DEFAULT_SETTINGS = {
  view: 'room',            // which view opens: 'room' (3D) or 'flat' (standard layout)
  motion: true,            // pulses, travelling messages, working dots
  toasts: true,            // pop a notification up when it arrives
  reasoning: false,        // show the model's reasoning in threads
  text: 'm',               // standard view text size: s, m, l
  cwd: '',                 // folder new tasks start in
  profile: '',             // model profile new tasks use ('' = kc serve's default)
  modelDirs: '',           // folders searched for .gguf files, one per line
  kairosUser: '',
}

const Ctx = createContext(null)
export const useDesk = () => useContext(Ctx)

export function DeskProvider({ children }) {
  const [settings, setSettings] = useSaved('kc-room-settings', DEFAULT_SETTINGS)
  const set = (patch) => setSettings((s) => ({ ...s, ...patch }))

  // -- the desk --
  const [tick, setTick] = useState(0)
  const refresh = () => setTick((t) => t + 1)
  const [plans, plansErr] = usePoll(api.deskPlans, 20000)
  const [mail, mailErr] = usePoll(api.deskMail, 2500)
  const [tasks, tasksErr] = usePoll(api.deskTasks, 2500, [tick])
  const [gpu, gpuErr] = usePoll(api.deskGpu, 2000)
  const [git, gitErr] = usePoll(api.deskGit, 10000, [tick])
  const [sessions, sessionsErr] = usePoll(api.deskSessions, 5000, [tick])

  // -- Kairos (Shannon's chat) --
  const [profiles, setProfiles] = useState(null)
  const user = settings.kairosUser || localStorage.getItem('kc-kairos-user') || profiles?.default_user || profiles?.users?.[0]?.name
  const world = profiles?.users?.find((u) => u.name === user)?.world
  const [room, setRoom] = useState(null)
  const [live, setLive] = useState(null)
  const [busy, setBusy] = useState(false)
  const [chatErr, setChatErr] = useState('')
  const [bust, setBust] = useState(0)
  const busyRef = useRef(false)
  busyRef.current = busy
  useEffect(() => { api.profiles().then(setProfiles).catch((e) => setChatErr(`Kairos isn't answering (kc serve --kairos <url>): ${e.message}`)) }, [])
  useEffect(() => {
    if (!world || !user) return
    const reload = () => api.room(world, user).then((r) => { setRoom(r); setChatErr('') }).catch((e) => setChatErr(e.message))
    reload()
    const t = setInterval(() => { if (!busyRef.current) reload() }, 30000)
    return () => clearInterval(t)
  }, [world, user])
  const say = async (text) => {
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
  const person = room?.people?.find((p) => p.id === (live?.speaker || room?.focus)) || room?.people?.find((p) => !p.you)
  const kairos = { profiles, user, world, room, live, busy, error: chatErr, bust, person, say }

  // -- which thread each code window shows, and which team the agents panel shows --
  const [targets, setTargets] = useSaved('kc-room-targets', {})
  const [team, setTeam] = useState(null)
  const [agent, setAgent] = useState(null)
  // Something asked for a panel to come forward: { type, key, n }.
  const [wanted, setWanted] = useState(null)
  const want = (type, key) => setWanted((w) => ({ type, key, n: (w?.n || 0) + 1 }))
  const open = (target, key = 'code') => {
    setTargets((t) => ({ ...t, [key]: target }))
    want('code', key)
  }
  // In the standard view this opens another code window; the room has one, so it shows there.
  const openNew = (target) => setWanted((w) => ({ type: 'code', key: 'new', target, n: (w?.n || 0) + 1 }))
  const setTarget = (key, target) => setTargets((t) => ({ ...t, [key]: target }))
  const dropTarget = (key) => setTargets((t) => { const n = { ...t }; delete n[key]; return n })
  const openTeam = (id, who = null) => { setTeam(id); setAgent(who); want('mail', 'mail') }

  // -- notifications: what changed since the last look --
  const [notes, setNotes] = useState([])
  const [toasts, setToasts] = useState([])
  const seen = useRef({ tasks: null, mail: null, online: null })
  const notify = (n) => {
    const note = { id: `${Date.now()}-${Math.random().toString(36).slice(2, 7)}`, time: Date.now(), read: false, ...n }
    setNotes((l) => [note, ...l].slice(0, 60))
    setToasts((l) => [...l, note].slice(-4))
    setTimeout(() => setToasts((l) => l.filter((x) => x.id !== note.id)), 7000)
  }
  useEffect(() => {
    if (!tasks) return
    const s = seen.current
    if (s.online != null && s.online !== tasks.online) {
      notify(tasks.online ? { tone: 'ok', title: 'Kairos Code is serving again' } : { tone: 'bad', title: 'Kairos Code stopped answering', text: tasks.error })
    }
    s.online = tasks.online
    if (!tasks.online) return
    const now = Object.fromEntries(tasks.tasks.map((t) => [t.id, { status: t.status, q: (t.questions || []).length }]))
    if (s.tasks) {
      for (const t of tasks.tasks) {
        const was = s.tasks[t.id]
        const target = { kind: 'task', id: t.id }
        const short = t.prompt?.length > 90 ? `${t.prompt.slice(0, 90)}…` : t.prompt
        if (!was) { if (t.status !== 'done') notify({ tone: 'info', title: 'Task started', text: short, target }) }
        else if (was.status !== t.status) {
          if (t.status === 'done') notify({ tone: 'ok', title: 'Task finished', text: short, target })
          else if (t.status === 'failed') notify({ tone: 'bad', title: 'Task failed', text: t.error || short, target })
          else if (t.status === 'cancelled') notify({ tone: 'info', title: 'Task cancelled', text: short, target })
        }
        const q = (t.questions || []).length
        if (q > (was?.q || 0)) {
          const last = t.questions[q - 1]
          notify({ tone: 'ask', title: last.kind === 'permission' ? 'A task needs permission' : 'A task has a question', text: last.kind === 'permission' ? (last.summary || last.tool) : last.text, target })
        }
      }
    }
    s.tasks = now
  }, [tasks])
  useEffect(() => {
    if (!mail?.teams) return
    const s = seen.current
    const now = {}
    for (const t of mail.teams) now[t.id] = t.messages.length ? `${t.messages.length}:${t.messages[t.messages.length - 1].t}` : ''
    if (s.mail) {
      for (const t of mail.teams) {
        if (s.mail[t.id] === now[t.id] || !t.messages.length) continue
        const m = t.messages[t.messages.length - 1]
        if (!(t.id in s.mail)) notify({ tone: 'info', title: 'A team started', text: `${m.from} to ${m.to}: ${m.text.slice(0, 100)}`, team: t.id })
        else if (m.kind === 'question' || m.kind === 'blocker') notify({ tone: 'ask', title: `${m.from} has a ${m.kind}`, text: m.text.slice(0, 140), team: t.id })
        else if (m.kind === 'report') notify({ tone: 'ok', title: `${m.from} reported back`, text: m.text.slice(0, 140), team: t.id })
      }
    }
    s.mail = now
  }, [mail])
  const unread = notes.filter((n) => !n.read).length
  const readAll = () => setNotes((l) => l.map((n) => (n.read ? n : { ...n, read: true })))
  const follow = (n) => {
    setNotes((l) => l.map((x) => (x.id === n.id ? { ...x, read: true } : x)))
    setToasts((l) => l.filter((x) => x.id !== n.id))
    if (n.target) open(n.target)
    else if (n.team) openTeam(n.team)
  }

  // -- acting on tasks --
  const startTask = async (prompt, cwd, key = 'code', profile) => {
    const t = await api.deskStartTask(prompt, cwd || settings.cwd || undefined, profile ?? (settings.profile || undefined))
    open({ kind: 'task', id: t.id }, key)
    refresh()
    return t
  }
  const answer = async (task, q, a) => { await api.deskAnswer(task, q.question_id ?? q.id, a); refresh() }
  const tell = (task, text) => api.deskTell(task, text)
  const cancel = async (task) => { await api.deskCancel(task); refresh() }

  // Counts for the pills.
  const running = tasks?.tasks?.filter((t) => t.status === 'running' || t.status === 'queued') || []
  const waiting = tasks?.tasks?.filter((t) => (t.questions || []).length) || []
  const liveTeams = mail?.teams?.filter((t) => t.active) || []
  // kc serve's own tasks write session files too; those show as tasks, not twice.
  const taskTitles = new Set(running.concat(waiting).map((t) => t.prompt.split('\n')[0].trim()))
  const liveSessions = sessions?.projects?.flatMap((p) => p.sessions.filter((s) => s.active && !taskTitles.has(s.title)).map((s) => ({ ...s, project: p.slug }))) || []

  const value = {
    settings, set,
    plans, plansErr, mail, mailErr, tasks, tasksErr, gpu, gpuErr, git, gitErr, sessions, sessionsErr, refresh,
    kairos,
    targets, open, openNew, setTarget, dropTarget, team, setTeam, agent, setAgent, openTeam, wanted, want,
    notes, toasts, unread, readAll, follow, clearNotes: () => setNotes([]), dismiss: (id) => setToasts((l) => l.filter((x) => x.id !== id)),
    startTask, answer, tell, cancel,
    running, waiting, liveTeams, liveSessions,
  }
  return <Ctx.Provider value={value}>{children}</Ctx.Provider>
}

// The title of whatever a code window shows.
export function useTargetInfo(target) {
  const d = useDesk()
  return useMemo(() => {
    if (!target) return { title: 'New task', status: '' }
    if (target.kind === 'task') {
      const t = d.tasks?.tasks?.find((x) => x.id === target.id)
      return { title: t?.prompt || `Task ${target.id}`, status: t?.status || '', live: t && (t.status === 'running' || t.status === 'queued' || t.status === 'waiting'), task: t, cwd: t?.cwd }
    }
    if (target.kind === 'session') {
      const p = d.sessions?.projects?.find((x) => x.slug === target.project)
      const s = p?.sessions?.find((x) => x.id === target.id)
      return { title: s?.title || target.id, status: s?.active ? 'writing' : 'session', live: !!s?.active, project: p, session: s, cwd: p?.root }
    }
    const t = d.mail?.teams?.find((x) => x.id === target.team)
    const a = t?.agents?.find((x) => x.id === target.agent)
    return { title: `${target.agent} · ${target.team.replace(/-team$/, '')}`, status: a?.active ? 'working' : 'agent', live: !!a?.active }
  }, [targetKey(target), d.tasks, d.sessions, d.mail])
}
