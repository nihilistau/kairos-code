// The Kairos room in 3D: a WebGL2 room whose walls carry live HTML panels.
//
// Where the browser has HTML-in-Canvas (Chrome 158+: <canvas content="drawable">, the `paint`
// event and gl.texElementSubImage2D), each panel's real DOM is drawn into a texture on the wall
// and canvas.updateElementGeometry() puts its hit testing where it is drawn, so the panels stay
// clickable and typeable in 3D. Elsewhere the same projection is applied to the DOM as a CSS
// matrix3d over the WebGL room, so the room looks nearly the same and works in any browser.
//
// No three.js: the room is a box, a few quads and some dust, and the hard part (the projection
// that both the GL and the hit testing use) is easier to keep right in one small file.

import * as m from './mat4.js'

export const ROOM = { w: 9, h: 3.1, d: 8 }         // metres; floor at y=0, centred on x and z
export const PX_PER_M = 400                           // a panel's CSS size is its wall size times this

export function supportsHtmlInCanvas() {
  try {
    const c = document.createElement('canvas')
    const gl = c.getContext('webgl2')
    return !!(gl && typeof gl.texElementSubImage2D === 'function' && 'requestPaint' in c &&
              typeof c.updateElementGeometry === 'function')
  } catch { return false }
}

// A panel on a wall: centre [x,y,z], yaw (0 faces +z, i.e. it hangs on the back wall), size in metres.
export function panelBasis(p) {
  const c = Math.cos(p.yaw), s = Math.sin(p.yaw)
  const right = [c, 0, -s]                              // +x when yaw = 0
  const normal = [s, 0, c]                              // +z when yaw = 0
  const up = [0, 1, 0]
  const tl = [p.center[0] - right[0] * p.w / 2, p.center[1] + p.h / 2, p.center[2] - right[2] * p.w / 2]
  return { right, up, normal, tl }
}

// The matrix that takes the panel element's CSS pixels (x, y, 0, 1) to the screen's CSS pixels.
// The same matrix drives both hit testing (updateElementGeometry) and the CSS fallback.
export function elementToScreen(p, viewProj, W, H) {
  const { right, up, normal, tl } = panelBasis(p)
  const pw = p.w * PX_PER_M, ph = p.h * PX_PER_M
  const model = new Float32Array([
    right[0] * p.w / pw, right[1] * p.w / pw, right[2] * p.w / pw, 0,
    -up[0] * p.h / ph, -up[1] * p.h / ph, -up[2] * p.h / ph, 0,
    normal[0] / PX_PER_M, normal[1] / PX_PER_M, normal[2] / PX_PER_M, 0,
    tl[0], tl[1], tl[2], 1,
  ])
  // Clip space to CSS pixels. z is kept (not flattened) so the matrix stays invertible for hit testing.
  const vp = new Float32Array([W / 2, 0, 0, 0, 0, -H / 2, 0, 0, 0, 0, 1, 0, W / 2, H / 2, 0, 1])
  return m.mul(vp, m.mul(viewProj, model))
}

// Is every corner of the panel in front of the camera (so its projection is sane)?
function inFront(p, viewProj) {
  const { right, tl } = panelBasis(p)
  const corners = [
    tl,
    [tl[0] + right[0] * p.w, tl[1], tl[2] + right[2] * p.w],
    [tl[0], tl[1] - p.h, tl[2]],
    [tl[0] + right[0] * p.w, tl[1] - p.h, tl[2] + right[2] * p.w],
  ]
  return corners.every((v) => m.transform(viewProj, [v[0], v[1], v[2], 1])[3] > 0.05)
}

// Where to stand to look straight at a panel, filling most of the view.
export function focusPose(p, fovy, aspect) {
  const { normal } = panelBasis(p)
  const t = Math.tan(fovy / 2)
  const d = Math.max((p.h / 2) / t, (p.w / 2) / (t * aspect)) / 0.8
  // Look a little below the centre so the panel sits above the HUD.
  const at = [p.center[0], p.center[1] - p.h * 0.05, p.center[2]]
  return { eye: [at[0] + normal[0] * d, at[1] + normal[1] * d, at[2] + normal[2] * d], at }
}

const ROOM_VS = `#version 300 es
in vec3 aPos; in vec3 aNormal;
uniform mat4 uViewProj;
out vec3 vPos; out vec3 vNormal;
void main() { vPos = aPos; vNormal = aNormal; gl_Position = uViewProj * vec4(aPos, 1.0); }`

