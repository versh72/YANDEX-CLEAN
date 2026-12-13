//! `yc fork` — a self-contained copy of the browser, rebuilt around the Rust
//! engine instead of Chromium.
//!
//! The output is a directory you can move, zip, or put on a desktop:
//!
//! ```text
//! YandexFork\
//!   YandexFork.exe   the Rust engine (a copy of yc-browser)
//!   home.html        generated from the live profile: bookmarks, history, extensions
//!   start.cmd        double-click launcher, opens home.html
//!   README.txt       what this is and where the numbers come from
//! ```
//!
//! It reads the existing profile — it never writes to it. There is no share
//! of state with the installed browser, so nothing here can corrupt a profile.

use crate::port;
use crate::report;
use std::fs;
use std::path::{Path, PathBuf};

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Host part only, so a long URL does not push the layout around.
fn host_of(url: &str) -> String {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    let cut = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    rest[..cut].to_string()
}

fn page_html(export: &port::Export, profile: &str, source: &Path) -> String {
    let mut body = String::new();

    body.push_str("<h1>Yandex Fork</h1>\n");
    body.push_str(
        "<p class=\"lead\">Этот браузер собран на Rust. Ниже — твои настоящие данные, \
         прочитанные из профиля Яндекс Браузера только на чтение.</p>\n",
    );

    // One paragraph per figure. The engine's block layout is young, and a
    // stack of nested divs collides; a plain paragraph renders exactly once.
    body.push_str(&format!(
        "<p class=\"stat\"><b>{}</b> закладок</p>\n",
        export.bookmarks.len()
    ));
    body.push_str(&format!(
        "<p class=\"stat\"><b>{}</b> записей истории</p>\n",
        export.history.len()
    ));
    body.push_str(&format!(
        "<p class=\"stat\"><b>{}</b> расширений</p>\n",
        export.extensions.len()
    ));

    body.push_str("<h2>Закладки</h2>\n");
    if export.bookmarks.is_empty() {
        body.push_str("<p>В профиле нет закладок.</p>\n");
    } else {
        body.push_str("<ul>\n");
        for name in export.bookmarks.iter().take(60) {
            body.push_str(&format!(
                "<li><b>{}</b><br><code>{}</code></li>\n",
                escape(&name.name),
                escape(&host_of(&name.url))
            ));
        }
        body.push_str("</ul>\n");
        if export.bookmarks.len() > 60 {
            body.push_str(&format!(
                "<p>…и ещё {} закладок</p>\n",
                export.bookmarks.len() - 60
            ));
        }
    }

    body.push_str("<h2>Последние адреса</h2>\n");
    if export.history.is_empty() {
        body.push_str("<p>История не прочитана.</p>\n");
    } else {
        body.push_str("<ol>\n");
        for (url, visits) in export.history.iter().take(40) {
            body.push_str(&format!(
                "<li><code>{}</code> — {} визит(ов)</li>\n",
                escape(&host_of(url)),
                visits
            ));
        }
        body.push_str("</ol>\n");
    }

    body.push_str("<h2>Расширения</h2>\n");
    if export.extensions.is_empty() {
        body.push_str("<p>Расширений нет.</p>\n");
    } else {
        body.push_str("<ul>\n");
        for ext in export.extensions.iter().take(24) {
            body.push_str(&format!(
                "<li><b>{}</b> — версия {}, <code>{}</code></li>\n",
                escape(&ext.name),
                escape(&ext.version),
                escape(&ext.id)
            ));
        }
        body.push_str("</ul>\n");
    }

    // A full path does not wrap inside a code span, so only the tail is shown.
    let tail: String = {
        let parts: Vec<String> = source
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        parts[parts.len().saturating_sub(2)..].join("\\")
    };
    body.push_str(&format!(
        "<h2>Откуда это</h2>\n<p><code>...\\{}</code></p>\n<p>Профиль: <b>{}</b>. \
         Файлы читались только на чтение, ни один байт не записан.</p>\n",
        escape(&tail),
        escape(profile)
    ));

    format!(
        r#"<!doctype html>
<html>
<head>
<title>Yandex Fork — Rust engine</title>
<style>
body {{ background: #ffffff; color: #1a1a1a; margin: 24px; }}
h1 {{ font-size: 32px; color: #c00; margin-bottom: 4px; }}
h2 {{ font-size: 20px; color: #333; margin-top: 28px; border-bottom: 1px solid #ddd; }}
.lead {{ font-size: 15px; color: #444; }}
.stat {{ margin: 16px 0; }}
.stat {{ border: 1px solid #ddd; background: #fafafa; padding: 8px; }}
.stat b {{ font-size: 26px; color: #c00; }}
ul, ol {{ padding-left: 22px; }}
li {{ margin-bottom: 10px; }}
code {{ background: #f2f2f2; color: #0a5; }}
</style>
</head>
<body>
{body}
</body>
</html>
"#
    )
}

fn readme_text(profile: &str, source: &Path) -> String {
    format!(
        "Yandex Fork — браузер на Rust

Это отдельная папка с отдельным бинарником. Внутри — движок из репозитория
YANDEX-CLEAN: HTML, CSS, вёрстка и растр написаны на Rust с нуля. Chromium
в этой папке нет.

  YandexFork.exe   запускать этот файл (или start.cmd)
  home.html        стартовая страница, собрана из твоего профиля
  start.cmd        двойной клик

Данные: {profile}
Источник: {source}

Профиль читался только на чтение. Этот браузер ничего не записывает в
установленный Яндекс Браузер и не мешает ему работать.

Что уже умеет: открывать локальные HTML-файлы и http://, прокручивать
страницу колесом и клавишами, рисовать текст, рамки, списки и фоны.
Чего пока не умеет: JavaScript, https://, картинки.
",
        profile = profile,
        source = source.display()
    )
}

fn find_engine() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    for name in ["yc-browser.exe", "YandexFork.exe"] {
        let candidate = dir.join(name);
        if candidate.exists() {
            return Some(candidate);
        }
    }
    None
}

pub fn cmd_fork(user_data: &Path, profile: &str, out: &str, json: bool) -> Result<(), String> {
    let engine = find_engine().ok_or_else(|| {
        "yc-browser.exe not found next to yc.exe — build it with \
         `cargo build --release -p yc-engine`"
            .to_string()
    })?;

    let dest = PathBuf::from(out);
    fs::create_dir_all(&dest).map_err(|e| format!("cannot create {}: {e}", dest.display()))?;

    let export = port::collect(user_data, profile, 0);
    let home = dest.join("home.html");
    fs::write(&home, page_html(&export, profile, user_data))
        .map_err(|e| format!("cannot write {}: {e}", home.display()))?;

    let binary = dest.join("YandexFork.exe");
    fs::copy(&engine, &binary)
        .map_err(|e| format!("cannot copy engine to {}: {e}", binary.display()))?;

    let cmd = dest.join("start.cmd");
    fs::write(
        &cmd,
        "@echo off\r\ncd /d \"%~dp0\"\r\nstart \"\" YandexFork.exe home.html\r\n",
    )
    .map_err(|e| format!("cannot write {}: {e}", cmd.display()))?;

    let readme = dest.join("README.txt");
    fs::write(&readme, readme_text(profile, user_data))
        .map_err(|e| format!("cannot write {}: {e}", readme.display()))?;

    if json {
        println!(
            "{{\"out\":\"{}\",\"bookmarks\":{},\"history\":{},\"extensions\":{},\"binary\":\"{}\"}}",
            dest.display().to_string().replace('\\', "\\\\"),
            export.bookmarks.len(),
            export.history.len(),
            export.extensions.len(),
            binary.display().to_string().replace('\\', "\\\\")
        );
        return Ok(());
    }

    report::header("Fork");
    println!("  {:<12} {}", "folder", dest.display());
    println!(
        "  {:<12} {}",
        "engine",
        report::bytes(fs::metadata(&binary).map(|m| m.len()).unwrap_or(0))
    );
    println!("  {:<12} {}", "bookmarks", export.bookmarks.len());
    println!("  {:<12} {}", "history", export.history.len());
    println!("  {:<12} {}", "extensions", export.extensions.len());
    println!();
    println!("  launch: {}\\start.cmd", dest.display());
    println!("  the installed browser was read, never written");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_of_strips_path_and_scheme() {
        assert_eq!(host_of("https://yandex.ru/maps?id=1"), "yandex.ru");
        assert_eq!(host_of("http://github.com"), "github.com");
        assert_eq!(host_of("file:///C:/x.html"), "file:");
    }

    #[test]
    fn escape_handles_markup() {
        assert_eq!(escape("<b>&\""), "&lt;b&gt;&amp;&quot;");
    }
}
