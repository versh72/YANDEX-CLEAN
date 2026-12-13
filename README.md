<p align="center">
  <img src="assets/banner.svg" alt="yandex-clean" width="100%">
</p>

<p align="center">
  <a href="https://github.com/versh72/YANDEX-CLEAN/actions"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/versh72/YANDEX-CLEAN/ci.yml?style=flat-square&label=build"></a>
  <img alt="Rust" src="https://img.shields.io/badge/rust-1.75%2B-orange?style=flat-square&amp;logo=rust">
  <img alt="Platform" src="https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-0078d4?style=flat-square&amp;logo=windows">
  <img alt="Deps" src="https://img.shields.io/badge/dependencies-1-success?style=flat-square">
  <img alt="License" src="https://img.shields.io/badge/license-MIT-blue?style=flat-square">
</p>

<p align="center">
  <b>Обслуживание Яндекс Браузера, а не «ещё один RAM cleaner».</b><br>
  Тот же браузер, тот же профиль, тот же аккаунт — меньше процессов, меньше фона, меньше памяти.<br>
  Ни одно расширение не отключается. Ни одна настройка не теряется.
</p>

---

## Оглавление

| Раздел | О чём |
|---|---|
| [Честность](#честность-что-измерено-а-что-обещано) | что реально снижает память, а что косметика |
| [Движок на Rust](#движок-на-rust--engine) | браузер, написанный в этом репозитории с нуля |
| [Форк](#форк--yc-fork) | папка с браузером на Rust и твоими данными |
| [Код браузера](#код-браузера--yc-code) | `browser.dll` на 310 MB: читать, считать, править |
| [Быстрый старт](#быстрый-старт) | три команды от нуля до результата |
| [Что даёт эффект](#что-даёт-эффект-по-убыванию) | рычаги, отсортированные по замеру |
| [Команды](#команды) | полный справочник с примерами |
| [Health Score](#browser-health-score) | одна цифра и что за ней |
| [Почему не рерайт](#почему-не-переписать-браузер-на-rust) | доказательства с диска, а не мнение |
| [Установка](#установка) | сборка, первый запуск, автозапуск |
| [Как сделано](#как-это-сделано) | Win32-вызовы, ноль лишних крейтов |
| [Тесты](#тесты-и-ci) | что проверяется и чем |

---

## Честность: что измерено, а что обещано

Главный раздел, и он первый не для красоты. **Триммер рабочих наборов не уменьшает потребление памяти браузером.**

| Метрика | До `yc trim` | Сразу после | Через 3 секунды |
|---|---:|---:|---:|
| Resident (working set) | 2.38 GB | 9 MB | 114 MB |
| **Private commit** | **2.93 GB** | **2.93 GB** | **2.93 GB** |

Commit не сдвинулся ни на мегабайт — так и должно быть. `EmptyWorkingSet` выталкивает страницы в standby list и pagefile, но не освобождает выделенную память. Windows вернёт их в RAM при первом клике по вкладке. Это определение операции, а не баг.

Здесь нет обещания «−2.7 GB навсегда». Вместо него — три уровня вмешательства, и у каждого свой честный размер:

| Уровень | Что меняет | Размер эффекта | Обратимость |
|---|---|---|---|
| **Флаги + хост** | сколько процессов вообще существует | commit: −210 MB … −254 MB, процессов: −8 … −9 | перезапуск без флагов |
| **Приоритет памяти** | физическая RAM у спящих рендереров | resident: −4.43 GB, держится | `yc relief --restore` |
| **Сжатие рабочего набора** | ничего, кроме счётчика | resident на минуту, commit — ноль | само возвращается |

Цифры сняты на одной машине (31.08 GB RAM, Яндекс Браузер 26.11) в разное время. Профиль живой и меняется, поэтому каждая таблица ниже помечена тем, в каком состоянии он был.

---

## Движок на Rust — `engine/`

Фраза «Яндекс Браузер переписали на Rust, и он больше не жрёт память» обычно означает одно из двух: обёртку над WebView2, где Chromium просто переехал в соседний процесс, или демо на чужом движке. Здесь третье: **движок написан в этом репозитории, с пустого файла**, и его можно запустить одной командой.

```powershell
cargo run --release -p yc-engine --bin yc-browser
```

Окно — с вкладками и адресной строкой, как в настоящем браузере: `Ctrl+L` фокус в адрес, Enter — переход, `Ctrl+T` новая вкладка, `Ctrl+W` закрыть, `Ctrl+Tab` переключить, Esc выйти из строки. Скролл колесом, `Page Up` / `Home` / `End`.

![Оболочка движка](assets/engine-shell.png)

Строка адреса понимает три вещи: `ya.ru` превращается в `https://ya.ru`, существующий путь остаётся путём, а текст с пробелом уходит в поиск. Вот живой HTTPS-поиск, отрисованный этим движком — не скриншот сайта, а его HTML после нашего TLS и нашей вёрстки:

![Поиск в движке](assets/engine-search.png)

Проверить самому, без окна:

```powershell
cargo run --release -p yc-engine --bin yc-browser -- --screenshot page.png --width 420 http://neverssl.com
```

`--screenshot` считает страницу в памяти и пишет PNG собственным энкодером; окно для этого не нужно. `--dump` печатает дерево блоков с координатами — видно, что вёрстка настоящая, а не картинка.

### Что уже работает

| Слой | Файл | Состояние |
|---|---|---|
| HTML: токенизация, дерево, implied-теги, сущности | `engine/src/html.rs` | работает, 7 тестов |
| CSS: селекторы, специфичность, каскад, `@media`, inline | `engine/src/css.rs` | работает, 6 тестов |
| Стили: UA-дефолты, наследование, `em` / `%` / `auto` | `engine/src/style.rs` | работает |
| Вёрстка: блоки, инлайн-поток, перенос строк, margin collapse | `engine/src/layout.rs` | работает |
| Растр: заливки, рамки, текст через GDI, скролл, PNG | `engine/src/paint.rs`, `png.rs` | работает |
| Сеть: `file://`, `http://`, `https://`, редиректы, chunked | `engine/src/net.rs` | работает |
| TLS 1.3: X25519, AES-128-GCM, цепочка сертификатов, CertificateVerify | `engine/src/tls.rs` | работает |
| Крипто: SHA-256/384/512, HMAC, HKDF, X25519, RSA-PSS, ECDSA P-256 / P-384 | `engine/src/crypto.rs`, `rsa.rs`, `ecdsa.rs` | работает |
| Оболочка: вкладки, адресная строка, `Ctrl+L` / `T` / `W` / `Tab` | `engine/src/main.rs` | работает |
| JavaScript, DOM-события, картинки, таблицы, формы | — | **не сделано** |

Ограничение названо прямо, потому что это не «скоро», а честный край: без JavaScript страница рисуется и скроллится, но не реагирует на клики и не догружает то, что сайт собирает скриптом. Всё остальное в конвейере настоящее — включая `https://`, который здесь не «обёртка над системным TLS», а свой.

### HTTPS без OpenSSL

`https://` поднимается руками в `engine/src/tls.rs`: hello, key share на X25519, HKDF, `TLS_AES_128_GCM_SHA256`, проверка цепочки, `CertificateVerify`, `Finished`. Подписи проверяются тремя путями — RSA PKCS#1, RSA-PSS и ECDSA на P-256 и P-384. Ни OpenSSL, ни `schannel`, ни `ring`, ни `rustls`: в манифесте движка один крейт, `windows-sys`, и он нужен только ради GDI.

Проверка не на словах — `cargo run --release -p yc-engine --example tls_probe -- dzen.ru`:

```
dzen.ru
  ok  подписей в цепочке проверено: 2 из 2
  ok  имя dzen.ru найдено в сертификате
  ok  подпись CertificateVerify верна (ECDSA-P256)
  ok  Finished сервера сходится с транскриптом
```

`ru.wikipedia.org` — 3 из 3 подписей, `www.google.com` — 2 из 2, `ya.ru` — RSA-PSS. Тот же движок открывает эти адреса в окне и в `--screenshot`; ни одна из этих страниц не рисуется через WebView2.

Сказать честно про край: якоря доверия в репозитории нет. Цепочка проверяется на непрерывность подписей внутри того, что прислал сервер, а не на совпадение корня с локальным хранилищем. Это следующий слой, и он назван здесь, а не спрятан.

### Сколько это стоит по памяти

| | Процессов | Working set | Private |
|---|---:|---:|---:|
| `yc-browser` с открытой страницей | 1 | **10.1 MB** | **1.5 MB** |
| Яндекс Браузер в этот момент (живая сессия) | 41 | 7 696 MB | 7 743 MB |

Цифры сняты одновременно на одной машине. Сравнение честное только вместе с оговоркой: справа — живой браузер с вкладками, расширениями и аккаунтом, слева — движок, который рисует одну страницу и пока не умеет JavaScript. Это не «мы победили», это «вот что весит сам рендер без 40 расширений».

### Зависимости

Один крейт: `windows-sys`. Ни Blink, ни V8, ни Skia, ни Electron, ни tokio. Шрифт и растр — GDI из Windows, PNG пишется вручную (zlib stored-блоками), HTTP — на `std::net::TcpStream`.

Лицензия — MIT: **коммерческое использование бесплатно**, форк и перепродажа разрешены, копирайт сохраняется.

---

## Форк — `yc fork`

Не обёртка и не отдельный скриншот: команда собирает **переносимую папку, в которой браузер написан на Rust и открывает твои настоящие данные**.

```powershell
yc fork --out YandexFork
```

```
YandexFork\
  YandexFork.exe    движок из этого репозитория, 259 KB
  home.html         стартовая страница, собрана из живого профиля
  start.cmd         двойной клик
  README.txt        что это и откуда цифры
```

Домашняя страница — не заглушка. В неё попадает то, что реально лежит в профиле:

| | |
|---|---:|
| закладок | 1 |
| записей истории | 94 801 |
| расширений | 9 |

![Стартовая страница форка](assets/fork-home.png)

Список установленных расширений с версиями — тоже оттуда: Authenticator 8.0.1, EditThisCookie 3.1.1, Kaspersky Protection 2.16.2.4, MarketApp P2P 1.9.1, OpenCode Browse 0.4.0, Permanent Inspect Element 0.1.2, T-Сashback 1.0.0.2, Tampermonkey 5.5.1, Яндекс Выгода 1.18.2.

Окно запущено и проверено: **10.9 MB** рабочего набора, один процесс, Chromium внутри нет ни байта.

### Почему папка, а не замена установленного браузера

Профиль читается только на чтение — ни один байт не пишется ни в `browser.dll`, ни в `User Data`. Форк — отдельный бинарник в отдельном каталоге: его можно заархивировать, перенести на другой диск, отдать кому угодно, и рабочий Яндекс Браузер об этом не узнает. Пароли, куки и сессии остаются там, где были.

---

## Код браузера — `yc code`

Свой движок — половина ответа. Вторая половина: посмотреть, из чего собран чужой, и не на словах. `browser.dll` у установленного Яндекс Браузера весит **310 MB**, из них **264 MB** — код. `yc code` открывает этот файл напрямую, без запуска браузера, без отладчика и без выгрузки в текст.

```powershell
yc code info        # версия движка, секции, image base, экспорты
yc code modules     # какие подсистемы реально вкомпилированы
yc code strings Chrome/     # grep по 310 MB
```

Как это выглядит на реальной установке:

```
Binary
  path         C:\Program Files\Yandex\YandexBrowser\Application\26.11.2.1267\browser.dll
  size         310 MB
  code         264 MB
  arch         x86-64 (0x8664)
  image base   0x180000000
  engine       Chrome/154.0.8037.1267
  exports      5

Compiled in (translation units found in the image)
  blink/renderer         732 sources
  components             414 sources
  network                 65 sources
  v8                      51 sources
  content/browser         42 sources
  media                   34 sources
  base                    31 sources
  content/renderer        30 sources
  gpu/angle               17 sources
  skia                    13 sources
```

Это не метки в заголовке файла: пути вида `..\..\third_party\blink\renderer\core\dom\document.cc` лежат внутри образа, и счёт идёт по ним. По этим строкам видно, что внутри ровно один движок — Chromium 154 — и что Yandex-слой сидит сверху, а не вместо.

### Правка

```powershell
yc code patch "Yandex Browser" "RustBrowser XL"          # dry run, ничего не пишет
yc code patch "Yandex Browser" "RustBrowser XL" --apply  # пишет, рядом browser.dll.bak
```

Dry run печатает каждое вхождение с контекстом вокруг — видно, во что именно ты целишься:

```
   283805060  ...New Yandex Browser context menu.The new lo...
   283923887  ...Request making Yandex Browser the system default. The...
   289912352  ...ce-bfa2-f40593726034....Yandex Browser..freeform........Speech...
```

Замена обязана совпадать по длине. Строка короче, добитая нулями, обрезала бы следующую за ней — это тихая порча файла вместо правки, и такой режим здесь не предусмотрен.

Проверено на копии: 8 вхождений `yandex-clean` переписаны в `yandex-cl3an`, `strings` подтвердил замену, рядом лёг `patched.exe.bak`.

### Что это даёт и чего не даёт

Даёт: точную версию движка, карту подсистем, поиск любой строки в бинаре и контролируемую запись байт с бэкапом.

Не даёт: пересборки Chromium. Замена строки — это не смена движка: код на 264 MB остаётся прежним, и подпись файла после правки перестаёт сходиться. Для ролика это честный кадр «вот их код, вот мы в нём»; для ежедневного браузера — не трогай установленный `browser.dll`, работай на копии.

---

## Быстрый старт

```powershell
yc doctor                              # нашёл установку, версию, профиль
yc health                              # оценка 0-100 и что именно тянет вниз
yc host --dry-run --lean               # показать строку запуска, ничего не запуская
```

Дальше — постоянный эффект:

```powershell
yc trial                               # сколько дают флаги именно у тебя (нужен закрытый браузер)
yc host --lean                         # запускать браузер через хост
yc prune                               # что можно безопасно удалить с диска
```

Профиль, пароли, расширения, вкладки, аккаунт — **не трогаются ни одной командой**. Подробности в разделе [Почему не рерайт](#почему-не-переписать-браузер-на-rust): это не обещание, а следствие того, как устроены файлы на диске.

---

## Что даёт эффект, по убыванию

| Действие | На что влияет | Замер на этой машине |
|---|---|---|
| Закрыть нечитаемые вкладки | процессов, commit | самый большой рычаг: каждый renderer — 120–350 MB commit |
| `yc host --lean` | процессов, фон, commit | −210 MB commit, −9 процессов, минус шесть фоновых механизмов |
| `yc relief` | физическая RAM | **−4.43 GB resident**, держится до первого обращения к вкладке |
| `yc prune --apply --level full` | диск | 4.29 GB освободилось сразу |
| `yc stale --apply` | диск | старые копии расширений; здесь 0, у профиля с 20 расширениями — сотни MB |
| `yc tune` | commit | Memory Saver: браузер сам выгружает простаивающие вкладки |
| `yc flags --preset diet` | commit | ещё −44 MB к `compact`, но теряется мгновенный «назад» |
| `yc trim` | resident | физическая RAM на минуту, commit не трогает |

**Почему флаги работают, а триммер нет.** `--process-per-site` и `--renderer-process-limit` меняют *сколько renderer'ов существует*. Один renderer — это 100–300 MB commit: пул предвыделенных арен, код, V8 heap. Девять renderer'ов, которых нет, — это commit, который никогда не выделялся. `EmptyWorkingSet` так не умеет и не притворяется.

---

## Команды

```
DIAGNOSE
  health [--json]        Browser Health Score 0-100 и что чинить
  report [--json]        по-процессный resident и commit
  audit                  размеры каталогов профиля и расширений
  doctor                 версия, профиль, служба апдейтера, RAM

FIX
  host                   браузер как подчинённый процесс: тот же профиль, наш тик
  relief                 понизить приоритет памяти спящим рендерерам и сжать их
  prune                  кэши на диске (отказывается работать при открытом браузере)
  stale                  старые копии расширений, дампы, ротированные .pma
  tune                   Preferences: Memory Saver, prediction, spellcheck
  flags                  пресеты флагов запуска
  shortcut               .lnk с этими флагами — чтобы пережить перезагрузку
  schedule               автозапуск триммера в Планировщике, без прав админа
  trial                  три запуска на временных профилях и честная таблица
  trim                   рабочие наборы под давлением

WATCH
  watch                  живой монитор, Ctrl+C
  bench                  до/после, включая то, что вернулось
  gui                    окно с оценкой, памятью и кнопками
```

### `yc host` — браузер как подчинённый процесс

Главная команда. Запускает **тот же** `browser.exe` на **том же** `User Data`, но с явным профилем, пресетом флагов и надзирателем, который держит политику памяти, пока браузер жив.

```powershell
$ yc host --dry-run --lean

Host — what would start
────────────────────────────
  start:     "C:\Program Files\Yandex\YandexBrowser\Application\browser.exe"
             --disk-cache-size=268435456 --media-cache-size=67108864
             --process-per-site --renderer-process-limit=4
             --user-data-dir="C:\Users\you\AppData\Local\Yandex\YandexBrowser\User Data"
             --disable-component-update --disable-background-networking
             --disable-breakpad --disable-domain-reliability
             --disable-features=OptimizationHints,MediaRouter --no-service-autorun
  policy:    every 120 s — demote renderers measured idle, trim them, restore on demand
  lean:      background machinery off (list below), extensions and sync untouched

  Dry run: nothing was started.
```

```powershell
$ yc host --lean

Host
────────────────────────────────────────
  engine      C:\Program Files\Yandex\YandexBrowser\Application\browser.exe
  profile     C:\Users\you\AppData\Local\Yandex\YandexBrowser\User Data  (same directory, nothing migrated)
  preset      compact
  policy      every 120 s
  lean        on

  14:02:11   32 idle of 33 — 32 demoted — resident 4.78 GB → 355 MB  (-4.43 GB)
  14:04:11   29 idle of 31 — 28 demoted — resident 1.02 GB → 402 MB  (-634 MB)

  Browser exited. 2 policy ticks applied.
```

| | ярлык `yc shortcut` | `yc host` |
|---|---|---|
| флаги применяются | один раз, на старте | на старте, и это единственный путь запуска |
| политика памяти | нет | тик каждые 120 с, пока браузер жив |
| `--lean` | нет | да, шесть фоновых механизмов |
| профиль | ваш | **тот же**, явный `--user-data-dir` |
| терминал закрыли | ничего | ничего: браузер не дочерний у консоли |

`--lean` выключает фоновую машинерию: компонентный апдейтер, background networking, breakpad, domain reliability, optimisation hints, service autorun. **Расширения, синхронизация и пароли не трогаются ни одной из этих строк** — тест проверяет, что в плане запуска не может появиться `--disable-extensions` или `--disable-sync`.

Один нюанс без замазывания: если браузер уже открыт обычным ярлыком, `yc host` его не подменит. Второй запуск на живом профиле форвардит аргументы владельцу и выходит — документированное поведение Chromium. Хост это распознаёт, не убивает чужое дерево процессов и наблюдает за ним. Флаги и `--lean` действуют только с холодного старта через `yc host`.

### `yc relief` — забрать память у спящих рендереров

`trim` сжимает всё дерево, и через секунду Windows отдаёт страницы обратно: у процессов нормальный приоритет памяти. `relief` делает наоборот — сначала **понижает приоритет памяти** тем процессам, что измерены как спящие, и только потом сжимает их. Понижённый приоритет это свойство процесса, а не разовый пинг, поэтому страницы не возвращаются, пока вкладка снова не понадобится.

```powershell
$ yc relief --dry-run

Relief — browser.exe, idle window 800 ms
────────────────────────────────────────
  processes   32 seen — 23 idle, 9 using CPU (left alone)
  priority    would demote 23 to very low

  idle pages  1.37 GB resident held by processes nobody is using
  Dry run: nothing was changed. Drop --dry-run to apply.
```

```powershell
$ yc relief

Relief — browser.exe, idle window 800 ms
────────────────────────────────────────
  processes   33 seen — 32 idle, 1 using CPU (left alone)
  priority    32 demoted to very low, reversible with --restore

  commit      3.47 GB → 3.46 GB   -12 MB
  resident    4.78 GB → 355 MB    -4.43 GB
```

Вызывается ровно две вещи: `SetProcessInformation(ProcessMemoryPriority, MEMORY_PRIORITY_VERY_LOW)` для каждого спящего pid и `EmptyWorkingSet` сразу после. Ни одна вкладка не закрывается, ни одно расширение не отключается, ни один флаг не меняется — это параметр планировщика страниц, а не функция браузера.

Откат — одна команда, потому что решение без пути назад это баг:

```powershell
yc relief --restore
```

Dry run намеренно **не измеряет «после»**: браузер аллоцирует и освобождает страницы сам между двумя замерами, и второй сэмпл показал бы дельту, которой утилита не производила. Вместо этого он печатает `idle pages` — сколько памяти держат процессы, которые никто не использует. `dev/smoke.ps1` падает, если это правило нарушится.

#### `yc relief --flush` — давление внутрь рендерера

```powershell
yc relief --flush
```

Отправляет `Memory.simulatePressureNotification` с уровнем `critical` в каждый page-target. Blink и V8 получают тот же сигнал, который браузер посылает себе, когда на машине кончается RAM: сбрасываются скомпилированные регулярки, кеши раскладки, мёртвые объекты. Цена честная — первая отрисовка после этого чуть медленнее.

Нужен открытый DevTools-эндпоинт, а Chromium с M136 не включает его на профиле по умолчанию. Поэтому он добавляется нашим же путём запуска:

```powershell
yc host --lean --debug          # или: yc shortcut --desktop --preset compact --debug
```

`--debug` дописывает `--remote-debugging-port=9222 --remote-debugging-address=127.0.0.1 --user-data-dir="..."`. Порт фиксированный, адрес — loopback, третье обязательно: с M136 Chromium отказывается включать отладку на неявном профиле. Плата названа один раз: пока браузер запущен с этим ключом, **любой локальный процесс, который может открыть сокет на loopback, может управлять браузером через тот же протокол**. Это локальный отладочный сокет, не сетевой.

Клиент свой: `src/cdp.rs`, около 300 строк, без зависимостей — `TcpStream`, руками собранный HTTP/1.1 для `/json/list`, руками собранный RFC 6455 для кадров. Одно соединение — одна команда, без мультиплексирования и без состояния, которое можно оставить недописанным.

### `yc port` — что вообще пережило бы смену движка

Каждый спор о «переписать на Rust» упирается в один вопрос: что из профиля удастся перенести, а что нет. Вместо абзаца на эту тему — команда, которая отвечает файлами.

```powershell
$ yc port

Port — what a different engine can inherit
──────────────────────────────────────────
  profile     Default
  bookmarks   1 links in 1 folders
  history     93 641 distinct URLs recovered from 73 MB
  extensions  9
              bhghoamapcdpbohphigoooaddinpkbai   8.0.1        Authenticator
              ojfebgpkimhlhcblbalbfjblapadhbol   3.1.1        EditThisCookie (V3)
              ahkjpbeeocnddjkakilopmfdlnjdpcdm   2.16.2.4     Kaspersky Protection
              dhdgffkkebhmkfjojejmpbldmpobfkfo   5.5.1        Tampermonkey
              lbeelcghphenhmdpokjbhknebikhemhn   1.18.2       Яндекс Выгода
              …

  Not recoverable from this profile, by design of the store:
    passwords   Login Data is absent — they live in the Yandex account
    cookies     encrypted with an app-bound key, unreadable without the engine
    sessions    tabs, IndexedDB and Local Storage are engine-private formats
```

Три источника, три разных способа их прочитать:

- **`Bookmarks`** — JSON, поэтому это настоящий разбор дерева: папки, вложенность, `\uXXXX` в названиях. Не поиск подстроки.
- **`History`** — SQLite, но URL лежат в нём текстом. Сканер ищет `http://` / `https://`, проверяет грамматику URL, склеенные записи разрывает и считает повторы. 73 MB читаются за доли секунды, запись в базу не производится — файл открывается только на чтение.
- **`Extensions`** — `id/версия/manifest.json`. Имя берётся из манифеста, а если там `__MSG_appName__` — из `_locales/<locale>/messages.json`, иначе в списке было бы девять хешей.

`--export` пишет три файла:

```powershell
yc port --export --out port

  Written:
    port\bookmarks.html
    port\history.tsv
    port\extensions.tsv

  bookmarks.html imports into any browser: Chrome, Firefox, Servo shell.
  history.tsv and extensions.tsv are for your records, not for import.
```

`bookmarks.html` — формат Netscape, его импортирует кто угодно: Chrome, Firefox, оболочка Servo, Safari. `history.tsv` и `extensions.tsv` — для тебя, а не для импорта: историю в другом движке всё равно не восстановить со временем посещений.

Команда ничего не пишет в профиль. Это и есть ответ на вопрос «а если правда переписать»: вот всё, что переживёт смену движка, — и вот чего в списке нет.

### Пресеты запуска: `yc flags` и `yc shortcut`

Флаги применяются только на **холодном старте** и только к тому ярлыку, с которого запущен браузер. `yc shortcut` пишет настоящий `.lnk` через `IShellLinkW` — его можно положить на рабочий стол или заменить им существующий ярлык.

```powershell
$ yc shortcut --desktop --preset compact

wrote C:\Users\you\Desktop\Yandex Browser (compact).lnk

  Target:    C:\Program Files\Yandex\YandexBrowser\Application\browser.exe
  Arguments: --disk-cache-size=268435456 --media-cache-size=67108864
             --no-first-run --no-default-browser-check --process-per-site
             --renderer-process-limit=4
```

| Пресет | Добавляет | Чем платит |
|---|---|---|
| `minimal` | потолки кэша на диске и медиа | ничем |
| `balanced` | `--process-per-site`: вкладки одного сайта живут в одном renderer | падает изоляция между вкладками одного сайта |
| `compact` | потолок одновременных renderer'ов: `--renderer-process-limit=4` | ничем |
| `lean` | потолок кучи V8 — 512 MB на renderer | ничем |
| `diet` | 256 MB кучи, без back/forward cache, без prerender | **мгновенный «назад» пропадает** |

`compact` **не выключил ни одной функции** и снял 210 MB commit и 9 процессов. `diet` снял ещё 44 MB сверху — и это вся цена самой агрессивной ступени.

Проверить, что флаги дошли до процесса: `yandex://version`, строка `Command Line` внизу.

### `yc trial` — замер вместо обещания

```powershell
yc trial --preset diet --settle-ms 20000
```

Три холодных старта, каждый на своём временном профиле в `%TEMP%`, одни и те же 12 вкладок, одно и то же окно ожидания. Меряется private commit всего дерева процессов. Ваш профиль и ваш браузер не трогаются: teardown закрывает окна **только тех pid, которые сам породил**.

```
                            PROCESSES     RESIDENT       COMMIT      START
  stock                            24      2.82 GB      1.81 GB         8 ms
  compact                          15      2.09 GB      1.61 GB        10 ms
  diet                             16      2.10 GB      1.56 GB        10 ms

  compact vs stock: commit -210 MB (-11%), resident -755 MB, processes -9
  diet    vs stock: commit -254 MB (-14%), resident -743 MB, processes -8
```

С 0.4.0 в таблице есть колонка `PEAK` — commit, сэмплированный 12 раз за окно прогрева. `COMMIT` показывает, что осталось после него; разница между ними и есть ответ на «сколько браузер отдал сам, пока страницы догружались». Таблица выше снята до появления колонки: чтобы обновить её, нужен закрытый браузер.

Чего `trial` не делает: не запускается, если браузер уже открыт (`--force` снимает проверку), не пишет в ваш профиль, не оставляет мусор — каталоги `%TEMP%\yc-trial-*` удаляются после каждого плеча.

### `yc prune` — 4.29 GB, безопасно

```powershell
$ yc prune --level full
Prune plan — level: full
────────────────────────────
    2.94 GB  Default/Service Worker/CacheStorage
     615 MB  Default/Code Cache
     460 MB  Default/Cache
     197 MB  component_crx_cache
      74 MB  Default/Service Worker/ScriptCache
     ...
  Total: 4.29 GB across 11 directories.
  Dry run. Re-run with --apply to delete, or --apply --backup to move to %TEMP%.
```

- По умолчанию — **dry run**. Ничего не удаляется без `--apply`.
- Отказывается работать при запущенном `browser.exe`: Chromium держит эти файлы открытыми, удаление было бы частичным.
- `--level cache` трогает только то, что перекачается само. `--level full` добавляет Service Worker caches — часть сайтов потеряет offline-режим.
- `--backup` перемещает в `%TEMP%` вместо удаления.
- `--all-profiles` считает все профили в `User Data` сразу; корневые кэши при этом не удваиваются.
- `--user-data` на копию профиля снимает guard — так и тестируется `dev/smoke.ps1`.

### `yc stale` — то, что кэшем не является

`prune` удаляет каталоги, которые браузер пересоберёт. Есть вторая категория, которую он трогать не имеет права: старые копии расширений (Chromium ставит новую версию рядом со старой и старую не удаляет), папки давно удалённых расширений, дампы Crashpad, ротированные `.pma`.

```powershell
$ yc stale                      # порог 30 дней, dry run
Nothing aged out.

$ yc stale --min-age-days 0     # снять порог и посмотреть всё
     4 MB  spool  BrowserMetrics — rotated .pma

$ yc stale --apply --min-age-days 14
```

Проверка ссылочная, а не по имени файла:

- копия версии считается мёртвой, только если её строки **нет нигде** в `Preferences` этого профиля;
- самая новая версия расширения не предлагается никогда;
- если `Preferences` не читается, сканирование расширений **не запускается** — «все расширения выглядят неиспользуемыми» это и есть способ убить браузер клинером;
- возрастной порог — второй предохранитель, чтобы не поймать обновление в момент копирования.

На этом профиле — `Nothing aged out`: девять расширений, по одной версии у каждого. На фикстуре `dev/smoke.ps1` находит четыре находки, применяет и проверяет, что `1.0.1` остался на месте.

### `yc tune` — то, что внутри профиля

Memory Saver у Chromium есть, в настройках Яндекса он спрятан. `tune` включает его прямо в `Preferences`:

```powershell
$ yc tune --dry-run
Preferences tune — profile Default, mode balanced
─────────────────────────────────────────────────
  set    performance_tuning.high_efficiency_mode.state  Memory Saver: discard idle tabs
         new: "enabled"
  set    browser.enable_spellchecking                   No spellcheck model loaded
         was: true
         new: false
  set    net.network_prediction_options                 Network prediction off
         new: 2
```

Как это сделано безопасно:

- Патчится **только конечный ключ**; соседние ключи в том же объекте остаются. Проверено: `browser` содержит 13 полей, после записи — те же 13 плюс одно.
- Файл переписывается целиком один раз, после чего `ConvertFrom-Json` на нём валиден.
- Перед записью делается копия `Preferences.yc-backup`, откат — `yc tune --revert`.
- При открытом браузере команда отказывается работать: Chromium перезапишет файл при выходе.
- Если парсер не уверен в документе — ничего не пишется.

### `yc trim --idle` — не трогать то, что работает

```powershell
yc trim --once --idle --cpu 2 --window-ms 800
```

Working set — плохой сигнал: вкладка с видео имеет огромный рабочий набор и при этом активно используется. `--idle` снимает CPU-время каждого процесса дважды с окном 800 мс и сжимает только те, что потребили меньше 2% ядра. Работающие вкладки пропускаются.

### `yc schedule` — автозапуск без прав администратора

Триммер нужен тогда, когда браузер открыт, значит он должен быть запущен уже при входе.

```powershell
$ yc schedule            # печатает точную команду, ничего не создаёт
$ yc schedule --apply    # задача на вход в систему, /RL LIMITED
$ yc schedule --remove
```

`/RL LIMITED` принципиален: задача без него просит UAC на каждом входе и молча пропускается, когда нажать некому. Тримминг рабочего набора прав не требует вообще. Действие задачи — этот же бинарь: `yc trim --idle --quiet --interval 300`. Фоновый job не имеет права запускать браузер.

### `yc watch` и `yc bench`

```
yc watch — browser.exe — tick 42
────────────────────────────────────────────────────
SYSTEM   ███████████░░░░░░░░░░░░░  46%   16.76 GB free of 31.08 GB
BROWSER  ████████████████░░░░░░░░  2.70 GB   27 procs
COMMIT   2.93 GB committed   27 processes
HISTORY  ▁▂▃▅▇█▆▅▃▂▁▁▂▃▄▅▆▇█
────────────────────────────────────────────────────
    PID    RESIDENT     PRIVATE
   5104      505 MB      314 MB  ██████████████░░
```

`bench` — единственная команда, которая сама печатает, сколько resident вернулось через 2.5 секунды после сжатия. На этой машине — 105 MB из 2.37 GB, то есть **96% «освобождения» не пережило и трёх секунд**.

### `yc gui` — окно вместо терминала

```powershell
yc gui
```

<p align="center">
  <img src="assets/gui.png" alt="yandex-clean GUI" width="780">
</p>

Оценка, четыре цифры памяти, живая история resident и шесть кнопок. Обновление раз в секунду через `SetTimer`, отрисовка через GDI на одном окне — без WebView, без Electron, без установщика. Само окно занимает **10.6 MB** resident: меньше, чем одна вкладка.

| Кнопка | Что делает |
|---|---|
| Trim | один проход `EmptyWorkingSet` по всем процессам браузера |
| Prune plan | считает, сколько можно удалить с диска, ничего не удаляя |
| Tune | пишет настройки в `Preferences` (только при закрытом браузере) |
| Leftovers | считает `yc stale` для живого профиля: старые копии, дампы, `.pma` |
| Make shortcut | кладёт на рабочий стол `.lnk` с пресетом `compact` |
| Refresh | перечитывает профиль, если кэши изменились |

Окно ничего не удаляет без явной команды: `Prune plan` и `Leftovers` только считают, применение остаётся за CLI. При закрытом браузере окно не висит — все нули честные.

---

## Browser Health Score

Одна цифра вместо десяти, и под ней — что именно тянет вниз.

```
$ yc health
Browser Health — yc 0.6.0
────────────────────────────
  █████████░░░░░░░░░░░░░░░   37.3 F

  ░░░░░░░░░░░░  Process count      30 browser.exe processes     weight 30%
  ░░░░░░░░░░░░  Profile cache      5.74 GB on disk              weight 20%
  ████████████  Median resident    70 MB per process            weight 15%
  ███████░░░░░  Private commit     4.20 GB committed            weight 15%
  ██████░░░░░░  Extensions         9 installed                  weight 10%
  ██████████░░  Memory headroom    48% of RAM in use            weight 10%
```

Скор строится **не на working set**. Working set волатилен по определению — Windows заполняет им свободную RAM. Вес имеют сигналы, которые переживают перезагрузку: число процессов, private commit, размер кэша на диске, число расширений.

Оценка `F` — это не «всё плохо», это «браузер держит 30 процессов и 4.2 GB commit, и половина рычагов ещё не применена». После `yc host --lean` и `yc prune` та же машина даёт C.

---

## Почему не «переписать браузер на Rust»

Вопрос законный, и ответ на него есть в самом профиле. Прочитано только на чтение:

```
Local State   os_crypt.encrypted_key: 279 bytes, prefix 'DPAPI'
Login Data    MISSING
Default\History                  75 399 168 bytes
Default\Web Data                  1 343 488 bytes
Default\Local Storage\leveldb    62 696 962 bytes
Default\IndexedDB               670 643 816 bytes
Default\Extensions               9 directories
```

`Login Data` — файл, в котором Chromium держит пароли. **Его нет.** Пароли Яндекс хранит в своём сервисе, а в профиль они приезжают синхронизацией вместе с ключом `os_crypt` под DPAPI. Значит любой другой движок получает **ноль паролей** — не часть, не после импорта, а ноль. Сверху 670 MB IndexedDB, 75 MB истории и 9 расширений: двоичные форматы Chromium, а не текст, который прочитает другой браузер.

Сколько именно пережило бы смену движка, показывает `yc port` на этом же профиле: 1 закладка, 93 641 уникальный URL, 9 расширений — и пустая строка там, где были бы пароли. Всё остальное (куки, сессии, IndexedDB) привязано к ключу `os_crypt`, который есть только у текущего движка.

Два требования — «другой движок» и «пароли остались» — несовместимы на уровне файлов на диске. Поэтому сделано третье: **новый хост поверх того же движка и того же каталога**. Пароли, куки, расширения, аккаунт и история не мигрируются, потому что мигрировать некуда: их читает тот же движок по тем же путям. Меняется то, что до сих пор решал Яндекс — флаги, число процессов, потолки памяти, фон.

И четвёртое, чтобы этот раздел не был отговоркой: собственный движок в этом репозитории [уже написан](#движок-на-rust--engine) — парсер, каскад, вёрстка, растр, окно, PNG. Он рисует страницы и весит мегабайты вместо гигабайтов. Чего он пока не умеет — JavaScript и `https://`, и именно поэтому твой живой профиль остаётся в Яндекс Браузере: переносить его в движок без JS значило бы обменять рабочий браузер на красивый скриншот.

### «Discord переписали на Rust, и клиент стал жрать 290 MB»

Это правда, и она ничего не говорит о браузере. Discord заменил Electron-клиент (Chromium + Node) на нативное приложение на Rust с фреймворком GPUI: около 290 MB с двумя аккаунтами против заметно большего у Electron, холодный старт меньше секунды против нескольких.

Но там **удалили движок**. Клиенту Discord не нужно рендерить произвольный веб-контент: у него один интерфейс, написанный под него же. Убрать Chromium — и остаётся приложение.

Браузер **и есть** движок. Убрав его, ты удаляешь сам продукт: движок — это то, что исполняет HTML, CSS и JavaScript чужих сайтов, и их нельзя переписать под себя. Поэтому «Discord смог» и «браузер сможет» — не одно и то же утверждение. Первое — про приложение с фиксированным интерфейсом, второе — про движок, который обязан исполнить всё, что прислал сайт.

### «А я видел браузер на Rust, он жрёт 40 MB»

Скорее всего, ты видел одно из трёх, и ни одно из них не отменяет Chromium.

1. **Servo / Verso demo.** Настоящий Rust-движок на одной странице. 40 MB — это пустая вкладка без YouTube, без 40 расширений и без Service Worker'ов пятидесяти сайтов. Как только туда приедет реальный сайт с рекламой и аналитикой, цифра вырастет в разы.
2. **Обёртка над WebView2** (`wry`, `tauri`, Electron-подобное). 40 MB — это *оболочка*. Рендеринг-ядро — всё тот же Chromium, он живёт в отдельных процессах `msedgewebview2.exe`, которые в такой замер просто не попали. Сложи их — получишь те же сотни мегабайт.
3. **Старый или минималистичный браузер** без современных фич. Да, 40 MB бывает. Цена — половина сайтов не работает.

Рендеринг современного веба стоит памяти, и платит любой движок: Blink, Gecko, WebKit, Servo. Разница между ними — десятки процентов, а не порядок. 40 MB против 1600 MB — это разница в том, *что* загружено, а не в том, *на чём* оно написано.

Поэтому проект не переписывает браузер. Он убирает из твоего браузера то, что ты не просил: кэши, фоновые сервисы, лишние процессы, просторные кучи V8.

---

## Установка

```powershell
git clone https://github.com/versh72/YANDEX-CLEAN.git
cd YANDEX-CLEAN
cargo build --release
copy .\target\release\yc.exe "$env:LOCALAPPDATA\Microsoft\WindowsApps\yc.exe"
```

Нужен Rust (MSVC toolchain) и Visual Studio Build Tools 2022 с «Desktop development with C++». Больше ничего: единственная зависимость — `windows-sys`.

Первым делом:

```powershell
yc doctor          # нашёл ли установку, версию, профиль
yc health          # оценка и список того, что чинить
yc prune           # что можно удалить с диска
```

Дальше — постоянный эффект:

```powershell
yc trial                                    # честная таблица: сколько дают флаги у тебя
yc host --lean                              # запускать браузер через хост
yc shortcut --desktop --preset compact      # или ярлык, если хост не нужен
```

`trial` требует закрытого браузера: он запускает свои временные копии, и две копии на одной машине меряют друг друга, а не флаги. `host` и `shortcut` можно делать в любой момент.

### Автозапуск

```powershell
yc schedule            # печатает команду schtasks
yc schedule --apply    # регистрирует, /RL LIMITED, без UAC
```

Эквивалент вручную, если хочется своей обёртки:

```powershell
$action  = New-ScheduledTaskAction -Execute "$env:LOCALAPPDATA\Microsoft\WindowsApps\yc.exe" `
           -Argument "trim --interval 60 --pressure 80 --min-free-mb 3072 --quiet"
$trigger = New-ScheduledTaskTrigger -AtLogOn
Register-ScheduledTask -TaskName "yandex-clean" -Action $action -Trigger $trigger -RunLevel Limited
```

### Определение установки

Ничего не захардкожено. `yc doctor` ищет `browser.exe` в `ProgramFiles`, `ProgramFiles(x86)`, `ProgramW6432`, `LOCALAPPDATA` и в портативных раскладках, версию берёт из самого старшего каталога `Application\<version>\`, профили — по наличию `Preferences`.

```powershell
yc doctor --exe "D:\Portable\YandexBrowser\browser.exe" --user-data "D:\data"
```

---

## Как это сделано

```
CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS)
        │
        ├── Process32FirstW / Process32NextW → фильтр по имени exe
        │
        ├── OpenProcess(PROCESS_SET_QUOTA | PROCESS_SET_INFORMATION | QUERY_LIMITED)
        │       ├── K32GetProcessMemoryInfo  → working set / private
        │       ├── GetProcessTimes          → CPU-время для --idle
        │       ├── SetProcessInformation    → приоритет памяти (relief)
        │       ├── EmptyWorkingSet          → страницы в standby / pagefile
        │       └── K32GetProcessMemoryInfo  → working set после
        │
        └── CloseHandle
```

Процесс, который умер между снимком и `OpenProcess`, молча пропускается — нормальная гонка. Ни чтения PEB, ни драйверов, ни хендлов сверх `SET_QUOTA | SET_INFORMATION | QUERY_LIMITED`.

Дерево процессов собирается по `ppid`, а не по имени: инстанс браузера меряется целиком (browser, gpu, utility, renderer'ы) и гасится тоже целиком — по списку pid, который сам же и породил.

Ярлык пишется без COM-крейта: `CoCreateInstance(CLSID_ShellLink)` возвращает `IShellLinkW`, дальше вызовы идут по vtable через `std::mem::transmute` (`SetPath` — слот 20, `SetArguments` — 11, `IPersistFile::Save` — 6). Ни `windows`-крейта, ни генерируемых обёрток, ни 8 MB кода на четыре вызова.

**Почему нет крейтов.** Утилита, которая борется за мегабайты, не должна тянуть 40 транзитивных пакетов. Один `windows-sys`, ручной парсер аргументов, ручной JSON-патчер с тестами, свой DevTools-клиент на `TcpStream`. `opt-level = "z"` + LTO + `panic = "abort"` + `strip`.

---

## Тесты и CI

```powershell
powershell -ExecutionPolicy Bypass -File dev\smoke.ps1
```

Скрипт собирает релиз, гоняет юнит-тесты, пишет фикстурный `Preferences` в `.workspace\fixture\` (каталог в `.gitignore`), прогоняет на нём `tune --dry-run`, `tune`, проверяет `ConvertFrom-Json`, целостность соседних объектов и откат, создаёт настоящий `.lnk` в `.workspace\`, проверяет его аргументы, гоняет `stale` по фикстуре, проверяет `relief --dry-run` на отсутствие фальшивой дельты и `host --dry-run` на отсутствие запрещённых флагов. К живому профилю обращаются только read-only команды: `health`, `doctor`, `prune` без `--apply`.

```powershell
cargo test --release --workspace          # 86 тестов: 51 в yc, 35 в движке
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

Шаг `engine` в smoke-скрипте собирает `yc-browser`, рендерит встроенную страницу в PNG без открытия окна и проверяет, что файл не пустой и в нём больше одного цвета — то есть вёрстка и растр действительно что-то нарисовали, а не вернули пустой прямоугольник.

CI на `windows-latest` гоняет fmt, clippy, release-сборку, короткий smoke и выкладывает `yc.exe` артефактом. `yc trial` в CI не запускается: он стартует настоящий браузер и требует, чтобы тот был закрыт.

---

## Roadmap

- [x] `health` — Browser Health Score с объяснением каждого сигнала
- [x] `prune` — чистка кэшей с dry-run, backup и guard'ом на открытый браузер
- [x] `tune` — неразрушающий патч `Preferences`, Memory Saver, откат
- [x] `trim --idle` — сжатие только по CPU-времени, а не по памяти
- [x] `bench` — до/после, включая возврат resident
- [x] `watch` — живой монитор со спарклайном
- [x] автодетект установки, версии, профилей
- [x] GUI — окно с мониторингом, кнопками и спарклайном на GDI
- [x] пресеты `minimal → balanced → compact → lean → diet` с явной ценой ступени
- [x] `shortcut` — настоящий `.lnk` через `IShellLinkW`, флаги переживают перезагрузку
- [x] `trial` — замер на временных профилях: `−210 MB` commit и `−9` процессов
- [x] `prune --all-profiles` — все профили сразу без двойного счёта
- [x] `stale` — старые копии расширений, orphan-папки, дампы, ротированные `.pma`
- [x] `schedule` — автозапуск триммера в Планировщике, `/RL LIMITED`, без UAC
- [x] `relief` — приоритет памяти спящим рендерерам, `−4.43 GB` resident, обратимо
- [x] `relief --flush` — давление памяти внутрь рендерера через DevTools
- [x] `host` — браузер под надзирателем: тот же профиль, флаги, тик, `--lean`
- [x] `port` — что пережило бы смену движка: закладки, URL, расширения; `--export`
- [x] `engine` — собственный движок на Rust: HTML, CSS, вёрстка, растр, окно, PNG
- [x] `fork` — переносимая папка: движок на Rust + домашняя страница из живого профиля
- [x] `code` — чтение и правка `browser.dll`: PE, подсистемы, поиск строк, патч
- [ ] движок: JavaScript и DOM-события
- [ ] движок: `https://` и картинки
- [ ] кнопка `Relief` в окне (седьмая кнопка требует пересборки скриншота)
- [ ] экспорт `health` в CSV для истории

---

## Участие

См. [CONTRIBUTING.md](CONTRIBUTING.md) и [SECURITY.md](SECURITY.md).

## Лицензия

[MIT](LICENSE) © 2026 versh72
