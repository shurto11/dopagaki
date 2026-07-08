//! ページURL → 直 video ストリームURL の先行解決パイプライン。
//!
//! mpv の ytdl_hook は YouTube の EJS チャレンジ解決
//! (`--remote-components ejs:github`)に ~15-17秒かかる。動画切替のたびに
//! これが走ると「次の動画に遷移するまで」が長くなる(計測で 9-10秒のギャップ)。
//!
//! そこで本モジュールがバックグラウンドで次の数本ぶんの直URL
//! (googlevideo の videoplayback)を先に `yt-dlp -g` で解決してバッファする。
//! run_session は解決済みの直URLを mpv へ loadfile するだけなので ytdl_hook が
//! 起動せず、最初のフレームまで ~0.4秒で遷移できる(計測値)。
//!
//! 音声はミュート運用(`--mute=yes`)なので video-only を解決すれば足り、
//! 解像度・fps はいずれも無劣化(従来と同じフォーマット選択)。

use crate::{player, state};
use anyhow::{bail, Result};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 解決済みの1本。`page_url` はコメント取得/GAS送信に、`direct_url` は mpv 投入に使う。
pub struct Video {
    pub page_url: String,
    pub direct_url: String,
}

/// 先行解決した [`Video`] を順に受け取るパイプライン。
pub struct Pipeline {
    rx: Receiver<Video>,
    term: Arc<AtomicBool>,
}

impl Pipeline {
    /// 解決スレッドを起動する。最大3本ぶん(チャネル2 + 解決中1)を先読みする。
    pub fn start(term: Arc<AtomicBool>) -> Self {
        // send は満杯でブロックするので「先読みしすぎない」背圧になる
        let (tx, rx) = sync_channel::<Video>(2);
        let t = Arc::clone(&term);
        std::thread::spawn(move || resolver_loop(tx, &t));
        Pipeline { rx, term }
    }

    /// 非ブロッキング取得(プリフェッチ用)。まだ解決できていなければ None。
    pub fn try_next(&self) -> Option<Video> {
        self.rx.try_recv().ok()
    }

    /// 解決済みが届くまで最大 `per_wait` 待つ(最初の1本用)。
    /// term が立っているか切断されたら None。タイムアウトでも None を返すので
    /// 呼び出し側でフィード補充しながら再試行する。
    pub fn next_blocking(&self, per_wait: Duration) -> Option<Video> {
        if self.term.load(Ordering::Relaxed) {
            return None;
        }
        match self.rx.recv_timeout(per_wait) {
            Ok(v) => Some(v),
            Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => None,
        }
    }
}

/// `yt-dlp -g` で video-only の直URLを1本解決する。
/// EJS チャレンジ解決フラグは mpv 側の ytdl-raw-options と揃える。
pub fn resolve_direct(page_url: &str) -> Result<String> {
    // SIGTERM はフラグのポーリング式なので、ここで無限ブロックしないよう
    // coreutils の timeout で上限を切る(danmaku::fetch_comments と同様)
    let mut cmd = Command::new("timeout");
    cmd.args([
        "30",
        "yt-dlp",
        "-g",
        "--no-warnings",
        // EJS チャレンジ対応(mpv の ytdl-raw-options と同じ)
        "--js-runtimes",
        "node",
        "--remote-components",
        "ejs:github",
        // 音声はミュートなので video-only で十分(720p avc 優先、無ければ素の720p)
        "-f",
        "bestvideo[height<=720][vcodec^=avc]/bestvideo[height<=720]/best[height<=720]/best",
    ]);
    if let Some(c) = player::cookies_path() {
        cmd.arg("--cookies").arg(c);
    }
    cmd.arg(page_url);
    let out = cmd.output()?;
    if !out.status.success() {
        bail!(
            "yt-dlp -g 失敗: {}",
            String::from_utf8_lossy(&out.stderr)
                .lines()
                .last()
                .unwrap_or("")
        );
    }
    // -f は単一フォーマット指定なので -g の出力は1行(直URL)
    let url = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    if url.is_empty() {
        bail!("yt-dlp -g がURLを返さなかった");
    }
    Ok(url)
}

/// 解決スレッド本体。キューからページURLを取り、直URLへ解決して送る。
/// キューが空なら少し待つ(フィード補充は run_session 側が起動する)。
fn resolver_loop(tx: SyncSender<Video>, term: &AtomicBool) {
    while !term.load(Ordering::Relaxed) {
        let page = match state::queue_pop() {
            Ok(Some(p)) => p,
            _ => {
                std::thread::sleep(Duration::from_millis(800));
                continue;
            }
        };
        let start = Instant::now();
        match resolve_direct(&page) {
            Ok(direct) => {
                eprintln!("URL解決({:.1}s): {page}", start.elapsed().as_secs_f32());
                // send は受信側が落ちる(=シャットダウン)とエラーになる
                if tx
                    .send(Video {
                        page_url: page,
                        direct_url: direct,
                    })
                    .is_err()
                {
                    return;
                }
            }
            Err(e) => eprintln!("URL解決失敗(スキップ): {page}: {e}"),
        }
    }
}