const MAX_LIGHTS = 8
const ROOM_FS = `#version 300 es
precision highp float;
in vec3 vPos; in vec3 vNormal;
uniform vec3 uEye; uniform vec2 uView; uniform float uTime;
uniform int uCount;
uniform vec3 uLC[${MAX_LIGHTS}]; uniform vec3 uLR[${MAX_LIGHTS}]; uniform vec3 uLN[${MAX_LIGHTS}];
uniform vec4 uLS[${MAX_LIGHTS}];            // half width, half height, strength, unused
uniform vec3 uLCol[${MAX_LIGHTS}];
uniform vec3 uBase; uniform vec3 uAccent; uniform vec3 uWarm;
out vec4 o;
float grid(vec2 p, float s) { vec2 g = abs(fract(p / s - 0.5) - 0.5) / fwidth(p / s); return 1.0 - min(min(g.x, g.y), 1.0); }
void main() {
  vec3 n = normalize(vNormal);
  vec3 col = uBase;
  // Floor: a dark polished floor with a faint grid; ceiling a touch darker; walls a gradient.
  if (n.y > 0.5) { col *= 0.75; col += uAccent * 0.05 * grid(vPos.xz, 1.0); }
  else if (n.y < -0.5) { col *= 0.55; }
  else { col *= mix(0.8, 1.2, smoothstep(0.0, 3.1, vPos.y)); col += uAccent * 0.025 * grid(vPos.xy + vPos.zy, 0.5) * step(vPos.y, 0.12); }
  // Each panel lights the room like a soft area light.
  vec3 light = vec3(0.0);
  for (int i = 0; i < ${MAX_LIGHTS}; i++) {
    if (i >= uCount) break;
    vec3 d = vPos - uLC[i];
    vec3 up = cross(uLN[i], uLR[i]);
    vec3 q = uLC[i] + uLR[i] * clamp(dot(d, uLR[i]), -uLS[i].x, uLS[i].x) + up * clamp(dot(d, up), -uLS[i].y, uLS[i].y);
    vec3 l = q - vPos; float dist = length(l); l /= max(dist, 1e-4);
    float facing = max(dot(-l, uLN[i]), 0.0);
    float lam = max(dot(n, l), 0.0);
    light += uLCol[i] * uLS[i].z * facing * (0.35 + 0.65 * lam) / (1.0 + 1.2 * dist * dist) * 0.8;
  }
  col += light;
  // A warm lamp low in the far corner, like the room's bedside light.
  vec3 lamp = vec3(-3.9, 0.9, -3.6);
  float ld = length(vPos - lamp);
  col += uWarm * 0.22 / (1.0 + 1.2 * ld * ld);
  // Fog toward the far walls and a vignette.
  float f = clamp(length(vPos - uEye) / 16.0, 0.0, 1.0);
  col = mix(col, uBase * 0.4, f * 0.5);
  vec2 sc = gl_FragCoord.xy / uView - 0.5;
  col *= 1.0 - dot(sc, sc) * 0.9;
  o = vec4(col, 1.0);
}`

const PANEL_VS = `#version 300 es
in vec2 aUV;
uniform mat4 uViewProj; uniform vec3 uTL; uniform vec3 uRight; uniform vec3 uUp; uniform vec2 uSize; uniform float uGrow;
out vec2 vUV;
void main() {
  vUV = aUV;
  vec2 g = (aUV - 0.5) * (1.0 + uGrow) + 0.5;
  vec3 p = uTL + uRight * (g.x * uSize.x) - uUp * (g.y * uSize.y);
  gl_Position = uViewProj * vec4(p, 1.0);
}`

