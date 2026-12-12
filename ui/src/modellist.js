// Pure helpers for the model settings (tested with `npm test`).

// A profile name from an OpenRouter model id: "qwen/qwen4-35b-a3b:free" -> "openrouter-qwen4-35b-a3b-free".
export function profileName(prefix, id) {
  const tail = String(id || '').split('/').pop().toLowerCase().replace(/[^a-z0-9._-]+/g, '-').replace(/^-+|-+$/g, '')
  return `${prefix}-${tail || 'model'}`.slice(0, 80)
}

export function gb(bytes) {
  if (!bytes && bytes !== 0) return ''
  return bytes >= 1e9 ? `${(bytes / 1e9).toFixed(1)} GB` : `${Math.max(1, Math.round(bytes / 1e6))} MB`
}

export function ctxLabel(n) {
  if (!n) return ''
  return n >= 1048576 ? `${Math.round(n / 1048576)}M` : `${Math.round(n / 1024)}k`
}

// Local profiles first, then cloud ones; each by name. Broken profiles last.
export function groupProfiles(rows) {
  const ok = (rows || []).filter((p) => !p.error)
  const by = (a, b) => a.name.localeCompare(b.name)
  return {
    local: ok.filter((p) => p.local).sort(by),
    cloud: ok.filter((p) => !p.local).sort(by),
    broken: (rows || []).filter((p) => p.error),
  }
}

// What a profile's status reads as: a server that answers (local), a key that is there (cloud).
export function profileState(p) {
  if (p.error) return { tone: 'bad', text: 'unreadable' }
  if (p.local) {
    if (!p.server) return { tone: '', text: 'not checked' }
    return p.server.online ? { tone: 'ok', text: 'server up' } : { tone: 'bad', text: 'server down' }
  }
  if (p.key === 'missing') return { tone: 'bad', text: 'no key' }
  return { tone: 'ok', text: 'ready' }
}

// Model files grouped so a model sits with the parts that load with it: later split parts (such as a split-off
// per-layer embedding table) and vision projectors from the same folder.
export function groupFiles(folders) {
  const out = []
  for (const f of folders || []) {
    const byDir = new Map()
    for (const file of f.files || []) {
      const k = file.folder || f.dir
      if (!byDir.has(k)) byDir.set(k, [])
      byDir.get(k).push(file)
    }
    for (const [dir, files] of byDir) {
      const models = files.filter((x) => x.role === 'model')
      const extras = files.filter((x) => x.role === 'extra part')
      const vision = files.filter((x) => x.role === 'vision projector')
      const other = files.filter((x) => !['model', 'extra part', 'vision projector'].includes(x.role))
      for (const m of models) {
        // With one model in the folder its extra parts are its own; with several, only a matching split count.
        const parts = models.length === 1 ? extras : extras.filter((e) => e.split && m.split && e.split[1] === m.split[1])
        const bytes = [m, ...parts].reduce((s, x) => s + (x.bytes || 0), 0)
        out.push({ dir, model: m, parts, vision, bytes })
      }
      if (!models.length && (extras.length || other.length)) out.push({ dir, model: null, parts: extras, vision, other, bytes: 0 })
    }
  }
  return out
}

// The note written into a local profile: which files the server should have loaded.
export function loadNote(g) {
  if (!g?.model) return ''
  const parts = g.parts.map((p) => p.path)
  return `Load ${g.model.path}${parts.length ? ` with ${parts.join(', ')}` : ''}${g.model.quant ? ` (${g.model.quant})` : ''}`
}

// OpenRouter's catalogue filtered by words in the id or name, best matches first, at most `n`.
export function searchCatalog(models, query, n = 40) {
  const words = String(query || '').toLowerCase().split(/\s+/).filter(Boolean)
  const hits = (models || []).filter((m) => {
    const hay = `${m.id} ${m.name}`.toLowerCase()
    return words.every((w) => hay.includes(w))
  })
  return hits.slice(0, n)
}

export function price(m) {
  if (m.in == null || m.out == null) return ''
  if (m.in === 0 && m.out === 0) return 'free'
  return `$${m.in} / $${m.out} per M`
}
