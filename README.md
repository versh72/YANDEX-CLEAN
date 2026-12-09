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
  <b>Не ещё один «RAM cleaner». Инструмент обслуживания Яндекс Браузера.</b><br>
  Health Score, пресеты запуска с замером, чистка кэшей, тюнинг профиля, живой монитор и окно.
</p>

---

## Сначала честно: чего триммер НЕ делает

Это главный раздел, и он стоит первым не просто так.

**Триммер рабочих наборов не уменьшает реальное потребление памяти браузером.**

| Метрика | До trim | После trim | Через 3 секунды |
|---|---:|---:|---:|
| Resident (Working Set) | 2.38 GB | 9 MB | 114 MB |
| **Private commit** | **2.93 GB** | **2.93 GB** | **2.93 GB** |

Commit не сдвинулся ни на мегабайт. Так и должно быть: `EmptyWorkingSet` выталкивает страницы в standby list и pagefile, но не освобождает выделенную память. Windows вернёт их в RAM при первом клике по вкладке. Это не баг, это определение операции.

Поэтому здесь нет обещания «−2.7 GB навсегда». Вместо него:

- **`yc bench`** сам печатает, сколько resident вернулось через 2.5 секунды. На этой машине — 105 MB из 2.37 GB, то есть **96% «освобождения» не пережило и трёх секунд**. Зато честно.
- **`yc trim --idle`** трогает только процессы, которые не съели ни процента ядра за окно замера. Работающая вкладка не замечает ничего.
- Настоящее снижение commit — это не триммер, а **топология процессов**. Ей посвящён следующий раздел, и там уже не рассуждения, а замер.

---

```powershell
yc trial                        # замер: stock vs compact vs diet на 12 вкладках
yc shortcut --desktop --preset compact   # ярлык, который применит флаги
yc health                       # оценка 0-100 и что именно тянет вниз
```

**Три цифры из замера:** `−210 MB` private commit, `−755 MB` resident, `−9` процессов.
Профиль не тронут, ни одна функция не отключена.

---

## «А можно переписать его на Rust целиком?»

Нет, и это не мнение. Вот что лежит в вашем профиле, прочитанное только на чтение:

```
Local State   os_crypt.encrypted_key: 279 bytes, prefix 'DPAPI'
Login Data    MISSING
Default\History                  75 399 168 bytes
Default\Web Data                  1 343 488 bytes
Default\Local Storage\leveldb    62 696 962 bytes
Default\IndexedDB               670 643 816 bytes
Default\Extensions               9 directories
```

`Login Data` — файл, в котором Chromium держит пароли. **Его нет.** Пароли Яндекс
хранит в своём сервисе, а в профиль они приезжают синхронизацией вместе с ключом
`os_crypt`. Значит, любой другой движок получает **ноль паролей** — не «часть»,
не «после импорта», а ноль. Сверху 670 MB IndexedDB, 75 MB истории и 9 расширений:
двоичные форматы Chromium, а не текст, который прочитает другой браузер.

Два требования — «другой движок» и «пароли остались» — несовместимы на уровне
файлов на диске. Поэтому сделано третье: **новый хост поверх того же движка и
того же каталога**.

```powershell
yc host --lean                 # ваш браузер, ваш профиль, наш процесс-надзиратель
yc host --dry-run              # показать строку запуска, ничего не запуская
```

Явный `--user-data-dir` на существующий профиль, пресет флагов, тик каждые 120
секунд который заново понижает приоритет памяти спящим рендерерам. Ничего не
мигрируется — потому что мигрировать некуда и не нужно. `--lean` выключает
фоновую машинерию: компонентный апдейтер, background networking, breakpad,
domain reliability, optimisation hints, service autorun. **Расширения,
синхронизация и пароли не трогаются ни одной из этих строк** — тест проверяет,
что в плане запуска не может появиться `--disable-extensions` или
`--disable-sync`.

---

## Что реально снижает память: замер, а не обещание

`yc trial` запускает браузер два и три раза на **отдельных временных профилях**, открывает одни и те же 12 вкладок, ждёт 20 секунд и меряет private commit всего дерева процессов. Ни один запуск не трогает ваш профиль и ваш браузер.

