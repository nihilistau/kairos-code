import React, { useEffect, useRef, useState } from 'react'
import { api } from './api.js'

// Each wall panel is a plain DOM element of a fixed CSS size. The room draws it onto its wall
// (HTML-in-Canvas) or transforms it there (CSS fallback); either way it stays a live element.

export function usePoll(fn, ms, deps = []) {
  const [data, setData] = useState(null)
  const [error, setError] = useState('')
  useEffect(() => {
    let gone = false
    const run = () => fn().then((d) => { if (!gone) { setData(d); setError('') } })
      .catch((e) => { if (!gone) setError(e.message) })
    run()
    const t = setInterval(run, ms)
    return () => { gone = true; clearInterval(t) }
  }, deps)
  return [data, error]
}

export const Panel = React.forwardRef(function Panel({ spec, title, status, children, className = '', hic }, ref) {
  const style = { width: `${spec.px[0]}px`, height: `${spec.px[1]}px` }
  return (
    <div ref={ref} className={`dpanel ${className}`} style={style} {...(hic ? { drawable: '' } : {})}
         data-panel={spec.id}>
      <header className="dp-head">
        <span className="dp-key">{spec.key}</span>
        <span className="dp-title">{title}</span>
        <span className="grow" />
        {status && <span className="dp-status">{status}</span>}
      </header>
      <div className="dp-body">{children}</div>
    </div>
  )
})

const ago = (secs) => {
  if (secs == null) return ''
  const s = Math.max(0, Date.now() / 1000 - secs)
  if (s < 90) return 'just now'
  if (s < 3600) return `${Math.round(s / 60)} min ago`
  if (s < 86400 * 2) return `${Math.round(s / 3600)} h ago`
  return `${Math.round(s / 86400)} days ago`
}

// -- Shannon's chat -------------------------------------------------------------------------------

