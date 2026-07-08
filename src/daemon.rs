use crate::{fb::Framebuffer, mpv, player, state};
use anyhow::{bail, Context, Result};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// /dopagaki on: モード有効化。再生自体は次のUserPromptSubmit hookから
pub fn cmd_on() -> Result<()> {
    std::fs::write(state::on_file(), "")?;
    if state::queue_len() < 5 {
        // フィード取得は遅い(10-30秒)のでここで先行して仕込んでおく
        match state::spawn_fetch_feed() {
            Ok(Some(_)) => println!("おすすめフィードを取得中..."),
            Ok(None) => {}
            Err(e) => eprintln!("フィード取得の起動に失敗: {e}"),
        }
    }
    println!(
        "dopagakiモード ON (キュー残{}件)。次のプロンプト送信から再生されます。",
        state::queue_len()
    );
    Ok(())
}

pub fn cmd_off() -> Result<()> {
    let _ = std::fs::remove_file(state::on_file());
    hook_stop();
    println!("dopagakiモード OFF");
    Ok(())
}

pub fn cmd_status() -> Result<()> {
    println!("mode: {}", if state::is_on() { "on" } else { "off" });
    println!(
        "player: {}",
        match state::pid_alive(&state::player_pid_file()) {
            Some(pid) => format!("running (pid {pid})"),
            None => "stopped".into(),
        }
    );
    println!("queue: {}件", state::queue_len());
    println!(
        "fetcher: {}",
        if state::pid_alive(&state::fetch_pid_file()).is_some() {
            "running"
        } else {
            "idle"
        }
    );
    Ok(())
}

