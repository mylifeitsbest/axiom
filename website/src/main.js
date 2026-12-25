import '@fontsource-variable/manrope'
import { t, en, features, answers, engines, systems } from './content.js'
import { render, engineLabel, osInfo, icon } from './view.js'
import { decorate, stars } from './art.js'
import { Check, Copy, ShieldCheck, Moon, Sparkles } from 'lucide'
const $ = (s) => document.querySelector(s)
const all = (s) => [...document.querySelectorAll(s)]
const reduce = matchMedia('(prefers-reduced-motion: reduce)')
document.documentElement.lang = en ? 'en' : 'ru'
if (en) document.title = 'Axiom — Dual search browser'
$('#app').innerHTML = render()
decorate()

const phrases = t(
  ['Что ищем сегодня?', 'Куда отправимся?', 'О чём спросим Lumi?'],
  ['What are we looking for?', 'Where to next?', 'Ask Lumi a question?'],
)
let phrase = 0
const typed = $('#typed')
typed.textContent = phrases[0]
function type(back = true) {
  if (reduce.matches) {
    typed.textContent = phrases[0]
    return
  }
  if (document.hidden) {
    setTimeout(() => type(back), 1000)
    return
  }
  const n = typed.textContent.length + (back ? -1 : 1)
  typed.textContent = phrases[phrase].slice(0, n)
  if (n === 0) {
    phrase = (phrase + 1) % phrases.length
    back = false
  } else if (!back && n === phrases[phrase].length) {
    setTimeout(type, 4500)
    return
  }
  setTimeout(() => type(back), back ? 32 : 69)
}
setTimeout(type, 4900)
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
  if (!e.target.closest('#plus,#engine')) popup()
})
document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape') {
    popup()
    menu(false)
  }
})
function popup(button, box) {
  for (const [key, id] of [
    ['#plus', '#samples'],
    ['#engine', '#engines'],
  ]) {
    const open = button === key && $(id).hidden && id === box
    $(id).hidden = !open
    $(key).setAttribute('aria-expanded', open)
  }
}
$('#plus').onclick = () => popup('#plus', '#samples')
$('#engine').onclick = () => popup('#engine', '#engines')
const query = $('#query'),
  ask = $('#ask'),
  submit = $('#submit')
ask.title = t('Справка Lumi по браузеру', 'Lumi browser help')
$('#plus').title = $('#plus').getAttribute('aria-label')
const hint = t('Найти в интернете', 'Search the web')
let engine = 0,
  local = false
function choose(i, help = false) {
  engine = i
  local = help
  query.placeholder = local
    ? t('Задайте вопрос о браузере Axiom', 'Ask about the Axiom browser')
    : hint + ' · ' + engines[i][0]
  ask.setAttribute('aria-pressed', local)
  $('#engine').innerHTML = engineLabel(i)
  submit.setAttribute(
    'aria-label',
    local ? t('Спросить Lumi', 'Ask Lumi') : t('Искать в ', 'Search with ') + engines[i][0],
  )
  all('[data-engine]').forEach((el, k) => el.setAttribute('aria-pressed', !local && k === i))
}
choose(0)
all('[data-engine]').forEach(
  (el, i) =>
    (el.onclick = () => {
      choose(i)
      query.focus()
    }),
)
ask.onclick = () => {
  choose(engine, !local)
  query.focus()
}
query.oninput = () => (submit.disabled = !query.value.trim())
query.onkeydown = (e) => {
  if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
    e.preventDefault()
    query.form.requestSubmit()
  }
}
query.form.onsubmit = (e) => {
  e.preventDefault()
  const q = query.value.trim()
  if (!q) return
  if (local) {
    answer(q)
    query.value = ''
    query.oninput()
  } else window.open(engines[engine][1] + encodeURIComponent(q), '_blank', 'noopener,noreferrer')
}

function demo(i) {
  all('[data-demo]').forEach((node, k) => node.setAttribute('aria-pressed', i === k))
  const article = `<article><small>${t('Наука · Пример страницы', 'Science · Sample page')}</small><h3>${t('Откуда у неба цвет', 'The color of the sky')}</h3>
    <p>${t('Солнечный свет кажется белым, но в нём есть все цвета радуги.', 'Sunlight appears white, but it contains all the colors of the rainbow.')}</p>
    <div class="lines"></div><div class="ad" hidden>${t('Рекламный баннер', 'Ad banner')}</div></article>`
  const desc = [
    [
      Sparkles,
      'Google AI Mode',
      t(
        'Молекулы воздуха сильнее рассеивают короткие световые волны. Поэтому голубой свет приходит к нам со всего неба.',
        'Air molecules scatter shorter wavelengths more strongly, so blue light reaches us from all over the sky.',
      ),
    ],
    [
      ShieldCheck,
      t('Реклама скрыта', 'Ads hidden'),
      t('На странице остался только текст статьи.', 'The article stays in focus.'),
    ],
    [
      Moon,
      t('Вкладка спит', 'Tab asleep'),
      t('Адрес и место чтения сохранены.', 'Your address and reading position are saved.'),
    ],
  ][i]
  $('.preview').innerHTML =
    article +
    '<article class="result">' +
    icon(desc[0], 26) +
    '<h3>' +
    desc[1] +
    '</h3><p>' +
    desc[2] +
    '</p></article>'
  const captions = [
    [t('Показать ответ', 'Show answer'), t('Скрыть ответ', 'Hide answer')],
    [t('Убрать рекламу', 'Block ads'), t('Показать рекламу', 'Allow ads')],
    [t('Усыпить вкладку', 'Put tab to sleep'), t('Разбудить вкладку', 'Wake tab')],
  ][i]
  const toggle = document.createElement('button')
  toggle.className = 'try'
  $('.result').append(toggle)
  let active = true
  function illustrate() {
    const off = [
      [
        t('Обычный поиск', 'Web search'),
        t(
          'Ответ ИИ скрыт. Попробуйте открыть его рядом с результатами.',
          'The AI answer is hidden. Open it next to the results.',
        ),
      ],
      [
        t('Реклама разрешена', 'Ads allowed'),
        t('Баннеры на этом сайте снова отображаются.', 'Banners on this site are visible again.'),
      ],
      [
        t('Вкладка активна', 'Tab awake'),
        t('Можно читать с того же места.', 'Resume right where you left off.'),
      ],
    ][i]
    $('.ad').hidden = i !== 1 || active
    $('.preview article').classList.toggle('asleep', i === 2 && active)
    $('.result h3').textContent = active ? desc[1] : off[0]
    $('.result p').textContent = active ? desc[2] : off[1]
    toggle.textContent = captions[Number(active)]
    toggle.setAttribute('aria-pressed', active)
  }
  toggle.onclick = () => {
    active = !active
    illustrate()
  }
  illustrate()
  $('#caption').textContent = features[i][2]
  $('.split h2').innerHTML = [
    t('Один запрос.<br>Два взгляда.', 'One search.<br>Two perspectives.'),
    t('Больше места<br>для чтения.', 'More room<br>to read.'),
    t('Вкладки спят.<br>Память свободна.', 'Tabs rest.<br>Memory freed.'),
  ][i]
}
demo(0)
all('[data-card],[data-demo]').forEach(
  (btn) => (btn.onclick = () => demo(Number(btn.dataset.card ?? btn.dataset.demo))),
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
  if (!lumi.open) {
    history.pushState(null, '', '#lumi')
    openLumi(true)
  } else mode(true)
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
