#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod backup;
mod csv_import;
mod dialogs;
mod editor;
mod icon;
mod ics;
mod import;
mod layout;
mod links;
mod lunar;
mod model;
mod page;
mod platform;
mod quick;
mod recur;
mod settings;
mod sync;
mod taskbar;
mod theme;
mod tray;
mod update;

use eframe::Renderer;
use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetupCreateNew};
use model::{Settings, Store};
use std::cell::Cell;
use std::path::PathBuf;
use std::sync::Arc;

fn main() {
    if let Err(e) = run() {
        platform::error_box(&format!("{e:#}"));
        std::process::exit(1);
    }
}

fn run() -> anyhow::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let portable = platform::portable_dir();
    let mut dir = portable.clone().unwrap_or_else(Store::default_dir);
    let mut startup = false;
    while let Some(a) = args.next() {
        match a.to_str() {
            // 把資料放在指定的資料夾。
            Some("--data-dir") => {
                dir = PathBuf::from(
                    args.next()
                        .ok_or_else(|| anyhow::anyhow!("--data-dir 後面要接資料夾"))?,
                );
            }
            // 給安裝程式用，不顯示任何視窗：0＝沒在執行，10＝已結束，1＝結束不了。
            Some("--quit") => std::process::exit(match platform::quit_running() {
                Ok(running) => i32::from(running) * 10,
                Err(_) => 1,
            }),
            Some(platform::STARTUP) => startup = true,
            _ => anyhow::bail!("不認得的參數：{}", a.to_string_lossy()),
        }
    }
    if !platform::acquire_single_instance(&dir.to_string_lossy()) {
        return Ok(());
    }
    let store = Store::new(&dir)?;
    let (data, notice) = store.load()?;
    // 可攜版不碰登錄檔。
    if portable.is_none() {
        platform::refresh_autostart();
    }
    // 登入時只留工作列；讀檔有狀況時還是要打開讓人看到。
    let quiet = startup && data.settings.start_small && notice.is_none();

    let view = viewport(&data.settings);
    // 視窗開得起來才會取走；還在就代表是顯示方式的問題，可以換一種再試。
    let parts = Cell::new(Some((data, store, notice)));
    let open = |renderer| {
        eframe::run_native(
            "DeskCalendar",
            options(view.clone(), renderer),
            Box::new(|cc| {
                let (data, store, notice) = parts.take().ok_or("行事曆已經開過一次")?;
                theme::install_fonts(&cc.egui_ctx);
                theme::install_style(&cc.egui_ctx);
                let mut app = app::CalApp::new(data, Some(store), notice);
                app.portable = portable.is_some();
                Ok(Box::new(tray::Shell::new(cc, app, quiet)?))
            }),
        )
    };
    let Err(gl) = open(Renderer::Glow) else {
        return Ok(());
    };
    let Some(rest) = parts.take() else {
        anyhow::bail!("無法建立視窗：{gl}");
    };
    parts.set(Some(rest));
    platform::clear_backing();
    open(Renderer::Wgpu).map_err(|dx| {
        if parts.take().is_none() {
            return anyhow::anyhow!("無法建立視窗：{dx}");
        }
        anyhow::anyhow!(
            "這台電腦的顯示功能開不起行事曆。\n\n\
             請先更新 Windows 和顯示卡驅動程式，再打開一次。還是不行的話，把這個畫面拍下來回報。\n\n\
             OpenGL：{gl}\nDirectX 12：{dx}"
        )
    })
}

/// 平常用 OpenGL；虛擬機、遠端桌面或缺驅動程式的電腦可能沒有 2.0，改用 DX12。
fn options(viewport: egui::ViewportBuilder, renderer: Renderer) -> eframe::NativeOptions {
    let mut setup = WgpuSetupCreateNew::without_display_handle();
    setup.instance_descriptor.backends = wgpu::Backends::DX12;
    // 預設的方式不支援透明。
    setup
        .instance_descriptor
        .backend_options
        .dx12
        .presentation_system = wgpu::Dx12SwapchainKind::DxgiFromVisual;
    // 預設會先佔好幾百 MB，這裡用不到。
    setup.device_descriptor = Arc::new(|_| wgpu::DeviceDescriptor {
        memory_hints: wgpu::MemoryHints::MemoryUsage,
        ..Default::default()
    });
    eframe::NativeOptions {
        viewport,
        renderer,
        wgpu_options: WgpuConfiguration {
            wgpu_setup: setup.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn viewport(s: &Settings) -> egui::ViewportBuilder {
    let size = egui::vec2(
        s.size[0].max(app::MIN_SIZE.x),
        s.size[1].max(app::MIN_SIZE.y),
    );
    let mut v = egui::ViewportBuilder::default()
        .with_title(platform::TITLE)
        .with_inner_size(size)
        .with_min_inner_size(app::MIN_SIZE)
        .with_decorations(false)
        .with_transparent(true)
        .with_taskbar(false)
        .with_resizable(true)
        .with_icon(egui::IconData {
            rgba: icon::render(32, 31),
            width: 32,
            height: 32,
        });
    let [_, top, right, _] = platform::work_area();
    // 沒有記錄，或原本的螢幕已經不在，就放在主螢幕右上角。
    let pos = s.pos.filter(|p| {
        platform::on_any_monitor(
            (p[0] as i32).saturating_add(80),
            (p[1] as i32).saturating_add(20),
        )
    });
    let [x, y] = pos.unwrap_or([(right as f32 - size.x - 24.0).max(0.0), top as f32 + 24.0]);
    v = v.with_position([x, y]);
    v
}
