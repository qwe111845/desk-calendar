//! 讀入外部檔案：依內容判斷是 ICS 還是 CSV，檔案匯入與網址訂閱共用。

use crate::model::Parsed;
use crate::{csv_import, ics};
use anyhow::{Context as _, Result, bail};
use std::path::Path;

const MAX_FILE: u64 = 20 * 1024 * 1024;

pub fn read_file(path: &Path) -> Result<Parsed> {
    let size = std::fs::metadata(path).context("無法讀取檔案")?.len();
    if size > MAX_FILE {
        bail!("檔案超過 20 MB");
    }
    parse(&std::fs::read(path).context("無法讀取檔案")?)
}

pub fn parse(bytes: &[u8]) -> Result<Parsed> {
    if bytes.starts_with(b"PK") || bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]) {
        bail!("這是 Excel 檔，請先在 Excel 另存成「CSV UTF-8（逗號分隔）」再匯入");
    }
    let text = csv_import::decode(bytes);
    let head = text.trim_start();
    if head.starts_with('<') {
        bail!("內容是網頁，不是行事曆檔（可能是登入頁面或網址錯誤）");
    }
    if head
        .get(..15)
        .is_some_and(|h| h.eq_ignore_ascii_case("BEGIN:VCALENDAR"))
    {
        ics::parse(bytes)
    } else {
        csv_import::parse(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_content() {
        assert!(
            parse(b"PK\x03\x04")
                .unwrap_err()
                .to_string()
                .contains("CSV UTF-8")
        );
        assert!(
            parse(b" <!DOCTYPE html><html>login</html>")
                .unwrap_err()
                .to_string()
                .contains("登入頁面")
        );
        assert_eq!(
            parse("日期,標題\n2027/3/2,廠慶\n".as_bytes())
                .unwrap()
                .events
                .len(),
            1
        );
        let ics = b"BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nDTSTART;VALUE=DATE:20270101\r\nEND:VEVENT\r\nEND:VCALENDAR";
        assert_eq!(parse(ics).unwrap().events.len(), 1);
        // 開頭是中文時，前 15 個位元組不會剛好切在字的邊界。
        assert!(parse("行事曆行事曆行事曆".as_bytes()).is_err());
    }
}
