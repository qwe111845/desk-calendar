//! 設定頁：左邊是搜尋與分類，右邊一項設定一張卡片，說明在左、控制項在右。

use crate::app::{CalApp, Modal};
use crate::backup::Backup;
use crate::dialogs::{FileMsg, Pick, confirm_button, tag_combo};
use crate::editor;
use crate::model::{Combo, PALETTE, Source, SourceKind, Tag, ThemeChoice, WindowMode, new_id};
use crate::theme::{self, Icon, Pal, glyph, small};
use crate::update::VERSION;
use crate::{platform, sync};
use egui::{
    Align, ComboBox, Key, Layout, Rect, RichText, Sense, Stroke, StrokeKind, TextEdit, Ui,
    UiBuilder, pos2, vec2,
};

#[derive(Clone, Copy, Default, PartialEq)]
enum Section {
    #[default]
    Show,
    Window,
    Strip,
    Look,
    Tags,
    Sources,
    Profiles,
    Care,
}

const SECTIONS: [(Section, &str, &str); 8] = [
    (Section::Show, glyph::VIEW, "顯示項目"),
    (Section::Window, glyph::PIN, "視窗與懸浮"),
    (Section::Strip, glyph::DOCK, "工作列"),
    (Section::Look, glyph::COLOR, "外觀"),
    (Section::Tags, glyph::TAG, "標籤"),
    (Section::Sources, glyph::CALENDAR, "行事曆來源"),
    (Section::Profiles, glyph::PEOPLE, "設定檔"),
    (Section::Care, glyph::SHIELD, "備份與更新"),
];

const PLACES: [(WindowMode, &str); 3] = [
    (WindowMode::Top, "浮在所有視窗上"),
    (WindowMode::Desktop, "只在桌面上"),
    (WindowMode::Normal, "一般視窗"),
];

fn place_note(m: WindowMode) -> &'static str {
    match m {
        WindowMode::Top => "一直看得到，不會被其他視窗蓋住。",
        WindowMode::Desktop => "會被其他視窗蓋住，縮小那些視窗就看得到。",
        WindowMode::Normal => "和一般程式一樣，點到的視窗在前面。",
    }
}

#[derive(Default)]
pub struct SettingsUi {
    section: Section,
    find: String,
    /// 等待第二次點擊確認的刪除對象。
    confirm: Option<String>,
    url: String,
    name: String,
    tag: Option<String>,
    /// 新來源只在目前的設定檔顯示。
    only: bool,
    form_error: Option<String>,
    autostart: Option<bool>,
    /// 打開這一頁時讀一次，不必每格都讀檔。
    backups: Option<Vec<Backup>>,
}

/// 依序排出卡片；搜尋時只留下符合的，標題也只在底下有東西時才出現。
struct Cards {
    find: String,
    section: &'static str,
    head: Option<&'static str>,
    group: Option<&'static str>,
    shown: usize,
    count: usize,
}

impl Cards {
    fn section(&mut self, name: &'static str) {
        (self.section, self.head, self.group) = (name, Some(name), None);
    }

    fn group(&mut self, name: &'static str) {
        self.group = Some(name);
    }

    fn heads(&mut self, ui: &mut Ui) {
        let p = Pal::of(ui);
        if let Some(h) = self.head.take() {
            if self.shown > 0 {
                ui.add_space(12.0);
            }
            ui.label(RichText::new(h).font(theme::bold(15.0)).color(p.text));
        }
        if let Some(g) = self.group.take() {
            ui.add_space(4.0);
            ui.label(RichText::new(g).size(12.0).color(p.muted));
        }
    }

    /// 這一項要不要顯示；要的話先補上還沒畫的標題。
    fn wants(&mut self, ui: &mut Ui, words: &[&str]) -> bool {
        self.count += 1;
        let hit = |w: &str| w.to_lowercase().contains(&self.find);
        if !self.find.is_empty() && !hit(self.section) && !words.iter().any(|w| hit(w)) {
            return false;
        }
        self.heads(ui);
        self.shown += 1;
        true
    }

