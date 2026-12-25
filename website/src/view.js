import {
  createElement,
  ArrowUp,
  ArrowUpRight,
  ArrowRight,
  ArrowDown,
  Download,
  ChevronDown,
  X,
  Minus,
  Square,
  Shield,
  Palette,
  Clock3,
  MousePointer2,
  LockKeyhole,
  Puzzle,
  Plus,
  Copy,
  LayoutGrid,
  PanelRight,
  ShieldCheck,
  Moon,
  Sparkles,
  Monitor,
  Terminal,
  Languages,
  RotateCw,
  ArrowLeft,
  SlidersHorizontal,
  Star,
  Play,
  CircleHelp,
} from 'lucide'
import { t, repo, release, en, features, answers, faq, systems, download } from './content.js'
export function icon(shape, size = 18) {
  const node = createElement(shape)
  node.setAttribute('width', size)
  node.setAttribute('height', size)
  node.setAttribute('aria-hidden', 'true')
  return node.outerHTML
}
const logo =
  '<svg class="logo" aria-hidden="true" viewBox="0 0 42 39"><path d="M4 35 21 4l17 31" fill="none" stroke="currentColor" stroke-width="6.8" stroke-linecap="round" stroke-linejoin="round"/><circle fill="#a9b5ff" cx="21" cy="29" r="4.6"/></svg>'
const brand = '<a class="brand" href="#home" aria-label="Axiom">' + logo + 'Axiom</a>'
const mascot = '<img src="/lumi.svg" alt="" width="31" height="31">'
const close =
  '<button class="round close" aria-label="' + t('Закрыть', 'Close') + '">' + icon(X, 21) + '</button>'
const get = t('Скачать', 'Download')
const nav = `<a href="#features">${t('Возможности', 'Features')}</a>
  <a href="#lumi" class="lumiLink">${mascot}Lumi</a>
  <a href="#install">${t('Установка', 'Install')}</a>
  <a href="#faq">FAQ</a>
  <a href="${repo}">GitHub ${icon(ArrowUpRight, 14)}</a>`
const osNav = systems.map(([name], i) => '<button data-os="' + i + '">' + name + '</button>').join('')
const examples = answers
  .slice(0, 4)
  .map(([, q], i) => '<button data-question="' + i + '">' + q + '</button>')
  .join('')
const win =
  '<svg viewBox="0 0 20 20" width="17" height="17" fill="currentColor" aria-hidden="true"><path d="M0 2.5 8.3 1.4v8H0zm9.5-1.3L20 0v9.4H9.5zM0 10.6h8.3v8L0 17.5zm9.5 0H20V20L9.5 18.8z"/></svg>'
const linux = navigator.userAgent.includes('Linux') && !navigator.userAgent.includes('Android')
const primary = linux
  ? `<button data-get>${icon(Terminal)}${t('Скачать для Linux', 'Download for Linux')}</button>`
  : `<a href="${download + systems[0][2]}">${win}${t('Скачать для Windows', 'Download for Windows')}</a>`
const names = [t('Новая вкладка', 'New tab'), features[0][0], t('Оформление', 'Appearance')]
const tabs = names
  .map(
    (name, i) =>
      `<button data-screen="${i}">${i ? icon([null, Sparkles, Palette][i], 15) : logo}<span>${name}</span>${icon(X, 12)}</button>`,
  )
  .join('')
