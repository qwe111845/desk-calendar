//! 匯入匯出對話框，以及設定頁共用的小元件。

use crate::app::{CalApp, Modal};
use crate::model::{Parsed, Tag};
use crate::theme::{self, Icon, Pal, small};
use crate::{ics, import};
use egui::{Align, ComboBox, Layout, RichText, TextEdit, Ui};
use std::path::{Path, PathBuf};

pub enum FileMsg {
    Import(PathBuf),
    Export(PathBuf),
    Backup(PathBuf),
    /// 要還原的檔案與它的名稱。
    Restore(PathBuf, String),
}

#[derive(Clone, Copy)]
pub enum Pick {
    Import,
    Export,
    Backup,
    Restore,
}

fn stem(p: &Path) -> Option<String> {
    Some(p.file_stem()?.to_string_lossy().into_owned())
}

pub struct ImportDraft {
    name: String,
    parsed: Parsed,
    tag: Option<String>,
    new_tag: String,
    only: bool,
}

pub fn close_header(ui: &mut Ui, title: &str) -> bool {
    let p = Pal::of(ui);
    let mut close = false;
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).font(theme::bold(16.0)).color(p.text));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            close = theme::icon_button(ui, Icon::Close, "關閉").clicked();
        });
    });
    close
}

impl CalApp {
    pub fn handle_file(&mut self, m: FileMsg) {
        match m {
            FileMsg::Import(path) => match import::read_file(&path) {
                Ok(parsed) if parsed.is_empty() => self.error("檔案裡沒有任何行程或待辦"),
                Ok(parsed) => {
                    let name = stem(&path).unwrap_or_else(|| "匯入".into());
                    self.open_import(ImportDraft {
                        name,
                        parsed,
                        tag: None,
                        new_tag: String::new(),
                        only: false,
                    });
                }
                Err(e) => self.error(format!("匯入失敗：{e:#}")),
            },
            FileMsg::Export(path) => {
                let own = self.data.events.iter().filter(|e| e.source.is_none());
                let count = own.clone().count();
                let text = ics::export(own, |id| self.data.tag(id).map(|t| t.name.clone()));
                match std::fs::write(&path, text) {
                    Ok(()) => self.notify(format!("已匯出 {count} 筆到 {}", path.display())),
                    Err(e) => self.error(format!("匯出失敗：{e}")),
                }
            }
            FileMsg::Backup(path) => self.export_all(&path),
            FileMsg::Restore(path, name) => self.ask_restore(&path, name),
        }
    }

    /// 檔案對話框會卡住呼叫的執行緒，所以放到背景開。
    pub fn pick_file(&self, ctx: &egui::Context, what: Pick) {
        let (tx, ctx, today) = (self.file_tx.clone(), ctx.clone(), self.today);
        std::thread::spawn(move || {
            let d = rfd::FileDialog::new();
            let ours = ("行事曆備份", &["json"]);
            let msg = match what {
                Pick::Import => d
                    .add_filter("行事曆（ICS、CSV）", &["ics", "csv", "txt"])
                    .pick_file()
                    .map(FileMsg::Import),
                Pick::Export => d
                    .set_file_name("我的行事曆.ics")
                    .add_filter("iCalendar", &["ics"])
                    .save_file()
                    .map(FileMsg::Export),
                Pick::Backup => {
                    let name = format!("行事曆備份-{today}.json");
                    d.set_file_name(name)
                        .add_filter(ours.0, ours.1)
                        .save_file()
                        .map(FileMsg::Backup)
                }
                Pick::Restore => d.add_filter(ours.0, ours.1).pick_file().map(|p| {
                    let name = stem(&p).unwrap_or_default();
                    FileMsg::Restore(p, name)
                }),
            };
            if let Some(m) = msg {
                // 程式若已結束就沒有人接收，不需要處理。
                let _ = tx.send(m);
                ctx.request_repaint();
            }
        });
    }

