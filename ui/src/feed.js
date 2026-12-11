// What a thread shows, whatever it came from: a kc serve task's events, a session file, or a team agent's
// run log all become the same rows.

// A task's events (see kc-server tasks.rs) as items.
export function taskItems(events) {
  const out = []
  for (const e of events) {
    const base = { i: e.seq, time: e.time }
    switch (e.type) {
      case 'created': out.push({ ...base, kind: 'user', text: e.prompt }); break
      case 'user': out.push({ ...base, kind: 'user', text: e.text }); break
      case 'text': out.push({ ...base, kind: 'assistant', text: e.text }); break
      case 'tool': out.push({ ...base, kind: 'tool', name: e.name, summary: e.summary }); break
      case 'tool_end': out.push({ ...base, kind: 'tool_end', name: e.name, ok: e.ok, preview: e.preview }); break
      case 'question': out.push({ ...base, kind: 'question', question: e }); break
      case 'answered': out.push({ ...base, kind: 'answered', id: e.question_id, text: e.answer }); break
      case 'refused': out.push({ ...base, kind: 'info', tone: 'warn', text: `Refused ${e.summary || e.name}: ${e.reason}` }); break
      case 'warning': out.push({ ...base, kind: 'info', tone: 'warn', text: e.message }); break
      case 'info': out.push({ ...base, kind: 'info', text: e.message }); break
      case 'compacted': out.push({ ...base, kind: 'info', text: `Compacted the conversation (${e.before} to ${e.after} tokens).` }); break
      case 'turn': out.push({ ...base, kind: 'turn', turn: e.turn, prompt_tokens: e.prompt_tokens, completion_tokens: e.completion_tokens }); break
      case 'finished': out.push({ ...base, kind: 'stop', reason: e.status, error: e.error }); break
      default: break
    }
  }
  return out
}

// Items as rows: a tool call and its result become one row, and bookkeeping items fold into what they
// describe. A call with no result yet is `running` while the thread is live.
export function fold(items, live) {
  const rows = []
  const open = []                       // tool rows still waiting for their result
  for (const it of items) {
    if (it.kind === 'tool') {
      const row = { ...it, running: true }
      rows.push(row); open.push(row)
    } else if (it.kind === 'tool_end') {
      let k = it.call != null ? open.findIndex((r) => r.call === it.call) : -1
      if (k < 0) k = open.findIndex((r) => !it.name || r.name === it.name)
      if (k < 0 && open.length) k = 0
      if (k >= 0) {
        const row = open.splice(k, 1)[0]
        Object.assign(row, { running: false, ok: it.ok, preview: it.preview, ms: it.ms, summary: row.summary || it.summary })
      } else {
        rows.push({ ...it, kind: 'tool', running: false })
      }
    } else if (it.kind === 'turn') {
      const last = rows[rows.length - 1]
      if (last) last.turn = it
    } else if (it.kind === 'answered') {
      const q = rows.find((r) => r.kind === 'question' && r.question.question_id === it.id)
      if (q) q.answer = it.text
    } else {
      rows.push({ ...it })
    }
  }
  if (!live) for (const r of open) r.running = false
  return rows
}

// Runs of tool rows, so a long stretch of calls can fold to one line.
export function group(rows, min = 4) {
  const out = []
  let run = []
  const flush = () => {
    if (run.length >= min) out.push({ kind: 'tools', i: `g${run[0].i}`, rows: run })
    else out.push(...run)
    run = []
  }
  for (const r of rows) {
    if (r.kind === 'tool' && !r.running) run.push(r)
    else { flush(); out.push(r) }
  }
  flush()
  return out
}

export const targetKey = (t) => !t ? '' : t.kind === 'task' ? `task:${t.id}` : t.kind === 'session' ? `session:${t.project}/${t.id}` : `agent:${t.team}/${t.agent}`