const PANEL_FS = `#version 300 es
precision highp float;
in vec2 vUV;
uniform sampler2D uTex; uniform vec2 uPx; uniform float uRadius; uniform float uHas; uniform vec3 uGlow;
uniform float uHover; uniform vec2 uView; uniform float uTime; uniform float uHalo; uniform float uGrow;
out vec4 o;
float rbox(vec2 p, vec2 b, float r) { vec2 q = abs(p) - b + r; return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r; }
void main() {
  if (uHalo > 0.5) {
    // A soft glow behind the panel, bigger than it by uGrow.
    vec2 g = (vUV - 0.5) * (1.0 + uGrow);
    float d = rbox(g * uPx, uPx * 0.5, uRadius);
    float a = exp(-max(d, 0.0) / (uPx.x * 0.035)) * (d > 0.0 ? 1.0 : 0.0);
    o = vec4(uGlow * a * (0.28 + 0.25 * uHover), 0.0);
    return;
  }
  vec2 p = (vUV - 0.5) * uPx;
  float d = rbox(p, uPx * 0.5, uRadius);
  float aa = fwidth(d);
  float alpha = 1.0 - smoothstep(-aa, aa, d);
  vec3 c = uHas > 0.5 ? texture(uTex, vUV).rgb : vec3(0.05, 0.07, 0.1);
  // Edge light in the panel's colour and a very faint scanline.
  float edge = 1.0 - smoothstep(0.0, 3.0 * aa + 2.0, -d);
  c += uGlow * edge * (0.35 + 0.4 * uHover);
  c *= 0.97 + 0.03 * sin(vUV.y * uPx.y * 1.2 + uTime * 2.0);
  vec2 sc = gl_FragCoord.xy / uView - 0.5;
  c *= 1.0 - dot(sc, sc) * 0.5;
  o = vec4(c * alpha, alpha);
}`

const DUST_VS = `#version 300 es
in vec3 aSeed;
uniform mat4 uViewProj; uniform float uTime; uniform vec2 uView;
out float vA;
void main() {
  vec3 p = vec3(aSeed.x * 9.0 - 4.5, mod(aSeed.y * 3.1 + uTime * 0.02 * (0.3 + aSeed.z), 3.1), aSeed.z * 8.0 - 4.0);
  p.x += sin(uTime * 0.1 + aSeed.y * 30.0) * 0.3;
  p.z += cos(uTime * 0.08 + aSeed.x * 30.0) * 0.3;
  vec4 c = uViewProj * vec4(p, 1.0);
  gl_Position = c;
  gl_PointSize = clamp(uView.y * 0.004 / max(c.w, 0.1), 1.0, 4.0);
  vA = 0.25 + 0.25 * sin(uTime * 0.7 + aSeed.x * 50.0);
}`

const DUST_FS = `#version 300 es
precision mediump float;
in float vA; uniform vec3 uCol; out vec4 o;
void main() { vec2 q = gl_PointCoord - 0.5; float a = smoothstep(0.5, 0.0, length(q)) * vA; o = vec4(uCol * a, 0.0); }`

function hex(c) {
  const v = parseInt(c.replace('#', ''), 16)
  return [(v >> 16 & 255) / 255, (v >> 8 & 255) / 255, (v & 255) / 255]
}

function program(gl, vs, fs) {
  const sh = (type, src) => {
    const s = gl.createShader(type)
    gl.shaderSource(s, src)
    gl.compileShader(s)
    if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(s))
    return s
  }
  const p = gl.createProgram()
  gl.attachShader(p, sh(gl.VERTEX_SHADER, vs))
  gl.attachShader(p, sh(gl.FRAGMENT_SHADER, fs))
  gl.linkProgram(p)
  if (!gl.getProgramParameter(p, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(p))
  const u = new Proxy({}, { get: (cache, name) => (name in cache ? cache[name] : (cache[name] = gl.getUniformLocation(p, name))) })
  return { p, u }
}

function roomMesh() {
  const { w, h, d } = ROOM
  const x0 = -w / 2, x1 = w / 2, z0 = -d / 2, z1 = d / 2
  const faces = [
    // corners (counter-clockwise seen from inside), inward normal
    [[x0, 0, z1], [x1, 0, z1], [x1, 0, z0], [x0, 0, z0], [0, 1, 0]],       // floor
    [[x0, h, z0], [x1, h, z0], [x1, h, z1], [x0, h, z1], [0, -1, 0]],      // ceiling
    [[x0, 0, z0], [x1, 0, z0], [x1, h, z0], [x0, h, z0], [0, 0, 1]],       // back
    [[x1, 0, z1], [x0, 0, z1], [x0, h, z1], [x1, h, z1], [0, 0, -1]],      // front
    [[x0, 0, z1], [x0, 0, z0], [x0, h, z0], [x0, h, z1], [1, 0, 0]],       // left
    [[x1, 0, z0], [x1, 0, z1], [x1, h, z1], [x1, h, z0], [-1, 0, 0]],      // right
  ]
  const out = []
  for (const [a, b, c, dd, n] of faces) for (const v of [a, b, c, a, c, dd]) out.push(...v, ...n)
  return new Float32Array(out)
}

