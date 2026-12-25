//! 檢查有沒有新版本。只讀一個記著版號的小檔案，不下載也不執行任何東西。

use crate::app::CalApp;
use crate::sync;
use anyhow::{Context as _, Result, bail, ensure};
use chrono::{DateTime, Duration, Local};
use egui::Context;
use serde::{Deserialize, Serialize};
use std::time::{Duration as StdDuration, Instant};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const PUBLIC: &str =
    "https://github.com/qwe111845/desk-calendar/releases/latest/download/latest.json";
/// 放在執行檔旁邊，一行一個網址，會排在 GitHub 前面。公司版用它指到內網。
const SOURCE_FILE: &str = "update-source.txt";
/// 連不上時隔多久再試。
const RETRY: StdDuration = StdDuration::from_hours(6);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Latest {
    pub version: String,
    /// 下載頁。
    pub page: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Update {
    pub auto: bool,
    pub checked: Option<DateTime<Local>>,
    pub latest: Option<Latest>,
}

impl Default for Update {
    fn default() -> Self {
        Self {
            auto: true,
            checked: None,
            latest: None,
        }
    }
}

fn number(v: &str) -> Option<[u32; 3]> {
    let part: Vec<u32> = v
        .trim()
        .trim_start_matches('v')
        .split('.')
        .map(|x| x.parse().ok())
        .collect::<Option<_>>()?;
    part.try_into().ok()
}

fn newer(v: &str, than: &str) -> bool {
    number(v).zip(number(than)).is_some_and(|(a, b)| a > b)
}

fn host(url: &str) -> Option<&str> {
    url.strip_prefix("https://")?
        .split(['/', '?', '#', '\\'])
        .next()
}

fn sources() -> Vec<String> {
    let file = std::env::current_exe()
        .ok()
        .and_then(|p| std::fs::read_to_string(p.with_file_name(SOURCE_FILE)).ok());
    with_public(&file.unwrap_or_default())
}

fn with_public(file: &str) -> Vec<String> {
    let own = file
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|l| host(l).is_some());
    own.chain([PUBLIC]).map(Into::into).collect()
}

fn read(bytes: &[u8], from: &str) -> Result<Latest> {
    let l: Latest = serde_json::from_slice(bytes).context("版本資訊的格式不對")?;
    ensure!(number(&l.version).is_some(), "版號「{}」看不懂", l.version);
    // 下載頁要和來源在同一個網站，按下去才不會被帶到別的地方。
    ensure!(
        host(&l.page).is_some() && host(&l.page) == host(from),
        "下載頁不在同一個網站"
    );
    Ok(l)
}

/// 依序詢問，第一個有回應的為準：在公司內網用 GitLab，連不到就用 GitHub。
fn check(sources: &[String], get: impl Fn(&str) -> Result<Vec<u8>>) -> Result<Latest> {
    let mut last = None;
    for url in sources {
        match get(url).and_then(|b| read(&b, url)) {
            Ok(l) => return Ok(l),
            Err(e) => last = Some(e),
        }
    }
    match last {
        Some(e) => Err(e),
        None => bail!("沒有設定更新來源"),
    }
}

pub type Answer = Result<Latest, String>;

impl CalApp {
    /// 有比現在新的版本時才有值。
    pub fn new_version(&self) -> Option<&Latest> {
        self.data
            .update
            .latest
            .as_ref()
            .filter(|l| newer(&l.version, VERSION))
    }

