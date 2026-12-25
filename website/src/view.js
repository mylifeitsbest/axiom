import {
  createElement,
  ArrowUp,
  ArrowUpRight,
  ArrowRight,
  ArrowDown,
  Download,
  ChevronDown,
  Check,
  X,
  Search,
  Globe,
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
  Ellipsis,
  Star,
  Play,
  CircleHelp,
} from 'lucide'
import { t, repo, release, en, features, answers, faq, systems, download, engines } from './content.js'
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
const marks = [
  '<path fill="none" stroke="currentColor" stroke-width="8" d="M43 18a22 22 0 1 0 12 19M49 49l16 16"/><path d="M55 0Q57 16 72 18Q57 20 55 36Q52 21 38 18Q52 16 55 0"/>',
  '<path fill-rule="evenodd" d="M36 1Q50 9 65 11V31Q65 57 36 70Q7 57 7 31V11Q21 9 36 1ZM19 34 31 46 53 24 48 19 31 36 24 29Z"/>',
  '<path d="M35 5A32 32 0 1 0 67 40 27 27 0 0 1 35 5"/><path d="M52 2Q54 15 67 17Q54 19 52 32Q50 19 37 17Q50 15 52 2"/>',
]
const close =
  '<button class="round close" aria-label="' + t('Закрыть', 'Close') + '">' + icon(X, 21) + '</button>'
const get = t('Скачать', 'Download')
const nav =
  '<a href="#lumi" class="pill lumiLink">' +
  mascot +
  'Lumi</a><a href="#features">' +
  t('Возможности', 'Features') +
  '</a><a href="#install">' +
  t('Установка', 'Install') +
  '</a><a href="#faq">FAQ</a><a href="' +
  repo +
  '">GitHub ' +
  icon(ArrowUpRight, 14) +
  '</a>'
const osNav = systems.map(([name], i) => '<button data-os="' + i + '">' + name + '</button>').join('')
const examples = answers
  .slice(0, 4)
  .map(([, q], i) => '<button data-question="' + i + '">' + q + '</button>')
  .join('')
const search = t('Поиск', 'Search')
export const engineLabel = (i) =>
  icon(i === 3 ? Sparkles : Globe, 17) + engines[i][0] + icon(ChevronDown, 14)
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
  <section id="home"><canvas id="sky" aria-hidden="true"></canvas>
    <div class="center">
      <h1>${logo}<span id="typed"></span></h1>
      <p class="lead">${t('Axiom — браузер с двойным поиском и встроенным ИИ.', 'Axiom is a browser with dual search and built-in AI.')}</p>
      <form class="composer" role="search">
        <textarea id="query" rows="2" maxlength="1600" aria-label="${t('Поисковый запрос', 'Search query')}" placeholder="${t('Введите запрос или спросите Lumi', 'Search the web or ask Lumi')}"></textarea>
        <div class="tools">
          <button type="button" class="hint" id="plus" aria-expanded="false" aria-label="${t('Примеры вопросов', 'Sample questions')}">${icon(Plus, 21)}</button>
          <div class="popup" id="samples" hidden>${examples}</div>
          <button type="button" id="engine" aria-expanded="false">${engineLabel(0)}</button>
          <div class="popup" id="engines" hidden>${engines.map(([name], i) => '<button data-engine="' + i + '">' + icon(i === 3 ? Sparkles : Globe, 17) + name + icon(Check, 16) + '</button>').join('')}</div>
          <span class="divider"></span><button type="button" id="ask" aria-pressed="false">${mascot}Lumi</button>
          <button type="submit" id="submit" aria-label="${search}" disabled>${icon(ArrowUp, 21)}</button>
        </div>
      </form>
      <div class="tiles">${features
        .map(
          ([title, summary], i) => `
        <a class="tile" href="#features" data-card="${i}"><div class="art"><canvas class="silk" aria-hidden="true"></canvas>
          <svg class="mark" aria-hidden="true" viewBox="0 0 72 72" fill="currentColor" stroke-linecap="round">${marks[i]}</svg>
        </div><h3>${title}${icon(ArrowUpRight, 17)}</h3><p>${summary}</p></a>`,
        )
        .join('')}
      </div>
    </div>
    <a class="below" href="#features" aria-label="${t('Далее', 'Next')}">${icon(ArrowDown, 20)}</a>
  </section>
  <div class="wrap">
    <section class="block" id="features">
      <div class="split reveal"><h2>${t('Один запрос.<br>Два взгляда.', 'One search.<br>Two perspectives.')}</h2><p>${t('Сравните ответ ИИ с источниками, уберите рекламу и оставьте открытыми все нужные вкладки.', 'Compare an AI answer with its sources, hide distractions and keep all your tabs open.')}</p></div>
      <div class="showcase reveal">
        <div class="demo"><div class="tabs">${features.map(([name], i) => '<button data-demo="' + i + '">' + icon([PanelRight, ShieldCheck, Moon][i], 16) + name + '</button>').join('')}</div>
        <div class="address">${icon(ArrowLeft, 15)}${icon(RotateCw, 15)}<span>${icon(Search, 14)}${t('Почему небо голубое?', 'Why is the sky blue?')}</span>${icon(Star, 15)}${icon(Ellipsis, 18)}</div>
        <div class="preview"></div></div>
      </div>
      <p id="caption" aria-live="polite"></p>
    </section>
    <section class="teaser reveal"><div><h2>${t('Привет, я Lumi', 'Hi, I’m Lumi')}</h2>
      <p>${t('Помогу найти нужную настройку в Axiom. Попробуйте спросить меня про вкладки, тему или перенос закладок.', 'I can help you find a setting in Axiom. Ask me about tabs, themes or importing bookmarks.')}</p>
      <a class="pill" href="#lumi">${t('Познакомиться', 'Meet Lumi')}${icon(ArrowRight)}</a>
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
  <canvas id="wave" aria-hidden="true"></canvas>
  <footer><div class="wrap"><div class="foot">
    <div>${brand}<p>${t('Браузер с открытым кодом<br>для Windows и Linux.', 'An open-source browser<br>for Windows and Linux.')}</p></div>
    <div><b>Axiom</b><a href="#features">${t('Возможности', 'Features')}</a><a href="#lumi">Lumi</a><a href="#install">${get}</a></div>
    <div><b>${t('Проект', 'Project')}</b><a href="${repo}">GitHub</a><a href="${repo}/releases">${t('Обновления', 'Releases')}</a><a href="/licenses.txt">${t('Компоненты сайта', 'Site credits')}</a><a href="${repo}/blob/main/LICENSE">${t('Лицензия MIT', 'MIT License')}</a></div>
    <div><b>${t('Помощь', 'Help')}</b><a href="#faq">FAQ</a><a href="${repo}/issues">${t('Поддержка', 'Support')}</a><a href="${repo}/blob/main/PRIVACY.md">${t('Конфиденциальность', 'Privacy')}</a></div>
    <a href="#home" class="round" aria-label="${t('Наверх', 'Back to top')}">${icon(ArrowUp)}</a>
  </div><div class="giant" aria-hidden="true">${logo}Axiom</div></div></footer>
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