```
$ yc trial --preset diet --settle-ms 20000

  12 pages, 20 s settle window, throwaway profile per arm.

                            PROCESSES     RESIDENT       COMMIT      START
  stock                            24      2.82 GB      1.81 GB         8 ms
  compact                          15      2.09 GB      1.61 GB        10 ms
  diet                             16      2.10 GB      1.56 GB        10 ms

  compact vs stock: commit -210 MB (-11%), resident -755 MB, processes -9
  diet    vs stock: commit -254 MB (-14%), resident -743 MB, processes -8
```

Тот же браузер, та же машина, те же 12 вкладок, та же минута. Разница только в аргументах командной строки:

| Пресет | Что делает | Ничего не отключает |
|---|---|---|
| `minimal` | ограничивает кэш на диске и медиа | ✓ |
| `balanced` | `--process-per-site`: вкладки одного сайта живут в одном renderer | ✓ |
| `compact` | потолок одновременных renderer'ов: `--renderer-process-limit=4` | ✓ |
| `lean` | потолок кучи V8 — 512 MB на renderer | ✓ |
| `diet` | 256 MB кучи, без back/forward cache, без prerender | **нет** — эта ступень теряет мгновенный «назад» |

`compact` **выключил ровно ноль функций** и всё равно снял 210 MB commit и 9 процессов. `diet` снял ещё 44 MB сверху — и это вся цена, которую даёт самая агрессивная ступень.

Почему это работает, а триммер нет: `--process-per-site` и `--renderer-process-limit` меняют **сколько renderer'ов существует**. Один renderer — это 100–300 MB commit на пуле предвыделенных арены, кода и V8 heap. Девять renderer'ов, которых нет, — это commit, который никогда не выделялся. `EmptyWorkingSet` такое не умеет и не притворяется.

---

## Что реально даёт эффект, по убыванию

| Действие | Что меняет | Эффект на этой машине |
|---|---|---|
| Закрыть вкладки | процессов, commit | **самый большой**. Каждый renderer — 120–350 MB commit |
| `yc shortcut --preset compact` | процессов | **−210 MB commit, −755 MB resident, −9 процессов** |
| `yc prune --apply --level full` | диск | 4.29 GB, освободилось сразу |
| `yc stale --apply` | диск | старые копии расширений; на этом профиле — 0, у кого 20 расширений — сотни MB |
| `yc tune` | commit | Memory Saver: браузер сам выгружает простаивающие вкладки |
| `yc flags --preset diet` | commit | ещё −44 MB к `compact`, но теряется мгновенный «назад» |
| `yc relief` | resident + commit | **−4.43 GB resident** на этом профиле: спящим рендерерам понижен приоритет памяти. Обратимо через `--restore` |
| `yc relief --flush` | commit внутри рендереров | сброс кешей Blink/V8 по протоколу DevTools, нужен `--debug` в ярлыке |
| `yc trim` | resident | физическая RAM на минуту, commit не трогает |


---

## Чем это не является

| Ожидание | Реальность |
|---|---|
| «Ещё один Mem Reduct» | Mem Reduct тримит *все* процессы Windows. Здесь всё знает про один браузер: его профиль, его кэши, его дерево процессов |
| «Ускоритель» с реестром | В реестр не пишется ничего. Ни одной «оптимизации» Windows |
| «Отключит расширения» | Нет. Ни одно расширение не отключается — ни в одном пресете |
| «Перепишет браузер на Rust» | Браузер — Chromium-форк, компилятора внутри него нет. Переписаны не мы, а аргументы запуска: см. раздел выше |
| «Освободит 2 GB навсегда» | `relief` действительно снимает гигабайты с физической RAM и держит их снятыми, но commit — честная цена вкладок — не уменьшается. «Навсегда» не бывает: вкладку, которую открыли, браузер снова нальёт |

---

## Browser Health Score

Одна цифра вместо десяти, и под ней — что именно тянет вниз.