    fn card(
        &mut self,
        ui: &mut Ui,
        glyph: &str,
        title: &str,
        text: &str,
        control: impl FnOnce(&mut Ui),
    ) {
        const LEFT: f32 = 46.0;
        const PAD: f32 = 14.0;
        if !self.wants(ui, &[title, text]) {
            return;
        }
        let p = Pal::of(ui);
        // 說明要讓出控制項的寬度，而控制項多大要畫過才知道，所以記住上次的寬度。
        let id = ui.scope_id().with(("card", self.count, title));
        let size = vec2(ui.data(|d| d.get_temp(id)).unwrap_or(120.0), 30.0);
        let full = ui.available_width();
        // 旁邊放不下時，控制項移到說明下面。
        let below = full - LEFT - size.x - PAD * 2.0 < 130.0;
        let room = full - LEFT - PAD - if below { 0.0 } else { size.x + PAD };
        let g = ui
            .painter()
            .layout(title.to_owned(), theme::regular(13.5), p.text, room);
        let note = (!text.is_empty()).then(|| {
            ui.painter()
                .layout(text.to_owned(), theme::regular(11.5), p.muted, room)
        });
        let words = g.size().y + note.as_ref().map_or(0.0, |n| n.size().y + 2.0);
        let tall = if below {
            words + 8.0 + size.y
        } else {
            words.max(size.y)
        };
        let (r, _) = ui.allocate_exact_size(vec2(full, (tall + 20.0).max(48.0)), Sense::hover());
        ui.painter().rect(
            r,
            8.0,
            p.surface,
            Stroke::new(1.0, p.line),
            StrokeKind::Inside,
        );
        let top = if below {
            r.top() + 10.0
        } else {
            r.center().y - words / 2.0
        };
        theme::paint_glyph(
            ui.painter(),
            pos2(r.left() + LEFT / 2.0 + 1.0, top + words / 2.0),
            glyph,
            16.0,
            p.text,
        );
        let below_title = pos2(r.left() + LEFT, top + g.size().y + 2.0);
        ui.painter().galley(pos2(r.left() + LEFT, top), g, p.text);
        if let Some(n) = note {
            ui.painter().galley(below_title, n, p.muted);
        }
        let from = pos2(
            r.left() + LEFT,
            if below {
                r.bottom() - 10.0 - size.y
            } else {
                r.center().y - size.y / 2.0
            },
        );
        let area = Rect::from_min_max(from, pos2(r.right() - PAD, from.y + size.y));
        let layout = if below {
            Layout::left_to_right(Align::Center)
        } else {
            Layout::right_to_left(Align::Center)
        };
        let mut child = ui.new_child(UiBuilder::new().id_salt(id).max_rect(area).layout(layout));
        control(&mut child);
        let now = child.min_rect().width();
        if (now - size.x).abs() > 0.5 {
            ui.data_mut(|d| d.insert_temp(id, now));
            ui.ctx().request_discard("設定卡片的控制項寬度變了");
        }
    }

    /// 內容自己排的卡片。
    fn block(&mut self, ui: &mut Ui, words: &[&str], add: impl FnOnce(&mut Ui)) {
        if !self.wants(ui, words) {
            return;
        }
        let p = Pal::of(ui);
        egui::Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.line))
            .corner_radius(8.0)
            .inner_margin(egui::Margin::symmetric(14, 9))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                add(ui);
            });
    }

    fn note(&mut self, ui: &mut Ui, text: &str) {
        if self.find.is_empty() {
            self.heads(ui);
            ui.label(small(&Pal::of(ui), text));
        }
    }
}

impl CalApp {
    pub fn settings_page(&mut self, ui: &mut Ui, rect: Rect, mut s: SettingsUi) -> Option<Modal> {
        let p = Pal::of(ui);
        let inner = rect.shrink2(vec2(14.0, 10.0));
        let head = Rect::from_min_size(inner.min, vec2(inner.width(), 32.0));
        self.drag_area(
            ui,
            Rect::from_min_max(rect.min, pos2(rect.right(), head.bottom())),
        );
        let mut close = false;
        let used = self.data.profile.clone();
        ui.scope_builder(
            UiBuilder::new()
                .id_salt("settings-head")
                .max_rect(head)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.label(RichText::new("設定").font(theme::bold(18.0)).color(p.text));
                ui.add_space(4.0);
                self.profile_menu(ui, 13.0, (ui.available_width() - 40.0).min(160.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close = theme::icon_button(ui, Icon::Close, "關閉").clicked();
                });
            },
        );
        if used != self.data.profile {
            s.confirm = None;
        }

