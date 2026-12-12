import React, { useEffect, useMemo, useState } from 'react'
import { api } from './api.js'
import { useDesk } from './store.jsx'
import { profileName, gb, ctxLabel, groupProfiles, profileState, groupFiles, loadNote, searchCatalog, price } from './modellist.js'

// The Models part of Settings: which profile new tasks use, every profile kc can see (local servers checked,
// cloud keys checked), OpenRouter's catalogue to add from, and the GGUF files in the model folders.

export function useModels() {
  const [data, setData] = useState(null)
  const [err, setErr] = useState('')
  const reload = () => api.deskModels().then((v) => { share(v); setData(v); setErr('') }).catch((e) => setErr(e.message))
  useEffect(() => { reload() }, [])
  return { data, err, reload }
}

// The profile list for a task's model menu: loaded once a minute at most, shared by every code window.
let cached = null
let cachedAt = 0
const listeners = new Set()
const share = (m) => { cached = m; cachedAt = Date.now(); listeners.forEach((f) => f(m)) }
export function useModelList(enabled = true) {
  const [v, setV] = useState(cached)
  useEffect(() => {
    if (!enabled) return
    listeners.add(setV)
    if (cached && Date.now() - cachedAt < 60000) setV(cached)
    else api.deskModels().then(share).catch(() => {})
    return () => listeners.delete(setV)
  }, [enabled])
  return v
}

// A select of every usable profile, with the server's default first.
export function ModelSelect({ value, onChange, models, className, title }) {
  const g = groupProfiles(models?.profiles)
  const def = models?.default
  return (
    <select className={className} title={title} value={value || ''} onChange={(e) => onChange(e.target.value)}>
      <option value="">Default{def ? ` (${def})` : ''}</option>
      {g.local.length > 0 && <optgroup label="On this machine">{g.local.map((p) => <option key={p.name} value={p.name}>{p.name}</option>)}</optgroup>}
      {g.cloud.length > 0 && <optgroup label="Cloud">{g.cloud.map((p) => <option key={p.name} value={p.name}>{p.name}</option>)}</optgroup>}
    </select>
  )
}

function ProfileRow({ p, chosen, onPick, onRemove }) {
  const st = profileState(p)
  const file = p.server?.file
  return (
    <div className={`mdl-row ${chosen ? 'on' : ''}`} title={p.notes?.join('\n')}>
      <button className="mdl-pick" title="Use for new tasks" onClick={onPick}>{chosen ? '●' : '○'}</button>
      <span className="mdl-main">
        <b>{p.name}</b>
        <em>{p.model} · {p.base_url}{p.context ? ` · ${ctxLabel(p.context)}` : ''}{p.thinking ? ' · thinking' : ''}{p.vision ? ' · images' : ''}</em>
        {file && <em className="mono">loaded: {file}</em>}
        {p.removable && p.notes?.map((n, i) => <em key={i}>{n}</em>)}
        {p.error && <em className="err">{p.error}</em>}
      </span>
      <span className={`pill ${st.tone}`}><span className={`dot ${st.tone}`} />{st.text}</span>
      {p.removable && <button className="ghost small" title="Remove this profile" onClick={onRemove}>✕</button>}
    </div>
  )
}