// Panels can move: change a panel's center, yaw, w or h (or set `hidden`) in place, then call refresh().
// While arranging, clicks go to onPick(i) instead of walking up to the panel.
export function createRoom(canvas, { overlay, panels, theme = {}, onFocus, onPick } = {}) {
  const useHic = supportsHtmlInCanvas() && !new URLSearchParams(location.search).has('css')
  const gl = canvas.getContext('webgl2', { antialias: true, premultipliedAlpha: true, alpha: false })
  if (!gl) throw new Error('This browser has no WebGL2.')
  const aniso = gl.getExtension('EXT_texture_filter_anisotropic')

  const col = {
    base: hex(theme.base || '#141d2b'),
    accent: hex(theme.accent || '#46d9e6'),
    warm: hex(theme.warm || '#e8b64c'),
  }

  const roomP = program(gl, ROOM_VS, ROOM_FS)
  const panelP = program(gl, PANEL_VS, PANEL_FS)
  const dustP = program(gl, DUST_VS, DUST_FS)

  const roomVao = gl.createVertexArray()
  gl.bindVertexArray(roomVao)
  const roomBuf = gl.createBuffer()
  gl.bindBuffer(gl.ARRAY_BUFFER, roomBuf)
  const roomData = roomMesh()
  gl.bufferData(gl.ARRAY_BUFFER, roomData, gl.STATIC_DRAW)
  let loc = gl.getAttribLocation(roomP.p, 'aPos')
  gl.enableVertexAttribArray(loc); gl.vertexAttribPointer(loc, 3, gl.FLOAT, false, 24, 0)
  loc = gl.getAttribLocation(roomP.p, 'aNormal')
  gl.enableVertexAttribArray(loc); gl.vertexAttribPointer(loc, 3, gl.FLOAT, false, 24, 12)

  const quadVao = gl.createVertexArray()
  gl.bindVertexArray(quadVao)
  gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer())
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([0, 0, 1, 0, 0, 1, 1, 1]), gl.STATIC_DRAW)
  loc = gl.getAttribLocation(panelP.p, 'aUV')
  gl.enableVertexAttribArray(loc); gl.vertexAttribPointer(loc, 2, gl.FLOAT, false, 0, 0)

  const DUST = 260
  const dustVao = gl.createVertexArray()
  gl.bindVertexArray(dustVao)
  gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer())
  const seeds = new Float32Array(DUST * 3)
  for (let i = 0; i < seeds.length; i++) seeds[i] = Math.random()
  gl.bufferData(gl.ARRAY_BUFFER, seeds, gl.STATIC_DRAW)
  loc = gl.getAttribLocation(dustP.p, 'aSeed')
  gl.enableVertexAttribArray(loc); gl.vertexAttribPointer(loc, 3, gl.FLOAT, false, 0, 0)
  gl.bindVertexArray(null)

  // Panel textures, sized to the element at up to 2x for crisp text.
  const state = panels.map((p) => ({ p, tex: null, has: false, texW: 0, texH: 0, hover: 0, mat: null, visible: true }))
  const scale = () => Math.min(2, Math.max(1, window.devicePixelRatio || 1))
  const ensureTex = (s) => {
    const W = Math.round(s.p.w * PX_PER_M * scale()), H = Math.round(s.p.h * PX_PER_M * scale())
    if (s.tex && s.texW === W && s.texH === H) return
    if (!s.tex) s.tex = gl.createTexture()
    gl.bindTexture(gl.TEXTURE_2D, s.tex)
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, W, H, 0, gl.RGBA, gl.UNSIGNED_BYTE, null)
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR_MIPMAP_LINEAR)
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR)
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE)
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE)
    if (aniso) gl.texParameterf(gl.TEXTURE_2D, aniso.TEXTURE_MAX_ANISOTROPY_EXT, Math.min(8, gl.getParameter(aniso.MAX_TEXTURE_MAX_ANISOTROPY_EXT)))
    s.texW = W; s.texH = H; s.has = false
  }

  const upload = (s) => {
    ensureTex(s)
    gl.bindTexture(gl.TEXTURE_2D, s.tex)
    try {
      gl.texElementSubImage2D(gl.TEXTURE_2D, 0, 0, 0, s.p.el, { width: s.texW, height: s.texH })
      gl.generateMipmap(gl.TEXTURE_2D)
      s.has = true
    } catch (err) {
      // Before the first snapshot exists the call throws; the next paint event fills it in.
    }
  }

  if (useHic) {
    canvas.addEventListener('paint', (e) => {
      const changed = new Set(e.changedElements || [])
      for (const s of state) if (!changed.size || changed.has(s.p.el) || !s.has) upload(s)
    })
    canvas.requestPaint()
  }

  // Camera: a slow drift around a resting pose, or an eased move to a focused panel.
  const fovy = 52 * Math.PI / 180
  const rest = { eye: [0, 1.6, 2.6], at: [0, 1.5, -4] }
  let pose = { eye: rest.eye.slice(), at: rest.at.slice() }
  let from = null, target = null, t0 = 0, focused = -1, tour = false, tourNext = 0, arranging = false
  const ease = (x) => (x < 0.5 ? 4 * x * x * x : 1 - Math.pow(-2 * x + 2, 3) / 2)
  const lerp = (a, b, t) => a.map((v, i) => v + (b[i] - v) * t)

  const goTo = (pp, dur = 1600) => { from = { eye: pose.eye.slice(), at: pose.at.slice() }; target = pp; t0 = performance.now(); return dur }
  let moveDur = 1600
  const focus = (i) => {
    if (i >= 0 && panels[i]?.hidden) return
    focused = i
    const aspect = canvas.clientWidth / Math.max(1, canvas.clientHeight)
    moveDur = goTo(i < 0 ? rest : focusPose(panels[i], fovy, aspect))
    onFocus?.(i)
  }

  let W = 1, H = 1, viewProj = m.identity(), lastViewProj = null
  const resize = () => {
    W = canvas.clientWidth; H = canvas.clientHeight
    const dpr = Math.min(2, window.devicePixelRatio || 1)
    canvas.width = Math.round(W * dpr); canvas.height = Math.round(H * dpr)
  }
  const ro = new ResizeObserver(resize)
  ro.observe(canvas)
  resize()

  const drift = (t) => {
    // Two slow, unrelated sines, so the drift never visibly loops.
    const a = Math.sin(t * 0.045) * 0.42 + Math.sin(t * 0.017) * 0.18
    const b = Math.sin(t * 0.031 + 1.3) * 0.06
    const eye = [rest.eye[0] + Math.sin(t * 0.023) * 0.45, rest.eye[1] + Math.sin(t * 0.05) * 0.05, rest.eye[2] + Math.sin(t * 0.019) * 0.3]
    const at = [eye[0] + Math.sin(a) * 8, rest.at[1] + b * 8, eye[2] - Math.cos(a) * 8]
    return { eye, at }
  }

  // Pointer: highlight the panel under it; click an unfocused panel to walk up to it.
  let mouse = null
  const pick = (x, y) => {
    let best = -1, bestW = Infinity
    state.forEach((s, i) => {
      if (!s.visible || !s.mat) return
      const inv = m.invert(s.mat)
      if (!inv) return
      // Solve for the element point under (x, y): intersect the ray with z = 0 in element space.
      const a = m.transform(inv, [x, y, 0, 1]), b = m.transform(inv, [x, y, 1, 1])
      const pa = [a[0] / a[3], a[1] / a[3], a[2] / a[3]], pb = [b[0] / b[3], b[1] / b[3], b[2] / b[3]]
      if (Math.abs(pb[2] - pa[2]) < 1e-9) return
      const k = -pa[2] / (pb[2] - pa[2])
      const ex = pa[0] + (pb[0] - pa[0]) * k, ey = pa[1] + (pb[1] - pa[1]) * k
      const pw = s.p.w * PX_PER_M, ph = s.p.h * PX_PER_M
      if (ex >= 0 && ey >= 0 && ex <= pw && ey <= ph) {
        const w = m.transform(viewProjNow(), [...s.p.center, 1])[3]
        if (w < bestW) { bestW = w; best = i }
      }
    })
    return best
  }
  const viewProjNow = () => viewProj
  const host = canvas.parentElement
  const onMove = (e) => { const r = canvas.getBoundingClientRect(); mouse = [e.clientX - r.left, e.clientY - r.top] }
  const onLeave = () => { mouse = null }
  const onDown = (e) => {
    if (e.target.closest?.('.desk-hud, .desk-arrange')) return
    const r = canvas.getBoundingClientRect()
    const i = pick(e.clientX - r.left, e.clientY - r.top)
    if (arranging) {
      // Arranging: a click picks a panel up or puts it down; the panel's own controls don't get it.
      if (i >= 0) { e.preventDefault(); e.stopPropagation(); onPick?.(i) }
      return
    }
    if (i !== focused) { tour = false; focus(i); if (i >= 0) e.preventDefault() }
  }
  host.addEventListener('pointermove', onMove)
  host.addEventListener('pointerleave', onLeave)
  host.addEventListener('pointerdown', onDown, true)

  const gpuInfo = { mode: useHic ? 'html-in-canvas' : 'css-3d' }

  let raf = 0, stopped = false
  const start = performance.now()
  const frame = (now) => {
    if (stopped) return
    raf = requestAnimationFrame(frame)
    const t = (now - start) / 1000

    // Camera.
    if (target) {
      const k = Math.min(1, (now - t0) / moveDur), e = ease(k)
      const dst = focused < 0 ? drift(t) : target
      pose = { eye: lerp(from.eye, dst.eye, e), at: lerp(from.at, dst.at, e) }
      if (k >= 1) { from = null; target = null }
    } else if (focused < 0) {
      pose = drift(t)
    } else {
      // Focused: a breath of movement so it still feels like a place.
      const f = focusPose(panels[focused], fovy, W / Math.max(1, H))
      pose = { eye: [f.eye[0] + Math.sin(t * 0.3) * 0.015, f.eye[1] + Math.sin(t * 0.23) * 0.01, f.eye[2]], at: f.at }
    }
    if (tour && now > tourNext && !target) {
      let nextI = (focused + 1) % (panels.length + 1)
      while (nextI < panels.length && panels[nextI].hidden) nextI = (nextI + 1) % (panels.length + 1)
      focus(nextI === panels.length ? -1 : nextI)
      tourNext = now + 9000
    }

    const proj = m.perspective(fovy, W / Math.max(1, H), 0.05, 40)
    const view = m.lookAt(pose.eye, pose.at, [0, 1, 0])
    viewProj = m.mul(proj, view)

    // Panel geometry: hit testing (HTML-in-Canvas) or the CSS fallback, same matrix.
    const hover = mouse ? pick(mouse[0], mouse[1]) : -1
    state.forEach((s, i) => {
      s.visible = !s.p.hidden && inFront(s.p, viewProj)
      s.mat = elementToScreen(s.p, viewProj, W, H)
      s.hover += ((i === hover || i === focused ? 1 : 0) - s.hover) * 0.12
      if (useHic) {
        try {
          canvas.updateElementGeometry(s.p.el, { canvasTransform: s.visible ? m.toDOMMatrix(s.mat) : new DOMMatrix([0, 0, 0, 0, -1e5, -1e5]) })
        } catch {}
      } else {
        s.p.el.style.transform = `matrix3d(${Array.from(s.mat).join(',')})`
        s.p.el.style.visibility = s.visible ? 'visible' : 'hidden'
      }
    })

    // Draw.
    gl.viewport(0, 0, canvas.width, canvas.height)
    gl.clearColor(0, 0, 0, 1)
    gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT)
    gl.enable(gl.DEPTH_TEST)
    gl.disable(gl.BLEND)

    gl.useProgram(roomP.p)
    gl.uniformMatrix4fv(roomP.u.uViewProj, false, viewProj)
    gl.uniform3fv(roomP.u.uEye, pose.eye)
    gl.uniform2f(roomP.u.uView, canvas.width, canvas.height)
    gl.uniform1f(roomP.u.uTime, t)
    gl.uniform3fv(roomP.u.uBase, col.base)
    gl.uniform3fv(roomP.u.uAccent, col.accent)
    gl.uniform3fv(roomP.u.uWarm, col.warm)
    const lit = state.filter((s) => !s.p.hidden).slice(0, MAX_LIGHTS)
    const n = lit.length
    gl.uniform1i(roomP.u.uCount, n)
    const lc = [], lr = [], ln = [], ls = [], lcol = []
    for (let i = 0; i < n; i++) {
      const s = lit[i], b = panelBasis(s.p)
      lc.push(...s.p.center); lr.push(...b.right); ln.push(...b.normal)
      ls.push(s.p.w / 2, s.p.h / 2, 0.55 + 0.45 * s.hover, 0)
      lcol.push(...(s.p.glow || col.accent))
    }
    if (n) {
      gl.uniform3fv(roomP.u['uLC[0]'], lc); gl.uniform3fv(roomP.u['uLR[0]'], lr); gl.uniform3fv(roomP.u['uLN[0]'], ln)
      gl.uniform4fv(roomP.u['uLS[0]'], ls); gl.uniform3fv(roomP.u['uLCol[0]'], lcol)
    }
    gl.bindVertexArray(roomVao)
    gl.drawArrays(gl.TRIANGLES, 0, roomData.length / 6)

    // Panels: a halo first (additive), then the panel itself.
    gl.useProgram(panelP.p)
    gl.uniformMatrix4fv(panelP.u.uViewProj, false, viewProj)
    gl.uniform2f(panelP.u.uView, canvas.width, canvas.height)
    gl.uniform1f(panelP.u.uTime, t)
    gl.uniform1i(panelP.u.uTex, 0)
    gl.bindVertexArray(quadVao)
    gl.enable(gl.BLEND)
    for (const pass of [1, 0]) {
      if (pass === 1) { gl.blendFunc(gl.ONE, gl.ONE); gl.depthMask(false) } else { gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA); gl.depthMask(true) }
      for (const s of state) {
        if (s.p.hidden) continue
        const b = panelBasis(s.p)
        const lift = 0.004
        gl.uniform3f(panelP.u.uTL, b.tl[0] + b.normal[0] * lift, b.tl[1], b.tl[2] + b.normal[2] * lift)
        gl.uniform3fv(panelP.u.uRight, b.right)
        gl.uniform3fv(panelP.u.uUp, b.up)
        gl.uniform2f(panelP.u.uSize, s.p.w, s.p.h)
        gl.uniform2f(panelP.u.uPx, s.p.w * PX_PER_M, s.p.h * PX_PER_M)
        gl.uniform1f(panelP.u.uRadius, 14)
        gl.uniform3fv(panelP.u.uGlow, s.p.glow || col.accent)
        gl.uniform1f(panelP.u.uHover, s.hover)
        gl.uniform1f(panelP.u.uHalo, pass)
        gl.uniform1f(panelP.u.uGrow, pass ? 0.25 : 0)
        gl.uniform1f(panelP.u.uHas, useHic && s.has ? 1 : 0)
        gl.activeTexture(gl.TEXTURE0)
        gl.bindTexture(gl.TEXTURE_2D, s.tex)
        gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4)
      }
    }
    gl.depthMask(true)

    // Dust in the light.
    gl.useProgram(dustP.p)
    gl.uniformMatrix4fv(dustP.u.uViewProj, false, viewProj)
    gl.uniform1f(dustP.u.uTime, t)
    gl.uniform2f(dustP.u.uView, canvas.width, canvas.height)
    gl.uniform3fv(dustP.u.uCol, col.accent.map((c) => c * 0.6 + 0.3))
    gl.blendFunc(gl.ONE, gl.ONE)
    gl.depthMask(false)
    gl.bindVertexArray(dustVao)
    gl.drawArrays(gl.POINTS, 0, DUST)
    gl.depthMask(true)
    gl.bindVertexArray(null)
    lastViewProj = viewProj
  }
  for (const s of state) ensureTex(s)
  raf = requestAnimationFrame(frame)

  return {
    mode: gpuInfo.mode,
    focus,
    get focused() { return focused },
    setGlow(i, c) { if (state[i]) state[i].p.glow = c },
    setTour(on) { tour = on; tourNext = 0; if (!on && focused >= 0) focus(-1) },
    setArranging(on) { arranging = on; if (on) { tour = false; if (focused >= 0) focus(-1) } },
    get arranging() { return arranging },
    // After panels moved, resized or were hidden: re-snapshot them and re-aim a focused camera.
    refresh() {
      if (focused >= 0 && panels[focused].hidden) focus(-1)
      else if (focused >= 0) focus(focused)
      if (useHic) { for (const s of state) s.has = false; canvas.requestPaint() }
    },
    get touring() { return tour },
    destroy() {
      stopped = true
      cancelAnimationFrame(raf)
      ro.disconnect()
      host.removeEventListener('pointermove', onMove)
      host.removeEventListener('pointerleave', onLeave)
      host.removeEventListener('pointerdown', onDown, true)
      const lose = gl.getExtension('WEBGL_lose_context')
      lose?.loseContext()
    },
  }
}
