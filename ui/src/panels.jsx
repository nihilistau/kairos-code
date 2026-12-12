import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { api } from './api.js'
import { useDesk, useTargetInfo } from './store.jsx'
import { Thread, ago } from './thread.jsx'
import { targetKey } from './feed.js'

// What goes in a panel. The same bodies hang on the room's walls and sit in the standard layout; they size
// themselves in em, so each view only sets the type size.

// A button that opens a list under it. Closes on a click anywhere else or Escape.
export function Menu({ label, children, className = '', align = 'left', title }) {
  const [open, setOpen] = useState(false)
  const ref = useRef(null)
  useEffect(() => {
    if (!open) return
    const away = (e) => { if (!ref.current?.contains(e.target)) setOpen(false) }
    const esc = (e) => { if (e.key === 'Escape') setOpen(false) }
    document.addEventListener('pointerdown', away, true)
    document.addEventListener('keydown', esc)
    return () => { document.removeEventListener('pointerdown', away, true); document.removeEventListener('keydown', esc) }
  }, [open])
  return (
    <span className={`menu ${className} ${open ? 'open' : ''}`} ref={ref}>
      <button type="button" className="menu-btn" title={title} onClick={() => setOpen(!open)}>{label}</button>
      {open && <div className={`menu-list ${align}`} onClick={(e) => { if (e.target.closest('[data-keep]') == null) setOpen(false) }}>{children}</div>}
    </span>
  )
}
export const Item = ({ children, onClick, on, disabled, hint }) => (
  <button type="button" className={`menu-item ${on ? 'on' : ''}`} disabled={disabled} onClick={onClick}>
    <span className="mi-main">{children}</span>{hint && <span className="mi-hint">{hint}</span>}
  </button>
)

// A team or session id as something readable: its date and time when it carries one.
export const short = (id) => {
  const m = /(\d{4})(\d\d)(\d\d)-(\d\d)(\d\d)/.exec(id)
  return m ? `${m[2]}-${m[3]} ${m[4]}:${m[5]}` : id.replace(/-team$/, '').slice(-13)
}
const statusDot = (s) => (s === 'running' || s === 'queued' ? 'live' : s === 'waiting' ? 'ask' : s === 'failed' ? 'bad' : s === 'done' ? 'ok' : '')

// -- Shannon's chat -------------------------------------------------------------------------------

export function ChatBody() {
  const { room, live, busy, error, say: onSend } = useDesk().kairos
  const [text, setText] = useState('')
  const end = useRef(null)
  const names = Object.fromEntries((room?.people || []).map((p) => [p.id, p.name]))
  const me = room?.people?.find((p) => p.you)?.id
  useEffect(() => { const el = end.current?.parentElement; if (el) el.scrollTop = el.scrollHeight }, [room?.rows?.length, live?.text])
  const rows = (room?.rows || []).slice(-40)
  return (
    <div className="chatp">
      <div className="chatp-lines">
        {!room && <div className="muted">Opening the room…</div>}
        {room && rows.length === 0 && !live && <div className="muted">{room.location?.description || 'Say hello.'}</div>}
        {rows.map((r, i) => r.speaker === '_world'
          ? <div key={i} className="cl world">{r.text}</div>
          : (
            <div key={i} className={`cl ${r.speaker === me ? 'you' : 'them'}`}>
              {r.speaker !== me && <div className="cl-who">{names[r.speaker] || r.speaker}</div>}
              <div className="cl-text">{r.text}</div>
            </div>
          ))}
        {live && (
          <div className="cl them live">
            <div className="cl-who">{live.name}</div>
            <div className="cl-text">{live.text || '…'}</div>
          </div>
        )}
        <div ref={end} />
      </div>
      {error && <div className="chatp-err">{error}</div>}
      <form className="chatp-in" onSubmit={(e) => { e.preventDefault(); if (!busy && text.trim()) { onSend(text); setText('') } }}>
        <input value={text} onChange={(e) => setText(e.target.value)} placeholder={busy ? 'listening…' : 'Say something'} />
        <button disabled={busy || !text.trim()}>Send</button>
      </form>
    </div>
  )
}

