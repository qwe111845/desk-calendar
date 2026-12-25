//! 每日備份、還原，以及整份搬到別台電腦。

use crate::app::{CalApp, Modal};
use crate::dialogs::close_header;
use crate::editor::weekday_name;
use crate::model::{Data, Store, read};
use crate::theme::{self, Pal, small};
use anyhow::{Context as _, Result};
use chrono::{Datelike, NaiveDate};
use egui::Ui;
use std::fs;
use std::path::{Path, PathBuf};

pub const KEEP_DAYS: usize = 14;
/// 還原會蓋掉現在的內容，所以先另存成這個檔。
const BEFORE: &str = "before-restore.json";

pub struct Backup {
    pub path: PathBuf,
    /// 例如「12/24（四）」。
    pub name: String,
    pub contents: String,
}

fn date_of(p: &Path) -> Option<NaiveDate> {
    (p.extension()? == "json")
        .then(|| p.file_stem()?.to_str()?.parse().ok())
        .flatten()
}

/// 由新到舊的每日備份；不是日期檔名的不算，也就不會被清掉。
fn dated(dir: &Path) -> Vec<(NaiveDate, PathBuf)> {
    let files = fs::read_dir(dir).into_iter().flatten().flatten();
    let mut all: Vec<_> = files
        .filter_map(|f| Some((date_of(&f.path())?, f.path())))
        .collect();
    all.sort_by(|a, b| b.cmp(a));
    all
}

/// 先寫成暫存檔再換名，中途斷掉不會留下半個備份。
fn copy(from: &Path, to: &Path) -> Result<()> {
    let tmp = to.with_extension("tmp");
    fs::copy(from, &tmp).with_context(|| format!("無法寫入 {}", tmp.display()))?;
    fs::rename(&tmp, to).with_context(|| format!("無法寫入 {}", to.display()))
}

/// 自己建立的內容有多少，讓人分得出要還原哪一份。
fn contents(d: &Data) -> String {
    let own = || d.events.iter().filter(|e| e.source.is_none());
    let todos = own().filter(|e| e.todo).count();
    format!("行程 {}、待辦 {todos}", own().count() - todos)
}

impl Store {
    fn backups_dir(&self) -> PathBuf {
        self.dir().join("backups")
    }

    /// 當天第一次存檔前，把原本的內容留一份；只保留最近幾天。
    pub fn backup_today(&self, today: NaiveDate) -> Result<()> {
        let dir = self.backups_dir();
        let to = dir.join(format!("{today}.json"));
        // 讀不回來的檔不值得留，也不能擠掉好的備份。
        if to.exists() || read(self.path()).is_err() {
            return Ok(());
        }
        fs::create_dir_all(&dir).with_context(|| format!("無法建立資料夾 {}", dir.display()))?;
        copy(self.path(), &to)?;
        for (_, old) in dated(&dir).into_iter().skip(KEEP_DAYS) {
            fs::remove_file(&old).with_context(|| format!("無法刪除舊備份 {}", old.display()))?;
        }
        Ok(())
    }

    fn keep_before_restore(&self) -> Result<()> {
        fs::create_dir_all(self.backups_dir())?;
        copy(self.path(), &self.backups_dir().join(BEFORE))
    }

    /// 可以還原的備份，由新到舊；讀不回來的不列。
    pub fn backups(&self) -> Vec<Backup> {
        let dir = self.backups_dir();
        let day =
            |d: NaiveDate| format!("{}（{}）", d.format("%-m/%-d"), weekday_name(d.weekday()));
        let before = [("上次還原之前".to_owned(), dir.join(BEFORE))];
        let all = before
            .into_iter()
            .chain(dated(&dir).into_iter().map(|(d, p)| (day(d), p)));
        all.filter_map(|(name, path)| {
            Some(Backup {
                contents: contents(&read(&path).ok()?),
                name,
                path,
            })
        })
        .collect()
    }
}

/// 還原前的確認。
pub struct RestoreDraft {
    name: String,
    contents: String,
    data: Box<Data>,
}

impl CalApp {
    /// 讀出備份並詢問要不要還原。
    pub fn ask_restore(&mut self, path: &Path, name: String) {
        match read(path) {
            Ok(d) => self.open_restore(RestoreDraft {
                name,
                contents: contents(&d),
                data: Box::new(d),
            }),
            Err(e) => self.error(format!("這個檔案不是桌面行事曆的備份，或是已經損壞：{e:#}")),
        }
    }

    /// 把全部內容存成一個檔案。
    pub fn export_all(&mut self, path: &Path) {
        self.data.stash();
        let done = serde_json::to_vec_pretty(&self.data)
            .map_err(Into::into)
            .and_then(|b| Ok(fs::write(path, b)?));
        match done {
            Ok(()) => self.notify(format!("已備份到 {}", path.display())),
            Err::<(), anyhow::Error>(e) => self.error(format!("備份失敗：{e:#}")),
        }
    }

