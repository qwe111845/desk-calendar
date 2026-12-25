//! 背景更新：訂閱的網址或共用檔案，以及行政機關辦公日曆表。

use crate::model::{DayMark, Parsed};
use crate::{csv_import, import};
use anyhow::{Context as _, Result, bail};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc::Sender;
use std::time::Duration;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

/// 政府資料開放平臺資料集 14718「中華民國政府行政機關辦公日曆表」。
const DATASET: &str = "https://data.gov.tw/api/v2/rest/dataset/14718";
const MAX_BYTES: u64 = 20 * 1024 * 1024;
const PATIENCE: Duration = Duration::from_secs(40);

pub enum Payload {
    Calendar(Parsed),
    Days(Vec<DayMark>),
}

pub struct Done {
    pub source_id: String,
    pub result: Result<Payload, String>,
}

fn agent(limit: Duration) -> ureq::Agent {
    // 用 Windows 內建的 TLS 與憑證庫，公司自簽的中繼憑證才會被信任。
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(limit))
        .build()
        .into()
}

/// 下載小檔案，最多等 `limit`。
pub fn fetch(url: &str, limit: Duration) -> Result<Vec<u8>> {
    get(&agent(limit), url)
}

fn get(agent: &ureq::Agent, url: &str) -> Result<Vec<u8>> {
    let mut res = agent.get(url).call()?;
    Ok(res
        .body_mut()
        .with_config()
        .limit(MAX_BYTES)
        .read_to_vec()?)
}

/// 本機或網路磁碟上的檔案，例如 `\\伺服器\共用\待辦.csv`。
pub fn is_file(url: &str) -> bool {
    Path::new(url).is_absolute()
}

/// `webcal://` 是行事曆訂閱的慣用寫法，實際走 https。
pub fn normalize_url(url: &str) -> Result<String> {
    // 檔案總管「複製路徑」會帶引號。
    let url = url.trim().trim_matches('"');
    if is_file(url) {
        return Ok(url.to_owned());
    }
    let url = match url.split_once("://") {
        Some((s, rest)) if s.eq_ignore_ascii_case("webcal") => format!("https://{rest}"),
        Some((s, _)) if s.eq_ignore_ascii_case("https") || s.eq_ignore_ascii_case("http") => {
            url.to_owned()
        }
        _ => bail!("請填 https:// 開頭的網址，或 \\\\伺服器\\資料夾\\檔名 這類完整路徑"),
    };
    Ok(url)
}

/// 從資料集清單挑出每個年度最新的一份（同年度可能有修正版）。
fn pick_resources(meta: &serde_json::Value) -> BTreeMap<i32, String> {
    let mut best: BTreeMap<i32, (String, String)> = BTreeMap::new();
    for r in meta["result"]["distribution"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let (Some(name), Some(url)) = (
            r["resourceDescription"].as_str(),
            r["resourceDownloadUrl"].as_str(),
        ) else {
            continue;
        };
        if name.contains("Google") || !url.starts_with("https://www.dgpa.gov.tw/") {
            continue;
        }
        let Some(year) = name
            .split('年')
            .next()
            .and_then(|y| y.trim().parse::<i32>().ok())
        else {
            continue;
        };
        // 路徑含上傳年月，例如 dgpa/files/202510/xxx.csv
        let stamp = url
            .split("files/")
            .nth(1)
            .and_then(|s| s.get(..6))
            .unwrap_or_default()
            .to_owned();
        if best.get(&year).is_none_or(|(s, _)| *s <= stamp) {
            best.insert(year, (stamp, url.to_owned()));
        }
    }
    best.into_iter().map(|(y, (_, u))| (y + 1911, u)).collect()
}