// -- her portrait ---------------------------------------------------------------------------------

export function PortraitBody() {
  const k = useDesk().kairos
  const { world, person, bust } = k, location = k.room?.location, speaking = !!k.live
  const [src, setSrc] = useState(null)
  const url = person && world ? api.portraitUrl(world, person.id, person.mood, person.outfit, bust) : null
  useEffect(() => {
    if (!url) return
    let gone = false
    const img = new Image()
    img.onload = () => { if (!gone) setSrc(url) }
    img.src = url
    return () => { gone = true }
  }, [url])
  if (!person) return <div className="muted center">Nobody else is here.</div>
  return (
    <div className={`portp ${speaking ? 'speaking' : ''}`}>
      {src ? <img src={src} alt={person.name} /> : <div className="portp-initial">{person.name.slice(0, 1)}</div>}
      <div className="portp-cap">
        <b>{person.name}</b>
        <span>{person.mood}</span>
        {location && <span className="muted">{location.name}</span>}
      </div>
    </div>
  )
}

// -- plans ----------------------------------------------------------------------------------------

export function PlansBody() {
  const d = useDesk()
  const data = d.plans, error = d.plansErr
  const [shut, setShut] = useState({})
  if (error) return <div className="muted">{error}</div>
  if (!data) return <div className="muted">…</div>
  return (
    <div className="plansp">
      {data.projects.map((p) => {
        const ms = p.milestones || []
        const done = ms.filter((m) => m.done).length
        const total = ms.filter((m) => !m.track).length
        // The next milestone; once they're all done, the track the latest progress entry is on.
        const latest = p.progress?.[0]?.title || ''
        const next = ms.find((m) => !m.done && !m.track)
          || ms.find((m) => m.track && m.reached && latest.includes(m.reached)) || ms.filter((m) => m.track).pop()
        const live = p.live?.[0]
        return (
          <section key={p.name} className={`pp ${shut[p.name] ? 'shut' : ''}`}>
            <div className="pp-head" onClick={() => setShut({ ...shut, [p.name]: !shut[p.name] })}>
              <span className="chev">{shut[p.name] ? '▸' : '▾'}</span><b>{p.name}</b>
              {total > 0 && <span className="muted">{done} of {total} milestones</span>}
              {!p.exists && <span className="muted">folder not found</span>}
            </div>
            {total > 0 && (
              <div className="pp-ms">
                {p.milestones.map((m) => (
                  <span key={m.file || m.id} className={`ms ${m.done ? 'done' : ''} ${m === next ? 'next' : ''} ${m.track ? 'track' : ''}`} title={m.title}>{m.track && m.reached ? `${m.id} · ${m.reached}` : m.id}</span>
                ))}
              </div>
            )}
            {next && (
              <div className="pp-next">
                <div><span className="tag">{next.track ? 'track' : 'next'}</span> {next.title}{next.reached ? ` (at ${next.reached})` : ''}</div>
                {next.done_when?.slice(0, 2).map((d, i) => <div key={i} className="pp-dw">✓ when {d}</div>)}
              </div>
            )}
            {live && (
              <div className="pp-live">
                <div><span className="tag live">live plan</span> {live.title || live.path} <span className="muted">· {ago(live.modified)}</span></div>
                {live.tasks.slice(0, 4).map((t) => {
                  const ck = live.checks.find((c) => c.text.startsWith(t.id + ' ') || c.text.startsWith(t.id + '.'))
                  return <div key={t.id} className={`pp-task ${ck?.done ? 'done' : ''}`}><span>{ck?.done ? '■' : '□'}</span> {t.task} <em>{t.owner}</em></div>
                })}
                {live.tasks.length === 0 && live.checks.slice(0, 5).map((c, i) => <div key={i} className={`pp-task ${c.done ? 'done' : ''}`}><span>{c.done ? '■' : '□'}</span> {c.text}</div>)}
              </div>
            )}
            {p.progress?.[0] && <div className="pp-last"><span className="muted">latest:</span> {p.progress[0].title}</div>}
          </section>
        )
      })}
    </div>
  )
}

// -- the code window: one live thread, and a way to pick another ------------------------------------