```
$ yc health
Browser Health — yc 0.5.0
────────────────────────────
  ███████████░░░░░░░░░░░░░   47.8 F

  ██░░░░░░░░░░  Process count      27 browser.exe processes     weight 30%
  ██░░░░░░░░░░  Profile cache      4.34 GB on disk              weight 20%
  ████████████  Median resident    45 MB per process            weight 15%
  █████████░░░  Private commit     2.93 GB committed            weight 15%
  ██████░░░░░░  Extensions         9 installed                  weight 10%
  ███████████░  Memory headroom    45% of RAM in use            weight 10%

What to fix first
────────────────────────────
  →  Close tabs you are not reading. Every tab, extension and background service is a process.
  →  Run yc prune --apply to drop HTTP, code and shader caches. They rebuild themselves.
  →  Disable the extensions you do not use daily. Each one runs a content script on every page.
```

Скор строится **не на Working Set**. Working Set волатилен по определению — Windows заполняет им свободную RAM. Вес имеют сигналы, которые переживают перезагрузку: число процессов, private commit, размер кэша на диске, число расширений.

---

## Команды

```
DIAGNOSE
  health [--json]        Browser Health Score 0-100 + что чинить
  report [--json]        по-процессный resident и commit
  audit                  размеры каталогов профиля и расширения
  doctor                 версия, профиль, сервис апдейтера, RAM

FIX
  host                   браузер как подчинённый процесс: тот же профиль, наш тик
  relief                 понизить приоритет памяти спящим рендерерам, сжать их
  trim                   рабочие наборы под давлением
  prune                  кэши на диске (отказывается работать при открытом браузере)
  stale                  старые копии расширений, дампы, ротированные .pma
  tune                   Preferences: Memory Saver, prediction, autofill
  flags                  пресеты флагов запуска
  shortcut               .lnk с этими флагами — чтобы пережить перезагрузку
  schedule               автозапуск триммера в Планировщике, без прав админа
  trial                  три запуска на временных профилях и честная таблица

WATCH
  watch                  живой монитор, Ctrl+C
  bench                  до/после, включая то, что вернулось
  gui                    окно с оценкой, памятью в реальном времени и кнопками
```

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

- По умолчанию — **dry run**. Ничего не удаляет, пока не скажешь `--apply`.
- Отказывается работать, если `browser.exe` запущен: Chromium держит эти файлы открытыми, удаление было бы частичным.
- `--level cache` трогает только то, что перекачается само. `--level full` добавляет Service Worker caches — часть сайтов потеряет offline-режим.
- `--backup` перемещает в `%TEMP%` вместо удаления.
- `--all-profiles` считает все профили в `User Data` сразу; корневые кэши при этом не удваиваются.
- Указываешь `--user-data` на копию профиля — guard отключается, можно тестировать безопасно.

### `yc stale` — то, что кэшем не является

`prune` удаляет каталоги, которые браузер пересоберёт. Но есть вторая категория,
которую он трогать не имеет права: старые копии расширений (Chromium ставит новую
версию рядом со старой и старую не удаляет), папки давно удалённых расширений,
дампы Crashpad, ротированные `.pma`.

```powershell
$ yc stale                       # порог 30 дней, dry run
$ yc stale --min-age-days 0      # снять порог и посмотреть всё
     4 MB  spool  BrowserMetrics — rotated .pma
$ yc stale --apply --min-age-days 14
```

Проверка ссылочная, а не по имени файла:

- копия версии считается мёртвой, только если её строки **нет нигде** в `Preferences` этого профиля;
- самая новая версия расширения не предлагается никогда;
- если `Preferences` не читается, сканирование расширений **не запускается** — «все расширения выглядят неиспользуемыми» это и есть способ убить браузер клинером;
- возрастной порог — второй предохранитель, чтобы не поймать обновление в момент копирования.

На этом профиле вывод — `Nothing aged out`: девять расширений, по одной версии у каждого.
На фикстуре `dev/smoke.ps1` находит четыре находки, применяет и проверяет, что `1.0.1` остался на месте.

### `yc schedule` — автозапуск без прав администратора

Триммер нужен тогда, когда браузер открыт, значит он должен быть запущен уже при входе.

```powershell
$ yc schedule            # печатает точную команду, ничего не создаёт
$ yc schedule --apply    # задача на вход в систему, /RL LIMITED
$ yc schedule --remove
```