/// UserPromptSubmit hook: 即returnが必須(ペイン作成だけして戻る)
pub fn hook_start() -> Result<()> {
    if !state::is_on() {
        return Ok(());
    }
    if state::pid_alive(&state::player_pid_file()).is_some() {
        return Ok(()); // 再生中
    }
    if state::pid_alive(&state::standalone_pid_file()).is_some() {
        return Ok(()); // standalone再生中(frames/IPCソケットを共有するため二重起動しない)
    }
    state::stop_bgm();
    let exe = std::env::current_exe()?;
    let mut cmd = Command::new("tmux");
    cmd.args(["split-window", "-d", "-h", "-P", "-F", "#{pane_id}"]);
    // hookはClaude Codeのペイン内で実行されるので、そのペインの隣に分割する
    if let Ok(p) = std::env::var("TMUX_PANE") {
        cmd.args(["-t", &p]);
    }
    // stderrをログへ(ペインが閉じても原因を追えるように)。stdoutはペインに表示
    cmd.arg(format!(
        "{} pane-player 2>>{}",
        exe.display(),
        state::tmp_dir().join("player.log").display()
    ));
    let out = cmd.output().context("tmux split-window実行失敗")?;
    if !out.status.success() {
        bail!(
            "tmux split-window: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    std::fs::write(
        state::pane_id_file(),
        String::from_utf8_lossy(&out.stdout).trim(),
    )?;
    Ok(())
}

/// Stop hook / off: pane-playerを止めて残骸を掃除する
pub fn hook_stop() {
    // standalone再生中はhooks管轄外なので何もしない
    // (pkill -f のフォールバックがstandaloneのmpvまで殺してしまうのを防ぐ)
    if state::pid_alive(&state::standalone_pid_file()).is_some() {
        return;
    }
    // pane-playerにSIGTERM(自前でfbクリアして終了し、ペインも閉じる)
    if let Some(pid) = state::pid_alive(&state::player_pid_file()) {
        let _ = Command::new("kill").arg(pid.to_string()).output();
        for _ in 0..20 {
            if state::pid_alive(&state::player_pid_file()).is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        // yt-dlp等でブロック中だとSIGTERMフラグを処理できないのでSIGKILLへ昇格
        // (後始末はこの関数のフォールバックで行う)
        if state::pid_alive(&state::player_pid_file()).is_some() {
            let _ = Command::new("kill").args(["-9", &pid.to_string()]).output();
            for _ in 0..10 {
                if state::pid_alive(&state::player_pid_file()).is_none() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
    // 以下はフォールバック(player自身のクリーンアップが正常なら大半は空振り)
    let _ = Command::new("pkill")
        .args(["-f", "vo-image-outdir=/dev/shm/dopagaki"])
        .output();
    if let Ok(pane) = std::fs::read_to_string(state::pane_id_file()) {
        let _ = Command::new("tmux")
            .args(["kill-pane", "-t", pane.trim()])
            .output();
    }
    let _ = std::fs::remove_file(state::pane_id_file());
    if let (Ok(fb), Ok(s)) = (
        Framebuffer::open(),
        std::fs::read_to_string(state::region_file()),
    ) {
        let v: Vec<u32> = s.trim().split(',').filter_map(|t| t.parse().ok()).collect();
        if let [x, y, w, h] = v[..] {
            let _ = fb.clear(x, y, w, h);
        }
    }
    let _ = std::fs::remove_file(state::region_file());
    let _ = std::fs::remove_file(state::player_pid_file());
    player::cleanup_frames();
    let _ = std::fs::remove_file(mpv::SOCK);
    // fbterm/tmuxに残像領域を再描画させる
    let _ = Command::new("tmux").arg("refresh-client").output();
}

fn ensure_fetcher(fetcher: &mut Option<Child>) {
    // 終了済みの子を回収(ゾンビ防止)
    if let Some(c) = fetcher.as_mut() {
        if c.try_wait().ok().flatten().is_some() {
            *fetcher = None;
        }
    }
    if fetcher.is_none() {
        match state::spawn_fetch_feed() {
            Ok(c) => *fetcher = c,
            Err(e) => eprintln!("フィード取得の起動に失敗: {e}"),
        }
    }
}

/// 最初の1本の直URLが解決されるまで、フィードを補充しつつ待つ(最大2分)。
/// 解決は resolver スレッドが先行実行しているので、通常は数秒で返る。
fn wait_first(
    term: &AtomicBool,
    fetcher: &mut Option<Child>,
    pipeline: &crate::resolver::Pipeline,
) -> Option<crate::resolver::Video> {
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        if term.load(Ordering::Relaxed) {
            return None;
        }
        if state::queue_len() <= 3 {
            ensure_fetcher(fetcher);
        }
        if let Some(v) = pipeline.next_blocking(Duration::from_millis(1000)) {
            return Some(v);
        }
        if Instant::now() > deadline {
            eprintln!("キューが補充されないため終了します");
            return None;
        }
        println!("キューが空です。おすすめフィード取得中...");
    }
}

/// 1つのmpvプロセスでキューの動画を連続再生する。
/// フレームが出始めたら次のURLを loadfile append で先読みし、
/// --prefetch-playlist によって動画間のyt-dlp待ちを消す。
/// playlist-pos の変化で動画切り替わりを検知してコメントを更新する。
fn run_session(
    fb: &Framebuffer,
    pane: &str,
    mpv_child: &mut Child,
    term: &Arc<AtomicBool>,
    fetcher: &mut Option<Child>,
    pipeline: &crate::resolver::Pipeline,
    first_page: String,
    font: &Option<std::sync::Arc<ab_glyph::FontVec>>,
    skip: &Arc<AtomicBool>,
) -> Result<()> {
    let mut bl = player::Blitter::new(fb, pane)?;
    let mut tick = 0u64;
    let mut paused = false;
    // セッション非表示(task-varで別セッションへ切替等)の間はmpvごと一時停止する
    let mut was_visible = bl.reg.active;
    // 現在の動画のYouTube URL(コメント取得・GAS送信用)
    let mut current_url = first_page.clone();
    // loadfileした次の動画のYouTube URL(切り替わり検知時にコメント取得開始)
    let mut pending_url: Option<String> = None;
    let mut playlist_pos: i64 = 0;
    let mut next_loaded = false;
    let mut play_start = Instant::now();
    // 現在の動画で最初にフレームが出た時点の累積blit数
    let mut video_blits_base = 0u64;
    let mut video_start = Instant::now();
    let mut comments: Option<std::thread::JoinHandle<Option<crate::danmaku::VideoInfo>>> =
        Some(player::spawn_comment_fetch(first_page));

    loop {
        if term.load(Ordering::Relaxed) {
            return Ok(());
        }
        if mpv_child.try_wait()?.is_some() {
            crate::gas::send_time(&current_url, play_start.elapsed().as_secs());
            return Ok(());
        }
        tick += 1;
        std::thread::sleep(Duration::from_millis(100));

        let time_pos = mpv::get_property(mpv::SOCK, "time-pos")
            .ok()
            .and_then(|v| v.as_f64());
        player::poll_comments(&mut comments, &mut bl, font, time_pos);

        if !bl.tick(tick, time_pos)? {
            let _ = mpv_child.kill();
            return Ok(());
        }

        // 表示状態の変化でmpvを一時停止/再開(非表示中のデコードCPUと再生進行を止める)。
        // 手動一時停止(Space)とは独立: 非表示→表示の遷移時のみ再開する
        if bl.reg.active != was_visible {
            was_visible = bl.reg.active;
            let _ = mpv::set_pause(!bl.reg.active);
            if bl.reg.active {
                // 非表示中に経過した時間で無映像監視が誤発動しないようにリセット
                video_start = Instant::now();
            }
        }

        // touch-clientの上下スワイプで次の動画へ。プレイリスト操作はここに集約し、
        // 先読み(next_loaded/pending_url)の状態と齟齬が出ないようにする
        if skip.swap(false, Ordering::Relaxed) {
            if next_loaded {
                let _ = mpv::playlist_next(mpv::SOCK);
            } else if let Some(v) = pipeline.try_next() {
                // 先読み未完: 解決済みの直URLを足してから送る
                let _ = mpv::loadfile_append(mpv::SOCK, &v.direct_url);
                pending_url = Some(v.page_url);
                next_loaded = true;
                let _ = mpv::playlist_next(mpv::SOCK);
            }
            // 切り替わり後の無映像監視タイマをリセット(playlist-pos変化は次tickで拾う)
            video_start = Instant::now();
            video_blits_base = bl.blits;
        }

        // 500msごとにplaylist-posを確認して動画切り替わりを検知
        if tick % 5 == 0 {
            if let Some(pos) = mpv::get_property(mpv::SOCK, "playlist-pos")
                .ok()
                .and_then(|v| v.as_i64())
            {
                if pos != playlist_pos {
                    crate::gas::send_time(&current_url, play_start.elapsed().as_secs());
                    playlist_pos = pos;
                    next_loaded = false;
                    play_start = Instant::now();
                    video_start = Instant::now();
                    video_blits_base = bl.blits;
                    bl.clear_overlay();

                    if let Some(url) = pending_url.take() {
                        current_url = url.clone();
                        comments = Some(player::spawn_comment_fetch(url.clone()));
                        println!("▶ {url}");
                        eprintln!("[{}] ▶ {url}", now());
                        crate::gas::send_start(&url);
                    }
                }
            }
        }

        // 5秒ごとに一時停止状態を確認
        if tick % 50 == 0 {
            paused = mpv::get_property(mpv::SOCK, "pause")
                .map(|v| v.as_bool().unwrap_or(false))
                .unwrap_or(false);
        }
        if paused {
            continue;
        }

        // 最初のフレームが出たら、解決済みの次URLをloadfileで先読み。
        // 直URLなのでmpvはytdl_hookを起動せず、切替時のyt-dlp待ちが消える。
        let video_blits = bl.blits.saturating_sub(video_blits_base);
        if !next_loaded && video_blits >= 1 {
            if state::queue_len() <= 3 {
                ensure_fetcher(fetcher);
            }
            if let Some(v) = pipeline.try_next() {
                let _ = mpv::loadfile_append(mpv::SOCK, &v.direct_url);
                eprintln!("[{}] 次の動画を先読み: {}", now(), v.page_url);
                pending_url = Some(v.page_url);
                next_loaded = true;
            } else {
                // resolver がまだ解決中。フィードを切らさないようにだけしておく
                ensure_fetcher(fetcher);
            }
        }

        // 映像なし監視: 45秒待っても1フレームも出ない → playlist-nextでスキップ
        // (非表示中はブリットが止まるので数えない)
        if bl.reg.active && video_blits == 0 && video_start.elapsed() > Duration::from_secs(45) {
            eprintln!("映像が始まらないためスキップ");
            if next_loaded {
                let _ = mpv::playlist_next(mpv::SOCK);
                video_start = Instant::now();
            } else {
                let _ = mpv_child.kill();
                return Ok(());
            }
        }
        // 停止監視: 再生は始まったが30秒新フレームがない
        if video_blits > 0 && bl.last_blit.elapsed() > Duration::from_secs(30) && bl.reg.active {
            eprintln!("映像停止のためスキップ");
            if next_loaded {
                let _ = mpv::playlist_next(mpv::SOCK);
                video_start = Instant::now();
                video_blits_base = bl.blits;
            } else {
                let _ = mpv_child.kill();
                return Ok(());
            }
        }
    }
}

/// ペイン内で常駐し、キューの動画を順に再生する。
/// 動画ごとに: コメント(プリフェッチ済み)→mpv起動→fbブリット→次へ。
pub fn pane_player() -> Result<()> {
    let term = Arc::new(AtomicBool::new(false));
    for sig in [
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
        signal_hook::consts::SIGINT,
    ] {
        signal_hook::flag::register(sig, Arc::clone(&term))?;
    }
    std::fs::write(state::player_pid_file(), std::process::id().to_string())?;
    eprintln!("[{}] pane-player起動 (pid {})", now(), std::process::id());

    // エラー経路でも必ずクリーンアップを通す
    let result = pane_player_loop(&term, false);
    if let Err(e) = &result {
        eprintln!("[{}] pane-playerエラー: {e}", now());
    }

    if let Ok(fb) = Framebuffer::open() {
        if let Ok(s) = std::fs::read_to_string(state::region_file()) {
            let v: Vec<u32> = s.trim().split(',').filter_map(|t| t.parse().ok()).collect();
            if let [x, y, w, h] = v[..] {
                let _ = fb.clear(x, y, w, h);
            }
        }
    }
    let _ = std::fs::remove_file(state::region_file());
    player::cleanup_frames();
    let _ = std::fs::remove_file(mpv::SOCK);
    let _ = std::fs::remove_file(state::player_pid_file());
    let _ = std::fs::remove_file(state::pane_id_file());
    let _ = Command::new("tmux").arg("refresh-client").output();
    eprintln!("[{}] pane-player終了", now());
    result
}

/// task-var等から起動する常駐モード: 現在のペインでキューの動画を連続再生し続ける。
/// hooksのon/offフラグとは独立に動き、mpvが死んでも次の動画で再開する。
/// 終了はSIGTERM/SIGINT(ペインやセッションのkillで送られる)。
pub fn standalone() -> Result<()> {
    let term = Arc::new(AtomicBool::new(false));
    for sig in [
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
        signal_hook::consts::SIGINT,
    ] {
        signal_hook::flag::register(sig, Arc::clone(&term))?;
    }
    std::fs::write(state::standalone_pid_file(), std::process::id().to_string())?;
    eprintln!("[{}] standalone起動 (pid {})", now(), std::process::id());
    println!("dopagaki standalone: キューの動画を連続再生します (Ctrl-Cで終了)");

    while !term.load(Ordering::Relaxed) {
        if let Err(e) = pane_player_loop(&term, true) {
            eprintln!("[{}] standaloneセッションエラー: {e}", now());
            println!("再生エラー、3秒後に再試行します: {e:#}");
            // 恒常的な失敗(ネットワーク断等)でCPUを食い潰さないように間を置く
            for _ in 0..30 {
                if term.load(Ordering::Relaxed) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        } else {
            // mpv終了(全再生完了・スキップ末尾など)。次の動画で再開
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    // クリーンアップ(pane_playerと同様。ペインは自分のものなので触らない)
    if let Ok(fb) = Framebuffer::open() {
        if let Ok(s) = std::fs::read_to_string(state::region_file()) {
            let v: Vec<u32> = s.trim().split(',').filter_map(|t| t.parse().ok()).collect();
            if let [x, y, w, h] = v[..] {
                let _ = fb.clear(x, y, w, h);
            }
        }
    }
    let _ = std::fs::remove_file(state::region_file());
    player::cleanup_frames();
    let _ = std::fs::remove_file(mpv::SOCK);
    let _ = std::fs::remove_file(state::standalone_pid_file());
    let _ = Command::new("tmux").arg("refresh-client").output();
    eprintln!("[{}] standalone終了", now());
    Ok(())
}

fn now() -> String {
    let out = Command::new("date").arg("+%H:%M:%S").output();
    out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

fn pane_player_loop(term: &Arc<AtomicBool>, standalone: bool) -> Result<()> {
    let pane =
        std::env::var("TMUX_PANE").context("TMUX_PANE未設定(tmuxペイン内で実行してください)")?;
    if !standalone {
        // pane_idはhook-stopのkill-paneフォールバックが使う。standaloneのペインは
        // hooksに管理させないため書かない
        let _ = std::fs::write(state::pane_id_file(), &pane);
    }
    std::fs::create_dir_all(player::FRAMES_DIR)?;
    let fb = Framebuffer::open()?;
    state::stop_bgm();
    let font = match crate::overlay::load_font() {
        Ok(f) => Some(f),
        Err(e) => {
            eprintln!("フォント読み込み失敗(弾幕なしで動作): {e}");
            None
        }
    };

    let mut fetcher: Option<Child> = None;

    // 直URLの先行解決パイプライン(ytdl_hookの15秒待ちを再生裏で潰す)
    let pipeline = crate::resolver::Pipeline::start(Arc::clone(term));

    // 最初の動画は解決済みの直URLでmpvを起動。以降は run_session 内で
    // 解決済み直URLの loadfile append で継続する。
    let first = match wait_first(term, &mut fetcher, &pipeline) {
        Some(v) => v,
        None => return Ok(()),
    };
    println!("▶ {}", first.page_url);
    eprintln!("[{}] ▶ {}", now(), first.page_url);
    crate::gas::send_start(&first.page_url);

    // touch-server クライアント: 上下スワイプで skip を立てる(プロセス終了で道連れ)
    let skip = Arc::new(AtomicBool::new(false));
    crate::touch::spawn(Arc::clone(&skip));

    let mut mpv_child = player::spawn_mpv_child(&first.direct_url)?;
    let res = run_session(
        &fb,
        &pane,
        &mut mpv_child,
        term,
        &mut fetcher,
        &pipeline,
        first.page_url,
        &font,
        &skip,
    );
    let _ = mpv_child.kill();
    let _ = mpv_child.wait();
    res
}
