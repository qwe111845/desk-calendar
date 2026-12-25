//! 產生執行檔圖示並嵌入版本資訊。
use std::{env, fs, path::Path};

#[path = "src/icon.rs"]
mod icon;

/// 宣告支援 Windows 10 以上；沒有這個，系統不讓半透明視窗放進工作列。
const MANIFEST: &str = r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application><supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/></application>
  </compatibility>
</assembly>"#;

fn main() {
    println!("cargo:rerun-if-changed=src/icon.rs");
    println!("cargo:rerun-if-changed=build.rs");
    // 從隨身碟執行時先整個讀進記憶體，中途拔掉也不會當掉。
    println!("cargo:rustc-link-arg-bins=/SWAPRUN:CD");
    let ico = Path::new(&env::var("OUT_DIR").expect("cargo 會提供 OUT_DIR")).join("app.ico");
    fs::write(&ico, encode_ico(&[16, 32, 48, 64, 256])).expect("寫不出圖示檔");
    winresource::WindowsResource::new()
        .set_icon(ico.to_str().expect("圖示路徑不是 UTF-8"))
        .set("ProductName", "桌面行事曆")
        .set("FileDescription", "桌面行事曆")
        .set_manifest(MANIFEST)
        .compile()
        .expect("嵌入版本資訊失敗");
}

fn encode_ico(sizes: &[u32]) -> Vec<u8> {
    let images: Vec<Vec<u8>> = sizes
        .iter()
        .map(|&s| {
            let rgba = icon::render(s, 31);
            let mut b = vec![];
            for v in [40u32, s, s * 2, 1 | 32 << 16, 0, 0, 0, 0, 0, 0] {
                b.extend(v.to_le_bytes());
            }
            for row in rgba.chunks((s * 4) as usize).rev() {
                b.extend(row.chunks(4).flat_map(|p| [p[2], p[1], p[0], p[3]]));
            }
            b.extend(vec![0u8; (s.div_ceil(32) * 4 * s) as usize]);
            b
        })
        .collect();
    let mut out = vec![0, 0, 1, 0, sizes.len() as u8, 0];
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (s, img) in sizes.iter().zip(&images) {
        // 格式規定 256 要寫成 0，轉成 u8 剛好就是。
        out.extend([*s as u8, *s as u8, 0, 0, 1, 0, 32, 0]);
        out.extend((img.len() as u32).to_le_bytes());
        out.extend(offset.to_le_bytes());
        offset += img.len() as u32;
    }
    out.extend(images.into_iter().flatten());
    out
}