`/RL LIMITED` — принципиально: задача без него просит UAC на каждом входе и молча
пропускается, когда нажать некому. Тримминг рабочего набора прав не требует вообще.
Действие задачи — этот же бинарь: `yc trim --idle --quiet --interval 300`. Фоновый
job не имеет права запускать браузер.

### `yc tune` — то, что внутри профиля

Memory Saver у Chromium есть, в настройках Яндекса он спрятан. `tune` включает его прямо в `Preferences`:

```powershell
$ yc tune --dry-run
Preferences tune — profile Default, mode balanced
─────────────────────────────────────────────────
  set    performance_tuning.high_efficiency_mode.state  Memory Saver: discard idle tabs...
         new: "enabled"
  set    browser.enable_spellchecking                   No spellcheck model loaded
         was: true
         new: false
  set    net.network_prediction_options                 Network prediction off
         new: 2
```

Как это сделано безопасно:

- Патчится **только конечный ключ**, соседние ключи в том же объекте остаются. Проверено: `browser` содержит 13 полей, после записи — те же 13 плюс одно.
- Файл `Preferences` переписывается целиком только один раз, после чего `ConvertFrom-Json` на нём валиден.
- Перед записью делается копия `Preferences.yc-backup`, откат — `yc tune --revert`.
- При открытом браузере команда отказывается работать: Chromium перезапишет файл при выходе.
- Если парсер не уверен в документе — ничего не пишется.

### Пресеты запуска: `yc flags` и `yc shortcut`

Флаги применяются только на **холодном старте** и только к тому ярлыку, с которого запущен браузер. Поэтому `yc shortcut` пишет настоящий `.lnk` через `IShellLinkW` — его можно положить на рабочий стол или заменить им существующий ярлык.

```powershell
$ yc shortcut --desktop --preset compact

wrote C:\Users\you\Desktop\Yandex Browser (compact).lnk

  Target:    C:\Program Files\Yandex\YandexBrowser\Application\browser.exe
  Arguments: --disk-cache-size=268435456 --media-cache-size=67108864
             --no-first-run --no-default-browser-check --process-per-site
             --renderer-process-limit=4
```

| Пресет | Добавляет | Стоит чего-то |
|---|---|---|
| `minimal` | потолки кэша на диске и медиа | нет |
| `balanced` | `--process-per-site` | нет (падает изоляция между вкладками одного сайта) |
| `compact` | `--renderer-process-limit=4` | нет |
| `lean` | `--js-flags=--max-old-space-size=512` | нет |
| `diet` | 256 MB кучи, без back/forward cache, без prerender | **да**, мгновенный «назад» пропадает |

Проверить, что флаги дошли до процесса: `yandex://version`, строка `Command Line` внизу.

### `yc trial` — замер вместо обещания

```powershell
yc trial --preset diet --settle-ms 20000
```

Три холодных старта, каждый на своём временном профиле в `%TEMP%`, одни и те же 12 вкладок, одно и то же окно ожидания. Меряется private commit всего дерева процессов. Профиль и запущенный браузер пользователя не трогаются: teardown закрывает окна **только тех pid, которые сам запустил**.

```
                            PROCESSES     RESIDENT       COMMIT      START
  stock                            24      2.82 GB      1.81 GB         8 ms
  compact                          15      2.09 GB      1.61 GB        10 ms
  diet                             16      2.10 GB      1.56 GB        10 ms
```

С 0.4.0 в таблице есть ещё колонка `PEAK` — commit, сэмплированный 12 раз за окно
прогрева. `COMMIT` показывает, что осталось после него; разница между ними и есть
ответ на «сколько браузер отдал сам, пока страницы догружались». Числа выше сняты
до появления этой колонки: чтобы обновить таблицу, нужен закрытый браузер.

Чего `trial` не делает: не запускается, если браузер уже открыт (`--force` снимает проверку), не пишет в ваш профиль, не оставляет мусор — каталоги `%TEMP%\yc-trial-*` удаляются после каждого плеча.


### `yc trim --idle` — не трогать то, что работает

```powershell
yc trim --once --idle --cpu 2 --window-ms 800
```

