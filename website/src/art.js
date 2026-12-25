// A single visibility-aware animation loop for the whole page.
const playing = new Map()
let modalOpen = false
document.addEventListener(
  'beforetoggle',
  (e) => {
    if (e.target.id === 'lumi') modalOpen = e.newState === 'open'
  },
  true,
)
const reduced = matchMedia('(prefers-reduced-motion: reduce)')
let frame
const observer = new IntersectionObserver((entries) => {
  for (const { target, isIntersecting } of entries) {
    const item = playing.get(target)
    item.visible = isIntersecting
    if (isIntersecting) item.draw(performance.now() / 1000)
  }
  start()
})
document.addEventListener(
  'close',
  () => {
    modalOpen = false
    start()
  },
  true,
)
function start() {
  if (!frame && !document.hidden && !reduced.matches) frame = requestAnimationFrame(tick)
}
function tick(t) {
  frame = 0
  let active = false
  for (const job of playing.values()) {
    if (!job.visible || (modalOpen && !job.scene)) continue
    active = true
    if (t - job.last >= job.delay) {
      job.last = t
      job.draw(t / 1000)
    }
  }
  if (active) start()
}
reduced.addEventListener('change', start)
document.addEventListener('visibilitychange', start)
export function animate(canvas, draw, fps = 30) {
  playing.set(canvas, {
    visible: false,
    scene: !!canvas.closest('dialog'),
    draw,
    delay: 1000 / fps,
    last: 0,
  })
  observer.observe(canvas)
  new ResizeObserver(() => {
    if (canvas.clientWidth) draw(performance.now() / 1000)
  }).observe(canvas)
}

// A grained satin surface. Each strip has its own moving fold and highlight.
function silk(canvas, i) {
  const ctx = canvas.getContext('2d', { alpha: false })
  const w = (canvas.width = 360),
    h = (canvas.height = 240)
  const pixels = ctx.createImageData(w, h)
  const grain = Float32Array.from({ length: w * h }, () => (Math.random() - 0.5) * 17)
  const wave = new Float32Array(w * h),
    cross = new Float32Array(w * h)
  for (let n = 0; n < w * h; n++) {
    const x = (n % w) / w - 0.5,
      y = Math.floor(n / w) / h - 0.5
    wave[n] = [
      y * 11 - x * 12 + Math.sin(y * 4 + x * 3) * 2.1,
      y * 14 + Math.cos(5 * x) * 2 + x * 4,
      x * 8 + y * 14 + 3 * Math.sin(x * 5 - y * 2),
    ][i]
    cross[n] = x * 7 + y * 4 + i * 3
  }
  const motion = { speed: 0, time: 0 }
  canvas.parentElement.parentElement.onpointerenter = () => (motion.speed = 1)
  canvas.parentElement.parentElement.onpointerleave = () => (motion.speed = 0)
  animate(
    canvas,
    (t) => {
      motion.time += motion.speed * 0.055
      t = t * 0.48 + motion.time
      const a = pixels.data
      for (let n = 0; n < w * h; n++) {
        const bend = Math.sin(cross[n] + t)
        const u = wave[n] + 1.6 * bend + t * 0.7
        const light =
          Math.cos(u) * 38 + Math.sin(1.86 * u + 0.8 * bend) * 11 + Math.cos(u * 0.46 + 1.5) * 26
        const v = 163 + light + grain[n] + 12 * bend
        const tint = i === 1 ? 0.15 : i === 2 ? 0.54 : 0.34
        a[n * 4] = v - 9 * tint
        a[n * 4 + 1] = v - 4 * tint
        a[n * 4 + 2] = v + 26 * tint
        a[n * 4 + 3] = 255
      }
      ctx.putImageData(pixels, 0, 0)
    },
    20,
  )
}
function fit(canvas, ctx) {
  const w = canvas.clientWidth,
    h = canvas.clientHeight,
    d = Math.min(devicePixelRatio, 2)
  if (canvas.width !== Math.round(w * d) || canvas.height !== Math.round(h * d)) {
    canvas.width = w * d
    canvas.height = h * d
    ctx.setTransform(d, 0, 0, d, 0, 0)
  }
  ctx.clearRect(0, 0, w, h)
  return [w, h]
}
function field(canvas, footer) {
  const ctx = canvas.getContext('2d')
  const chars = '·:•+×*0∆#'
  const noise = Float32Array.from({ length: 32768 }, () => Math.random())
  animate(
    canvas,
    (t) => {
      const [w, h] = fit(canvas, ctx)
      ctx.font = '10px monospace'
      ctx.fillStyle = footer ? '#bbc5ff' : '#dddfff'
      const step = w > 700 ? 12 : 10
      for (let x = 0; x < w; x += step) {
        const u = x / w
        const wave = Math.sin(u * 8 + t * 0.45) + 0.5 * Math.cos(u * 14 - t * 0.32)
        const y0 = h * (footer ? 0.52 + 0.17 * wave : 0.35 + 0.14 * wave)
        const fade = footer ? 1 : 0.13 + 0.87 * Math.pow(Math.abs(u * 2 - 1), 1.3)
        for (let y = 0; y < h; y += step) {
          const r = noise[(Math.floor(x / step) * 139 + Math.floor(y / step)) % noise.length]
          const d = (y - y0) / h
          const power = Math.exp(-d * d * (footer ? 210 : 32)) * 0.66 + 0.34 * Math.exp(-Math.abs(d) * 5)
          const alpha = fade * power * (0.35 + 0.65 * r) * (0.72 + 0.28 * Math.sin(16 * r + t))
          if (alpha < 0.045) continue
          ctx.globalAlpha = alpha * (footer ? 1 : 0.54)
          ctx.fillText(chars[Math.floor((power * 0.6 + 0.39 * r) * chars.length)], x, y)
        }
      }
    },
    14,
  )
}
export function decorate() {
  document.querySelectorAll('.silk').forEach(silk)
  field(document.querySelector('#sky'), false)
  field(document.querySelector('#wave'), true)
}
export function stars(canvas) {
  const ctx = canvas.getContext('2d')
  const dots = Array.from({ length: 800 }, () => [Math.random() * 6.283, Math.random(), Math.random()])
  animate(canvas, (t) => {
    const [w, h] = fit(canvas, ctx)
    ctx.strokeStyle = '#e3e3ff'
    ctx.shadowColor = '#bac4ff'
    ctx.shadowBlur = 5
    for (const [a, d, s] of dots) {
      const z = (d + t * 0.047) % 1,
        r = z * z + 0.04
      const x = Math.cos(a) * w * 0.77,
        y = Math.sin(a) * h * 0.77
      ctx.globalAlpha = Math.min(1, z * 4) * (1 - z ** 8) * (0.15 + 0.85 * s)
      ctx.lineWidth = 0.4 + 1.6 * s * s
      ctx.beginPath()
      ctx.moveTo(w * 0.5 + x * r, h * 0.42 + y * r)
      ctx.lineTo(w * 0.5 + x * (r + 0.032 * r * r * s), h * 0.42 + y * (r + 0.032 * r * r * s))
      ctx.stroke()
    }
  })
}
