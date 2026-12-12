import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { api } from './api.js'
import { taskItems, fold, group, targetKey } from './feed.js'
import { useDesk, useTargetInfo } from './store.jsx'
import { ModelSelect, useModelList } from './models.jsx'

// One conversation, live: what was asked, what the agent says, each tool call as it runs, questions to
// answer, and a box to say more.

export const ago = (secs) => {
  if (secs == null) return ''
  const s = Math.max(0, Date.now() / 1000 - secs)
  if (s < 90) return 'just now'
  if (s < 3600) return `${Math.round(s / 60)} min ago`
  if (s < 86400 * 2) return `${Math.round(s / 3600)} h ago`
  return `${Math.round(s / 86400)} days ago`
}

// Follows a target and returns { items, live, error, loading }.
export function useThread(target) {
  const key = targetKey(target)
  const [state, setState] = useState({ items: [], live: false, error: '', loading: !!target })
  useEffect(() => {
    if (!target) { setState({ items: [], live: false, error: '', loading: false }); return }
    let gone = false
    setState({ items: [], live: false, error: '', loading: true })
    if (target.kind === 'task') {
      // Long-poll: the server answers as soon as there is something new.
      const ctl = new AbortController()
      let events = []
      ;(async () => {
        let since = 0
        while (!gone) {
          try {
            const r = await api.deskEvents(target.id, since, since ? 20 : 0, ctl.signal)
            if (gone) return
            if (r.events.length) events = events.concat(r.events)
            since = r.next
            const done = ['done', 'failed', 'cancelled'].includes(r.status) && !r.more
            setState({ items: taskItems(events), live: !done, error: '', loading: false })
            if (done) return
          } catch (e) {
            if (gone) return
            setState((s) => ({ ...s, error: e.message, loading: false, live: false }))
            if (/no task|404/.test(e.message)) return
            await new Promise((r) => setTimeout(r, 3000))
          }
        }
      })()
      return () => { gone = true; ctl.abort() }
    }
    let timer = 0
    const load = async () => {
      try {
        const r = target.kind === 'session' ? await api.deskTranscript(target.project, target.id) : await api.deskAgent(target.team, target.agent)
        if (gone) return
        setState((s) => (s.stamp === `${r.modified}:${r.total}` ? (s.live === r.active ? s : { ...s, live: r.active })
          : { items: r.items, live: r.active, error: '', loading: false, stamp: `${r.modified}:${r.total}`, total: r.total }))
        timer = setTimeout(load, r.active ? 1500 : 5000)
      } catch (e) {
        if (gone) return
        setState((s) => ({ ...s, error: e.message, loading: false, live: false }))
        timer = setTimeout(load, 6000)
      }
    }
    load()
    return () => { gone = true; clearTimeout(timer) }
  }, [key])
  return state
}