Работающий Working Set — плохой сигнал: вкладка с видео имеет огромный рабочий набор и при этом активно используется. `--idle` сначала снимает CPU-время каждого процесса дважды с окном 800 мс и сжимает только те, что потребили меньше 2% ядра. Работающие вкладки пропускаются.

### `yc host` — браузер как подчинённый процесс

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

Отличия от ярлыка с флагами, который был раньше:

| | ярлык `yc shortcut` | `yc host` |
|---|---|---|
| флаги применяются | один раз, на старте | на старте, и это единственный путь запуска |
| политика памяти | нет | тик каждые 120 с, пока браузер жив |
| `--lean` | нет | да, шесть фоновых механизмов |
| что происходит при закрытии терминала | ничего | ничего: браузер не дочерний у консоли |
| профиль | ваш | **тот же**, явный `--user-data-dir` |

Один честный нюанс: если браузер уже запущен обычным ярлыком, `yc host` не
подменит его. Второй запуск на живом профиле форвардит аргументы владельцу и
выходит — это документированное поведение Chromium. Хост это распознаёт, не
убивает чужое дерево процессов, а наблюдает за ним, пока оно не закроется.
Чтобы флаги и `--lean` подействовали, нужен холодный старт через `yc host`.

### `yc relief` — забрать память у спящих рендереров

Главный рычаг. `trim` сжимает всё дерево процессов и через секунду Windows отдаёт страницы обратно, потому что у процесса нормальный приоритет памяти. `relief` делает наоборот: сначала **понижает приоритет памяти** у тех процессов, которые измерены как спящие, и только потом сжимает их. Понижённый приоритет — это свойство процесса, а не разовый пинг, поэтому страницы не возвращаются, пока вкладка снова не понадобится.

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

Что именно вызывается: `SetProcessInformation(ProcessMemoryPriority)` с `MEMORY_PRIORITY_VERY_LOW` (`1`) для каждого спящего pid и `EmptyWorkingSet` сразу после. Ни одна вкладка не закрывается, ни одно расширение не отключается, ни один флаг не меняется. Это ядерный параметр планировщика страниц, а не функция браузера.

Откат — одна команда, потому что решение без пути назад это баг:

```powershell
yc relief --restore
```

Второй рычаг, `--flush`, работает уже **внутри** рендерера:

```powershell
yc relief --flush
```

Он отправляет `Memory.simulatePressureNotification` с уровнем `critical` в каждый page-target через DevTools protocol. Blink и V8 получают тот же сигнал, который браузер посылает себе, когда на машине кончается RAM: сбрасываются скомпилированные regexp'ы, кеши раскладки, мёртвые объекты. Цена честная — первая отрисовка после этого чуть медленнее.

Для `--flush` нужен открытый DevTools-эндпоинт, а Chromium с M136 не включает его на профиле по умолчанию. Поэтому он добавляется нашим же путём запуска:

```powershell
yc shortcut --desktop --preset compact --debug
```

`--debug` дописывает `--remote-debugging-port=9222 --remote-debugging-address=127.0.0.1 --user-data-dir="..."`. Порт фиксированный, адрес — loopback, третье обязательно: с M136 Chromium отказывается включать отладку на неявном профиле. Плата названа один раз и без замазывания: пока браузер запущен с этим ключом, **любой локальный процесс, который может открыть сокет на loopback, может управлять браузером через тот же протокол**. Это локальный отладочный сокет, не сетевой.

DevTools-клиент в проекте свой: `src/cdp.rs`, около 300 строк, без единой зависимости — `TcpStream`, руками собранный HTTP/1.1 для `/json/list`, руками собранный RFC 6455 для кадров. Тянуть tokio + tungstenite + rustls в утилиту, которая экономит память, было бы насмешкой. Одно соединение — одна команда, без мультиплексирования и без состояния, которое можно оставить недописанным.

### `yc watch` — живой монитор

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

Ctrl+C для выхода. Без цветовых кодов, если поток перенаправлен — вывод остаётся парсируемым.

### `yc gui` — окно вместо терминала

```powershell
yc gui
```