        // 太窄時分類只留圖示。
        let wide = inner.width() >= 540.0;
        let top = head.bottom() + 10.0;
        let side = Rect::from_min_max(
            pos2(inner.left(), top),
            pos2(
                inner.left() + if wide { 164.0 } else { 36.0 },
                inner.bottom(),
            ),
        );
        ui.scope_builder(
            UiBuilder::new()
                .id_salt("settings-side")
                .max_rect(side)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                sidebar(ui, &mut s, wide, &p);
            },
        );
        if wide {
            let at = pos2(side.left() + 10.0, side.bottom());
            ui.painter().text(
                at,
                egui::Align2::LEFT_BOTTOM,
                format!("版本 {VERSION}"),
                theme::regular(11.5),
                p.muted,
            );
        }

        let body = Rect::from_min_max(
            pos2(side.right() + 16.0, top),
            pos2(rect.right() - 6.0, rect.bottom() - 6.0),
        );
        let find = s.find.trim().to_lowercase();
        let searching = !find.is_empty();
        let mut c = Cards {
            find,
            section: "",
            head: None,
            group: None,
            shown: 0,
            count: 0,
        };
        ui.scope_builder(
            UiBuilder::new()
                .id_salt("settings-body")
                .max_rect(body)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                let salt = (
                    "settings",
                    if searching {
                        SECTIONS.len()
                    } else {
                        s.section as usize
                    },
                );
                egui::ScrollArea::vertical()
                    .id_salt(salt)
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width() - 10.0);
                        ui.spacing_mut().item_spacing.y = 6.0;
                        for (section, _, name) in SECTIONS {
                            if !searching && section != s.section {
                                continue;
                            }
                            c.section(name);
                            match section {
                                Section::Show => self.show_cards(ui, &mut c),
                                Section::Window => self.window_cards(ui, &mut c, &mut s),
                                Section::Strip => self.strip_cards(ui, &mut c),
                                Section::Look => self.look_cards(ui, &mut c),
                                Section::Tags => self.tag_cards(ui, &mut c, &mut s),
                                Section::Sources => self.source_cards(ui, &mut c, &mut s),
                                Section::Profiles => self.profile_cards(ui, &mut c, &mut s),
                                Section::Care => self.care_cards(ui, &mut c, &mut s),
                            }
                        }
                        if c.shown == 0 {
                            ui.label(small(
                                &p,
                                format!("沒有和「{}」有關的設定。", s.find.trim()),
                            ));
                        }
                        ui.add_space(8.0);
                    });
            },
        );

        if ui.input(|i| i.key_pressed(Key::Escape)) && !egui::Popup::is_any_open(ui.ctx()) {
            if s.find.is_empty() {
                close = true;
            } else {
                s.find.clear();
            }
        }
        (!close && !self.minimize).then_some(Modal::Settings(s))
    }

    fn show_cards(&mut self, ui: &mut Ui, c: &mut Cards) {
        let p = Pal::of(ui);
        let mut changed = false;
        c.note(ui, "關掉的項目不會顯示，也不會提醒。每個設定檔各記各的。");
        c.group("農民曆");
        let x = &mut self.data.settings;
        for (on, glyph, name, text) in [
            (
                &mut x.lunar,
                glyph::MOON,
                "農曆日期",
                "日期旁的初一、十五。",
            ),
            (&mut x.terms, glyph::SUN, "節氣", "冬至、立春等二十四節氣。"),
            (
                &mut x.festivals,
                glyph::STAR,
                "傳統節日",
                "春節、端午、中秋等。",
            ),
            (
                &mut x.almanac,
                glyph::CHECKLIST,
                "每日宜忌",
                "選取日期時，列出當天的宜與忌。",
            ),
        ] {
            c.card(ui, glyph, name, text, |ui| {
                changed |= theme::switch(ui, on, name).changed();
            });
        }
        c.group("假日與匯入的資料");
        let contents: Vec<String> = self
            .data
            .sources
            .iter()
            .map(|x| self.data.contents(x))
            .collect();
        for (x, text) in self.data.sources.iter_mut().zip(&contents) {
            let icon = match x.kind {
                SourceKind::Holiday => glyph::FLAG,
                SourceKind::Url => glyph::SYNC,
                SourceKind::DaysFile => glyph::FILE,
            };
            c.card(ui, icon, &x.name, text, |ui| {
                changed |= theme::switch(ui, &mut x.enabled, &x.name).changed();
            });
        }
        c.group("標籤");
        let names: Vec<&str> = self
            .data
            .tags
            .iter()
            .map(|t| t.name.as_str())
            .chain(["標籤"])
            .collect();
        let mut flip = None;
        c.block(ui, &names, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (k, t) in self.data.tags.iter().enumerate() {
                    if editor::tag_chip(ui, &p, &t.name, theme::color(t.color), !t.hidden).clicked()
                    {
                        flip = Some(k);
                    }
                }
            });
            ui.label(small(&p, "按一下切換；沒有填色的標籤不顯示。"));
        });
        if let Some(k) = flip {
            self.data.tags[k].hidden = !self.data.tags[k].hidden;
            changed = true;
        }
        if changed {
            self.touch();
        }
    }

    fn window_cards(&mut self, ui: &mut Ui, c: &mut Cards, s: &mut SettingsUi) {
        let before = self.data.settings.clone();
        let text = match (before.strip, self.strip_crowded) {
            (true, false) => "收起主視窗，只留工作列那一格；按那一格就會再打開。",
            (true, true) => "收起主視窗。工作列目前沒有空位，要從右下角通知區的圖示打開。",
            _ => "收起主視窗。工作列輪播沒有開，要從右下角通知區的圖示打開。",
        };
        c.card(ui, glyph::MINIMIZE, "縮小到工作列", text, |ui| {
            self.minimize |= ui.button("立即縮小").clicked();
        });

        c.group("要浮在哪裡");
        let x = &mut self.data.settings;
        let name = "當天懸浮窗";
        c.card(ui, glyph::SMALL, name, place_note(x.small_mode), |ui| {
            theme::segmented(ui, &mut x.small_mode, name, &PLACES);
        });
        let name = "月曆與完整畫面";
        c.card(ui, glyph::WINDOW, name, place_note(x.mode), |ui| {
            theme::segmented(ui, &mut x.mode, name, &PLACES);
        });

        c.group("所有設定檔共用");
        let name = "鎖定位置與大小";
        c.card(
            ui,
            glyph::LOCK,
            name,
            "鎖定後不能拖曳，也不能拉大縮小。",
            |ui| {
                theme::switch(ui, &mut x.locked, name);
            },
        );
        let k = &mut x.hotkey;
        let name = "隨時快速新增";
        let text = match (k.on, self.hotkey_ok) {
            (true, false) => format!("{} 已經被其他程式用了，請換一組。", k.label()),
            (true, true) => format!("在任何程式裡按 {}，就能記一筆待辦或行程。", k.label()),
            _ => "用快捷鍵在任何程式裡記一筆待辦或行程。".into(),
        };
        c.card(ui, glyph::KEYBOARD, name, &text, |ui| {
            theme::switch(ui, &mut k.on, name);
        });
        if k.on {
            c.card(ui, glyph::FONT, "快捷鍵", "", |ui| {
                // 控制項由右往左排，字母放最右邊。
                let r = ComboBox::from_id_salt("hotkey")
                    .width(48.0)
                    .selected_text(k.key.to_string())
                    .show_ui(ui, |ui| {
                        for key in 'A'..='Z' {
                            ui.selectable_value(&mut k.key, key, key.to_string());
                        }
                    });
                theme::named(r.response, "快捷鍵的字母");
                let list = [
                    (Combo::CtrlAlt, "Ctrl+Alt"),
                    (Combo::CtrlShift, "Ctrl+Shift"),
                    (Combo::AltShift, "Alt+Shift"),
                ];
                theme::segmented(ui, &mut k.combo, "快捷鍵", &list);
            });
        }
        if self.portable {
            c.note(ui, "可攜版不寫入 Windows 的設定，所以不能自動啟動。");
        }
        let mut auto =
            !self.portable && *s.autostart.get_or_insert_with(platform::autostart_enabled);
        let name = "登入 Windows 時自動啟動";
        let mut flipped = false;
        if !self.portable {
            c.card(ui, glyph::POWER, name, "", |ui| {
                flipped = theme::switch(ui, &mut auto, name).changed();
            });
        }
        if auto {
            let name = "自動啟動之後";
            c.card(
                ui,
                glyph::PLAY,
                name,
                "只影響登入時；自己打開一律會顯示行事曆。",
                |ui| {
                    theme::segmented(
                        ui,
                        &mut x.start_small,
                        name,
                        &[(false, "顯示行事曆"), (true, "只留工作列")],
                    );
                },
            );
        }
        if flipped {
            match platform::set_autostart(auto) {
                Ok(()) => s.autostart = Some(auto),
                Err(e) => self.error(e),
            }
        }
        if self.data.settings != before {
            self.save();
        }
    }

    fn strip_cards(&mut self, ui: &mut Ui, c: &mut Cards) {
        let before = self.data.settings.clone();
        let x = &mut self.data.settings;
        let name = "在工作列輪播今天的待辦";
        let text = if x.strip && self.strip_crowded {
            "工作列目前沒有空位，所以暫時不顯示；有空位時會自動出現。"
        } else {
            "停在上面看完整清單，滾輪換下一則，按一下打開或縮小行事曆。"
        };
        c.card(ui, glyph::DOCK, name, text, |ui| {
            theme::switch(ui, &mut x.strip, name);
        });
        // 沒開的時候，底下的選項用不到就收起來。
        if x.strip {
            let name = "也輪播今天的行程";
            c.card(
                ui,
                glyph::CALENDAR,
                name,
                "關掉就只輪播待辦。",
                |ui| {
                    theme::switch(ui, &mut x.strip_events, name);
                },
            );
            let name = "放在哪一側";
            let text = if self.strip_swapped {
                "這一側目前空位不夠，先放在另一側；有空位時會自動換過來。"
            } else {
                "放不下時會改放另一側。"
            };
            c.card(ui, glyph::SIDE, name, text, |ui| {
                theme::segmented(
                    ui,
                    &mut x.strip_left,
                    name,
                    &[(true, "開始按鈕旁"), (false, "通知區旁")],
                );
            });
            let name = "每則停留";
            c.card(ui, glyph::CLOCK, name, "", |ui| {
                slider(
                    ui,
                    egui::Slider::new(&mut x.strip_seconds, 3..=30).suffix(" 秒"),
                    name,
                );
            });
        }
        if self.data.settings != before {
            self.save();
        }
    }

    fn look_cards(&mut self, ui: &mut Ui, c: &mut Cards) {
        let before = self.data.settings.clone();
        let x = &mut self.data.settings;
        let name = "主題";
        c.card(ui, glyph::CONTRAST, name, "", |ui| {
            let list = [
                (ThemeChoice::System, "跟隨系統"),
                (ThemeChoice::Light, "淺色"),
                (ThemeChoice::Dark, "深色"),
            ];
            theme::segmented(ui, &mut x.theme, name, &list);
        });
        let name = "背景不透明度";
        c.card(
            ui,
            glyph::OPACITY,
            name,
            "數字越小，越看得到後面的桌面。",
            |ui| {
                slider(
                    ui,
                    egui::Slider::new(&mut x.opacity, 30..=100).suffix("%"),
                    name,
                );
            },
        );
        let name = "文字與介面大小";
        c.card(ui, glyph::FONT, name, "", |ui| {
            let r = ComboBox::from_id_salt("scale")
                .width(80.0)
                .selected_text(format!("{:.0}%", x.scale * 100.0))
                .show_ui(ui, |ui| {
                    for v in [0.8, 0.9, 1.0, 1.1, 1.25, 1.5] {
                        ui.selectable_value(&mut x.scale, v, format!("{:.0}%", v * 100.0));
                    }
                });
            theme::named(r.response, name);
        });
        let name = "動態效果";
        let text = if x.animate && !platform::animations_on() {
            "Windows 的「動畫效果」已關閉，所以目前不會播放。"
        } else {
            "日曆紙的小動作與視窗縮放動畫。"
        };
        c.card(ui, glyph::MOTION, name, text, |ui| {
            theme::switch(ui, &mut x.animate, name);
        });
        let name = "每週第一天";
        c.card(ui, glyph::WEEK, name, "", |ui| {
            theme::segmented(
                ui,
                &mut x.monday_first,
                name,
                &[(false, "星期日"), (true, "星期一")],
            );
        });
        if self.data.settings != before {
            self.save();
        }
    }

    fn tag_cards(&mut self, ui: &mut Ui, c: &mut Cards, s: &mut SettingsUi) {
        let p = Pal::of(ui);
        let (mut changed, mut remove, mut add) = (false, None, false);
        let before = self.data.settings.default_tag.clone();
        c.card(
            ui,
            glyph::TAG,
            "新增的項目自動加上",
            "每個設定檔各記各的。",
            |ui| {
                tag_combo(
                    ui,
                    &self.data.tags,
                    "default-tag",
                    &mut self.data.settings.default_tag,
                );
            },
        );
        changed |= before != self.data.settings.default_tag;
        c.group("名稱與顏色");
        for t in &mut self.data.tags {
            let word = t.name.clone();
            c.block(ui, &[&word], |ui| {
                ui.horizontal(|ui| {
                    changed |= ui
                        .color_edit_button_srgb(&mut t.color)
                        .on_hover_text("選擇顏色")
                        .changed();
                    let width = (ui.available_width() - 90.0).min(240.0);
                    let r = theme::named(
                        ui.add(TextEdit::singleline(&mut t.name).desired_width(width)),
                        "標籤名稱",
                    );
                    changed |= r.lost_focus();
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if confirm_button(ui, &mut s.confirm, &t.id, "刪除", "確定刪除？", &p)
                        {
                            remove = Some(t.id.clone());
                        }
                    });
                });
            });
        }
        if c.find.is_empty() {
            add = ui.button("新增標籤").clicked();
        }
        c.note(ui, "刪除標籤不會刪除行程，只會拿掉行程上的這個標籤。");
        if add {
            let color = PALETTE[self.data.tags.len() % PALETTE.len()];
            self.data.tags.push(Tag {
                id: new_id(),
                name: "新標籤".into(),
                color,
                hidden: false,
            });
            changed = true;
        }
        if let Some(id) = remove {
            self.data.delete_tag(&id);
            changed = true;
        }
        // 拖曳選色時每一格都會觸發，等放開再存檔。
        if changed && !ui.input(|i| i.pointer.any_down()) {
            self.touch();
        } else if changed {
            ui.ctx().request_repaint();
        }
    }

    fn source_cards(&mut self, ui: &mut Ui, c: &mut Cards, s: &mut SettingsUi) {
        let p = Pal::of(ui);
        let (mut refresh, mut remove) = (None, None);
        c.card(
            ui,
            glyph::OPEN,
            "匯入檔案",
            "行程、待辦、放假日或農民曆，ICS 與 CSV 都可以；也能直接把檔案拖進視窗。",
            |ui| {
                if ui.add(theme::primary(ui, "選擇檔案")).clicked() {
                    self.pick_file(ui.ctx(), Pick::Import);
                }
            },
        );
        c.card(
            ui,
            glyph::SAVE,
            "匯出我的行程與待辦",
            "存成 ICS 檔，Outlook 與 Google 日曆都能匯入。",
            |ui| {
                if ui.button("匯出").clicked() {
                    self.pick_file(ui.ctx(), Pick::Export);
                }
            },
        );

        c.group("已加入的來源");
        let contents: Vec<String> = self
            .data
            .sources
            .iter()
            .map(|x| self.data.contents(x))
            .collect();
        for (x, text) in self.data.sources.iter().zip(&contents) {
            let verb = if x.kind == SourceKind::DaysFile {
                "匯入於"
            } else {
                "上次更新"
            };
            let when = x.last_sync.map_or("尚未更新".into(), |t| {
                format!("{verb} {}", t.format("%Y/%m/%d %H:%M"))
            });
            let mut note = format!("{text}\n{when}");
            if s.confirm.as_ref() == Some(&x.id) {
                note += "\n移除會連同這些內容一起刪除。";
            }
            let icon = match x.kind {
                SourceKind::Holiday => glyph::FLAG,
                SourceKind::Url => glyph::SYNC,
                SourceKind::DaysFile => glyph::FILE,
            };
            c.card(ui, icon, &x.name, note.trim(), |ui| {
                if x.kind != SourceKind::Holiday
                    && confirm_button(ui, &mut s.confirm, &x.id, "移除", "確定移除？", &p)
                {
                    remove = Some(x.id.clone());
                }
                if x.kind != SourceKind::DaysFile {
                    let busy = self.syncing.contains(&x.id);
                    if ui
                        .add_enabled(
                            !busy,
                            egui::Button::new(if busy { "更新中" } else { "更新" }),
                        )
                        .clicked()
                    {
                        refresh = Some(x.id.clone());
                    }
                }
            });
            if let (Some(e), true) = (&x.last_error, c.find.is_empty()) {
                ui.label(RichText::new(e).size(11.5).color(p.red));
            }
        }

        c.group("加入會自動更新的來源");
        let mut add = false;
        c.block(ui, &["自動更新", "訂閱", "網址", "共用資料夾"], |ui| {
            ui.label(small(&p, "行事曆網址每 6 小時更新；公司共用資料夾裡的檔案每 10 分鐘重讀。ICS 與 CSV 都可以。"));
            ui.add(TextEdit::singleline(&mut s.name).hint_text("名稱，例如 公司行事曆").desired_width(f32::INFINITY));
            ui.add(
                TextEdit::singleline(&mut s.url)
                    .hint_text(r"https://…/calendar.ics 或 \\伺服器\共用\待辦.csv")
                    .desired_width(f32::INFINITY),
            );
            ui.horizontal(|ui| {
                ui.label("標籤");
                tag_combo(ui, &self.data.tags, "source-tag", &mut s.tag);
                add = ui.add_enabled(!s.url.trim().is_empty(), egui::Button::new("加入來源")).clicked();
            });
            self.only_here(ui, &mut s.only);
            if let Some(e) = &s.form_error {
                ui.colored_label(p.red, e);
            }
        });
        c.note(
            ui,
            "國定假日資料：行政院人事行政總處，經政府資料開放平臺（資料集 14718）提供。",
        );
        c.note(
            ui,
            "農曆與節氣由程式推算，不必更新。宜忌取自開放原始碼 tyme4rs，各家農民曆寫法不同，僅供參考；匯入含「日期、宜、忌」欄位的 CSV 就會改用你的版本。",
        );
        if add {
            self.add_source(ui.ctx(), s);
        }
        if let Some(id) = remove {
            self.data.remove_source(&id);
            self.touch();
        }
        if let Some(id) = refresh {
            self.start_sync(&id, ui.ctx());
        }
    }

    fn add_source(&mut self, ctx: &egui::Context, s: &mut SettingsUi) {
        let url = match sync::normalize_url(&s.url) {
            Ok(url) => url,
            Err(e) => {
                s.form_error = Some(e.to_string());
                return;
            }
        };
        let id = new_id();
        let name = if s.name.trim().is_empty() {
            "訂閱行事曆"
        } else {
            s.name.trim()
        };
        self.data.sources.push(Source {
            id: id.clone(),
            name: name.into(),
            kind: SourceKind::Url,
            url,
            tag: s.tag.take(),
            enabled: true,
            last_sync: None,
            last_error: None,
            days: vec![],
            almanac: vec![],
        });
        if s.only {
            self.data.hide_elsewhere(&id);
        }
        s.name.clear();
        s.url.clear();
        s.form_error = None;
        self.touch();
        self.start_sync(&id, ctx);
    }

    fn profile_cards(&mut self, ui: &mut Ui, c: &mut Cards, s: &mut SettingsUi) {
        let p = Pal::of(ui);
        let (mut changed, mut pick, mut remove) = (false, None, None);
        c.note(ui, "每個設定檔各自記住顯示項目、懸浮位置、工作列、外觀與自動加上的標籤；行程、待辦、標籤和來源是共用的。");
        let many = self.data.profiles.len() > 1;
        let active = self.data.profile.clone();
        for (k, x) in self.data.profiles.iter_mut().enumerate() {
            let word = x.name.clone();
            c.block(ui, &[&word], |ui| {
                ui.horizontal(|ui| {
                    let width = (ui.available_width() - 190.0).clamp(80.0, 240.0);
                    let label = format!("設定檔名稱 {}", k + 1);
                    let r = theme::named(
                        ui.add(TextEdit::singleline(&mut x.name).desired_width(width)),
                        &label,
                    );
                    if r.lost_focus() {
                        if x.name.trim().is_empty() {
                            x.name = "未命名".into();
                        }
                        changed = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if many
                            && confirm_button(ui, &mut s.confirm, &x.id, "刪除", "確定刪除？", &p)
                        {
                            remove = Some(x.id.clone());
                        }
                        if x.id == active {
                            ui.label(small(&p, "使用中"));
                        } else if ui.button("切換").clicked() {
                            pick = Some(x.id.clone());
                        }
                    });
                });
            });
        }
        if c.find.is_empty()
            && ui
                .button("新增設定檔")
                .on_hover_text("以目前的設定為底，另存一組")
                .clicked()
        {
            let name = format!("設定檔 {}", self.data.profiles.len() + 1);
            self.data.add_profile(&name);
            changed = true;
        }
        if changed {
            self.touch();
        }
        if let Some(id) = pick {
            s.confirm = None;
            self.switch_profile(&id);
        }
        if let Some(id) = remove {
            self.data.remove_profile(&id);
            if self.data.profile == active {
                self.touch();
            } else {
                self.after_switch();
            }
        }
    }
}

