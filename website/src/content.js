export const en = new URLSearchParams(location.search).get('lang') === 'en'
export const t = (ru, eng) => (en ? eng : ru)
export const repo = 'https://github.com/mylifeitsbest/axiom'
export const release = repo + '/releases/latest'
export const download = release + '/download/'
export const systems = [
  [
    'Windows',
    'Windows 10 / 11 · x64',
    'Axiom-windows-x64.exe',
    t(
      'Откройте скачанный файл и следуйте инструкциям. Для работы нужен WebView2.',
      'Run the downloaded file and follow the instructions. WebView2 is required.',
    ),
  ],
  ['Debian', 'Ubuntu / Debian / Kali · amd64', 'axiom_amd64.deb', 'sudo apt install ./axiom_amd64.deb'],
  [
    'Arch',
    'Arch Linux · x86_64',
    'axiom-x86_64.pkg.tar.zst',
    'sudo pacman -U ./axiom-x86_64.pkg.tar.zst',
  ],
  [
    'Linux',
    t('Другие дистрибутивы · x86_64', 'Other distributions · x86_64'),
    'axiom-linux-x86_64.tar.gz',
    'tar -xzf axiom-linux-x86_64.tar.gz',
  ],
]
export const features = [
  [
    t('Двойной поиск', 'Dual search'),
    t('Ссылки и ответ ИИ рядом в одной вкладке.', 'Web results and an AI answer, side by side.'),
    t(
      'Введите запрос в адресную строку Axiom. Слева откроются сайты, справа появится ответ Google AI Mode. По звёздочке в строке можно отключить двойной поиск.',
      'Type in the address bar. Your results open on the left and Google AI Mode on the right. Click the star in the address bar to turn dual search off.',
    ),
  ],
  [
    t('Блокировка рекламы', 'Ad blocking'),
    t(
      'Читайте страницы без баннеров и всплывающей рекламы.',
      'Read pages without banners and pop-up ads.',
    ),
    t(
      'Axiom блокирует рекламу сразу после установки. Нажмите на щит в адресной строке, чтобы увидеть счётчик или разрешить рекламу на любимом сайте.',
      'Ad blocking is on from the start. Click the shield in the address bar to see what was blocked or allow ads on a favorite site.',
    ),
  ],
  [
    t('Спящие вкладки', 'Sleeping tabs'),
    t('Неактивные вкладки засыпают и освобождают память.', 'Idle tabs go to sleep and free up memory.'),
    t(
      'По умолчанию через пять минут Axiom выгружает неактивные вкладки. Откройте вкладку снова, и браузер вернёт вас к месту чтения. Важную страницу можно оставить активной.',
      'After five minutes Axiom unloads idle tabs by default. Return to a tab to pick up where you left off. You can keep an important page awake.',
    ),
  ],
]
export const answers = [
  [
    /тем[ауые]|тём|темн|светл|theme|dark|light|оформ|цвет|внешн/i,
    t('Как включить тёмную тему?', 'How do I use dark mode?'),
    t(
      'Откройте настройки Axiom (Ctrl + ,) и найдите «Тема». Выберите тёмную тему или чёрный фон OLED. Цвет акцента можно менять отдельно.',
      'Open Axiom settings (Ctrl + ,) and look for Theme. Choose dark or OLED black. The accent color is a separate setting.',
    ),
  ],
  [/реклам|баннер|ads?\b|block|щит/i, t('Как убрать рекламу?', 'How do I block ads?'), features[1][2]],
  [
    /памят|вклад|сон|спят|усып|засып|tab|memory|sleep/i,
    t('Как сэкономить память?', 'How do I save memory?'),
    features[2][2],
  ],
  [
    /перен|заклад|импорт|истори|bookmark|import|history/i,
    t('Как перенести закладки?', 'Can I import bookmarks?'),
    t(
      'На новой вкладке в чистом профиле выберите перенос данных. Укажите прежний браузер и отметьте закладки и историю. Можно также импортировать закладки из HTML.',
      'Choose import on a new tab in a fresh profile. Select your old browser, then bookmarks and history. You can also import an HTML bookmarks file.',
    ),
  ],
  [
    /расшир|extension|addon/i,
    t('Можно установить расширения?', 'Can I install extensions?'),
    t(
      'В Windows откройте «Настройки → Расширения». Перейдите в магазин Chrome или Firefox, выберите расширение и нажмите «Установить в Axiom».',
      'On Windows go to Settings → Extensions. Open the Chrome or Firefox store, pick an extension and choose Install in Axiom.',
    ),
  ],
  [
    /фото|картин|photo|picture|image/i,
    t('Как спросить по фото?', 'How do I ask about a photo?'),
    t(
      'В Axiom нажмите Ctrl + K, вставьте изображение через Ctrl + V, добавьте вопрос и нажмите Enter. Картинку и вопрос получит Google AI Mode.',
      'Press Ctrl + K in Axiom, paste an image with Ctrl + V, add a question and press Enter. Google AI Mode receives the image and question.',
    ),
  ],
  [
    /поиск|двойн|search/i,
    t('Как включить двойной поиск?', 'How does dual search work?'),
    features[0][2],
  ],
  [
    /скач|установ|download|install|стоит|цена|бесплат|free|linux|windows/i,
    t('Сколько стоит Axiom?', 'How much is Axiom?'),
    t(
      'Axiom бесплатный, с открытым исходным кодом. В разделе «Скачать» выберите Windows или свой дистрибутив Linux. Регистрация не нужна.',
      'Axiom is free and open source. Choose Windows or your Linux distribution under Download. No account required.',
    ),
  ],
  [
    /lumi|люми|помощ|ии|ai\b|help|умеешь|привет|hello/i,
    t('Где найти Lumi в Axiom?', 'Where is Lumi in Axiom?'),
    t(
      'Нажмите Ctrl + K. В браузере Lumi пока называется «Помощник». Попросите показать настройку или задайте общий вопрос в Google AI Mode. На этом сайте доступен локальный справочник Axiom.',
      'Press Ctrl + K. In Axiom, Lumi is currently called Assistant. Ask for a setting or send a general question to Google AI Mode. This site offers local Axiom help.',
    ),
  ],
]
export const faq = [
  [t('Установка', 'Getting started'), [7, 3, 4]],
  [t('Поиск и настройки', 'Search and settings'), [8, 5, 1]],
]
export const engines = [
  ['DuckDuckGo', 'https://duckduckgo.com/?q='],
  ['Google', 'https://www.google.com/search?q='],
  [t('Яндекс', 'Yandex'), 'https://yandex.ru/search/?text='],
  ['Google AI Mode', 'https://www.google.com/search?udm=50&q='],
]