const looks = [t('Сирень', 'Lilac'), t('Океан', 'Ocean'), t('Закат', 'Dusk'), t('Графит', 'Graphite')]
const tryIt = t('Попробовать', 'Try it')
const shortcut = (i, label) => `<a href="#browser" data-goto="${i}">${label}${icon(ArrowRight, 16)}</a>`
const stories = [
  [
    PanelRight,
    features[0][0],
    t(
      'Откройте ссылки и ответ Google AI Mode рядом. Сверяйте факты, не переключая вкладки.',
      'See sources and a Google AI Mode answer side by side. Check facts without changing tabs.',
    ),
    shortcut(1, tryIt),
  ],
  [
    ShieldCheck,
    features[1][0],
    t(
      'Встроенный блокировщик убирает баннеры с первой же страницы. На любимых сайтах его можно отключить.',
      'The built-in blocker hides banners from your first visit. You can make exceptions for sites you love.',
    ),
    '<button data-story="1">' + tryIt + icon(ArrowRight, 16) + '</button>',
  ],
  [
    Moon,
    features[2][0],
    t(
      'Через пять минут без активности вкладка освобождает память. Вернитесь к ней и продолжайте читать с того же места.',
      'After five minutes, idle tabs free up memory. Return to a tab and pick up where you left off.',
    ),
    '<button data-story="2">' + tryIt + icon(ArrowRight, 16) + '</button>',
  ],
  [
    Palette,
    names[2],
    t(
      'Выберите цвет акцента, тему и раскладку панелей. Решайте сами, что оставить на новой вкладке.',
      'Choose an accent color, theme and toolbar layout. Decide what to keep on your new tab.',
    ),
    shortcut(2, t('Сменить тему', 'Try a theme')),
  ],
]
export function osInfo(i) {
  const [, subtitle, file, instructions] = systems[i]
  return `<div class="osInfo"><div><h3>${subtitle}</h3>
    <p>${i === 0 ? instructions : t('В папке с загруженным файлом выполните команду.', 'Run the command in your downloads folder.') + (i === 3 ? ' WebKitGTK 4.1 ' + t('должен быть установлен.', 'is required.') : '')}</p></div>
    <a class="pill" href="${download + file}">${icon(Download)}${get} .${i === 2 ? 'pkg.tar.zst' : i === 3 ? 'tar.gz' : file.split('.').pop()}</a></div>
    ${i ? '<div class="code"><code>' + instructions + '</code><button class="copy" aria-label="' + t('Скопировать команду', 'Copy command') + '">' + icon(Copy) + '</button></div>' : ''}`
}
export function render() {
  return `<header><div class="wrap bar">${brand}<nav id="nav">${nav}</nav>
    <div class="actions"><a class="lang" href="?lang=${en ? 'ru' : 'en'}" hreflang="${en ? 'ru' : 'en'}" aria-label="${en ? 'Русский' : 'English'}">${icon(Languages)}${en ? 'EN' : 'RU'}</a>
    <button class="pill" data-get>${icon(Download, 16)}${get}</button>
    <button id="menu" aria-label="${t('Меню', 'Menu')}" aria-controls="nav" aria-expanded="false">${icon(LayoutGrid, 21)}</button></div>
  </div></header>
  <main>
  <section id="home">
    <div class="intro">
      <h1>${t('Браузер <span>Axiom</span>', '<span>Axiom</span> Browser')}</h1>
      <p>${t('Поиск и ответы ИИ в одной вкладке.<br> Блокировка рекламы включена сразу.', 'Web results and AI answers in one tab.<br> Ad blocking is on from the start.')}</p>
      <div class="call"><div class="primary">${primary}<button data-get aria-label="${t('Другие платформы', 'Other platforms')}">${icon(ChevronDown, 19)}</button></div>
        <a class="explore" href="#features">${t('Возможности', 'Explore features')}${icon(ArrowDown, 17)}</a>
      </div>
    </div>
    <div id="browser" role="region" aria-label="${t('Демонстрация Axiom', 'Axiom preview')}">
      <div class="chrome"><div class="tabrow">${tabs}<button class="new" data-goto="0" aria-label="${names[0]}">${icon(Plus, 17)}</button><div class="windowControls" aria-hidden="true">${icon(Minus, 14)}${icon(Square, 11)}${icon(X, 15)}</div></div>
      <div class="toolbar"><div aria-hidden="true">${icon(ArrowLeft)}${icon(ArrowRight)}${icon(RotateCw, 15)}</div>
      <div class="url"><span aria-hidden="true">${icon(LockKeyhole, 14)}</span><span id="location"></span><span aria-hidden="true">${icon(Shield, 15)}${icon(Star, 14)}${icon(Sparkles, 16)}</span></div>
      <div><button data-get aria-label="${get}">${icon(Download, 16)}</button>${icon(Puzzle, 16)}<button data-goto="2" aria-label="${names[2]}">${icon(SlidersHorizontal, 16)}</button></div></div></div>
      <div class="viewport">
        <div class="wall"></div>
        <div class="page start">
          <div class="clock"><time></time><div id="date"></div></div>
          <div class="dock"><a href="#lumi">${icon(Sparkles, 15)}${t('Помощник', 'Assistant')}</a><button data-goto="2">${icon(Palette, 15)}${t('Настроить', 'Customize')}</button></div>
        </div>
        <div class="page research" hidden>
          <div class="reading"><small>${t('Астрономия', 'Astronomy')}</small><h3>${t('Фазы Луны', 'Moon phases')}</h3>
          <div class="phases" aria-hidden="true"><i></i><i></i><i></i><i></i><i></i></div>
          <p>${t('Луна движется вокруг Земли. Каждый вечер мы видим освещённую часть её поверхности под немного другим углом.', 'The Moon orbits Earth. Each evening we see the sunlit part of its surface from a slightly different angle.')}</p></div>
          <div class="ai">${icon(Sparkles, 22)} Google AI Mode<h3>${t('Почему меняется форма Луны?', 'Why does the Moon change shape?')}</h3>
          <p>${t('Солнце освещает половину Луны. С Земли мы видим то узкий серп, то полный диск. Сама Луна всё время остаётся шаром.', 'The Sun lights half of the Moon. From Earth we see anything from a thin crescent to a full disk. The Moon itself remains a sphere.')}</p></div>
        </div>
        <div class="page looks" hidden><div><h3>${t('Цвет и часы', 'Color and clock')}</h3><div class="swatches">${looks.map((n, i) => `<button aria-label="${n}" title="${n}" data-look="${i}"></button>`).join('')}</div>
          <button id="timeToggle" role="switch" aria-checked="true">${icon(Clock3, 16)}${t('Часы', 'Clock')}<i></i></button>
          <button class="done" data-goto="0">${t('Готово', 'Done')}</button></div></div>
      </div>
    </div>
    <div class="tour">${icon(MousePointer2, 15)}${t('Переключайте вкладки в окне выше', 'Switch tabs in the preview above')}</div>
  </section>
  <div class="wrap">
    <section id="features" class="block reveal">
      <h2>${t('Как устроен Axiom', 'Inside Axiom')}</h2>
      <div class="stories">${stories.map(([shape, name, body, action]) => `<article>${icon(shape, 27)}<h3>${name}</h3><p>${body}</p>${action}</article>`).join('')}</div>
    </section>
    <section class="teaser reveal"><div><h2>${t('Помощник Lumi', 'Meet Lumi')}</h2>
      <p>${t('Как перенести закладки? Где поменять тему? Попробуйте демо или откройте помощника в Axiom по Ctrl + K.', 'Want to import bookmarks or change the theme? Try the demo or press Ctrl + K in Axiom to open the assistant.')}</p>
      <a class="pill" href="#lumi">${t('Открыть Lumi', 'Open Lumi')}${icon(ArrowRight)}</a>
    </div><a href="#lumi" aria-label="Lumi"><img src="/lumi.svg" alt=""></a></section>
    <section class="block" id="install">
      <div class="split reveal"><h2>${get} Axiom</h2><a class="sub" href="${release}">${t('Все файлы релиза', 'All release files')}${icon(ArrowUpRight)}</a></div>
      <div class="installer reveal"><div class="tabs">${osNav}</div><div id="instructions"></div></div>
    </section>
    <section class="block" id="faq">
      <div class="split reveal"><h2>${t('Частые вопросы', 'Common questions')}</h2><a class="sub" href="${repo}/issues">${t('Сообщить о проблеме', 'Report an issue')}${icon(ArrowUpRight)}</a></div>
      <div class="faq">${faq.map(([title, ids]) => `<div class="reveal"><p>${title}</p>${ids.map((i) => '<details><summary>' + answers[i][1] + icon(Plus) + '</summary><p>' + answers[i][2] + '</p></details>').join('')}</div>`).join('')}</div>
    </section>
  </div>
  </main>
  <footer><div class="wrap foot">
    <small>© Axiom</small>
    <a href="${repo}">GitHub</a><a href="${repo}/releases">${t('Обновления', 'Releases')}</a><a href="${repo}/issues">${t('Поддержка', 'Support')}</a>
    <a href="${repo}/blob/main/PRIVACY.md">${t('Конфиденциальность', 'Privacy')}</a><a href="/licenses.txt">${t('Лицензии', 'Licenses')}</a>
    <a href="#home" class="round" aria-label="${t('Наверх', 'Back to top')}">${icon(ArrowUp)}</a>
  </div></footer>
  <dialog id="story" aria-labelledby="topic">${close}<h3 id="topic"></h3><div class="paper"><div class="banner">${t('Рекламный баннер', 'Ad banner')}</div><strong>${t('Лунные моря', 'Lunar seas')}</strong><p>${t('Тёмные пятна на Луне когда-то приняли за моря. На самом деле это равнины застывшей лавы.', 'The dark areas on the Moon were once mistaken for seas. They are actually plains of hardened lava.')}</p></div><button id="toggleStory" class="pill"></button></dialog>
  <dialog id="downloads" aria-labelledby="getTitle">${close}<h2 id="getTitle">${get} Axiom</h2>
    <p>Windows & Linux · x64</p>
    ${systems.map(([name, desc, file], i) => `<a href="${download + file}">${icon(i ? Terminal : Monitor, 23)}<span>${desc}<small>${file}</small></span>${icon(Download)}</a>`).join('')}
    <a href="#install">${t('Как установить', 'How to install')}${icon(ArrowDown)}</a>
  </dialog>
  <dialog id="lumi" aria-labelledby="lumiTitle">${close}<canvas id="stars" aria-hidden="true"></canvas>
    <div class="lumiInner"><div class="switch"><button data-mode="0">${mascot}Lumi</button><button data-mode="1">${icon(CircleHelp, 16)}${t('Справка', 'Help')}</button></div>
      <div class="scene">
        <button id="character" aria-label="${t('Вращайте Lumi или нажмите, чтобы сменить цвет', 'Drag to rotate Lumi or tap to change color')}"><img src="/lumi.svg" alt=""><canvas id="model"></canvas></button>
        <h2 id="lumiTitle">${t('Знакомьтесь, Lumi', 'Meet Lumi')}</h2>
        <p>${t('Ваш помощник в Axiom. Нажмите Ctrl + K в браузере, чтобы найти настройку или задать вопрос.', 'Your assistant in Axiom. Press Ctrl + K in the browser to find a setting or ask a question.')}</p>
        <button class="pill" data-mode="1">${icon(Play, 15)}${t('Попробовать демо', 'Try the demo')}</button>
      </div>
      <div class="chat" hidden><button id="reset">${icon(RotateCw, 15)}${t('Новый диалог', 'New chat')}</button><div class="history" role="log"></div>
        <div class="suggestions">${examples}</div>
        <form id="help"><input maxlength="400" required aria-label="Lumi" placeholder="${t('Спросите про Axiom', 'Ask about Axiom')}"><button aria-label="${t('Спросить', 'Ask')}">${icon(ArrowUp)}</button></form>
        <small>${t('Демо по справке Axiom. Ответы подбираются на устройстве.', 'Axiom help demo. Answers are matched on this device.')}</small>
      </div>
    </div>
  </dialog>`
}