function AddOpenRouter({ onAdded, have }) {
  const [cat, setCat] = useState(null)
  const [err, setErr] = useState('')
  const [q, setQ] = useState('')
  const [pick, setPick] = useState(null)
  const [name, setName] = useState('')
  const [thinking, setThinking] = useState(false)
  const [msg, setMsg] = useState('')
  useEffect(() => { api.deskOpenRouter().then(setCat).catch((e) => setErr(e.message)) }, [])
  const hits = useMemo(() => searchCatalog(cat?.models, q, 30), [cat, q])
  const choose = (m) => { setPick(m); setName(profileName('openrouter', m.id)); setThinking(!!m.reasoning) }
  const add = async () => {
    setMsg('')
    try {
      await api.deskAddModel({ name, kind: 'openrouter', model: pick.id, context: pick.context || undefined, thinking, vision: !!pick.vision })
      setMsg(`Added ${name}`); setPick(null); onAdded(name)
    } catch (e) { setMsg(e.message) }
  }
  return (
    <div className="mdl-add">
      <input value={q} onChange={(e) => setQ(e.target.value)} placeholder={cat ? `Search ${cat.models.length} OpenRouter models` : 'Loading OpenRouter models…'} />
      {err && <div className="err small">{err}</div>}
      {!pick && q && <div className="mdl-hits">{hits.map((m) => (
        <button key={m.id} className="mdl-hit" onClick={() => choose(m)}>
          <b>{m.id}</b><em>{ctxLabel(m.context)} · {price(m)}{m.reasoning ? ' · reasoning' : ''}{m.vision ? ' · images' : ''}{m.tools ? '' : ' · no tools'}{have[m.id] ? ` · already ${have[m.id]}` : ''}</em>
        </button>))}
        {!hits.length && <div className="muted small">Nothing matches.</div>}
      </div>}
      {pick && <div className="mdl-form">
        <div><b>{pick.id}</b> <em className="muted">{ctxLabel(pick.context)} · {price(pick)}</em></div>
        <label className="set-row"><span><b>Profile name</b></span><input value={name} onChange={(e) => setName(e.target.value)} /></label>
        <label className="set-row"><input type="checkbox" checked={thinking} onChange={(e) => setThinking(e.target.checked)} /><span><b>Thinking on</b><em>{pick.reasoning ? 'The model can reason' : "OpenRouter doesn't list reasoning for it"}</em></span></label>
        <div className="set-btns"><button onClick={add} disabled={!name}>Add profile</button><button className="ghost" onClick={() => setPick(null)}>Cancel</button></div>
      </div>}
      {msg && <div className="small muted">{msg}</div>}
    </div>
  )
}

function LocalFiles({ onAdded }) {
  const d = useDesk()
  const [dirs, setDirs] = useState(d.settings.modelDirs || '')
  const [found, setFound] = useState(null)
  const [busy, setBusy] = useState(false)
  const [err, setErr] = useState('')
  const [pick, setPick] = useState(null)
  const [form, setForm] = useState({ name: '', base_url: 'http://127.0.0.1:8080', model: 'qwen4-35b', context: 131072 })
  const [msg, setMsg] = useState('')
  const list = dirs.split('\n').map((s) => s.trim()).filter(Boolean)
  const scan = async () => {
    d.set({ modelDirs: dirs })
    if (!list.length) return
    setBusy(true); setErr('')
    try { setFound(groupFiles((await api.deskModelFiles(list)).folders)) } catch (e) { setErr(e.message) } finally { setBusy(false) }
  }
  useEffect(() => { if (list.length) scan() }, [])
  const choose = (g) => {
    setPick(g)
    const quant = (g.model.quant || '').toLowerCase().replace(/_/g, '')
    setForm((f) => ({ ...f, name: profileName('local', `${(g.model.name || g.model.file).replace(/\.gguf$/i, '')}-${quant}`) }))
  }
  const add = async () => {
    setMsg('')
    try {
      await api.deskAddModel({ kind: 'local', name: form.name, base_url: form.base_url, model: form.model, context: Number(form.context) || undefined, note: loadNote(pick) })
      setMsg(`Added ${form.name}`); setPick(null); onAdded(form.name)
    } catch (e) { setMsg(e.message) }
  }
  return (
    <div className="mdl-add">
      <label className="set-row"><span><b>Model folders</b><em>One per line; searched three folders deep for .gguf</em></span>
        <textarea rows={2} value={dirs} onChange={(e) => setDirs(e.target.value)} placeholder={'C:\\Files\\Models\nD:\\Files\\Models'} /></label>
      <div className="set-btns"><button onClick={scan} disabled={busy || !list.length}>{busy ? 'Looking…' : 'Find models'}</button></div>
      {err && <div className="err small">{err}</div>}
      {found && !found.length && <div className="muted small">No .gguf files there.</div>}
      {found && found.filter((g) => g.model).map((g) => (
        <div key={g.model.path} className={`mdl-row ${pick === g ? 'on' : ''}`}>
          <span className="mdl-main">
            <b>{g.model.name || g.model.file}</b>
            <em>{[g.model.quant, g.model.size_label, gb(g.bytes), g.model.arch, g.model.context ? `${ctxLabel(g.model.context)} trained` : ''].filter(Boolean).join(' · ')}</em>
            <em className="mono">{g.model.path}</em>
            {g.parts.map((p) => <em key={p.path} className="mono">+ {p.file} ({gb(p.bytes)}{p.split ? `, part ${p.split[0]} of ${p.split[1]}` : ''})</em>)}
            {g.vision.length > 0 && <em>+ vision projector {g.vision[0].file}</em>}
          </span>
          <button className="ghost small" onClick={() => choose(g)}>Add profile</button>
        </div>
      ))}
      {pick && <div className="mdl-form">
        <div className="small muted">A profile points at a server. Start it with this model loaded ({loadNote(pick)}), at:</div>
        <label className="set-row"><span><b>Profile name</b></span><input value={form.name} onChange={(e) => setForm({ ...form, name: e.target.value })} /></label>
        <label className="set-row"><span><b>Server</b><em>llama-server or the kc engine</em></span><input value={form.base_url} onChange={(e) => setForm({ ...form, base_url: e.target.value })} /></label>
        <label className="set-row"><span><b>Model name</b><em>What the server calls it (--alias)</em></span><input value={form.model} onChange={(e) => setForm({ ...form, model: e.target.value })} /></label>
        <label className="set-row"><span><b>Context</b><em>What the server runs with, in tokens</em></span><input value={form.context} onChange={(e) => setForm({ ...form, context: e.target.value })} /></label>
        <div className="set-btns"><button onClick={add} disabled={!form.name}>Add profile</button><button className="ghost" onClick={() => setPick(null)}>Cancel</button></div>
      </div>}
      {msg && <div className="small muted">{msg}</div>}
    </div>
  )
}

