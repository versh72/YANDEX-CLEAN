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
  Health Score, умный триммер, чистка кэшей, тюнинг профиля, живой монитор.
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

- **`yc bench`** сам печатает, сколько resident вернулось через 3 секунды. На этой машине — 105 MB из 2.37 GB, то есть **96% «освобождения» пережило 2.5 секунды**. Зато честно.
- **Настоящее снижение commit** дают только три вещи: меньше процессов, меньше расширений, меньше вкладок. Всё это измеряется и показывается, а не прячется.
- **`--js-flags=--max-old-space-size=256`** (пресет `diet`) — единственный флаг, который реально опускает commit: он ограничивает кучу V8 на renderer.

Если после этого триммер кажется бесполезным — он всё равно полезен: на 16 GB машине при 3 GB commit браузера освободить 2 GB физической RAM перед запуском игры реально и мгновенно. Просто не называйте это «оптимизацией браузера».

---

## Что реально даёт эффект, по убыванию

| Действие | Что меняет | Эффект |
|---|---|---|
| Закрыть вкладки | процессов, commit | **самый большой**. Каждый renderer — 120–350 MB commit |
| `yc prune --apply --level full` | диск | 4.29 GB на этой машине, освободилось сразу |
| `yc flags --preset balanced` | процессов | `--process-per-site` схлопывает renderer'ы одного сайта |
| `yc tune` | commit | Memory Saver: браузер сам выгружает простаивающие вкладки |
| `yc flags --preset diet` | commit | потолок кучи V8 на каждый renderer |
| `yc trim` | resident | физическая RAM на минуту, commit не трогает |
| Отключить расширения | процессов | 9 штук = 9 процессов + content script на каждой странице |

---

## Browser Health Score

Одна цифра вместо десяти, и под ней — что именно тянет вниз.

```
$ yc health
Browser Health — yc 0.2.0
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
  trim                   рабочие наборы под давлением
  prune                  кэши на диске (отказывается работать при открытом браузере)
  tune                   Preferences: Memory Saver, prediction, autofill
  flags                  пресеты флагов запуска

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
- Указываешь `--user-data` на копию профиля — guard отключается, можно тестировать безопасно.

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

### `yc flags --preset diet` — единственный пресет, который трогает commit

```powershell
$ yc flags --preset diet --out yandex-clean.cmd
```

Добавляет к `aggressive`:

| Флаг | Что делает |
|---|---|
| `--js-flags=--max-old-space-size=256` | **потолок кучи V8 на renderer** — реально опускает commit |
| `--disable-back-forward-cache` | перестаёт держать целые страницы в памяти ради мгновенного «Назад» |
| `--disable-features=BackForwardCache,Prerender2,SpeculationRulesPrefetch` | без пререндера и спекулятивной предзагрузки |
| `--renderer-process-limit=3` | жёсткий потолок renderer'ов |

Цена: тяжёлые веб-приложения (Google Docs, карты, 3D) начнут тормозить или падать вместо того, чтобы расти в памяти. Это размен, а не улучшение.

### `yc trim --idle` — не трогать то, что работает

```powershell
yc trim --once --idle --cpu 2 --window-ms 800
```

Работающий Working Set — плохой сигнал: вкладка с видео имеет огромный рабочий набор и при этом активно используется. `--idle` сначала снимает CPU-время каждого процесса дважды с окном 800 мс и сжимает только те, что потребили меньше 2% ядра. Работающие вкладки пропускаются.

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

Оценка, четыре цифры памяти, живая история resident и две кнопки, которые что-то делают. Обновление раз в секунду через `SetTimer`, отрисовка через GDI на одном окне — без WebView, без Electron, без установщика. Само окно занимает **10.6 MB** resident: меньше, чем одна вкладка в браузере.

Кнопки:

| Кнопка | Что делает |
|---|---|
| Trim | один проход `EmptyWorkingSet` по всем процессам браузера |
| Prune plan | считает, сколько можно удалить с диска, ничего не удаляя |
| Tune | пишет настройки в `Preferences` (только при закрытом браузере) |
| Refresh | перечитывает профиль, если кэши изменились |

Окно не падает и не висит при закрытом браузере: все нули честные.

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

**Почему нет крейтов.** Утилита, которая борется за мегабайты, не должна тянуть 40 транзитивных пакетов. Один `windows-sys`, ручной парсинг аргументов, ручной JSON-патчер с тестами. `opt-level = "z"` + LTO + `panic = "abort"` + `strip`.

---

## Тесты и проверки

```powershell
cargo test --release      # 7 тестов на JSON-патчер: вложенность, кавычки, мусор
cargo clippy --all-targets -- -D warnings
```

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
- [ ] `yc prune` для всех профилей сразу
- [ ] экспорт `health` в CSV для истории

## Участие

См. [CONTRIBUTING.md](CONTRIBUTING.md).

## Лицензия

[MIT](LICENSE) © 2026 versh72