impl CalApp {
    fn care_cards(&mut self, ui: &mut Ui, c: &mut Cards, s: &mut SettingsUi) {
        c.group("更新");
        let new = self.new_version().cloned();
        let u = &self.data.update;
        let text = match (&new, &self.update_error, u.checked) {
            _ if self.checking => "正在檢查…".into(),
            (Some(l), ..) => format!(
                "有新版 {}。下載後執行安裝檔，或把可攜版解壓縮蓋過去，資料都會保留。",
                l.version
            ),
            (_, Some(e), _) => format!("現在查不到新版資訊，晚點會自動再試。（{e}）"),
            (_, _, Some(t)) => format!("已經是最新版。上次檢查 {}", t.format("%Y/%m/%d %H:%M")),
            _ => "還沒有檢查過。".into(),
        };
        let (mut check, mut page) = (false, None);
        c.card(
            ui,
            glyph::DOWNLOAD,
            &format!("版本 {VERSION}"),
            &text,
            |ui| {
                if let Some(l) = &new
                    && ui.add(theme::primary(ui, "開啟下載頁")).clicked()
                {
                    page = Some(l.page.clone());
                }
                check = ui
                    .add_enabled(!self.checking, egui::Button::new("立即檢查"))
                    .clicked();
            },
        );
        let (name, mut auto) = ("自動檢查更新", self.data.update.auto);
        let mut flipped = false;
        c.card(
            ui,
            glyph::SYNC,
            name,
            "每天查一次版號，不會送出你的任何資料，也不會自己安裝。",
            |ui| {
                flipped = theme::switch(ui, &mut auto, name).changed();
            },
        );
        if flipped {
            self.data.update.auto = auto;
            self.save();
        }
        if check {
            self.check_update(ui.ctx());
        }
        if page.is_some_and(|p| !platform::open(&p)) {
            self.error("打不開瀏覽器");
        }

        c.group("備份");
        let list = s.backups.get_or_insert_with(|| {
            self.store
                .as_ref()
                .map_or_default(super::model::Store::backups)
        });
        let mut pick = None;
        let text = "每天第一次存檔前自動留一份，保留最近 14 天。選一天就能換回當時的內容。";
        c.card(ui, glyph::HISTORY, "每日備份", text, |ui| {
            if list.is_empty() {
                ui.label(small(&Pal::of(ui), "還沒有備份"));
                return;
            }
            let r = ComboBox::from_id_salt("backups")
                .width(110.0)
                .selected_text("選一天還原")
                .show_ui(ui, |ui| {
                    for (k, b) in list.iter().enumerate() {
                        if ui
                            .selectable_label(false, format!("{}　{}", b.name, b.contents))
                            .clicked()
                        {
                            pick = Some(k);
                        }
                    }
                });
            theme::named(r.response, "選一天還原");
        });
        let text = "行程、待辦、標籤、來源與設定檔存成一個檔案，可以搬到另一台電腦。訂閱網址也在裡面，不要給別人。";
        let mut file = None;
        c.card(ui, glyph::SAVE, "整份備份", text, |ui| {
            if ui.button("從檔案還原").clicked() {
                file = Some(Pick::Restore);
            }
            if ui.button("存成檔案").clicked() {
                file = Some(Pick::Backup);
            }
        });
        if let Some(b) = pick.map(|k| &list[k]) {
            // 和選檔案走同一條路，下一格再開確認視窗；接收端就是自己，不會失敗。
            let _ = self
                .file_tx
                .send(FileMsg::Restore(b.path.clone(), b.name.clone()));
            ui.ctx().request_repaint();
        }
        if let Some(f) = file {
            self.pick_file(ui.ctx(), f);
        }
        if let Some(dir) = self.store.as_ref().map(|s| s.dir().display().to_string()) {
            let mut open = false;
            c.card(ui, glyph::FOLDER, "資料位置", &dir, |ui| {
                open = ui.button("打開資料夾").clicked();
            });
            if open && !platform::open(&dir) {
                self.error("打不開資料夾");
            }
        }
    }
}