<p align="center">
  <img src="assets/gui.png" alt="yandex-clean GUI" width="780">
</p>

Оценка, четыре цифры памяти, живая история resident и шесть кнопок. Обновление раз в секунду через `SetTimer`, отрисовка через GDI на одном окне — без WebView, без Electron, без установщика. Само окно занимает **10.6 MB** resident: меньше, чем одна вкладка в браузере.

Кнопки:

| Кнопка | Что делает |
|---|---|
| Trim | один проход `EmptyWorkingSet` по всем процессам браузера |
| Prune plan | считает, сколько можно удалить с диска, ничего не удаляя |
| Tune | пишет настройки в `Preferences` (только при закрытом браузере) |
| Leftovers | считает `yc stale` для живого профиля: старые копии, дампы, `.pma` |
| Make shortcut | кладёт на рабочий стол `.lnk` с пресетом `compact` — тот самый `−210 MB` |
| Refresh | перечитывает профиль, если кэши изменились |

Окно ничего не удаляет без явной команды: `Prune plan` и `Leftovers` только считают,
применение остаётся за CLI. Окно не падает и не висит при закрытом браузере: все нули честные.

---

## «А я видел браузер на Rust, он жрёт 40 MB»

Скорее всего, ты видел одно из трёх, и ни одно из них не отменяет Chromium.

1. **Servo / Verso demo.** Настоящий Rust-движок на одной странице. 40 MB — это пустая вкладка без YouTube, без 40 расширений и без Service Worker'ов пятидесяти сайтов. Как только туда приедет реальный сайт с рекламой и аналитикой, цифра вырастет в разы.
2. **Обёртка над WebView2** (`wry`, `tauri`, Electron-подобное). 40 MB — это *оболочка*. Само рендеринг-ядро — всё тот же Chromium, он живёт в отдельных процессах `msedgewebview2.exe` / `WebView2.exe`, которые в такой замер просто не попали. Сложи их — получишь те же сотни мегабайт.
3. **Старый или минималистичный браузер** без современных фич. Да, 40 MB бывает. Цена — половина сайтов не работает.

Рендеринг современного веба стоит памяти, и стоимость платит любой движок: Blink, Gecko, WebKit, Servo. Разница между ними — десятки процентов, а не порядок. 40 MB против 1600 MB — это разница в том, *что* загружено, а не в том, *на чём* оно написано.

Поэтому этот проект не переписывает браузер. Он убирает из твоего браузера то, что ты не просил: кэши, фоновые сервисы, лишние процессы, просторные кучи V8.

---

## Установка

```powershell
git clone https://github.com/versh72/YANDEX-CLEAN.git
cd YANDEX-CLEAN
cargo build --release
copy .\target\release\yc.exe "$env:LOCALAPPDATA\Microsoft\WindowsApps\yc.exe"
```

Нужен Rust (MSVC toolchain) и Visual Studio Build Tools 2022 с «Desktop development with C++».

Первым делом:

```powershell
yc doctor          # нашёл ли установку, версию, профиль
yc health          # оценка и список того, что чинить
yc prune           # что можно удалить с диска
```

Дальше — постоянный эффект:

```powershell
yc trial                    # честная таблица: сколько дают флаги именно у тебя
yc shortcut --desktop --preset compact
```

`trial` требует закрытого браузера: он запускает свои временные копии, и две копии на одной
машине меряют друг друга, а не флаги. `shortcut` можно делать в любой момент.

Автозапуск триммера (Планировщик, без прав админа):

```powershell
$action  = New-ScheduledTaskAction -Execute "$env:LOCALAPPDATA\Microsoft\WindowsApps\yc.exe" `
           -Argument "trim --interval 60 --pressure 80 --min-free-mb 3072 --quiet"