// What a code window shows when nothing was picked: the newest task still going, else the newest task.
function autoTarget(d) {
  const ts = d.tasks?.tasks || []
  const t = ts.find((x) => !['done', 'failed', 'cancelled'].includes(x.status)) || ts[0]
  if (t) return { kind: 'task', id: t.id }
  const s = d.liveSessions[0]
  return s ? { kind: 'session', project: s.project, id: s.id } : null
}
export const codeTarget = (d, key) => (key in d.targets ? d.targets[key] : autoTarget(d))

export function CodeBody({ panelKey = 'code' }) {
  const d = useDesk()
  const target = codeTarget(d, panelKey)
  const info = useTargetInfo(target)
  const tasks = d.tasks?.tasks || []
  const is = (t) => targetKey(t) === targetKey(target)
  return (
    <div className="codep">
      <div className="codep-bar">
        <Menu className="grow-menu" title="Pick a task or session" label={<>
          <span className={`dot ${info.live ? 'live' : statusDot(info.status)}`} />
          <span className="codep-title">{info.title}</span><span className="chev">▾</span></>}>
          <div className="menu-h">Tasks</div>
          {!tasks.length && <div className="menu-empty">No tasks yet</div>}
          {tasks.slice(0, 8).map((t) => (
            <Item key={t.id} on={is({ kind: 'task', id: t.id })} hint={t.status} onClick={() => d.open({ kind: 'task', id: t.id }, panelKey)}>
              <span className={`dot ${statusDot(t.status)}`} />{t.prompt}
            </Item>
          ))}
          {(d.sessions?.projects || []).slice(0, 4).map((p) => (
            <React.Fragment key={p.slug}>
              <div className="menu-h">{p.name}</div>
              {p.sessions.slice(0, 5).map((s) => (
                <Item key={s.id} on={is({ kind: 'session', project: p.slug, id: s.id })} hint={ago(s.modified)}
                  onClick={() => d.open({ kind: 'session', project: p.slug, id: s.id }, panelKey)}>
                  <span className={`dot ${s.active ? 'live' : ''}`} />{s.title || s.id}
                </Item>
              ))}
            </React.Fragment>
          ))}
        </Menu>
        <button className="ghost" title="Start a new task" onClick={() => d.open(null, panelKey)}>＋ New</button>
      </div>
      <Thread target={target} panelKey={panelKey} />
    </div>
  )
}

// -- sessions: everything there is to open ---------------------------------------------------------

function Fold({ title, count, live, children, start = true, id }) {
  const k = `kc-fold-${id || title}`
  const [open, setOpen] = useState(() => { const v = localStorage.getItem(k); return v == null ? start : v === '1' })
  const flip = () => { localStorage.setItem(k, open ? '0' : '1'); setOpen(!open) }
  return (
    <section className={`fold ${open ? 'open' : ''}`}>
      <button className="fold-h" onClick={flip}>
        <span className="chev">{open ? '▾' : '▸'}</span><b>{title}</b>
        {live > 0 && <span className="pill live"><span className="dot live" />{live} live</span>}
        <span className="grow" />{count != null && <span className="count">{count}</span>}
      </button>
      {open && <div className="fold-b">{children}</div>}
    </section>
  )
}

