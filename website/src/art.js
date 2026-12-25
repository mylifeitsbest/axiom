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
