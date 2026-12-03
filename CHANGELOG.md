# Changelog

Формат — [Keep a Changelog](https://keepachangelog.com/ru/1.1.0/), версионирование — [SemVer](https://semver.org/lang/ru/).

## [0.1.0] — 2026-12-03

Первый рабочий релиз. Проверено на Yandex Browser 26.11.1.1152, Windows 11, 31 GB RAM.

### Добавлено

- `yc report` — по-процессный замер working set и private commit для всех `browser.exe`,
  пометка корневого процесса, сравнение с физической RAM, вывод `--json`.
- `yc trim` — триммер рабочих наборов через `EmptyWorkingSet`:
  `--once`, `--interval`, `--pressure`, `--min-free-mb`, `--target`, `--dry-run`, `--quiet`.
  Срабатывает по любому из двух условий, на здоровой системе не делает ничего.
- `yc flags` — три пресета (`minimal`, `balanced`, `aggressive`), вывод командной строки
  или генерация `.cmd` launcher'а.
- `yc audit` — размеры 16 директорий профиля с разбивкой по файлам, список расширений
  с именами из `manifest.json`, размер `Preferences`.
- `yc doctor` — путь и размер бинарника, наличие профиля, запущен ли браузер,
  состояние `YandexBrowserService`, память системы.
- `--exe <path>` — глобальный оверрайд пути к `browser.exe`.

### Замеры

| Сценарий | Resident до | После `yc trim --once` |
|---|---:|---:|
| 25 процессов, 9 расширений | 2.70 GB | 90 MB |

Профиль на диске: 4.35 GB, из них 3.01 GB — Service Worker caches, 625 MB — Code Cache.

### Технические решения

- Единственная зависимость — `windows-sys 0.59`. Ручной парсер аргументов, без `clap`.
- `opt-level = "z"`, LTO, `codegen-units = 1`, `panic = "abort"`, `strip` → бинарник ~180 KB.
- Никакого чтения PEB, никаких драйверов, никаких хендлов сверх
  `PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION`.
- Процесс, умерший между снимком и `OpenProcess`, молча пропускается.
