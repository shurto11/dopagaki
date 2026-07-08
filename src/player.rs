use crate::{fb::Framebuffer, mpv, overlay, render, state, tmux};
use anyhow::{bail, Context, Result};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const FRAMES_DIR: &str = "/dev/shm/dopagaki/frames";

pub fn base_dir() -> PathBuf {
    PathBuf::from(std::env::var("HOME").expect("HOME未設定")).join("ssd/tools/dopagaki")
}

pub fn cookies_path() -> Option<PathBuf> {
    let p = base_dir().join("tmp/cookies.txt");
    p.exists().then_some(p)
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub fn mpv_args(urls: &[String]) -> Vec<String> {
    let mut a: Vec<String> = vec![
        format!("--input-ipc-server={}", mpv::SOCK),
        "--hwdec=no".into(),
        // 720p上限 + 高速デコード + フレームドロップ許容
        "--ytdl-format=bestvideo[height<=720][vcodec^=avc]+bestaudio/bestvideo[height<=720]+bestaudio/best[height<=720]/best".into(),
        "--vd-lavc-fast".into(),
        "--framedrop=decoder+vo".into(),
        // ステータス行を抑制(pane-player経由ではstderrがログファイルに行くため)
        "--quiet".into(),
        "--osc=no".into(),
        // vo/image=error: フレーム保存ごとの "Saving ....jpg" ログを抑制
        "--msg-level=osd/libass=error,vo/image=error".into(),
        "--vo=image".into(),
        "--vo-image-format=jpg".into(),
        format!("--vo-image-outdir={FRAMES_DIR}"),
        "--vf=fps=10".into(),
        // 現在の動画再生中に次エントリのyt-dlp解決を先行実行する
        "--prefetch-playlist=yes".into(),
        // 弾幕はRust側でフレームに合成するため字幕は無効
        // (mpv 0.37は再生中のsub-addで止まるため、字幕方式では後乗せできない)
        "--sid=no".into(),
        // YouTubeのbot-check回避(ssbrowseと同じ)
        "--ytdl-raw-options-append=js-runtimes=node".into(),
        "--ytdl-raw-options-append=remote-components=ejs:github".into(),
        // このマシンのpipewireは壊れており(client-rt.conf欠落)、デフォルトAOのまま
        // m/9/0キーでAO再初期化が走るとmpvごと異常終了してペインが消える
        "--ao=alsa".into(),
        "--mute=yes".into(),
        // vo=imageはOSD合成非対応な上、OSDバーを出すキー(0/9/1/5等)で
        // OSD描画経路が非決定的にSIGSEGVするため全面無効化
        "--osd-level=0".into(),
        "--osd-bar=no".into(),
    ];
    if let Some(cookies) = cookies_path() {
        a.push(format!("--ytdl-raw-options-append=cookies={}", cookies.display()));
    }
    a.extend(urls.iter().cloned());
    a
}

pub fn cleanup_frames() {
    if let Ok(rd) = std::fs::read_dir(FRAMES_DIR) {
        for e in rd.flatten() {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

fn prepare_spawn() -> Result<()> {
    std::fs::create_dir_all(FRAMES_DIR)?;
    cleanup_frames();
    let _ = std::fs::remove_file(mpv::SOCK);
    Ok(())
}

/// tmuxを縦分割して右ペイン内でmpvを起動し、ペインIDを返す(playテスト用)。
/// mpvがペインのTTYを単独で持つためEIO問題は起きない(ssbrowseで実証済み)。
pub fn spawn_mpv_pane(urls: &[String]) -> Result<String> {
    prepare_spawn()?;
    let cmd = std::iter::once("mpv".to_string())
        .chain(mpv_args(urls))
        .map(|s| shell_quote(&s))
        .collect::<Vec<_>>()
        .join(" ");
    let out = Command::new("tmux")
        .args(["split-window", "-d", "-h", "-P", "-F", "#{pane_id}", &cmd])
        .output()
        .context("tmux split-window実行失敗")?;
    if !out.status.success() {
        bail!(
            "tmux split-window: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// pane-player用: 自ペイン内でmpvを子プロセスとして起動する。
/// stdin/stdout/stderrはペインのTTYを継承する(キー操作・ステータス表示)。
pub fn spawn_mpv_child(url: &str) -> Result<std::process::Child> {
    prepare_spawn()?;
    Command::new("mpv")
        .args(mpv_args(&[url.to_string()]))
        .spawn()
        .context("mpv起動失敗")
}

/// コメント取得をバックグラウンドで開始する(再生と並行)
pub fn spawn_comment_fetch(url: String) -> JoinHandle<Option<crate::danmaku::VideoInfo>> {
    std::thread::spawn(move || {
        match crate::danmaku::fetch_comments(&url, cookies_path().as_deref()) {
            Ok(info) => Some(info),
            Err(e) => {
                eprintln!("コメント取得失敗(弾幕なしで再生継続): {e}");
                None
            }
        }
    })
}

/// コメント取得スレッドが終わっていたら弾幕オーバーレイをBlitterに渡す
pub fn poll_comments(
    handle: &mut Option<JoinHandle<Option<crate::danmaku::VideoInfo>>>,
    bl: &mut Blitter,
    font: &Option<Arc<ab_glyph::FontVec>>,
    time_pos: Option<f64>,
) {
    let Some(font) = font else {
        *handle = None;
        return;
    };
    if handle.as_ref().is_some_and(|h| h.is_finished()) {
        if let Some(h) = handle.take() {
            if let Ok(Some(info)) = h.join() {
                println!("コメント{}件: {}", info.comments.len(), info.title);
                bl.set_overlay(overlay::Danmaku::new(
                    Arc::clone(font),
                    &info.comments,
                    info.duration,
                    time_pos.unwrap_or(0.0),
                ));
            }
        }
    }
}

/// 最新フレームのパスを返し、古いフレームは削除する(ssbrowse getLatestPipFrame相当)
fn latest_frame() -> Option<PathBuf> {
    let mut files: Vec<_> = std::fs::read_dir(FRAMES_DIR)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jpg"))
        .collect();
    files.sort();
    let latest = files.pop()?;
    for old in files {
        let _ = std::fs::remove_file(old);
    }
    Some(latest)
}

/// mpvの出力フレームをペイン領域へfbブリットする状態機械。
/// 100ms周期でtick()を呼ぶ。弾幕はset_overlay()後、動画内時刻に同期して合成される。
pub struct Blitter<'a> {
    fb: &'a Framebuffer,
    pane: String,
    pub reg: tmux::PaneRegion,
    /// 最新フレームのレターボックス済みBGRA(弾幕合成のベース)
    base: Option<(PathBuf, Vec<u8>)>,
    /// 直前に描画した(フレーム, 動画時刻ms)。同一なら再描画をスキップ
    last_drawn: Option<(PathBuf, i64)>,
    was_active: bool,
    overlay: Option<overlay::Danmaku>,
    pub blits: u64,
    pub last_blit: Instant,
}

impl<'a> Blitter<'a> {
    pub fn new(fb: &'a Framebuffer, pane: &str) -> Result<Self> {
        let reg = tmux::pane_region(Some(pane), fb.width, fb.height)?;
        Self::save_region(&reg);
        Ok(Self {
            fb,
            pane: pane.to_string(),
            reg,
            base: None,
            last_drawn: None,
            was_active: reg.active,
            overlay: None,
            blits: 0,
            last_blit: Instant::now(),
        })
    }

    pub fn set_overlay(&mut self, d: overlay::Danmaku) {
        self.overlay = Some(d);
        self.last_drawn = None;
    }

    pub fn clear_overlay(&mut self) {
        self.overlay = None;
        self.last_drawn = None;
    }

    fn save_region(reg: &tmux::PaneRegion) {
        let _ = std::fs::write(
            state::region_file(),
            format!("{},{},{},{}", reg.x, reg.y, reg.w, reg.h),
        );
    }

    /// Ok(false) = ペイン消滅
    pub fn tick(&mut self, tick: u64, time_pos: Option<f64>) -> Result<bool> {
        // 500msごとにペイン座標を再取得(リサイズ・ウィンドウ切替追従)
        if tick % 5 == 0 {
            // display-message -t は死んだペインIDで現在ペインにフォールバックし
            // 誤った領域に描いてしまうため、先に生存確認する
            if !tmux::pane_exists(&self.pane) {
                return Ok(false);
            }
            match tmux::pane_region(Some(&self.pane), self.fb.width, self.fb.height) {
                Ok(r) => {
                    if r != self.reg {
                        if r.w < self.reg.w || r.h < self.reg.h {
                            let _ = self.fb.clear(self.reg.x, self.reg.y, self.reg.w, self.reg.h);
                        }
                        self.reg = r;
                        Self::save_region(&r);
                        self.base = None; // サイズが変わるので作り直し
                        self.last_drawn = None;
                    }
                }
                Err(_) => return Ok(false),
            }
        }

        // 別ウィンドウ表示中は描画しない。復帰時は強制再描画
        if !self.reg.active {
            self.was_active = false;
            return Ok(true);
        }
        if !self.was_active {
            self.was_active = true;
            self.last_drawn = None;
        }

        // 最新フレームをデコードしてベースを更新
        // (書き込み途中のJPEGはデコード失敗するので黙ってスキップ、次フレームで回復)
        if let Some(f) = latest_frame() {
            if self.base.as_ref().map(|(p, _)| p) != Some(&f) {
                if let Ok(jpeg) = std::fs::read(&f) {
                    if let Ok(buf) = render::letterbox_bgra(&jpeg, self.reg.w, self.reg.h) {
                        self.base = Some((f, buf));
                    }
                }
            }
        }
        let Some((path, base)) = &self.base else {
            return Ok(true);
        };

        // フレームも動画時刻も変わっていなければ再描画しない
        let t_ms = time_pos.map_or(-1, |t| (t * 1000.0) as i64);
        if self.last_drawn.as_ref() == Some(&(path.clone(), t_ms)) {
            return Ok(true);
        }

        if let (Some(ov), Some(t)) = (&self.overlay, time_pos) {
            let mut out = base.clone();
            ov.draw(&mut out, self.reg.w, self.reg.h, t);
            let _ = self.fb.blit(self.reg.x, self.reg.y, self.reg.w, self.reg.h, &out);
            if ov.finished(t) {
                self.overlay = None; // 全部流れ終わったら合成をやめる
            }
        } else {
            let _ = self.fb.blit(self.reg.x, self.reg.y, self.reg.w, self.reg.h, base);
        }
        self.last_drawn = Some((path.clone(), t_ms));
        self.blits += 1;
        self.last_blit = Instant::now();
        Ok(true)
    }
}

pub fn cleanup(fb: &Framebuffer, pane: &str, last_region: Option<tmux::PaneRegion>) {
    let reg = if tmux::pane_exists(pane) {
        tmux::pane_region(Some(pane), fb.width, fb.height)
            .ok()
            .or(last_region)
    } else {
        last_region
    };
    let _ = Command::new("tmux").args(["kill-pane", "-t", pane]).output();
    if let Some(r) = reg {
        let _ = fb.clear(r.x, r.y, r.w, r.h);
    }
    cleanup_frames();
    let _ = std::fs::remove_file(mpv::SOCK);
    // fbterm/tmuxに残像領域を再描画させる
    let _ = Command::new("tmux").arg("refresh-client").output();
}

/// `dopagaki play <URL>` 用: 1本再生して終わるまでブロック(開発テスト用)
pub fn play(urls: &[String]) -> Result<()> {
    let fb = Framebuffer::open()?;
    let url = urls.first().context("URLを指定してください")?.clone();
    let pane = spawn_mpv_pane(urls)?;
    eprintln!("mpv pane: {pane}");
    let font = match overlay::load_font() {
        Ok(f) => Some(f),
        Err(e) => {
            eprintln!("フォント読み込み失敗(弾幕なし): {e}");
            None
        }
    };
    let mut comments = Some(spawn_comment_fetch(url));

    let result = (|| -> Result<tmux::PaneRegion> {
        let mut bl = Blitter::new(&fb, &pane)?;
        eprintln!(
            "blit開始: pane={pane} region=({},{}) {}x{} active={}",
            bl.reg.x, bl.reg.y, bl.reg.w, bl.reg.h, bl.reg.active
        );
        let start = Instant::now();
        let mut ipc_fails = 0u32;
        let mut tick = 0u64;
        loop {
            tick += 1;
            std::thread::sleep(Duration::from_millis(100));
            let time_pos = mpv::get_property(mpv::SOCK, "time-pos")
                .ok()
                .and_then(|v| v.as_f64());
            poll_comments(&mut comments, &mut bl, &font, time_pos);
            if !bl.tick(tick, time_pos)? {
                eprintln!(
                    "ペイン消滅でブリット終了 (t={:.1}s blits={})",
                    start.elapsed().as_secs_f32(),
                    bl.blits
                );
                return Ok(bl.reg);
            }
            // 2秒ごとにmpv生存確認(起動猶予10秒、3回連続失敗で終了とみなす)
            if tick % 20 == 0 && start.elapsed() > Duration::from_secs(10) {
                if mpv::alive(mpv::SOCK) {
                    ipc_fails = 0;
                } else {
                    ipc_fails += 1;
                    if ipc_fails >= 3 {
                        eprintln!("mpv IPC死亡でブリット終了 (blits={})", bl.blits);
                        return Ok(bl.reg);
                    }
                }
            }
        }
    })();

    cleanup(&fb, &pane, result.as_ref().ok().copied());
    result.map(|_| ())
}
