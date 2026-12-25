import '@fontsource-variable/manrope'
import { t, en, features, answers, systems } from './content.js'
import { render, osInfo, icon } from './view.js'
import { stars } from './art.js'
import { Check, Copy } from 'lucide'
const $ = (s) => document.querySelector(s)
const all = (s) => [...document.querySelectorAll(s)]
const reduce = matchMedia('(prefers-reduced-motion: reduce)')
document.documentElement.lang = en ? 'en' : 'ru'
if (en) document.title = 'Axiom — Dual search browser'
$('#app').innerHTML = render()
const clock = new Intl.DateTimeFormat(en ? 'en-GB' : 'ru-RU', { hour: '2-digit', minute: '2-digit' })
const date = new Intl.DateTimeFormat(en ? 'en-GB' : 'ru-RU', {
  weekday: 'long',
  day: 'numeric',
  month: 'long',
})
function tick() {
  const now = new Date()
  $('time').textContent = clock.format(now)
  $('#date').textContent = date.format(now)
  setTimeout(tick, 60050 - (Date.now() % 60000))
}
tick()
const reveal = new IntersectionObserver(
  (entries) => {
    for (const entry of entries)
      if (entry.isIntersecting) {
        entry.target.classList.add('in')
        reveal.unobserve(entry.target)
      }
  },
  { rootMargin: '0px 0px -3% 0px' },
)
all('.reveal').forEach((node) => reveal.observe(node))
const header = $('header')
let last = 0
window.addEventListener(
  'scroll',
  () => {
    const y = scrollY
    header.classList.toggle('scrolled', y > 35)
    if (Math.abs(y - last) > 5 || y < 90) {
      header.classList.toggle('away', y > last && y > 95 && !$('#nav').classList.contains('open'))
      last = y
    }
  },
  { passive: true },
)
function menu(open) {
  $('#nav').classList.toggle('open', open)
  $('#menu').setAttribute('aria-expanded', open)
}
$('#menu').onclick = () => menu(!$('#nav').classList.contains('open'))
document.addEventListener('click', (e) => {
  if (!e.target.closest('#menu')) menu(false)
})
document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape') menu(false)
})
function screenAt(i) {
  all('[data-screen]').forEach((el, k) => el.setAttribute('aria-pressed', i === k))
  all('.page').forEach((el, k) => (el.hidden = i !== k))
  $('#location').textContent = [
    'axiom://newtab',
    t('Почему меняется форма Луны?', 'Why does the Moon change shape?'),
    'axiom://settings',
  ][i]
}
screenAt(0)
all('[data-screen],[data-goto]').forEach(
  (btn) => (btn.onclick = () => screenAt(Number(btn.dataset.screen ?? btn.dataset.goto))),
)
function theme(i) {
  $('#browser').dataset.theme = i
  all('[data-look]').forEach((btn, k) => btn.setAttribute('aria-pressed', i === k))
}
theme(0)
all('[data-look]').forEach((btn, i) => (btn.onclick = () => theme(i)))
$('#timeToggle').onclick = () => {
  const visible = $('.clock').hidden
  $('.clock').hidden = !visible
  $('#timeToggle').setAttribute('aria-checked', visible)
}
const story = $('#story')
story.querySelector('.close').onclick = () => story.close()
all('[data-story]').forEach(
  (btn) =>
    (btn.onclick = () => {
      const i = Number(btn.dataset.story)
      $('#topic').textContent = features[i][0]
      let on = false
      const toggle = $('#toggleStory')
      function show() {
        $('.banner').hidden = i === 2 || on
        $('.paper').classList.toggle('asleep', i === 2 && on)
        toggle.textContent =
          i === 1
            ? on
              ? t('Показать рекламу', 'Show ad')
              : t('Убрать рекламу', 'Block ad')
            : on
              ? t('Разбудить вкладку', 'Wake tab')
              : t('Усыпить вкладку', 'Put tab to sleep')
      }
      toggle.onclick = () => {
        on = !on
        show()
      }
      show()
      story.showModal()
    }),
)
function platform(i) {
  all('[data-os]').forEach((el, k) => el.setAttribute('aria-pressed', i === k))
  $('#instructions').innerHTML = osInfo(i)
  const copy = $('.copy')
  if (copy)
    copy.onclick = async () => {
      try {
        await navigator.clipboard.writeText(systems[i][3])
        copy.innerHTML = icon(Check)
        setTimeout(() => (copy.innerHTML = icon(Copy)), 1500)
      } catch {
        window.getSelection().selectAllChildren($('code'))
      }
    }
}
all('[data-os]').forEach((el, i) => (el.onclick = () => platform(i)))
platform(navigator.userAgent.includes('Linux') && !navigator.userAgent.includes('Android') ? 1 : 0)
const downloads = $('#downloads')
all('[data-get]').forEach((el) => (el.onclick = () => downloads.showModal()))
downloads.onclick = (e) => {
  const bounds = downloads.getBoundingClientRect()
  if (
    e.target.closest('a,button') ||
    e.clientX < bounds.left ||
    e.clientX > bounds.right ||
    e.clientY < bounds.top ||
    e.clientY > bounds.bottom
  )
    downloads.close()
}
const lumi = $('#lumi')
let loaded = false
function mode(chat) {
  $('.scene').hidden = chat
  $('.chat').hidden = !chat
  all('.switch button').forEach((el, i) => el.setAttribute('aria-pressed', Number(chat) === i))
  if (chat) $('#help input').focus()
}
function openLumi(chat = false) {
  if (!lumi.open) lumi.showModal()
  mode(chat)
  if (!loaded) {
    loaded = true
    stars($('#stars'))
    import('./lumi.js')
      .then((m) => m.character($('#character')))
      .catch(() => {
        $('#model').hidden = true
        $('#character').onclick = () => $('#character').classList.toggle('rose')
        $('#character').setAttribute('aria-label', t('Сменить цвет Lumi', 'Change Lumi’s color'))
      })
  }
}
all('[data-mode]').forEach((btn) => (btn.onclick = () => mode(btn.dataset.mode === '1')))
const log = $('.history')
let answerTimer
$('#reset').onclick = () => {
  clearTimeout(answerTimer)
  log.replaceChildren()
  message(t('Привет! Что хотите настроить в Axiom?', 'Hi! What would you like to change in Axiom?'))
  $('#help input').focus()
}
function message(text, human = false) {
  const bubble = document.createElement('p')
  bubble.className = human ? 'human' : 'reply'
  bubble.textContent = text
  if (!human && log.childElementCount) {
    const copy = document.createElement('button')
    copy.className = 'copyReply'
    copy.setAttribute('aria-label', t('Скопировать ответ', 'Copy answer'))
    copy.innerHTML = icon(Copy, 15)
    copy.onclick = async () => {
      try {
        await navigator.clipboard.writeText(text)
        copy.innerHTML = icon(Check, 15)
        setTimeout(() => (copy.innerHTML = icon(Copy, 15)), 1600)
      } catch {
        window.getSelection().selectAllChildren(bubble)
      }
    }
    bubble.append(copy)
  }
  log.append(bubble)
  log.scrollTop = log.scrollHeight
}
message(t('Привет! Что хотите настроить в Axiom?', 'Hi! What would you like to change in Axiom?'))
function answer(question) {
  mode(true)
  message(question, true)
  const match = answers.find(([re]) => re.test(question))
  const response = match
    ? match[2]
    : t(
        'В моей справке пока нет такого ответа. Могу подсказать про тему, вкладки, рекламу, закладки, расширения и поиск. Для других вопросов откройте Google AI Mode в Axiom через Ctrl + K.',
        'Try asking about themes, tabs, ads, bookmarks, extensions or search. For other questions open Google AI Mode with Ctrl + K in Axiom.',
      )
  const typing = document.createElement('span')
  typing.className = 'typing'
  typing.innerHTML = '<img src="/lumi.svg" alt="Lumi" width="32" height="32"> • • •'
  log.append(typing)
  log.scrollTop = log.scrollHeight
  answerTimer = setTimeout(
    () => {
      if (typing.isConnected) {
        typing.remove()
        message(response)
      }
    },
    reduce.matches ? 0 : 450,
  )
}
all('[data-question]').forEach((btn) => (btn.onclick = () => answer(answers[btn.dataset.question][1])))
$('#help').onsubmit = (e) => {
  e.preventDefault()
  const input = $('#help input')
  if (input.value.trim()) answer(input.value.trim())
  input.value = ''
}
lumi.querySelector('.close').onclick = () => lumi.close()
lumi.onclose = () => {
  if (location.hash === '#lumi') history.replaceState(null, '', location.pathname + location.search)
}
function route() {
  if (location.hash === '#lumi') openLumi()
  else if (lumi.open) lumi.close()
}
window.addEventListener('hashchange', route)
route()
