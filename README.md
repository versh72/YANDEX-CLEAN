<p align="center">
  <img src="assets/banner.svg" alt="yandex-clean" width="100%">
</p>

<p align="center">
  <a href="https://github.com/versh72/YANDEX-CLEAN/actions"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/versh72/YANDEX-CLEAN/ci.yml?style=flat-square&label=build"></a>
  <img alt="Rust" src="https://img.shields.io/badge/rust-1.75%2B-orange?style=flat-square&amp;logo=rust">
  <img alt="Platform" src="https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-0078d4?style=flat-square&amp;logo=windows">
  <img alt="Deps" src="https://img.shields.io/badge/dependencies-1-success?style=flat-square">
  <img alt="Binary" src="https://img.shields.io/badge/binary-~290%20KB-informational?style=flat-square">
  <a href="LICENSE"><img alt="License" src="https://img.shields.io/badge/license-MIT-blue?style=flat-square"></a>
</p>

<p align="center">
  <b>Yandex Browser жрёт RAM. Это не лечится сменой браузера — это лечится 180-килобайтным бинарником.</b><br>
  Триммер рабочих наборов, пресеты флагов запуска и аудит профиля для Windows.
</p>

---

## Результат, замеренный на живой машине

| | До | После `yc trim --once` |
|---|---:|---:|
| **Resident (Working Set)** | **2.70 GB** | **90 MB** |
| Commit (Private Bytes) | 2.66 GB | 2.69 GB |
| Процессов `browser.exe` | 25 | 25 |
| Освобождено | — | **~2.76 GB** |

> Это один проход по 25 процессам. Страницы уходят в standby list и pagefile — не теряются, но первое обращение к вкладке стоит page fault (50–200 мс). Поэтому по умолчанию триммер молчит, пока RAM не под давлением.
>
> Цифра снята сразу после прохода. Дальше resident снова ползёт вверх по мере работы со вкладками — ровно поэтому есть демон с порогом: держать это в узде постоянно, а не один раз.

```
$ yc report
Yandex Browser — browser.exe
────────────────────────────
  RAM   ███████████░░░░░░░░░░░░░  46% of 31.08 GB used, 16.76 GB free
  browser.exe: 24 processes, 2.70 GB resident, 2.66 GB committed

      PID    RESIDENT     PRIVATE  SHARE
     5104      505 MB      314 MB  ██████████████████ root
    13724      352 MB      544 MB  █████████████░░░░░
    24124      298 MB      291 MB  ███████████░░░░░░░
    …

$ yc trim --once
forced    RAM 45%  free 16.80 GB  →  trimmed 25/25  released ~2.76 GB
```

---

## Что это и чего это не

**Это** — три вещи, которые реально снижают аппетит Chromium-форка:

1. **Триммер рабочих наборов.** Chromium почти не отдаёт память обратно ОС, даже когда вкладка не тронута час. `EmptyWorkingSet` возвращает эти страницы системе.
2. **Пресеты флагов запуска.** `--process-per-site` схлопывает renderer-процессы по сайтам, `--enable-low-end-device-mode` снимает предзагрузки и эвристики, `--disable-speech-api` вырубает ASR/Alice-стек.
3. **Аудит профиля.** Показывает, куда ушли гигабайты на диске — на этой машине 3.01 GB лежало в Service Worker caches, 625 MB в Code Cache.