/// 下載 `from_year` 起所有已公布年度的辦公日曆。
pub fn fetch_holidays(from_year: i32) -> Result<Vec<DayMark>> {
    let agent = agent(PATIENCE);
    let meta =
        serde_json::from_slice(&get(&agent, DATASET).context("無法連線到政府資料開放平臺")?)?;
    let mut days = vec![];
    for (year, url) in pick_resources(&meta).range(from_year..) {
        let bytes = get(&agent, url).with_context(|| format!("無法下載 {year} 年辦公日曆"))?;
        let parsed =
            csv_import::parse(&bytes).with_context(|| format!("{year} 年辦公日曆格式不符"))?;
        if parsed.days.len() < 365 {
            bail!("{year} 年辦公日曆只有 {} 天，資料不完整", parsed.days.len());
        }
        days.extend(parsed.days);
    }
    if days.is_empty() {
        bail!("資料集裡找不到 {from_year} 年以後的辦公日曆");
    }
    Ok(days)
}

/// 讀取訂閱的行事曆、待辦、放假日或農民曆。
pub fn fetch_calendar(url: &str) -> Result<Parsed> {
    if is_file(url) {
        import::read_file(Path::new(url))
    } else {
        import::parse(&fetch(url, PATIENCE)?)
    }
}

#[cfg(test)]
pub fn download(url: &str) -> Result<Vec<u8>> {
    fetch(url, PATIENCE)
}

pub fn spawn(
    source_id: String,
    job: impl FnOnce() -> Result<Payload> + Send + 'static,
    tx: Sender<Done>,
    wake: impl FnOnce() + Send + 'static,
) {
    std::thread::spawn(move || {
        let result = job().map_err(|e| format!("{e:#}"));
        // 接收端只在程式結束時消失，那時結果本來就不需要了。
        let _ = tx.send(Done { source_id, result });
        wake();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Datelike;

    #[test]
    fn urls() {
        assert_eq!(
            normalize_url(" webcal://a.b/c.ics ").unwrap(),
            "https://a.b/c.ics"
        );
        assert_eq!(normalize_url("https://a/c").unwrap(), "https://a/c");
        assert!(normalize_url("file:///c:/x.ics").is_err() && normalize_url("a.ics").is_err());
        assert_eq!(
            normalize_url("\"\\\\srv\\共用\\待辦.csv\"").unwrap(),
            "\\\\srv\\共用\\待辦.csv"
        );
        assert!(is_file("C:\\a.ics") && !is_file("https://a/c") && !is_file("待辦.csv"));
    }

    #[test]
    fn picks_latest_revision_and_skips_google_and_foreign_hosts() {
        let r = |n: &str, u: &str| serde_json::json!({"resourceDescription": n, "resourceDownloadUrl": u});
        let base = "https://www.dgpa.gov.tw/FileConversion?filename=dgpa/files";
        let meta = serde_json::json!({"result": {"distribution": [
            r("114年中華民國政府行政機關辦公日曆表", &format!("{base}/202407/a.csv")),
            r("114年中華民國政府行政機關辦公日曆表(1141020更新)", &format!("{base}/202510/b.csv")),
            r("114年中華民國政府行政機關辦公日曆表_Google行事曆專用(修正版)", &format!("{base}/202512/g.csv")),
            r("115年中華民國政府行政機關辦公日曆表", "https://evil.example/files/202506/c.csv"),
            r("116年中華民國政府行政機關辦公日曆表", &format!("{base}/202607/d.csv")),
        ]}});
        let got = pick_resources(&meta);
        assert_eq!(got.keys().copied().collect::<Vec<_>>(), [2025, 2027]);
        assert!(got[&2025].ends_with("202510/b.csv"));
    }

    /// 連線測試，需要網路：`cargo test -- --ignored`
    #[test]
    #[ignore = "需要網路"]
    fn live_holidays_match_bundled() {
        let live = fetch_holidays(2026).unwrap();
        for d in csv_import::bundled_holidays() {
            assert!(live.contains(&d), "{} 與官方現行版不同", d.date);
        }
        assert!(
            fetch_holidays(2025)
                .unwrap()
                .iter()
                .any(|d| d.date.year() == 2025),
            "Big5 修正版"
        );
    }
}