    pub fn import_ui(&mut self, ui: &mut Ui, mut d: ImportDraft) -> Option<Modal> {
        let p = Pal::of(ui);
        ui.set_width(400.0_f32.min(ui.ctx().content_rect().width() - 60.0));
        let mut close = close_header(ui, "匯入");
        ui.horizontal(|ui| {
            ui.label("名稱");
            theme::named(
                ui.add(TextEdit::singleline(&mut d.name).desired_width(f32::INFINITY)),
                "名稱",
            )
            .on_hover_text("之後在「設定 → 顯示項目」用這個名稱開關；用同樣的名稱再匯入會合併更新");
        });
        let (events, days) = (d.parsed.events.len(), d.parsed.days.len());
        if let (Some(a), Some(b)) = (d.parsed.almanac.first(), d.parsed.almanac.last()) {
            let (a, b) = (a.date.format("%Y/%m/%d"), b.date.format("%Y/%m/%d"));
            ui.label(format!(
                "農民曆：共 {} 天（{a} 至 {b}），優先於內建的宜忌。",
                d.parsed.almanac.len()
            ));
        }
        if days > 0 {
            let off = d.parsed.days.iter().filter(|x| x.off).count();
            ui.label(format!(
                "放假日曆：共 {days} 天，其中放假 {off} 天。日期重疊時優先於國定假日。"
            ));
        }
        if events > 0 {
            let todos = d.parsed.events.iter().filter(|e| e.ev.todo).count();
            ui.label(match todos {
                0 => format!("行程 {events} 筆，例如："),
                n if n == events => format!("待辦 {n} 筆，例如："),
                n => format!("行程 {} 筆、待辦 {n} 筆，例如：", events - n),
            });
            for e in d.parsed.events.iter().take(5) {
                let when = e.ev.start.format(if e.ev.all_day {
                    "%Y/%m/%d"
                } else {
                    "%Y/%m/%d %H:%M"
                });
                ui.add(egui::Label::new(small(&p, format!("{when}　{}", e.ev.title))).truncate());
            }
            ui.horizontal(|ui| {
                ui.label("加上標籤");
                tag_combo(ui, &self.data.tags, "import-tag", &mut d.tag);
                ui.add(
                    TextEdit::singleline(&mut d.new_tag)
                        .hint_text("或輸入新標籤")
                        .desired_width(120.0),
                );
            });
        }
        if !d.parsed.warnings.is_empty() {
            ui.colored_label(p.red, format!("{} 則注意事項", d.parsed.warnings.len()));
            egui::ScrollArea::vertical()
                .max_height(110.0)
                .show(ui, |ui| {
                    for w in &d.parsed.warnings {
                        ui.label(small(&p, w));
                    }
                });
        }
        self.only_here(ui, &mut d.only);
        ui.horizontal(|ui| {
            let name = d.name.trim().to_owned();
            if ui
                .add_enabled(!name.is_empty(), theme::primary(ui, "匯入"))
                .clicked()
            {
                close = true;
                let (parsed, only) = (std::mem::take(&mut d.parsed), d.only);
                let (new_tag, picked) = (d.new_tag.trim().to_owned(), d.tag.clone());
                let mut result = (0, 0);
                self.mutate(String::new(), |data| {
                    let tag = if new_tag.is_empty() {
                        picked
                    } else {
                        Some(data.ensure_tag(&new_tag))
                    };
                    let id = data.import_days(&name, parsed.days, parsed.almanac);
                    result = data.import_events(parsed.events, tag.as_deref(), Some(&id));
                    if only {
                        data.hide_elsewhere(&id);
                    }
                    // 全部都是更新既有的行程時，不留下空的來源。
                    data.drop_empty_files();
                });
                let (added, updated) = result;
                self.notify(match (events, days) {
                    (0, 0) => format!("已匯入農民曆「{name}」"),
                    (0, _) => format!("已匯入放假日曆「{name}」"),
                    _ => format!("已匯入：新增 {added} 筆、更新 {updated} 筆（Ctrl+Z 可復原）"),
                });
            }
            if ui.button("取消").clicked() {
                close = true;
            }
        });
        (!close).then_some(Modal::Import(d))
    }

