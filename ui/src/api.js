// Every call the room makes. Kairos Code answers directly (kc serve); Kairos (Shannon's chat, portrait and
// world) answers through kc serve's /kairos/ pass-through to the Kairos gateway.

const K = '/kairos'

async function json(url, opts) {
  const r = await fetch(url, { credentials: 'same-origin', ...opts })
  if (!r.ok) {
    let msg = `${r.status}`
    try { const j = await r.json(); msg = j.error || (typeof j.detail === 'string' ? j.detail : JSON.stringify(j.detail)) || msg } catch {}
    throw new Error(msg)
  }
  return r.json()
}

const post = (url, body) => json(url, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) })

// With `kc serve --token`, open the room once as /room/?token=…: the token moves into a cookie, which every
// request (pictures included) carries, and leaves the address bar.
export function takeToken() {
  const u = new URL(location.href)
  const t = u.searchParams.get('token')
  if (!t) return
  document.cookie = `kc_token=${encodeURIComponent(t)}; path=/; SameSite=Strict`
  u.searchParams.delete('token')
  history.replaceState(null, '', u)
}

export const api = {
  // Kairos.
  profiles: () => json(`${K}/v1/profiles`),
  pingModel: (name) => json(`${K}/v1/models/${encodeURIComponent(name)}/ping`),
  room: (world, user) => json(`${K}/v1/worlds/${world}/room?user=${encodeURIComponent(user)}`),
  portraitUrl: (world, id, mood, outfit, bust) =>
    `${K}/v1/worlds/${world}/character/${id}/portrait?mood=${mood || ''}&outfit=${outfit || ''}&v=${bust || 0}`,

  // Kairos Code.
  deskPlans: () => json('/v1/desk/plans'),
  deskMail: () => json('/v1/desk/mail'),
  deskGpu: () => json('/v1/desk/gpu'),
  deskGit: () => json('/v1/desk/git'),
  deskTasks: () => json('/tasks')
    .then((r) => ({ online: true, tasks: (r.tasks || []).slice(0, 20) }))
    .catch((e) => ({ online: false, error: e.message, tasks: [] })),
  deskStartTask: (prompt, cwd, profile) => post('/tasks', { prompt, ...(cwd ? { cwd } : {}), ...(profile ? { profile } : {}) }),
  deskAnswer: (task, question_id, answer) => post(`/tasks/${task}/answer`, { question_id, answer }),
  deskTell: (task, text) => post(`/tasks/${task}/tell`, { text }),
  deskCancel: (task) => post(`/tasks/${task}/cancel`, {}),
  deskTask: (task) => json(`/tasks/${task}`),
  // Waits up to `wait` seconds for events after `since`.
  deskEvents: (task, since, wait, signal) => json(`/tasks/${task}/events?since=${since}&wait=${wait}&limit=500`, { signal }),
  deskSessions: () => json('/v1/desk/sessions'),
  deskTranscript: (project, id) => json(`/v1/desk/sessions/${encodeURIComponent(project)}/${encodeURIComponent(id)}?limit=600`),
  deskModels: () => json('/v1/desk/models'),
  deskAddModel: (p) => post('/v1/desk/models', p),
  deskRemoveModel: (name) => json(`/v1/desk/models/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  deskOpenRouter: () => json('/v1/desk/models/openrouter'),
  deskModelFiles: (dirs) => post('/v1/desk/models/files', { dirs }),
  deskAgent: (team, agent) => json(`/v1/desk/teams/${encodeURIComponent(team)}/agents/${encodeURIComponent(agent)}?limit=400`),

  // Shannon's chat: SSE from the Kairos gateway.
  async chat(world, user, text, onEvent, signal) {
    const r = await fetch(`${K}/v1/worlds/${world}/chat`, {
      method: 'POST', headers: { 'Content-Type': 'application/json' }, credentials: 'same-origin',
      body: JSON.stringify(text === null ? { user } : { user, text }), signal,
    })
    if (!r.ok || !r.body) {
      let msg = `${r.status}`
      try { const j = await r.json(); msg = j.error || j.detail || msg } catch {}
      onEvent({ event: 'error', message: msg })
      return
    }
    const reader = r.body.getReader()
    const dec = new TextDecoder()
    let buf = ''
    for (;;) {
      const { value, done } = await reader.read()
      if (done) break
      buf += dec.decode(value, { stream: true })
      let i
      while ((i = buf.indexOf('\n\n')) >= 0) {
        const chunk = buf.slice(0, i)
        buf = buf.slice(i + 2)
        for (const line of chunk.split('\n')) {
          if (line.startsWith('data:')) {
            try { onEvent(JSON.parse(line.slice(5))) } catch {}
          }
        }
      }
    }
  },
}
