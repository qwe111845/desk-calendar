//! 用程式畫出日曆圖示（紅色頁首＋日期數字），托盤與執行檔共用。

const DIGITS: [[u8; 5]; 10] = [
    [7, 5, 5, 5, 7],
    [2, 6, 2, 2, 7],
    [7, 1, 7, 4, 7],
    [7, 1, 7, 1, 7],
    [5, 5, 7, 1, 1],
    [7, 4, 7, 1, 7],
    [7, 4, 7, 5, 7],
    [7, 1, 1, 1, 1],
    [7, 5, 7, 5, 7],
    [7, 5, 7, 1, 7],
];

/// 回傳 `size`×`size` 的 RGBA 像素。
pub fn render(size: u32, day: u32) -> Vec<u8> {
    let mut px = vec![0u8; (size * size * 4) as usize];
    let digits: Vec<usize> = if day >= 10 {
        vec![(day / 10 % 10) as usize, (day % 10) as usize]
    } else {
        vec![day as usize]
    };
    // 以 32 格設計座標取樣。
    for y in 0..size {
        for x in 0..size {
            let (u, v) = (
                ((x * 2 + 1) * 16 / size) as i32,
                ((y * 2 + 1) * 16 / size) as i32,
            );
            if !inside_round_rect(u, v) {
                continue;
            }
            let ink = v < 8 || is_ink(&digits, u, v);
            let c = match (v < 8, ink) {
                (true, _) => [196, 78, 58],
                (_, true) => [38, 42, 46],
                _ => [250, 249, 246],
            };
            let i = ((y * size + x) * 4) as usize;
            px[i..i + 3].copy_from_slice(&c);
            px[i + 3] = 255;
        }
    }
    px
}

fn inside_round_rect(u: i32, v: i32) -> bool {
    let dx = (4 - u).max(u - 27).max(0);
    let dy = (4 - v).max(v - 27).max(0);
    dx * dx + dy * dy <= 12
}

fn is_ink(digits: &[usize], u: i32, v: i32) -> bool {
    const CELL: i32 = 3;
    let width = digits.len() as i32 * 4 * CELL - CELL;
    let (x, y) = (u - (32 - width) / 2, v - 12);
    if x < 0 || y < 0 || x >= width || y >= 5 * CELL {
        return false;
    }
    let (col, row) = (x / CELL, (y / CELL) as usize);
    col % 4 < 3 && DIGITS[digits[(col / 4) as usize]][row] >> (2 - col % 4) & 1 == 1
}
