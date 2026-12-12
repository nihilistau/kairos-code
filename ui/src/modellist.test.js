import { test } from 'node:test'
import assert from 'node:assert/strict'
import { profileName, gb, ctxLabel, groupProfiles, profileState, groupFiles, loadNote, searchCatalog, price } from './modellist.js'

test('profile names from OpenRouter ids', () => {
  assert.equal(profileName('openrouter', 'qwen/qwen4-35b-a3b'), 'openrouter-qwen4-35b-a3b')
  assert.equal(profileName('openrouter', 'x/Some Model:free'), 'openrouter-some-model-free')
  assert.equal(profileName('local', ''), 'local-model')
})

test('sizes and contexts', () => {
  assert.equal(gb(13386391840), '13.4 GB')
  assert.equal(gb(902822048), '903 MB')
  assert.equal(ctxLabel(131072), '128k')
  assert.equal(ctxLabel(1048576), '1M')
})

test('profiles grouped and their states', () => {
  const g = groupProfiles([
    { name: 'b', local: true, server: { online: true } },
    { name: 'a', local: false, key: 'missing' },
    { name: 'c', error: 'bad toml' },
    { name: 'a2', local: true, server: { online: false } },
  ])
  assert.deepEqual(g.local.map((p) => p.name), ['a2', 'b'])
  assert.deepEqual(g.cloud.map((p) => p.name), ['a'])
  assert.equal(g.broken.length, 1)
  assert.equal(profileState(g.local[0]).text, 'server down')
  assert.equal(profileState(g.local[1]).text, 'server up')
  assert.equal(profileState(g.cloud[0]).text, 'no key')
})

test('a split model keeps its parts; projectors ride along', () => {
  const folders = [{ dir: 'C:/M', files: [
    { path: 'C:/M/Q/a-00001-of-00002.gguf', folder: 'C:/M/Q', role: 'model', split: [1, 2], quant: 'IQ2_S', bytes: 13e9 },
    { path: 'C:/M/Q/ngram-Q8_0.gguf', folder: 'C:/M/Q', role: 'extra part', split: [2, 2], bytes: 21e9 },
    { path: 'C:/M/Q/mmproj.gguf', folder: 'C:/M/Q', role: 'vision projector', bytes: 9e8 },
    { path: 'C:/M/R/b.gguf', folder: 'C:/M/R', role: 'model', quant: 'IQ4_XS', bytes: 22e9 },
  ] }]
  const g = groupFiles(folders)
  assert.equal(g.length, 2)
  assert.equal(g[0].parts.length, 1)
  assert.equal(g[0].vision.length, 1)
  assert.equal(g[0].bytes, 34e9)
  assert.equal(loadNote(g[0]), 'Load C:/M/Q/a-00001-of-00002.gguf with C:/M/Q/ngram-Q8_0.gguf (IQ2_S)')
  assert.equal(loadNote(g[1]), 'Load C:/M/R/b.gguf (IQ4_XS)')
})

test('catalogue search and prices', () => {
  const ms = [{ id: 'qwen/qwen4-35b-a3b', name: 'Qwen4 35B', in: 0.1, out: 0.4 }, { id: 'z/glm', name: 'GLM', in: 0, out: 0 }]
  assert.deepEqual(searchCatalog(ms, 'qwen 35b').map((m) => m.id), ['qwen/qwen4-35b-a3b'])
  assert.equal(searchCatalog(ms, '').length, 2)
  assert.equal(price(ms[0]), '$0.1 / $0.4 per M')
  assert.equal(price(ms[1]), 'free')
})