    pub fn check_update(&mut self, ctx: &Context) {
        if std::mem::replace(&mut self.checking, true) {
            return;
        }
        self.update_tried = Some(Instant::now());
        let (tx, ctx) = (self.update_tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let answer = check(&sources(), |url| {
                sync::fetch(url, StdDuration::from_secs(15))
            });
            // 接收端只在程式結束時消失，那時結果本來就不需要了。
            let _ = tx.send(answer.map_err(|e| format!("{e:#}")));
            ctx.request_repaint();
        });
    }

    /// 每天一次；連不上就晚點再試，不打擾使用者。
    pub fn check_update_daily(&mut self, ctx: &Context) {
        let u = &self.data.update;
        let due = u
            .checked
            .is_none_or(|t| Local::now() - t > Duration::days(1));
        if u.auto && due && self.update_tried.is_none_or(|t| t.elapsed() > RETRY) {
            self.check_update(ctx);
        }
    }

    pub fn apply_update(&mut self, answer: Answer) {
        self.checking = false;
        match answer {
            Ok(l) => {
                let fresh =
                    self.data.update.latest.as_ref() != Some(&l) && newer(&l.version, VERSION);
                if fresh {
                    self.notify(format!("有新版 {}，到「設定 → 備份與更新」下載", l.version));
                }
                self.data.update.checked = Some(Local::now());
                self.data.update.latest = Some(l);
                self.update_error = None;
                self.save();
            }
            Err(e) => self.update_error = Some(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Data;
    use anyhow::anyhow;

    const INSIDE: &str = "https://git.example/x/-/releases/permalink/latest/downloads/latest.json";

    fn json(version: &str, page: &str) -> Vec<u8> {
        format!(r#"{{"version":"{version}","page":"{page}"}}"#).into_bytes()
    }

    #[test]
    fn compares_numbers_not_text() {
        assert!(newer("1.10.0", "1.9.9") && newer("v2.0.0", "1.9.9") && newer("1.4.1", "1.4.0"));
        assert!(
            !newer("1.4.0", "1.4.0")
                && !newer("1.3.9", "1.4.0")
                && !newer("1.5", "1.4.0")
                && !newer("新版", "1.4.0")
        );
    }

    #[test]
    fn company_source_first_then_public() {
        let list = with_public(&format!(
            "\u{feff}{INSIDE}\r\n\r\nhttp://plain.example/a.json\r\nC:\\x.json"
        ));
        assert_eq!(list, [INSIDE, PUBLIC], "只收 https");
        assert_eq!(with_public(""), [PUBLIC]);

        let (inside, outside) = (
            json("1.5.0", "https://git.example/x"),
            json("1.6.0", "https://github.com/a/b"),
        );
        let at = |url: &str| {
            if url == INSIDE {
                inside.clone()
            } else {
                outside.clone()
            }
        };
        assert_eq!(
            check(&list, |u| Ok(at(u))).unwrap().version,
            "1.5.0",
            "在內網就以內網為準"
        );
        let away = |u: &str| {
            if u == INSIDE {
                Err(anyhow!("找不到主機"))
            } else {
                Ok(at(u))
            }
        };
        assert_eq!(
            check(&list, away).unwrap().version,
            "1.6.0",
            "不在公司就改用 GitHub"
        );
        assert!(check(&list, |_| Err(anyhow!("離線"))).is_err());
    }

    #[test]
    fn rejects_strange_answers() {
        for (version, page) in [
            ("1.5.0", "https://evil.example/x"),
            ("1.5.0", "https://git.example@evil.example/x"),
            ("1.5.0", "http://git.example/x"),
            ("1.5.0", "file:///c:/x.exe"),
            ("最新", "https://git.example/x"),
        ] {
            assert!(
                read(&json(version, page), INSIDE).is_err(),
                "{version} {page}"
            );
        }
        assert!(read(b"<html>login</html>", INSIDE).is_err());
        assert!(read(&json("1.5.0", "https://git.example/x"), INSIDE).is_ok());
    }

    #[test]
    fn remembers_the_answer_and_stays_quiet_offline() {
        let mut a = CalApp::new(Data::default(), None, None);
        a.checking = true;
        a.apply_update(Err("離線".into()));
        assert!(!a.checking && a.new_version().is_none() && a.data.update.checked.is_none());
        a.apply_update(Ok(Latest {
            version: "99.0.0".into(),
            page: "https://github.com/a/b".into(),
        }));
        assert_eq!(a.new_version().unwrap().version, "99.0.0");
        assert!(a.data.update.checked.is_some() && a.update_error.is_none());
        a.apply_update(Ok(Latest {
            version: VERSION.into(),
            page: "https://github.com/a/b".into(),
        }));
        assert!(a.new_version().is_none(), "已經是最新版");
    }
}