**Это не** — переписанный браузер. Полный рефакторинг Yandex Browser в Rust невозможен, и [ниже объяснено, почему](#а-можно-переписать-яндекс-на-rust).

---

## Установка

Нужен [Rust](https://rustup.rs) (MSVC toolchain, ставится `rustup-init.exe` за пару минут) и MSVC Build Tools — они идут с Visual Studio Build Tools 2022.

```powershell
git clone https://github.com/versh72/YANDEX-CLEAN.git
cd YANDEX-CLEAN
cargo build --release
```

Бинарник: `target\release\yc.exe` (~290 KB, ноль зависимостей кроме `windows-sys`).

Положить в PATH, чтобы звать из любой папки:

```powershell
$dest = "$env:LOCALAPPDATA\Microsoft\WindowsApps"
copy .\target\release\yc.exe $dest\yc.exe
yc report
```

---

## Команды

### `yc report` — что происходит прямо сейчас

Разбирает все процессы `browser.exe`, меряет рабочий набор и private commit каждого, помечает корневой процесс, сравнивает с физической RAM.

```powershell
yc report
yc report --json      # для скриптов и дашбордов
```

### `yc trim` — триммер

```powershell
yc trim --once --dry-run                 # посчитать, ничего не менять
yc trim --once                           # один проход
yc trim --interval 30 --pressure 80 --min-free-mb 3072
```

| Флаг | Значение | По умолчанию |
|---|---|---|
| `--once` | один проход и выход | выкл |
| `--interval <sec>` | период цикла, минимум 5 | 60 |
| `--pressure <pct>` | срабатывать при загрузке RAM ≥ порога | 85 |
| `--min-free-mb <mb>` | срабатывать при свободной RAM < порога | 2048 |
| `--target <name>` | имя процесса-цели | `browser.exe` |
| `--dry-run` | только считать | выкл |
| `--quiet` | без вывода | выкл |

Сработать он может по **любому** из двух условий: проценты или свободные мегабайты. На здоровой машине не делает ничего.

Автозапуск (Планировщик, без прав админа):

```powershell
$action  = New-ScheduledTaskAction -Execute "$env:LOCALAPPDATA\Microsoft\WindowsApps\yc.exe" `
           -Argument "trim --interval 60 --pressure 80 --min-free-mb 3072 --quiet"
$trigger = New-ScheduledTaskTrigger -AtLogOn
Register-ScheduledTask -TaskName "yandex-clean" -Action $action -Trigger $trigger -RunLevel Limited
```

### `yc flags` — пресеты флагов запуска

```powershell
yc flags                                  # печатает командную строку
yc flags --preset balanced                # мягче
yc flags --preset minimal                 # только фоновые экономии
yc flags --preset aggressive --out yandex-clean.cmd
```

| Пресет | Что добавляет |
|---|---|
| `minimal` | фоновые сервисы, телеметрия, sync, ASR/Audio, breakpad |
| `balanced` | + `--process-per-site`, агрессивный кэш, отключённые фичи |
| `aggressive` | + `--renderer-process-limit=4`, `--enable-low-end-device-mode` |

**Флаги применяются только при холодном старте.** Если браузер уже работает — новый экземпляр просто передаст URL в существующий и выйдет. Проверка: `yandex://version` → строка **Command Line** внизу.

Ярлык с флагами вручную:

```powershell
$s = New-Object -ComObject WScript.Shell
$sc = $s.CreateShortcut("$([Environment]::GetFolderPath('Desktop'))\Yandex Clean.lnk")
$sc.TargetPath = "C:\Program Files\Yandex\YandexBrowser\Application\browser.exe"
$sc.Arguments  = (yc flags).Split("`n")[2]
$sc.Save()
```

### `yc audit` — куда ушли гигабайты

```
    3.01 GB  ████████████████████  Service worker caches  (22908 files)
     625 MB  ████░░░░░░░░░░░░░░░░  Compiled JS cache  (7920 files)
     461 MB  ███░░░░░░░░░░░░░░░░░  HTTP cache  (1667 files)
     197 MB  █░░░░░░░░░░░░░░░░░░░  Downloaded component extensions  (29 files)
```

Плюс список расширений с настоящими именами из `manifest.json` — на этой машине 9 штук, каждое процесс плюс content script на каждой странице.

### `yc doctor` — проверка окружения

Путь к `browser.exe`, размер, версия профиля, запущен ли браузер, состояние `YandexBrowserService`, состояние памяти.

---

## Как это работает

```
CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS)
        │
        ├── Process32FirstW / Process32NextW → фильтр по имени exe
        │
        ├── OpenProcess(PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION)
        │       ├── K32GetProcessMemoryInfo  → working set до
        │       ├── EmptyWorkingSet          → страницы в standby / pagefile
        │       └── K32GetProcessMemoryInfo  → working set после
        │
        └── CloseHandle
```

Условие срабатывания (`src/main.rs`, `cmd_trim`):

```rust
let pressured = m.load_pct >= pressure || m.avail_mb < min_free_mb;
```

Процесс, который умер между снимком и `OpenProcess`, просто пропускается — это нормальная гонка, не повод падать. Никакого чтения PEB, никаких хендлов на чужие процессы сверх `QUERY_LIMITED | SET_QUOTA`, никаких драйверов.

**Почему не `clap`, не `serde`, не `toml`:** утилита, которая борется за мегабайты, не должна тянуть 40 крейтов и раздувать бинарник до 3 МБ. Один `windows-sys`, ручной парсинг аргументов, `opt-level = "z"` + LTO + `panic = "abort"` + `strip`. Итог ~290 KB.

---

## А можно переписать Яндекс на Rust?

Нет. И это не лень, это арифметика.

Yandex Browser — форк Chromium. Внутри:

| Компонент | Что делает | Строк C++ |
|---|---|---:|
| **Blink** | парсинг HTML, layout, рендеринг | ~7 000 000 |
| **V8** | JIT-компилятор JavaScript | ~2 000 000 |
| **Skia** | 2D-графика | ~400 000 |
| **Viz / Mojo / IPC** | композитор, межпроцессное | ~1 000 000 |
| **network service** | сеть, TLS, кэш | ~500 000 |
| **Yandex-слой** | Alice, solver, neuroedit, Store, ЕСИА | закрытый, свой |

Плюс к этому: спецификация HTML живой, CSS живой, движок должен тянуть 30 лет веб-совместимости и не ломаться на 99% сайтов. «Перевести по файлу» это не работает — Blink и V8 связаны через C++ ABI в тысяче мест.

**Что реально существует в Rust**, если хочется посмотреть:

| Проект | Что это | Состояние |
|---|---|---|
| [`servo`](https://github.com/servo/servo) | движок, Rust, теперь под Linux Foundation | рендерит большинство сайтов, API нестабильный |
| [`verso`](https://github.com/versotile-org/verso) | полноценная оболочка браузера на Servo | ранняя, но запускается и ходит по вебу |
| [`blitz`](https://github.com/DioxusLabs/blitz) | Rust-движок с нуля на `stylo` + `taffy` | эксперимент, не для серфинга |
| [`ladybird`](https://github.com/LadybirdBrowser/ladybird) | независимый движок (C++), не форк | alpha, свой JS-движок LibJS |

Так что если цель — «свой лёгкий браузер на Rust», дорога лежит через `verso`, а не через форк Яндекса. Но цель здесь другая: **остаться на Яндексе и снизить жор**. Поэтому этот репозиторий делает второе, а не имитирует первое.

---

## Что ещё снимает память руками

Флаги дают меньше, чем настройки. По убыванию эффекта:

1. `yandex://settings/performance` → **Экономия памяти** + **Отключать неактивные вкладки**
2. `yandex://settings/ai` → выключить Алису и нейро-функции, если не пользуешься: они держат модель в памяти
3. `yandex://extensions` → выключить лишнее. На этой машине 9 штук, каждое — процесс
4. `yandex://settings/privacy` → выключить «Продолжать работу в фоне», предзагрузку страниц, отправку статистики
5. `yandex://flags` → `#enable-low-end-device-mode` = Enabled
6. **Закрывать вкладки.** 25 процессов — это 25 вкладок/расширений/сервисов. Триммер лечит симптом, закрытая вкладка лечит причину

Автообновление (обратимо):

```powershell
Set-Service YandexBrowserService -StartupType Manual    # вернуть: -StartupType Automatic
```

Минус: браузер перестанет обновляться сам. Обновлять вручную через `yandex://settings/about`.

### Рецепт: как почистить Service Worker caches

Только при **закрытом** браузере, иначе SQLite-файлы заняты:

```powershell
$ud = "$env:LOCALAPPDATA\Yandex\YandexBrowser\User Data\Default"
Remove-Item "$ud\Service Worker\CacheStorage" -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item "$ud\Code Cache" -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item "$ud\Cache" -Recurse -Force -ErrorAction SilentlyContinue
```

На этой машине это вернуло ~4 GB на диске. Сайты перезагрузятся чуть медленнее первый раз.

---

## Roadmap

- [x] `report` — по-процессный замер
- [x] `trim` — триммер с порогами и dry-run
- [x] `flags` — пресеты и генератор launcher'а
- [x] `audit` — профиль, кэши, расширения
- [x] `doctor` — окружение
- [ ] `yc prune` — чистка кэшей из коробки, с проверкой что браузер закрыт
- [ ] `yc watch` — TUI-монитор с графиком resident/commit по времени
- [ ] `yc shortcut` — создание ярлыка с флагами без PowerShell
- [ ] группировка процессов по `--type=` (renderer / gpu / utility) через чтение командной строки

## Участие

См. [CONTRIBUTING.md](CONTRIBUTING.md). PR'ы приветствуются, особенно если у тебя другая версия Яндекса и другой набор флагов работает лучше.

## Лицензия

[MIT](LICENSE) © 2026 versh72