    pub fn restore(&mut self, data: Data) {
        self.save();
        if let Some(s) = &self.store
            && let Err(e) = s.keep_before_restore()
        {
            // 留不住現在的內容就不還原，免得兩邊都沒有。
            self.error(format!("現在的內容沒辦法另存，所以沒有還原：{e:#}"));
            return;
        }
        self.data.take_over(data);
        self.forget();
        self.touch();
        self.notify("已還原。想換回來，選「上次還原之前」");
    }

    pub fn restore_ui(&mut self, ui: &mut Ui, d: RestoreDraft) -> Option<Modal> {
        let p = Pal::of(ui);
        ui.set_width(380.0_f32.min(ui.ctx().content_rect().width() - 60.0));
        let mut close = close_header(ui, "還原備份");
        ui.label(format!("要換成「{}」的內容嗎？", d.name));
        ui.label(format!("裡面有{}。", d.contents));
        ui.label(small(
            &p,
            "行程、待辦、標籤、來源與設定檔都會換掉。現在的內容會先另存，之後可以再換回來。",
        ));
        ui.add_space(4.0);
        let mut go = false;
        ui.horizontal(|ui| {
            go = ui.add(theme::primary(ui, "還原")).clicked();
            close |= ui.button("取消").clicked();
        });
        if go {
            self.restore(*d.data);
            return None;
        }
        (!close).then_some(Modal::Restore(d))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Event, new_id};
    use chrono::Days;

    fn day(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    fn with(title: &str) -> Data {
        Data {
            events: vec![Event {
                title: title.into(),
                todo: true,
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn one_copy_a_day_and_only_recent_days() {
        let dir = std::env::temp_dir().join(format!("deskcal-{}", new_id()));
        let store = Store::new(&dir).unwrap();
        let first = day("2026-12-01");
        store.backup_today(first).unwrap();
        assert!(store.backups().is_empty(), "還沒有資料檔時沒有東西可以備份");
        for k in 0..20 {
            let today = first + Days::new(k);
            for text in [format!("第 {k} 天早上"), format!("第 {k} 天晚上")] {
                store.backup_today(today).unwrap();
                store.save(&with(&text)).unwrap();
            }
        }
        fs::write(dir.join("backups/我的筆記.json"), "x").unwrap();
        let days = dated(&dir.join("backups"));
        assert_eq!(days.len(), KEEP_DAYS);
        assert_eq!(
            (days[0].0, days[13].0),
            (day("2026-12-20"), day("2026-12-07"))
        );
        assert_eq!(
            read(&days[0].1).unwrap().events[0].title,
            "第 18 天晚上",
            "留的是當天改動之前的內容"
        );
        assert!(dir.join("backups/我的筆記.json").exists(), "別的檔案不能動");
        let list = store.backups();
        assert_eq!(
            (list.len(), list[0].name.as_str(), list[0].contents.as_str()),
            (14, "12/20（日）", "行程 0、待辦 1")
        );

        fs::write(store.path(), "{ broken").unwrap();
        store.backup_today(day("2026-12-21")).unwrap();
        assert_eq!(
            dated(&dir.join("backups"))[0].0,
            day("2026-12-20"),
            "壞檔不能擠掉好的備份"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn restore_can_be_taken_back_and_keeps_this_computer() {
        let dir = std::env::temp_dir().join(format!("deskcal-{}", new_id()));
        let mut a = CalApp::new(with("現在的"), Some(Store::new(&dir).unwrap()), None);
        a.data.settings.pos = Some([10.0, 20.0]);
        a.data.settings.opacity = 50;
        a.save();

        let mut other = with("備份的");
        other.settings.pos = Some([9999.0, 0.0]);
        other.settings.opacity = 80;
        let file = dir.join("搬家.json");
        CalApp::new(other, None, None).export_all(&file);
        a.restore(read(&file).unwrap());
        assert_eq!(
            (a.data.events[0].title.as_str(), a.data.settings.opacity),
            ("備份的", 80)
        );
        assert_eq!(
            a.data.settings.pos,
            Some([10.0, 20.0]),
            "視窗位置屬於這台電腦"
        );
        assert_eq!(
            read(&dir.join("data.json")).unwrap().events[0].title,
            "備份的",
            "要真的寫進磁碟"
        );

        let back = Store::new(&dir).unwrap().backups();
        assert_eq!(back[0].name, "上次還原之前");
        a.restore(read(&back[0].path).unwrap());
        assert_eq!(a.data.events[0].title, "現在的");

        fs::write(&file, "不是備份").unwrap();
        a.ask_restore(&file, "壞檔".into());
        assert!(!a.modal_open() && a.data.events[0].title == "現在的");
        fs::remove_dir_all(dir).unwrap();
    }
}
