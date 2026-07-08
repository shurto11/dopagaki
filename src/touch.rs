//! touch-server クライアント。
//!
//! pane-player が描いている領域(`tmp/region` の "x,y,w,h" + fb の画面サイズ)を
//! 画面に対する 0..1 の矩形として touch-server に申告し、その矩形内で起きた
//! タッチイベントだけを受け取る(spotatui-pip / touch-paint と同じ region 方式)。
//! `up` を見て上下スワイプを検出したら共有フラグを立て、run_session が
//! `mpv playlist-next` で次の動画へスキップする。

use crate::state;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// 上下スワイプと判定する最小縦移動量(画面高に対する割合)
const SWIPE_FRAC: f64 = 0.12;

/// 画面に対する 0..1 の割合で表した矩形(touch-server の FracRect に対応)。
#[derive(Serialize, Clone, Copy, PartialEq, Debug)]
struct FracRect {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

/// 接続直後に 1 行だけ送る申告メッセージ。
#[derive(Serialize)]
struct Hello {
    hello: &'static str,
    pane: Option<String>,
    region: Option<FracRect>,
}

/// サーバーから届くイベント。必要なのは up の始点・終点だけなので、
/// type と座標だけを緩く受ける(他の type / 余分なフィールドは無視)。
#[derive(Deserialize)]
struct RawEvent {
    #[serde(rename = "type")]
    typ: String,
    #[serde(default)]
    fx0: f64,
    #[serde(default)]
    fy0: f64,
    #[serde(default)]
    fx1: f64,
    #[serde(default)]
    fy1: f64,
}

/// ソケットパス: `$TOUCH_SERVER_SOCK` > `$XDG_RUNTIME_DIR/touch-server.sock` > `/tmp/...`。
fn socket_path() -> String {
    if let Ok(p) = std::env::var("TOUCH_SERVER_SOCK") {
        if !p.is_empty() {
            return p;
        }
    }
    match std::env::var("XDG_RUNTIME_DIR") {
        Ok(d) if !d.is_empty() => format!("{d}/touch-server.sock"),
        _ => "/tmp/touch-server.sock".to_string(),
    }
}

/// 画面(fb0)の仮想解像度を (幅, 高さ) で返す。
fn screen_size() -> Option<(f64, f64)> {
    let s = std::fs::read_to_string("/sys/class/graphics/fb0/virtual_size").ok()?;
    let (w, h) = s.trim().split_once(',')?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
}

/// `tmp/region`(ピクセル "x,y,w,h")を画面に対する frac 矩形へ変換する。
/// pane-player がまだ領域を書いていない / 画面サイズ不明なら None。
fn read_region() -> Option<FracRect> {
    let (sw, sh) = screen_size()?;
    if sw <= 0.0 || sh <= 0.0 {
        return None;
    }
    let s = std::fs::read_to_string(state::region_file()).ok()?;
    let v: Vec<f64> = s.trim().split(',').filter_map(|t| t.trim().parse().ok()).collect();
    let [x, y, w, h] = v[..] else {
        return None;
    };
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    Some(FracRect {
        left: x / sw,
        top: y / sh,
        right: (x + w) / sw,
        bottom: (y + h) / sh,
    })
}

/// touch-client スレッドを起動する(detached)。プロセス終了時に道連れで止まる。
/// `skip` が立つと run_session が次の動画へスキップする。
pub fn spawn(skip: Arc<AtomicBool>) {
    std::thread::spawn(move || loop {
        // pane-player が領域を書き出すまで待つ
        let Some(region) = read_region() else {
            std::thread::sleep(Duration::from_millis(200));
            continue;
        };
        if let Err(e) = session(region, &skip) {
            eprintln!("touch-client: {e}");
        }
        // 切断 / 領域変更で抜けたら張り直す
        std::thread::sleep(Duration::from_millis(300));
    });
}

/// 1 接続ぶんの受信ループ。EOF かペイン領域変更で Ok を返して張り直しさせる。
fn session(region: FracRect, skip: &AtomicBool) -> Result<()> {
    let stream = UnixStream::connect(socket_path())?;
    let hello = Hello {
        hello: "dopagaki",
        pane: std::env::var("TMUX_PANE").ok(),
        region: Some(region),
    };
    (&stream).write_all(format!("{}\n", serde_json::to_string(&hello)?).as_bytes())?;
    // 領域変更を検知するため、ブロックしっぱなしにせず定期的に起こす
    stream.set_read_timeout(Some(Duration::from_millis(500)))?;

    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        match (&stream).read(&mut chunk) {
            Ok(0) => return Ok(()), // サーバー切断
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                    let line: Vec<u8> = buf.drain(..=pos).collect();
                    handle_line(&line, skip);
                }
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut => {
                // 領域が変わっていたら、新しい region で申告し直す
                if read_region().is_some_and(|r| r != region) {
                    return Ok(());
                }
            }
            Err(e) => return Err(e.into()),
        }
    }
}

/// 1 行を解釈し、上下スワイプなら skip フラグを立てる。
fn handle_line(line: &[u8], skip: &AtomicBool) {
    let Ok(ev) = serde_json::from_slice::<RawEvent>(line) else {
        return;
    };
    if ev.typ != "up" {
        return;
    }
    let dx = ev.fx1 - ev.fx0;
    let dy = ev.fy1 - ev.fy0;
    // 縦移動が十分大きく、横より縦が支配的なら「上下スワイプ」→ 次の動画
    if dy.abs() >= SWIPE_FRAC && dy.abs() > dx.abs() {
        skip.store(true, Ordering::Relaxed);
    }
}