// Text with ``` fences shown as code.
function Text({ text }) {
  const parts = useMemo(() => String(text || '').split(/```/), [text])
  if (parts.length < 3) return <div className="th-text">{text}</div>
  return (
    <div className="th-text">
      {parts.map((p, i) => i % 2
        ? <pre key={i} className="th-code">{p.replace(/^[\w+-]*\n/, '')}</pre>
        : <span key={i}>{p}</span>)}
    </div>
  )
}

const ICONS = { read: '▤', write: '✎', edit: '✎', bash: '❯', shell: '❯', grep: '⌕', glob: '⌕', search: '⌕', delegate: '⇉', wait: '◷', reply: '↩', tell: '↪', memory: '◈', notes: '◈', skill: '✦' }
const icon = (name = '') => ICONS[Object.keys(ICONS).find((k) => name.toLowerCase().includes(k))] || '◆'

function ToolRow({ row }) {
  const [open, setOpen] = useState(false)
  const state = row.running ? 'run' : row.ok === false ? 'bad' : 'ok'
  const can = !!(row.preview || row.args)
  return (
    <div className={`th-tool ${state} ${open ? 'open' : ''}`}>
      <button className="th-tool-h" onClick={() => can && setOpen(!open)} title={can ? 'Show what it did' : ''}>
        <span className="th-ic">{icon(row.name)}</span>
        <b>{row.name}</b>
        <span className="th-sum">{row.summary || row.args || ''}</span>
        {row.ms != null && <span className="th-ms">{row.ms < 1000 ? `${row.ms} ms` : `${(row.ms / 1000).toFixed(1)} s`}</span>}
        <span className={`th-state ${state}`}>{row.running ? <i className="spin" /> : row.ok === false ? '✕' : '✓'}</span>
        {can && <span className="chev">{open ? '▾' : '▸'}</span>}
      </button>
      {open && (
        <div className="th-tool-b">
          {row.args && <pre className="th-code args">{row.args}</pre>}
          {row.preview && <pre className="th-code">{row.preview}</pre>}
        </div>
      )}
    </div>
  )
}

function ToolRun({ rows }) {
  const [open, setOpen] = useState(false)
  const bad = rows.filter((r) => r.ok === false).length
  const names = [...new Set(rows.map((r) => r.name))].slice(0, 4).join(', ')
  return (
    <div className={`th-run ${open ? 'open' : ''}`}>
      <button className="th-run-h" onClick={() => setOpen(!open)}>
        <span className="chev">{open ? '▾' : '▸'}</span>
        <b>{rows.length} tool calls</b>
        <span className="th-sum">{names}</span>
        {bad > 0 && <span className="pill bad">{bad} failed</span>}
      </button>
      {open && rows.map((r) => <ToolRow key={r.i} row={r} />)}
    </div>
  )
}

function Question({ row, task }) {
  const d = useDesk()
  const [text, setText] = useState('')
  const [err, setErr] = useState('')
  const q = row.question
  const openNow = task?.questions?.some((x) => x.question_id === q.question_id)
  const send = (a) => d.answer(task.id, q, a).catch((e) => setErr(e.message))
  return (
    <div className={`th-q ${openNow ? 'open' : 'closed'}`}>
      <div className="th-q-h"><span className="pill ask">{q.kind === 'permission' ? 'permission' : 'question'}</span>
        <span>{q.kind === 'permission' ? `May it ${q.summary || q.tool}?` : q.text}</span></div>
      {q.kind === 'permission' && q.reason && <div className="muted small">{q.reason}</div>}
      {openNow && (q.kind === 'permission'
        ? <div className="th-q-a">
            <button className="go" onClick={() => send('allow')}>Allow once</button>
            <button onClick={() => send('always')}>Always allow</button>
            <button className="no" onClick={() => send('deny')}>Deny</button>
          </div>
        : <form className="th-q-a" onSubmit={(e) => { e.preventDefault(); if (text.trim()) send(text.trim()) }}>
            <input value={text} onChange={(e) => setText(e.target.value)} placeholder="Your answer" />
            <button className="go" disabled={!text.trim()}>Answer</button>
          </form>)}
      {!openNow && <div className="muted small">{row.answer ? `Answered: ${row.answer}` : 'Answered'}</div>}
      {err && <div className="err small">{err}</div>}
    </div>
  )
}

function Row({ row, task, reasoning }) {
  switch (row.kind) {
    case 'user': return <div className="th-row user"><div className="th-who">You</div><Text text={row.text} /></div>
    case 'assistant': return (
      <div className="th-row asst"><Text text={row.text} />
        {row.turn && <div className="th-meta">turn {row.turn.turn}{row.turn.completion_tokens ? ` · ${row.turn.completion_tokens} tokens out` : ''}</div>}</div>)
    case 'reasoning': return reasoning ? <details className="th-think"><summary>Reasoning</summary><div>{row.text}</div></details> : null
    case 'tool': return <ToolRow row={row} />
    case 'tools': return <ToolRun rows={row.rows} />
    case 'question': return <Question row={row} task={task} />
    case 'info': return <div className={`th-info ${row.tone || ''}`}>{row.text}</div>
    case 'stop': return (
      <div className={`th-stop ${row.reason === 'failed' ? 'bad' : ''}`}>
        <span>{row.error ? `Failed: ${row.error}` : `Stopped: ${typeof row.reason === 'string' ? row.reason : JSON.stringify(row.reason)}`}</span>
        {row.turns != null && <span className="muted"> · {row.turns} turns</span>}
        {row.prompt_tokens != null && <span className="muted"> · {row.prompt_tokens} in, {row.completion_tokens ?? 0} out</span>}
      </div>)
    default: return null
  }
}

export function Thread({ target, panelKey = 'code' }) {
  const d = useDesk()
  const info = useTargetInfo(target)
  const { items, live, error, loading, total } = useThread(target)
  const isLive = live || !!info.live
  const rows = useMemo(() => group(fold(items, isLive)), [items, isLive])
  const box = useRef(null)
  const stick = useRef(true)
  const [below, setBelow] = useState(0)
  const count = useRef(0)
  useLayoutEffect(() => {
    const el = box.current
    if (!el) return
    if (stick.current) { el.scrollTop = el.scrollHeight; setBelow(0) }
    else if (rows.length > count.current) setBelow((b) => b + rows.length - count.current)
    count.current = rows.length
  }, [rows])
  useEffect(() => { stick.current = true; count.current = 0; setBelow(0) }, [targetKey(target)])
  const onScroll = () => {
    const el = box.current
    stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 60
    if (stick.current) setBelow(0)
  }
  const toEnd = () => { stick.current = true; box.current.scrollTop = box.current.scrollHeight; setBelow(0) }

  const task = info.task
  const running = target?.kind === 'task' && task && !['done', 'failed', 'cancelled'].includes(task.status)
  const hit = task?.tokens?.prompt ? Math.round(100 * (task.tokens.cached || 0) / task.tokens.prompt) : null
  const lastTool = [...items].reverse().find((i) => i.kind === 'tool')
  const doing = rows.length && rows[rows.length - 1].running ? `running ${rows[rows.length - 1].name}` : task?.status === 'waiting' ? 'waiting for you' : task?.status === 'queued' ? 'queued' : target?.kind === 'task' ? 'thinking' : 'working'

  return (
    <div className="thread">
      {target && (
        <div className="th-bar">
          <span className={`dot ${isLive ? (task?.status === 'waiting' ? 'ask' : 'live') : info.status === 'failed' ? 'bad' : ''}`} />
          <span className="pill">{info.status || '…'}</span>
          {task && <span className="muted">{task.profile} · {task.turns} turns · {Math.round(task.elapsed_s || 0)} s · {task.tool_calls} calls{hit != null ? ` · cache ${hit}%` : ''}</span>}
          {target.kind === 'session' && info.session && <span className="muted">{info.session.profile} · {ago(info.session.modified)}{total ? ` · ${total} items` : ''}</span>}
          {target.kind === 'agent' && <span className="muted">{total || 0} steps{lastTool ? ` · last: ${lastTool.name}` : ''}</span>}
          <span className="grow" />
          {target.kind === 'session' && info.session?.team && <button className="link" onClick={() => d.openTeam(info.session.team)}>team ↗</button>}
          {running && <button className="no" onClick={() => d.cancel(task.id)}>Stop</button>}
        </div>
      )}
      <div className="th-rows" ref={box} onScroll={onScroll}>
        {!target && (
          <div className="th-empty">
            <b>Start something</b>
            <span className="muted">Hand Kairos Code a task below, or pick a task or session from the list. What it says and does shows here as it happens.</span>
          </div>
        )}
        {target && loading && <div className="muted">Loading…</div>}
        {target && !loading && !rows.length && !error && <div className="muted">Nothing here yet.</div>}
        {rows.map((r) => <Row key={r.i} row={r} task={task} reasoning={d.settings.reasoning} />)}
        {isLive && target && !loading && <div className="th-working"><i /><i /><i /><span>{doing}</span></div>}
        {error && <div className="err small">{error}</div>}
      </div>
      {below > 0 && <button className="th-new" onClick={toEnd}>↓ {below} new</button>}
      {target?.kind !== 'agent' && <Composer target={target} info={info} running={running} panelKey={panelKey} />}
    </div>
  )
}

function Composer({ target, info, running, panelKey }) {
  const d = useDesk()
  const [text, setText] = useState('')
  const [cwd, setCwd] = useState('')
  const [profile, setProfile] = useState(null)
  const models = useModelList(!target)
  const [msg, setMsg] = useState('')
  const [sending, setSending] = useState(false)
  const offline = d.tasks && !d.tasks.online
  const folder = target ? info.cwd : (cwd || d.settings.cwd)
  const send = async (e) => {
    e?.preventDefault()
    const t = text.trim()
    if (!t || sending) return
    setSending(true); setMsg('')
    try {
      if (running) await d.tell(target.id, t)
      else await d.startTask(t, folder, panelKey, profile ?? undefined)
      setText('')
    } catch (err) { setMsg(err.message) } finally { setSending(false) }
  }
  const hint = offline ? "Kairos Code isn't serving (start kc serve)"
    : running ? 'Say more to this task; it reads it before its next step'
    : target ? `New task${folder ? ` in ${folder}` : ''}` : 'Hand Kairos Code a task'
  return (
    <form className={`th-in ${target ? '' : 'new'}`} onSubmit={send}>
      <textarea value={text} rows={1} disabled={offline} placeholder={hint}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => { if (e.key === 'Enter' && !e.shiftKey) send(e) }} />
      {!target && <input className="cwd" value={cwd} onChange={(e) => setCwd(e.target.value)} placeholder={d.settings.cwd || 'in folder (optional)'} disabled={offline} />}
      {!target && models && <ModelSelect className="model" title="Model for this task" value={profile ?? d.settings.profile} onChange={setProfile} models={models} />}
      <button className="go" disabled={offline || sending || !text.trim()}>{running ? 'Send' : 'Start'}</button>
      {msg && <div className="err small th-in-msg">{msg}</div>}
    </form>
  )
}