$trigger = New-ScheduledTaskTrigger -AtLogOn
Register-ScheduledTask -TaskName "yandex-clean" -Action $action -Trigger $trigger -RunLevel Limited
```

---

## Детект установки

Ничего не захардкожено. `yc doctor` ищет `browser.exe` в `ProgramFiles`, `ProgramFiles(x86)`, `ProgramW6432`, `LOCALAPPDATA` и в портативных раскладках, версию берёт из самого старшего каталога `Application\<version>\`, профили — по наличию `Preferences`.

```powershell
yc doctor --exe "D:\Portable\YandexBrowser\browser.exe" --user-data "D:\data"
```

---

## Как это работает

```
CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS)
        │
        ├── Process32FirstW / Process32NextW → фильтр по имени exe
        │
        ├── OpenProcess(PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION)
        │       ├── K32GetProcessMemoryInfo  → working set / private до
        │       ├── GetProcessTimes          → CPU-время для --idle
        │       ├── EmptyWorkingSet          → страницы в standby / pagefile
        │       └── K32GetProcessMemoryInfo  → working set после
        │
        └── CloseHandle
```

Процесс, который умер между снимком и `OpenProcess`, молча пропускается — это нормальная гонка. Ни чтения PEB, ни драйверов, ни хендлов сверх `SET_QUOTA | QUERY_LIMITED`.

Дерево процессов для `trial` собирается по `ppid`, а не по имени: инстанс браузера мерится целиком (browser, gpu, utility, renderer'ы) и гасится тоже целиком — по списку pid, который сам же и породил.

Ярлык пишется без COM-крейта: `CoCreateInstance(CLSID_ShellLink)` возвращает `IShellLinkW`, дальше вызовы идут по vtable через `std::mem::transmute` (`SetPath` — слот 20, `SetArguments` — 11, `IPersistFile::Save` — 6). Ни `windows`-крейта, ни генерируемых обёрток, ни 8 MB кода на четыре вызова.

**Почему нет крейтов.** Утилита, которая борется за мегабайты, не должна тянуть 40 транзитивных пакетов. Один `windows-sys`, ручной парсинг аргументов, ручной JSON-патчер с тестами. `opt-level = "z"` + LTO + `panic = "abort"` + `strip`.

---

## Тесты и проверки

```powershell
powershell -ExecutionPolicy Bypass -File dev\smoke.ps1
```

Скрипт собирает релиз, гоняет юнит-тесты, пишет фикстурный `Preferences` в `.workspace\fixture\`
(каталог в `.gitignore`), прогоняет на нём `tune --dry-run`, `tune`, проверяет `ConvertFrom-Json`,
целостность соседних объектов и откат, создаёт настоящий `.lnk` в `.workspace\` и валидирует его
целевой путь и аргументы. К живому профилю обращаются только read-only команды:
`health`, `doctor`, `prune` без `--apply`.

```powershell
cargo test --release      # 7 тестов на JSON-патчер: вложенность, кавычки, мусор
cargo clippy --all-targets -- -D warnings
```

`yc trial` запускает настоящий браузер, поэтому в этот скрипт не входит: это единственная команда,
которая требует закрытого браузера, и она сама об этом говорит.

Патчер JSON проверен на живом `Preferences` (973 KB): после записи `ConvertFrom-Json` валиден, соседние ключи на месте, размер вырос на 151 байт.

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
- [x] пресеты запуска `minimal → balanced → compact → lean → diet` с явной ценой каждой ступени
- [x] `shortcut` — настоящий `.lnk` через `IShellLinkW`, флаги переживают перезагрузку
- [x] `trial` — замер на временных профилях: `−210 MB` commit и `−9` процессов без отключения функций
- [x] `yc prune` для всех профилей сразу — `--all-profiles`
- [x] `stale` — старые копии расширений, orphan-папки, дампы, ротированные `.pma`
- [x] `schedule` — автозапуск триммера в Планировщике, `/RL LIMITED`, без UAC
- [x] `relief` — понижение приоритета памяти спящим рендерерам, `−4.43 GB` resident, обратимо
- [x] `relief --flush` — давление памяти внутрь рендерера через DevTools, свой клиент без зависимостей
- [x] `host` — браузер запускается под надзирателем: тот же профиль, флаги, тик памяти, `--lean`
- [ ] кнопка `Relief` в окне (седьмая кнопка требует пересборки скриншота)
- [ ] экспорт `health` в CSV для истории

## Участие

См. [CONTRIBUTING.md](CONTRIBUTING.md).

## Лицензия

[MIT](LICENSE) © 2026 versh72