export function ModelSettings() {
  const d = useDesk()
  const { data, err, reload } = useModels()
  const [adding, setAdding] = useState('')
  const [msg, setMsg] = useState('')
  const g = groupProfiles(data?.profiles)
  const chosen = d.settings.profile || ''
  const remove = async (p) => {
    setMsg('')
    try { await api.deskRemoveModel(p.name); if (chosen === p.name) d.set({ profile: '' }); reload() } catch (e) { setMsg(e.message) }
  }
  const added = (name) => { reload(); d.set({ profile: name }) }
  const row = (p) => <ProfileRow key={p.name} p={p} chosen={chosen === p.name} onPick={() => d.set({ profile: p.name })} onRemove={() => remove(p)} />
  return (
    <>
      <div className="set-sec">Models</div>
      {err && <div className="err small">The model list didn't load: {err}</div>}
      <label className="set-row"><span><b>Model for new tasks</b><em>A task can still pick another when it starts</em></span>
        <ModelSelect value={chosen} onChange={(v) => d.set({ profile: v })} models={data} /></label>
      {msg && <div className="err small">{msg}</div>}
      {data && <div className="mdl-list">
        {g.local.length > 0 && <div className="mdl-h">On this machine <button className="link small" onClick={reload}>check again</button></div>}
        {g.local.map(row)}
        {g.cloud.length > 0 && <div className="mdl-h">Cloud</div>}
        {g.cloud.map(row)}
        {g.broken.map(row)}
      </div>}
      <div className="set-btns">
        <button className={adding === 'openrouter' ? 'on' : ''} onClick={() => setAdding(adding === 'openrouter' ? '' : 'openrouter')}>＋ OpenRouter model</button>
        <button className={adding === 'local' ? 'on' : ''} onClick={() => setAdding(adding === 'local' ? '' : 'local')}>＋ Local model file</button>
      </div>
      {adding === 'openrouter' && <AddOpenRouter onAdded={added} have={Object.fromEntries(g.cloud.filter((p) => /openrouter\.ai/.test(p.base_url)).map((p) => [p.model, p.name]))} />}
      {adding === 'local' && <LocalFiles onAdded={added} />}
      {data?.user_dir && <div className="small muted">New profiles go in {data.user_dir}; every kc command sees them (kc -P name).</div>}
    </>
  )
}
