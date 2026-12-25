import * as T from 'three'
import { animate } from './art.js'

export function character(button) {
  const canvas = button.querySelector('canvas')
  const renderer = new T.WebGLRenderer({ canvas, alpha: true, antialias: true })
  renderer.setSize(560, 560, false)
  const scene = new T.Scene()
  const camera = new T.PerspectiveCamera(33, 1, 0.1, 15)
  camera.position.z = 5.1
  const group = new T.Group()
  scene.add(group)
  scene.add(new T.HemisphereLight(0xfffaff, 0x8990e0, 1.52))
  function light(x, y, z, color, intensity) {
    const l = new T.DirectionalLight(color, intensity)
    l.position.set(x, y, z)
    scene.add(l)
  }
  light(-3, 4, 3, 0xfffcfa, 2.4)
  light(3, 1, -2, 0xd4e1ff, 4.2)
  light(-3, -1, -2, 0xadb4ff, 3.8)

  // Five soft lobes taper towards the face and the back.
  const shape = new T.SphereGeometry(1, 160, 100)
  const pos = shape.attributes.position
  for (let i = 0; i < pos.count; i++) {
    const x = pos.getX(i),
      y = pos.getY(i),
      z = pos.getZ(i)
    const v = Math.sin(5 * Math.atan2(y, x))
    const r = 1.05 + (0.225 * v - 0.028 * (2 * v * v - 1)) * (1 - z * z) ** 2
    pos.setXYZ(i, x * r, y * r, z * 0.77)
  }
  shape.computeVertexNormals()
  const material = new T.MeshStandardMaterial({ color: 0xe1e2ff, roughness: 0.88 })
  group.add(new T.Mesh(shape, material))
  const fur = new Float32Array(40000 * 3)
  for (let i = 0; i < fur.length; i += 3) {
    const n = Math.floor(Math.random() * pos.count),
      len = Math.random() * 0.025
    for (let k = 0; k < 3; k++)
      fur[i + k] = pos.array[n * 3 + k] + shape.attributes.normal.array[n * 3 + k] * len
  }
  const geo = new T.BufferGeometry()
  geo.setAttribute('position', new T.BufferAttribute(fur, 3))
  group.add(
    new T.Points(
      geo,
      new T.PointsMaterial({ size: 0.012, color: 0xffffff, transparent: true, opacity: 0.2 }),
    ),
  )
  const eyes = []
  for (const sign of [-1, 1]) {
    const eye = new T.Mesh(
      new T.CapsuleGeometry(0.08, 0.15, 12, 24),
      new T.MeshStandardMaterial({ color: 0x10111a, roughness: 0.32 }),
    )
    eye.position.set(0.248 * sign, 0.005, 0.735)
    eye.rotation.y = 0.19 * sign
    const dot = new T.Mesh(new T.SphereGeometry(0.02), new T.MeshBasicMaterial({ color: 0xffffff }))
    dot.position.set(-0.018, 0.084, 0.08)
    eye.add(dot)
    eyes.push(eye)
    group.add(eye)
  }
  let angle = 0,
    tilt = 0,
    hold = null,
    moved = false,
    style = 0
  const colors = [0xe1e2ff, 0xffcfda, 0xb5efe2, 0xffe1ad]
  button.onpointerdown = (e) => {
    button.setPointerCapture(e.pointerId)
    hold = { x: e.clientX, y: e.clientY, angle, tilt }
    moved = false
  }
  button.onpointermove = (e) => {
    if (!hold) return
    const dx = e.clientX - hold.x,
      dy = e.clientY - hold.y
    moved ||= Math.hypot(dx, dy) > 4
    angle = hold.angle + dx * 0.022
    tilt = T.MathUtils.clamp(hold.tilt + dy * 0.018, -1.2, 1.2)
    draw(performance.now() / 1000)
  }
  button.onlostpointercapture = () => {
    hold = null
  }
  button.onclick = (e) => {
    if (moved && e.detail) return
    material.color.setHex(colors[++style % colors.length])
    draw(performance.now() / 1000)
  }
  function draw(t) {
    if (!hold) {
      angle -= Math.atan2(Math.sin(angle), Math.cos(angle)) * 0.065
      tilt *= 0.94
    }
    group.rotation.set(
      tilt + 0.09 * Math.sin(t),
      angle + 0.23 * Math.sin(t * 0.92),
      -0.15 + 0.07 * Math.cos(t * 1.14),
    )
    group.position.y = 0.07 * Math.sin(t * 1.8)
    for (const eye of eyes) eye.scale.y = 0.99 - 0.91 * Math.exp(-(((t % 4.8) - 2.5) ** 2) / 0.006)
    renderer.render(scene, camera)
  }
  animate(canvas, draw)
  button.querySelector('img').hidden = true
}
