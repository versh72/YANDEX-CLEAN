# Участие

## Сборка

```powershell
rustup target add x86_64-pc-windows-msvc
cargo build --release
cargo clippy --all-targets -- -D warnings
cargo fmt --all
```

Нужен MSVC linker: ставится вместе с **Visual Studio Build Tools 2022** (workload
«Desktop development with C++»). Без него `cargo build` упадёт на этапе линковки,
а не компиляции.

## Структура

| Файл | Ответственность |
|---|---|
| `src/main.rs` | диспетчер команд, реализации `report` / `trim` / `flags` / `audit` / `doctor` |
| `src/cli.rs` | парсер аргументов, дефолтные пути |
| `src/mem.rs` | `GlobalMemoryStatusEx` → `MemInfo` |
| `src/proc.rs` | `CreateToolhelp32Snapshot`, `K32GetProcessMemoryInfo`, `EmptyWorkingSet` |
| `src/flags.rs` | пресеты флагов, генерация launcher'а |
| `src/profile.rs` | обход `User Data`, размеры директорий, расширения |
| `src/report.rs` | форматирование: бары, таблицы, байты |

Правила, которые не обсуждаются:

- **Ноль новых зависимостей без причины.** Если фича требует крейта на 40 транзитивных
  пакетов — сначала обсуждение в issue.
- **Никакого `unsafe` вне Win32-вызовов.** Каждый `unsafe` блок обязан иметь
  `// SAFETY:` комментарий, объясняющий инвариант.
- **Ошибка Win32 — это значение, а не паника.** Процесс умирает, доступ запрещён,
  снапшот не создался — все три случая нормальны и обрабатываются молча или
  сообщением в stderr.
- **Никаких цветовых escape-последовательностей.** Вывод должен быть идентичен в
  conhost, Windows Terminal и в перенаправленном пайпе.

## Добавить флаг в пресет

1. Проверь, что флаг существует в текущей ветке Chromium: `yandex://version` показывает
   версию, `chromium/src/chrome/common/chrome_switches.cc` — список.
2. Убедись, что он не applies только при `--enable-features`.
3. Добавь в `flags.rs` в нужный уровень (не забывай, что `aggressive` — надмножество
   `balanced`, а `balanced` — надмножество `minimal`).
4. Одной строкой в `notes()` опиши, чем флаг платит: что сломается или изменится.
5. Замерь: `yc report` до и после холодного старта с новым флагом, цифры в PR.

## Pull request

- Один PR — одна тема.
- `cargo fmt` и `cargo clippy -- -D warnings` должны быть чистыми: CI это проверяет.
- Если меняется поведение — обнови `CHANGELOG.md` под `[Unreleased]`.
- Если меняются цифры в README (замеры) — укажи версию Яндекса, объём RAM и число
  расширений, иначе цифру нельзя воспроизвести.

## Баг-репорт

Приложи вывод:

```powershell
yc --version
yc doctor
yc report
(Get-Item "C:\Program Files\Yandex\YandexBrowser\Application\browser.exe").VersionInfo.FileVersion
```
