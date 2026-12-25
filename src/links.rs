//! 從標題、地點與備註找出可以點開的網址。

/// 線上會議的網站；邀請信裡常先寫說明網頁，會議本身要排在前面。
const MEETINGS: [&str; 8] = [
    "teams.microsoft.com",
    "teams.live.com",
    "teams.cloud.microsoft",
    "meet.google.com",
    "zoom.us",
    "webex.com",
    "gotomeeting.com",
    "whereby.com",
];

#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub url: String,
    /// 真正會連到的主機，讓人點之前看得到去哪裡。
    pub host: String,
    pub meeting: bool,
}

impl Link {
    /// 只接受 http 與 https：內容可能來自別人的行事曆，不能讓它開檔案或執行程式。
    fn parse(raw: &str) -> Option<Self> {
        let url = if starts(raw, "www.") {
            format!("https://{raw}")
        } else {
            raw.to_owned()
        };
        let rest = ["https://", "http://"]
            .iter()
            .find(|s| starts(&url, s))
            .map(|s| &url[s.len()..])?;
        let authority = rest.split(['/', '?', '#', '\\']).next()?;
        // 「https://公司網址@別的網站」實際上會連到 @ 後面。
        let host = authority.rsplit('@').next()?.to_ascii_lowercase();
        let name = host.split(':').next()?;
        if !name.contains(|c: char| c.is_ascii_alphanumeric()) {
            return None;
        }
        let meeting = MEETINGS.iter().any(|m| {
            name.strip_suffix(m)
                .is_some_and(|x| x.is_empty() || x.ends_with('.'))
        });
        Some(Self { url, host, meeting })
    }

    pub fn label(&self) -> String {
        format!(
            "{}　{}",
            if self.meeting {
                "加入會議"
            } else {
                "開啟連結"
            },
            self.host
        )
    }
}

fn starts(s: &str, head: &str) -> bool {
    s.get(..head.len())
        .is_some_and(|x| x.eq_ignore_ascii_case(head))
}

/// 依出現順序找出網址，去掉重複的；線上會議排在最前面。
pub fn find(texts: &[&str]) -> Vec<Link> {
    let mut out: Vec<Link> = vec![];
    for text in texts {
        let mut from = 0;
        while let Some(at) = text[from..]
            .char_indices()
            .map(|(k, _)| from + k)
            .find(|k| {
                let fresh = !text[..*k].ends_with(|c: char| c.is_ascii_alphanumeric());
                fresh
                    && ["https://", "http://", "www."]
                        .iter()
                        .any(|h| starts(&text[*k..], h))
            })
        {
            // 網址只會有這些字元；中文、空白與角括號代表已經結束。
            let stop = |c: char| !c.is_ascii_graphic() || "<>\"`{}|^\\".contains(c);
            let end = text[at..].find(stop).map_or(text.len(), |k| at + k);
            let link = Link::parse(trim_end(&text[at..end]));
            out.extend(link.filter(|l| out.iter().all(|o| o.url != l.url)));
            from = end;
        }
    }
    out.sort_by_key(|l| !l.meeting);
    out
}

/// 去掉句尾的標點；右括號只有在網址裡沒有對應的左括號時才算標點。
fn trim_end(mut s: &str) -> &str {
    loop {
        let open = |a: char, b: char| s.matches(a).count() < s.matches(b).count();
        let cut = s.ends_with(['.', ',', ';', ':', '!', '?', '\'', '*'])
            || (s.ends_with(')') && open('(', ')'))
            || (s.ends_with(']') && open('[', ']'));
        if !cut {
            return s;
        }
        s = &s[..s.len() - 1];
    }
}

/// 把來源另外附的網址接在備註後面；內容裡已經有的就不重複。
pub fn append<'a>(notes: &mut String, others: &str, urls: impl Iterator<Item = &'a str>) {
    for u in urls.map(str::trim) {
        if Link::parse(u).is_some() && !notes.contains(u) && !others.contains(u) {
            if !notes.is_empty() {
                notes.push('\n');
            }
            notes.push_str(u);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn urls(s: &str) -> Vec<String> {
        find(&[s]).into_iter().map(|l| l.url).collect()
    }

    #[test]
    fn finds_urls_inside_chinese_text() {
        assert_eq!(
            urls("請看https://intra.example.com/a?b=1&c=2#d，謝謝"),
            ["https://intra.example.com/a?b=1&c=2#d"]
        );
        assert_eq!(
            urls("（見 http://a.tw/x）。 www.b.com.tw/頁"),
            ["http://a.tw/x", "https://www.b.com.tw/"]
        );
        assert_eq!(
            urls("See https://a.com/wiki/X_(y). (https://a.com/z)"),
            ["https://a.com/wiki/X_(y)", "https://a.com/z"]
        );
        assert_eq!(
            urls("HTTPS://A.com/x 和 https://a.com/1 https://a.com/1"),
            ["HTTPS://A.com/x", "https://a.com/1"]
        );
        assert!(urls("沒有網址 xhttps://a.com awww.b http:// https:/// www.").is_empty());
        // 登入資訊寫在網址裡也找得到，而且顯示真正的主機。
        assert_eq!(
            find(&["https://bank.com@evil.example:8080/x"])[0].host,
            "evil.example:8080"
        );
    }

    #[test]
    fn only_web_addresses_can_be_opened() {
        for bad in [
            "file:///C:/x.exe",
            "javascript:alert(1)",
            r"\\server\share\a.exe",
            "ms-settings:",
            "ftp://a.com/x",
        ] {
            assert!(urls(bad).is_empty(), "{bad}");
        }
    }

    #[test]
    fn meeting_comes_before_help_pages() {
        let teams = "Microsoft Teams 需要協助嗎?<https://aka.ms/JoinTeamsMeeting?omkt=zh-TW>\n立即加入會議<https://teams.microsoft.com/meet/123?p=abc>";
        let l = find(&["週會", "三樓", teams]);
        assert_eq!(
            (l[0].host.as_str(), l[0].meeting),
            ("teams.microsoft.com", true)
        );
        assert_eq!((l[1].host.as_str(), l[1].meeting), ("aka.ms", false));
        assert!(find(&["https://us02web.zoom.us/j/1"])[0].meeting);
        // 名稱相似的網站不算。
        assert!(!find(&["https://notzoom.us/j/1"])[0].meeting);
        assert_eq!(l[0].label(), "加入會議　teams.microsoft.com");
    }

    #[test]
    fn appending_skips_known_and_unsafe_ones() {
        let mut n = "議程 https://a.com/1".to_owned();
        append(
            &mut n,
            "https://b.com",
            [
                "https://a.com/1",
                "https://b.com",
                "file:///x",
                " https://c.com/2 ",
            ]
            .into_iter(),
        );
        assert_eq!(n, "議程 https://a.com/1\nhttps://c.com/2");
    }
}
