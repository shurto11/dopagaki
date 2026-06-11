// Rust側での弾幕合成。
// mpv 0.37は再生中のsub-add(字幕追加)で再生が止まるため、
// 「再生開始→裏でコメント取得→届いたら表示」を実現するには
// mpvの字幕ではなくブリット時にフレームへ直接描画する必要がある。

use ab_glyph::{Font, FontVec, ScaleFont};
use anyhow::{Context, Result};
use std::process::Command;
use std::sync::Arc;

const ROWS: usize = 8;
const SPEED: f64 = 6.0; // 秒で画面を横断

/// fc-matchでシステムのCJKフォントを探して読み込む(NotoSansCJK等、起動時に1回)
pub fn load_font() -> Result<Arc<FontVec>> {
    let out = Command::new("fc-match")
        .args(["-f", "%{file}\n%{index}", "Noto Sans CJK JP"])
        .output()
        .context("fc-match実行失敗")?;
    let s = String::from_utf8_lossy(&out.stdout);
    let mut lines = s.lines();
    let file = lines.next().context("fc-match: フォントが見つかりません")?;
    let index: u32 = lines.next().and_then(|i| i.parse().ok()).unwrap_or(0);
    let data = std::fs::read(file).with_context(|| format!("フォント読み込み失敗: {file}"))?;
    let font = FontVec::try_from_vec_and_index(data, index)
        .with_context(|| format!("フォントパース失敗: {file}"))?;
    Ok(Arc::new(font))
}

struct Event {
    at: f64, // 表示開始(動画内時刻)
    text: String,
    row: usize,
}

/// 簡易xorshift(randクレートを増やすほどの用途ではない)
struct Rng(u64);
impl Rng {
    fn new() -> Self {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as u64 | 1)
            .unwrap_or(0x9e3779b9);
        Self(seed)
    }
    fn next_f64(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

pub struct Danmaku {
    font: Arc<FontVec>,
    events: Vec<Event>,
}

impl Danmaku {
    /// タイムスタンプのないコメントへ、現在位置から動画終端までの
    /// ランダム時刻を割り当てる。
    pub fn new(font: Arc<FontVec>, comments: &[String], duration: f64, pos: f64) -> Self {
        let mut rng = Rng::new();
        let start = pos + 1.0;
        let end = (duration - 2.0).max(start + 5.0);

        let mut events: Vec<Event> = comments
            .iter()
            .map(|c| sanitize(c))
            .filter(|t| !t.trim().is_empty())
            .map(|text| Event {
                at: start + rng.next_f64() * (end - start),
                text,
                row: 0,
            })
            .collect();
        events.sort_by(|a, b| a.at.total_cmp(&b.at));

        // 行割り当て: 前のコメントの尻尾が右端を抜けるまで行を塞ぐ
        // (幅は全角1em/半角0.5em換算の概算。実描画幅と多少ずれても実害なし)
        let mut row_free = [0.0f64; ROWS];
        for e in events.iter_mut() {
            let row = row_free
                .iter()
                .position(|&t| t <= e.at)
                .unwrap_or_else(|| {
                    row_free
                        .iter()
                        .enumerate()
                        .min_by(|a, b| a.1.total_cmp(b.1))
                        .map(|(i, _)| i)
                        .unwrap_or(0)
                });
            let em: f64 = e
                .text
                .chars()
                .map(|c| if c.is_ascii() { 0.5 } else { 1.0 })
                .sum();
            // 画面幅 ≒ 9:16動画で約9em(高さ/16のフォント)とみなす
            row_free[row] = e.at + em / (9.0 + em) * SPEED + 0.3;
            e.row = row;
        }
        Self { font, events }
    }

    /// BGRAバッファ(w x h)へ動画内時刻tの弾幕を描画する
    pub fn draw(&self, buf: &mut [u8], w: u32, h: u32, t: f64) {
        let px = (h as f32 / 16.0).max(16.0);
        let scaled = self.font.as_scaled(px);
        let row_h = h as f32 / ROWS as f32;
        for e in &self.events {
            let p = (t - e.at) / SPEED;
            if !(0.0..1.0).contains(&p) {
                continue;
            }
            let tw = text_width(&scaled, &e.text);
            let x = w as f32 - (w as f32 + tw) * p as f32;
            let y = e.row as f32 * row_h + 2.0;
            draw_text(buf, w, h, x, y, &e.text, &scaled);
        }
    }

    /// まだ表示が残っているか(全部流れ終わったら呼び出し側で破棄できる)
    pub fn finished(&self, t: f64) -> bool {
        self.events.last().is_none_or(|e| t > e.at + SPEED)
    }
}

/// 制御文字と非BMP文字(絵文字等、フォント欠けの原因)を除去
fn sanitize(s: &str) -> String {
    s.chars()
        .filter(|c| (*c as u32) <= 0xFFFF && !c.is_control())
        .collect::<String>()
        .trim()
        .to_string()
}

fn text_width<F: Font, SF: ScaleFont<F>>(scaled: &SF, text: &str) -> f32 {
    text.chars()
        .map(|c| scaled.h_advance(scaled.glyph_id(c)))
        .sum()
}

/// 白文字+右下黒影でテキストを1行描画する
fn draw_text<F: Font, SF: ScaleFont<F>>(
    buf: &mut [u8],
    w: u32,
    h: u32,
    x: f32,
    y: f32,
    text: &str,
    scaled: &SF,
) {
    let ascent = scaled.ascent();
    let mut cursor = x;
    for c in text.chars() {
        let gid = scaled.glyph_id(c);
        let advance = scaled.h_advance(gid);
        // 完全に画面外の文字はスキップ
        if cursor + advance >= 0.0 && cursor < w as f32 {
            let glyph = gid.with_scale_and_position(scaled.scale(), ab_glyph::point(cursor, y + ascent));
            if let Some(og) = scaled.font().outline_glyph(glyph) {
                let bounds = og.px_bounds();
                // カバレッジを一度ラスタライズし、影(黒)→本体(白)の2回ブレンド
                og.draw(|gx, gy, cov| {
                    if cov < 0.05 {
                        return;
                    }
                    let bx = bounds.min.x as i64 + gx as i64;
                    let by = bounds.min.y as i64 + gy as i64;
                    blend(buf, w, h, bx + 2, by + 2, 0, 0, 0, cov); // 影
                    blend(buf, w, h, bx, by, 255, 255, 255, cov); // 本体
                });
            }
        }
        cursor += advance;
    }
}

#[inline]
fn blend(buf: &mut [u8], w: u32, h: u32, x: i64, y: i64, b: u8, g: u8, r: u8, cov: f32) {
    if x < 0 || y < 0 || x >= w as i64 || y >= h as i64 {
        return;
    }
    let i = ((y as u32 * w + x as u32) * 4) as usize;
    let a = cov.clamp(0.0, 1.0);
    buf[i] = (buf[i] as f32 * (1.0 - a) + b as f32 * a) as u8;
    buf[i + 1] = (buf[i + 1] as f32 * (1.0 - a) + g as f32 * a) as u8;
    buf[i + 2] = (buf[i + 2] as f32 * (1.0 - a) + r as f32 * a) as u8;
}