export function SessionsBody() {
  const d = useDesk()
  const [q, setQ] = useState('')
  const [more, setMore] = useState({})
  const current = new Set(Object.values(d.targets).map(targetKey))
  const match = (s) => !q || String(s || '').toLowerCase().includes(q.toLowerCase())
  const Row = ({ target, dot, title, meta, extra }) => (
    <div className={`nav-row ${current.has(targetKey(target)) ? 'on' : ''}`}>
      <button className="nav-main" onClick={() => d.open(target)} title={title}>
        <span className={`dot ${dot}`} /><span className="nav-title">{title}</span><span className="nav-meta">{meta}</span>
      </button>
      {extra}
      <button className="nav-act" title="Open in its own window" onClick={() => d.openNew(target)}>⧉</button>
    </div>
  )
  const tasks = (d.tasks?.tasks || []).filter((t) => match(t.prompt))
  const projects = d.sessions?.projects || []
  const teams = (d.mail?.teams || []).filter((t) => match(t.id) || match(t.project))
  return (
    <div className="navp">
      <input className="nav-q" value={q} onChange={(e) => setQ(e.target.value)} placeholder="Filter tasks, sessions, teams" />
      <div className="nav-scroll">
        <Fold title="Tasks" id="tasks" count={tasks.length} live={tasks.filter((t) => statusDot(t.status) === 'live' || t.status === 'waiting').length}>
          {d.tasks && !d.tasks.online && <div className="muted small">Kairos Code isn't serving.</div>}
          {d.tasks?.online && !tasks.length && <div className="muted small">No tasks yet. Start one in a code window.</div>}
          {tasks.map((t) => (
            <Row key={t.id} target={{ kind: 'task', id: t.id }} dot={statusDot(t.status)} title={t.prompt}
              meta={(t.questions || []).length ? 'asks' : t.status} />
          ))}
        </Fold>
        {projects.map((p) => {
          const list = p.sessions.filter((s) => match(s.title) || match(s.id))
          if (q && !list.length) return null
          const n = more[p.slug] ? list.length : 6
          return (
            <Fold key={p.slug} id={`p-${p.slug}`} title={p.name} count={p.total} live={p.sessions.filter((s) => s.active).length} start={projects.indexOf(p) < 2}>
              <div className="nav-root" title={p.root}>{p.root}</div>
              {list.slice(0, n).map((s) => (
                <Row key={s.id} target={{ kind: 'session', project: p.slug, id: s.id }} dot={s.active ? 'live' : ''} title={s.title || s.id} meta={ago(s.modified)}
                  extra={s.team && <button className="nav-act team" title="This session's team" onClick={() => d.openTeam(s.team)}>⇉</button>} />
              ))}
              {list.length > n && <button className="link small" onClick={() => setMore({ ...more, [p.slug]: true })}>{list.length - n} more</button>}
            </Fold>
          )
        })}
        {d.sessions && !projects.length && <div className="muted small pad">No sessions on disk yet{d.sessions.home ? ` in ${d.sessions.home}` : ''}.</div>}
        <Fold title="Teams" id="teams" count={teams.length} live={teams.filter((t) => t.active).length}>
          {!teams.length && <div className="muted small">No teams yet.</div>}
          {teams.map((t) => (
            <div key={t.id} className={`nav-row ${d.team === t.id ? 'on' : ''}`}>
              <button className="nav-main" onClick={() => d.openTeam(t.id)} title={`${t.project} · ${t.id}`}>
                <span className={`dot ${t.active ? 'live' : ''}`} /><span className="nav-title">{short(t.id)} <span className="muted">{t.project}</span></span>
                <span className="nav-meta">{t.agents.length} agents · {ago(t.modified)}</span>
              </button>
            </div>
          ))}
        </Fold>
      </div>
    </div>
  )
}

// -- agents and their mailboxes, live --------------------------------------------------------------

const KIND_TONE = { question: 'ask', blocker: 'ask', report: 'ok', progress: 'info', delegate: 'go', reply: 'go', tell: 'go', cancel: 'bad' }
const msgKey = (m) => `${m.t}|${m.from}|${m.to}|${m.kind}`
const clock = (t) => { if (typeof t !== 'number') return ''; const s = Math.round(t); return s < 60 ? `+${s}s` : s < 3600 ? `+${Math.floor(s / 60)}m${String(s % 60).padStart(2, '0')}` : `+${Math.floor(s / 3600)}h${String(Math.floor(s / 60) % 60).padStart(2, '0')}` }

// Who is in the team and who is talking to whom: the lead in the middle at the top, the rest in an arc
// under it. A message that just arrived travels along its line.
function AgentGraph({ team, pulses, picked, onPick }) {
  const W = 520, H = 190
  const lead = team.agents.find((a) => /orchestrator|lead/.test(a.id)) || team.agents[0]
  const rest = team.agents.filter((a) => a !== lead).sort((a, b) => a.id.localeCompare(b.id, undefined, { numeric: true }))
  const pos = { [lead.id]: [W / 2, 46] }
  rest.forEach((a, i) => {
    const f = rest.length === 1 ? 0.5 : i / (rest.length - 1)
    pos[a.id] = [60 + f * (W - 120), 132 - Math.sin(f * Math.PI) * 14 + 14]
  })
  const edges = new Map()
  for (const m of team.messages) {
    const k = [m.from, m.to].sort().join('|')
    edges.set(k, (edges.get(k) || 0) + 1)
  }
  const last = team.messages[team.messages.length - 1]
  const lastEdge = last && team.active ? [last.from, last.to].sort().join('|') : null
  return (
    <svg className="graph" viewBox={`0 0 ${W} ${H}`} preserveAspectRatio="xMidYMid meet">
      {[...edges].map(([k, n]) => {
        const [a, b] = k.split('|')
        if (!pos[a] || !pos[b]) return null
        return <line key={k} className={`g-edge ${k === lastEdge ? 'hot' : ''}`} x1={pos[a][0]} y1={pos[a][1]} x2={pos[b][0]} y2={pos[b][1]} strokeWidth={Math.min(4, 1 + n / 6)} />
      })}
      {pulses.map((p) => pos[p.from] && pos[p.to] && (
        <circle key={p.id} className={`g-pulse ${KIND_TONE[p.kind] || ''}`} r="6"
          style={{ '--x1': `${pos[p.from][0]}px`, '--y1': `${pos[p.from][1]}px`, '--x2': `${pos[p.to][0]}px`, '--y2': `${pos[p.to][1]}px` }} />
      ))}
      {team.agents.map((a) => {
        const [x, y] = pos[a.id]
        return (
          <g key={a.id} className={`g-node ${a.active ? 'active' : ''} ${picked === a.id ? 'on' : ''} ${a === lead ? 'lead' : ''}`} transform={`translate(${x},${y})`} onClick={() => onPick(picked === a.id ? null : a.id)}>
            {a.active && <circle className="g-ring" r="22" />}
            <circle className="g-dot" r={a === lead ? 17 : 14} />
            <text className="g-count" y="4">{a.sent + a.got}</text>
            <text className="g-name" y={a === lead ? -24 : 32}>{a.id}</text>
          </g>
        )
      })}
    </svg>
  )
}

export function AgentsBody() {
  const d = useDesk()
  const data = d.mail
  const [tab, setTab] = useState('mail')
  const [kind, setKind] = useState('')
  const [openMsgs, setOpenMsgs] = useState(() => new Set())
  const [pulses, setPulses] = useState([])
  const [fresh, setFresh] = useState(() => new Set())
  const known = useRef({})
  const box = useRef(null)
  const stick = useRef(true)
  const teams = data?.teams || []
  const team = teams.find((t) => t.id === d.team) || teams[0]

  // New messages: send a pulse along the line and mark the row for a moment.
  useEffect(() => {
    if (!team) return
    const keys = team.messages.map(msgKey)
    const before = known.current[team.id]
    known.current[team.id] = new Set(keys)
    if (!before) return
    const added = team.messages.filter((m) => !before.has(msgKey(m)))
    if (!added.length) return
    const stamp = Date.now()
    const ps = added.slice(-6).map((m, i) => ({ id: `${stamp}-${i}`, from: m.from, to: m.to, kind: m.kind }))
    setPulses((l) => [...l, ...ps])
    setFresh((f) => new Set([...f, ...added.map(msgKey)]))
    const t = setTimeout(() => {
      setPulses((l) => l.filter((p) => !ps.includes(p)))
      setFresh((f) => { const n = new Set(f); added.forEach((m) => n.delete(msgKey(m))); return n })
    }, 2600)
    return () => clearTimeout(t)
  }, [team?.id, team?.messages?.length, team?.modified])

  const agent = team?.agents.some((a) => a.id === d.agent) ? d.agent : null
  const msgs = (team?.messages || []).filter((m) => (!agent || m.from === agent || m.to === agent) && (!kind || m.kind === kind))
  useLayoutEffect(() => { const el = box.current; if (el && stick.current) el.scrollTop = el.scrollHeight }, [msgs.length, team?.id, tab])
  useEffect(() => { if (!agent && tab === 'log') setTab('mail') }, [agent])

  if (d.mailErr && !data) return <div className="muted">{d.mailErr}</div>
  if (!data) return <div className="muted">…</div>
  if (!team) return <div className="muted">No Kairos Code teams yet{data.home ? ` in ${data.home}` : ''}. A run with a team writes its mailbox there, and it shows here as it happens.</div>
  const kinds = [...new Set(team.messages.map((m) => m.kind))]
  const hasLog = agent && team.logs.includes(agent)
  const flip = (k) => setOpenMsgs((s) => { const n = new Set(s); n.has(k) ? n.delete(k) : n.add(k); return n })
  return (
    <div className="mailp">
      <div className="mailp-teams">
        {teams.map((t) => (
          <button key={t.id} className={`chip ${t.id === team.id ? 'on' : ''}`} onClick={() => { d.setTeam(t.id); d.setAgent(null) }} title={`${t.project} · ${t.id}`}>
            <span className={`dot ${t.active ? 'live' : ''}`} />{short(t.id)} <span className="muted">{t.active ? 'live' : ago(t.modified)}</span>
          </button>
        ))}
      </div>
      <AgentGraph team={team} pulses={pulses} picked={agent} onPick={(id) => d.setAgent(id)} />
      <div className="mailp-tabs">
        <button className={`tab ${tab === 'mail' ? 'on' : ''}`} onClick={() => setTab('mail')}>Mail <span className="count">{msgs.length}</span></button>
        {agent && <button className={`tab ${tab === 'log' ? 'on' : ''}`} disabled={!hasLog} title={hasLog ? '' : 'This agent keeps no run log in the team folder'} onClick={() => setTab('log')}>
          <span className={`dot ${team.agents.find((a) => a.id === agent)?.active ? 'live' : ''}`} />{agent} at work</button>}
        {agent && <button className="chip on" onClick={() => d.setAgent(null)} title="Show everyone">{agent} ✕</button>}
        <span className="grow" />
        {tab === 'mail' && kinds.length > 1 && (
          <Menu align="right" label={<>{kind || 'all kinds'} <span className="chev">▾</span></>}>
            <Item on={!kind} onClick={() => setKind('')}>all kinds</Item>
            {kinds.map((k) => <Item key={k} on={kind === k} onClick={() => setKind(k)}>{k}</Item>)}
          </Menu>
        )}
        {hasLog && <button className="ghost" title="Open this agent's work in a code window" onClick={() => d.open({ kind: 'agent', team: team.id, agent })}>↗</button>}
      </div>
      {tab === 'log' && hasLog
        ? <div className="mailp-log"><Thread target={{ kind: 'agent', team: team.id, agent }} /></div>
        : (
          <div className="mailp-msgs" ref={box} onScroll={() => { const el = box.current; stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 60 }}>
            {!msgs.length && <div className="muted">No messages{agent ? ` to or from ${agent}` : ''} yet.</div>}
            {msgs.map((m) => {
              const k = msgKey(m), open = openMsgs.has(k)
              return (
                <div key={k} className={`mm ${KIND_TONE[m.kind] || ''} ${open ? 'open' : ''} ${fresh.has(k) ? 'fresh' : ''}`} onClick={() => flip(k)}>
                  <div className="mm-h">
                    <button className="who" onClick={(e) => { e.stopPropagation(); d.setAgent(m.from) }}>{m.from}</button>
                    <span className="arrow">→</span>
                    <button className="who" onClick={(e) => { e.stopPropagation(); d.setAgent(m.to) }}>{m.to}</button>
                    <span className={`pill ${KIND_TONE[m.kind] || ''}`}>{m.kind}</span>
                    <span className="grow" /><span className="mm-t0">{clock(m.t)}</span><span className="chev">{open ? '▾' : '▸'}</span>
                  </div>
                  <div className="mm-t">{m.text || <span className="muted">(nothing)</span>}</div>
                </div>
              )
            })}
            {team.active && <div className="th-working"><i /><i /><i /><span>{team.agents.filter((a) => a.active).map((a) => a.id).join(', ') || 'team'} working</span></div>}
          </div>
        )}
    </div>
  )
}

// -- activity: what is going on right now, and what happened -----------------------------------------

export function ActivityBody() {
  const d = useDesk()
  const now = [
    ...d.running.map((t) => ({ key: `t${t.id}`, dot: 'live', text: t.prompt, meta: `task · ${t.turns} turns`, go: () => d.open({ kind: 'task', id: t.id }) })),
    ...d.waiting.map((t) => ({ key: `w${t.id}`, dot: 'ask', text: t.questions[0].text || t.prompt, meta: 'waiting for you', go: () => d.open({ kind: 'task', id: t.id }) })),
    ...d.liveSessions.map((s) => ({ key: `s${s.id}`, dot: 'live', text: s.title || s.id, meta: 'session', go: () => d.open({ kind: 'session', project: s.project, id: s.id }) })),
    ...d.liveTeams.map((t) => ({ key: `m${t.id}`, dot: 'live', text: `${short(t.id)}: ${t.agents.filter((a) => a.active).map((a) => a.id).join(', ') || 'team'}`, meta: 'team', go: () => d.openTeam(t.id) })),
  ]
  return (
    <div className="actp">
      <div className="act-h"><b>Now</b>{now.length > 0 && <span className="pill live"><span className="dot live" />{now.length}</span>}</div>
      {!now.length && <div className="muted small">Nothing is running.</div>}
      {now.map((n) => (
        <button key={n.key} className="act-row" onClick={n.go}><span className={`dot ${n.dot}`} /><span className="act-text">{n.text}</span><span className="nav-meta">{n.meta}</span></button>
      ))}
      <div className="act-h"><b>Earlier</b><span className="grow" />
        {d.notes.length > 0 && <button className="link small" onClick={d.clearNotes}>clear</button>}</div>
      <div className="act-scroll">
        {!d.notes.length && <div className="muted small">Finished tasks, questions and team reports show here as they come in.</div>}
        {d.notes.map((n) => <NoteRow key={n.id} n={n} />)}
      </div>
    </div>
  )
}

export function NoteRow({ n }) {
  const d = useDesk()
  return (
    <button className={`note ${n.tone || ''} ${n.read ? 'read' : ''}`} onClick={() => d.follow(n)}>
      <span className={`dot ${n.tone === 'ok' ? 'ok' : n.tone === 'bad' ? 'bad' : n.tone === 'ask' ? 'ask' : 'live'}`} />
      <span className="note-b"><b>{n.title}</b>{n.text && <span>{n.text}</span>}</span>
      <span className="nav-meta">{ago(n.time / 1000)}</span>
    </button>
  )
}

// -- GPU ------------------------------------------------------------------------------------------

function Spark({ values, max, color, h = 70 }) {
  const w = 600
  if (values.length < 2) return <svg className="spark" viewBox={`0 0 ${w} ${h}`} preserveAspectRatio="none" />
  const pts = values.map((v, i) => `${(i / (values.length - 1)) * w},${h - (Math.min(v, max) / max) * (h - 4) - 2}`)
  return (
    <svg viewBox={`0 0 ${w} ${h}`} preserveAspectRatio="none" className="spark">
      <polyline points={`0,${h} ${pts.join(' ')} ${w},${h}`} fill={color} fillOpacity=".12" stroke="none" />
      <polyline points={pts.join(' ')} fill="none" stroke={color} strokeWidth="2" />
    </svg>
  )
}

export function GpuBody() {
  const d = useDesk()
  const data = d.gpu, error = d.gpuErr, tasks = d.tasks
  const hist = useRef([])
  const g = data?.gpus?.[0]
  useEffect(() => {
    if (!g) return
    hist.current = [...hist.current, { util: g.util || 0, mem: g.mem_used || 0 }].slice(-90)
  }, [data?.time])
  if (error) return <div className="muted">{error}</div>
  if (!data) return <div className="muted">…</div>
  if (!g) return <div className="muted">No GPU readings ({data.error || 'nvidia-smi gave nothing'}).</div>
  const memPct = g.mem_total ? (100 * g.mem_used / g.mem_total) : 0
  const running = tasks?.tasks?.filter((t) => t.status === 'running') || []
  const tok = running.reduce((a, t) => a + (t.tokens?.completion || 0), 0)
  return (
    <div className="gpup">
      <div className="gpup-name">{g.name}</div>
      <div className="gpup-big">
        <div><b>{Math.round(g.util ?? 0)}<small>%</small></b><span>busy</span></div>
        <div><b>{((g.mem_used || 0) / 1024).toFixed(1)}<small>/{((g.mem_total || 0) / 1024).toFixed(0)} GB</small></b><span>VRAM</span></div>
        <div><b>{Math.round(g.temp ?? 0)}<small>°C</small></b><span>temp</span></div>
        <div><b>{Math.round(g.power ?? 0)}<small>W</small></b><span>power</span></div>
      </div>
      <div className="gpup-row"><span>busy</span><Spark values={hist.current.map((x) => x.util)} max={100} color="#46d9e6" /></div>
      <div className="gpup-row"><span>VRAM</span><Spark values={hist.current.map((x) => x.mem)} max={g.mem_total || 1} color="#e8b64c" /></div>
      <div className="gpup-bar"><i style={{ width: `${memPct}%` }} /></div>
      <div className="muted">{running.length ? `${running.length} Kairos Code task${running.length > 1 ? 's' : ''} running · ${tok} tokens out` : 'No Kairos Code task running'}</div>
    </div>
  )
}

// The Git wall: each desk project's branch, how far it is from its upstream, what changed, the newest
// commits and, when its origin is on GitHub, the open pull requests.
export function GitBody() {
  const d = useDesk()
  const data = d.git, error = d.gitErr
  const [shut, setShut] = useState({})
  if (error) return <div className="muted">{error}</div>
  if (!data) return <div className="muted">…</div>
  return (
    <div className="plansp gitp">
      {data.projects.map((p) => {
        const r = p.repo
        const ab = r && r.upstream ? [r.ahead && `${r.ahead} ahead`, r.behind && `${r.behind} behind`].filter(Boolean).join(', ') || 'in step' : ''
        return (
          <section key={p.name} className={`pp ${shut[p.name] ? 'shut' : ''}`}>
            <div className="pp-head" onClick={() => setShut({ ...shut, [p.name]: !shut[p.name] })}>
              <span className="chev">{shut[p.name] ? '▸' : '▾'}</span><b>{p.name}</b>
              {r ? <span className="tag">{r.branch || 'detached'}</span> : <span className="muted">not a repository</span>}
              {ab && <span className="muted" title={r.upstream}>{ab}</span>}
              {r?.github && <a className="muted" href={`https://github.com/${r.github}`} target="_blank" rel="noreferrer">{r.github}</a>}
            </div>
            {r && (
              <div className="git-changes">
                {r.changes.length === 0 ? <span className="muted">No changes</span> : <span className="muted">{r.changes.length} changed</span>}
                {r.changes.slice(0, 8).map((c) => <div key={c.path} className="git-file"><code>{c.code}</code> {c.path}</div>)}
                {r.changes.length > 8 && <div className="muted">and {r.changes.length - 8} more</div>}
              </div>
            )}
            {r?.commits?.length > 0 && (
              <div className="git-commits">
                {r.commits.slice(0, 5).map((c) => (
                  <div key={c.hash} className="pp-task" title={`${c.author} · ${ago(c.time)}`}><code>{c.hash}</code> {c.subject} <em>{ago(c.time)}</em></div>
                ))}
              </div>
            )}
            {p.prs?.error && <div className="muted" title={p.prs.error}>Pull requests: {p.prs.error.split('. ')[0]}</div>}
            {p.prs?.items && (
              <div className="git-prs">
                {p.prs.items.length === 0 && <span className="muted">No open pull requests</span>}
                {p.prs.items.slice(0, 6).map((pr) => (
                  <div key={pr.number} className="pp-task">
                    <a href={pr.url} target="_blank" rel="noreferrer">#{pr.number}</a> {pr.draft && <span className="tag">draft</span>} {pr.title} <em>{pr.head} · {pr.author}</em>
                  </div>
                ))}
              </div>
            )}
          </section>
        )
      })}
    </div>
  )
}