    /// 有兩個以上的設定檔時，讓使用者決定新來源要不要出現在其他設定檔。
    pub fn only_here(&self, ui: &mut Ui, only: &mut bool) {
        if self.data.profiles.len() > 1 {
            let name = self.data.active_profile().map_or("", |p| p.name.as_str());
            ui.checkbox(only, format!("只在設定檔「{name}」顯示"));
        }
    }
}

pub fn confirm_button(
    ui: &mut Ui,
    state: &mut Option<String>,
    id: &str,
    text: &str,
    ask: &str,
    p: &Pal,
) -> bool {
    let armed = state.as_deref() == Some(id);
    let label = if armed {
        RichText::new(ask).color(p.red)
    } else {
        RichText::new(text)
    };
    if !ui.button(label).clicked() {
        return false;
    }
    *state = (!armed).then(|| id.to_owned());
    armed
}

pub fn tag_combo(ui: &mut Ui, tags: &[Tag], salt: &str, value: &mut Option<String>) {
    let name = tags
        .iter()
        .find(|t| Some(&t.id) == value.as_ref())
        .map_or("不加標籤", |t| t.name.as_str());
    theme::named(
        ComboBox::from_id_salt(salt)
            .width(110.0)
            .selected_text(name)
            .show_ui(ui, |ui| {
                ui.selectable_value(value, None, "不加標籤");
                for t in tags {
                    ui.selectable_value(value, Some(t.id.clone()), &t.name);
                }
            })
            .response,
        "標籤",
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Data, new_id};

    #[test]
    fn importing_twice_keeps_one_source_and_undo_removes_it() {
        use egui_kittest::kittest::Queryable as _;
        let dir = std::env::temp_dir().join(format!("deskcal-{}", new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let csv = dir.join("部門待辦.csv");
        std::fs::write(&csv, "待辦,到期日\n盤點,2027/3/2\n").unwrap();
        let mut app = CalApp::new(Data::default(), None, None);
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(700.0, 600.0))
            .build_ui_state(
                |ui, a: &mut CalApp| {
                    theme::install_fonts(ui.ctx());
                    a.root(ui);
                },
                {
                    app.auto_sync = false;
                    app.handle_file(FileMsg::Import(csv.clone()));
                    app
                },
            );
        for _ in 0..2 {
            h.run();
            h.get_by_role_and_label(egui::Role::Button, "匯入").click();
            h.run();
            h.state_mut().handle_file(FileMsg::Import(csv.clone()));
        }
        let d = &h.state().data;
        assert_eq!(
            (d.events.len(), d.sources.len(), d.sources[1].name.as_str()),
            (1, 2, "部門待辦")
        );
        assert_eq!(d.contents(&d.sources[1]), "待辦 1");
        h.state_mut().data.events.clear();
        h.state_mut().undo();
        assert_eq!(
            h.state().data.sources.len(),
            2,
            "復原到第一次匯入之後，內容還在"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn import_then_export_file() {
        let dir = std::env::temp_dir().join(format!("deskcal-{}", new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let csv = dir.join("公司.csv");
        std::fs::write(&csv, "日期,標題\n2027/3/2,廠慶\n").unwrap();
        let parsed = import::read_file(&csv).unwrap();
        let mut app = CalApp::new(Data::default(), None, None);
        app.data.import_events(parsed.events, None, None);
        let out = dir.join("out.ics");
        app.handle_file(FileMsg::Export(out.clone()));
        assert_eq!(import::read_file(&out).unwrap().events[0].ev.title, "廠慶");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