/// 卡片是白底，軌道要用深一點的顏色才看得到。
fn slider(ui: &mut Ui, s: egui::Slider<'_>, name: &str) {
    ui.visuals_mut().widgets.inactive.bg_fill = Pal::of(ui).line;
    theme::named(ui.add(s), name);
}

fn sidebar(ui: &mut Ui, s: &mut SettingsUi, wide: bool, p: &Pal) {
    ui.spacing_mut().item_spacing.y = 3.0;
    if wide {
        let edit = TextEdit::singleline(&mut s.find)
            .hint_text("搜尋設定")
            .desired_width(f32::INFINITY)
            .margin(egui::Margin {
                left: 30,
                right: 8,
                top: 6,
                bottom: 6,
            });
        let r = theme::named(ui.add(edit), "搜尋設定");
        theme::paint_glyph(
            ui.painter(),
            pos2(r.rect.left() + 16.0, r.rect.center().y),
            glyph::SEARCH,
            13.0,
            p.muted,
        );
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::F)) {
            r.request_focus();
        }
        ui.add_space(5.0);
    }
    for (section, icon, name) in SECTIONS {
        let on = section == s.section && s.find.trim().is_empty();
        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, name));
        if on {
            ui.painter().rect(
                r,
                6.0,
                p.surface,
                Stroke::new(1.0, p.line),
                StrokeKind::Inside,
            );
            let bar = Rect::from_center_size(pos2(r.left() + 1.5, r.center().y), vec2(3.0, 16.0));
            ui.painter().rect_filled(bar, 1.5, p.text);
        } else if resp.hovered() || resp.has_focus() {
            ui.painter().rect_filled(r, 6.0, p.hover);
        }
        let c = if on || resp.hovered() {
            p.text
        } else {
            p.muted
        };
        let x = if wide { r.left() + 20.0 } else { r.center().x };
        theme::paint_glyph(ui.painter(), pos2(x, r.center().y), icon, 15.0, c);
        if wide {
            theme::text_in(
                ui,
                pos2(r.left() + 38.0, r.center().y),
                r.width() - 42.0,
                name,
                theme::regular(13.5),
                c,
            );
        } else {
            resp.clone().on_hover_text(name);
        }
        if resp.clicked() {
            s.section = section;
            s.confirm = None;
            s.find.clear();
        }
    }
}