export function ChatBody({ room, live, busy, error, onSend }) {
  const [text, setText] = useState('')
  const end = useRef(null)
  const names = Object.fromEntries((room?.people || []).map((p) => [p.id, p.name]))
  const me = room?.people?.find((p) => p.you)?.id
  useEffect(() => { end.current?.scrollIntoView({ block: 'end' }) }, [room?.rows?.length, live?.text])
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

export function PortraitBody({ world, person, bust, location, speaking }) {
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

// -- the world: time, place, who's here and their needs ------------------------------------------

export function WorldBody({ room, model }) {
  if (!room) return <div className="muted">…</div>
  const cast = [...(room.people || []), ...(room.away || [])].filter((p) => !p.you)
  return (
    <div className="worldp">
      <div className="worldp-time">{room.time}</div>
      <div className="worldp-place">{room.location?.name}</div>
      <div className={`worldp-model ${model?.ok ? 'ok' : 'down'}`}>{model?.name || 'model'} · {model?.ok ? 'answering' : 'not answering'}</div>
      <div className="worldp-cast">
        {cast.map((p) => {
          const here = room.people.some((q) => q.id === p.id)
          return (
            <div key={p.id} className={`wc ${here ? 'here' : 'away'}`}>
              <div className="wc-row"><b>{p.name}</b><span className="muted">{here ? 'here' : (p.place || p.location || 'away')}</span></div>
              {p.doing && <div className="wc-doing">{p.doing}</div>}
              {p.needs && (
                <div className="wc-needs">
                  {Object.entries(p.needs).map(([k, v]) => (
                    <span key={k} title={`${k} ${Math.round(v)}`}><em>{k.slice(0, 3)}</em><s><i style={{ width: `${v}%` }} className={v < 25 ? 'low' : v < 55 ? 'mid' : ''} /></s></span>
                  ))}
                </div>
              )}
            </div>
          )
        })}
      </div>
    </div>
  )
}

// -- plans ----------------------------------------------------------------------------------------

export function PlansBody({ data, error }) {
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
          <section key={p.name} className="pp">
            <div className="pp-head">
              <b>{p.name}</b>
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

// -- agents and their mailboxes -------------------------------------------------------------------

export function MailBody({ data, error }) {
  const [pick, setPick] = useState(0)
  if (error) return <div className="muted">{error}</div>
  if (!data) return <div className="muted">…</div>
  if (!data.teams.length) {
    return <div className="muted">No Kairos Code teams yet{data.home ? ` in ${data.home}` : ''}. A run with a team writes its mailbox there.</div>
  }
  const team = data.teams[Math.min(pick, data.teams.length - 1)]
  return (
    <div className="mailp">
      <div className="mailp-teams">
        {data.teams.map((t, i) => (
          <button key={t.id} className={i === pick ? 'on' : ''} onClick={() => setPick(i)} title={t.project}>
            {t.id.replace(/-team$/, '').slice(-9)} <span className="muted">{ago(t.modified)}</span>
          </button>
        ))}
      </div>
      <div className="mailp-agents">
        {team.agents.map((a) => (
          <div key={a.id} className="ag"><b>{a.id}</b><span className="muted">↑{a.sent} ↓{a.got}</span></div>
        ))}
      </div>
      <div className="mailp-msgs">
        {team.messages.slice(-14).reverse().map((m, i) => (
          <div key={i} className={`mm k-${m.kind}`}>
            <div className="mm-h"><b>{m.from}</b> → {m.to} <span className="tag">{m.kind}</span></div>
            <div className="mm-t">{m.text}</div>
          </div>
        ))}
      </div>
    </div>
  )
}

// -- Kairos Code tasks ----------------------------------------------------------------------------

export function TasksBody({ data, error, onChanged }) {
  const [prompt, setPrompt] = useState('')
  const [cwd, setCwd] = useState(localStorage.getItem('kc-room-cwd') || '')
  const [msg, setMsg] = useState('')
  if (error) return <div className="muted">{error}</div>
  const start = async (e) => {
    e.preventDefault()
    if (!prompt.trim()) return
    try {
      localStorage.setItem('kc-room-cwd', cwd)
      const t = await api.deskStartTask(prompt, cwd || undefined)
      setMsg(`Started ${t.id}.`); setPrompt(''); onChanged?.()
    } catch (err) { setMsg(err.message) }
  }
  const answer = async (t, q, a) => {
    try { await api.deskAnswer(t.id, q.question_id ?? q.id, a); onChanged?.() } catch (err) { setMsg(err.message) }
  }
  return (
    <div className="tasksp">
      {!data && <div className="muted">…</div>}
      {data && !data.online && <div className="muted">Kairos Code isn't serving. Start it with <code>kc serve</code> and tasks show here.</div>}
      <div className="tasksp-list">
        {data?.tasks?.slice(0, 6).map((t) => {
          const hit = t.tokens?.prompt ? Math.round(100 * (t.tokens.cached || 0) / t.tokens.prompt) : null
          return (
            <div key={t.id} className={`tk s-${t.status}`}>
              <div className="tk-h"><span className="tk-dot" /><b>{t.status}</b><span className="muted">{t.profile}</span><span className="grow" />
                <span className="muted">{t.turns} turns · {Math.round(t.elapsed_s || 0)} s{hit != null ? ` · cache ${hit}%` : ''}</span></div>
              <div className="tk-p">{t.prompt}</div>
              {t.questions?.map((q) => (
                <div key={q.question_id ?? q.id} className="tk-q">
                  <span>{q.kind === 'permission' ? `May it ${q.summary || q.tool}?` : q.text}</span>
                  {q.kind === 'permission'
                    ? <>{['allow', 'always', 'deny'].map((a) => <button key={a} onClick={() => answer(t, q, a)}>{a}</button>)}</>
                    : <button onClick={() => { const a = window.prompt(q.text); if (a) answer(t, q, a) }}>answer</button>}
                </div>
              ))}
              {t.result && <div className="tk-r">{String(t.result).slice(0, 220)}</div>}
            </div>
          )
        })}
      </div>
      <form className="tasksp-new" onSubmit={start}>
        <input value={prompt} onChange={(e) => setPrompt(e.target.value)} placeholder="Hand Kairos Code a task" disabled={data && !data.online} />
        <input className="cwd" value={cwd} onChange={(e) => setCwd(e.target.value)} placeholder="in folder (optional)" disabled={data && !data.online} />
        <button disabled={!prompt.trim() || (data && !data.online)}>Start</button>
      </form>
      {msg && <div className="muted">{msg}</div>}
    </div>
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

export function GpuBody({ data, error, tasks }) {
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
