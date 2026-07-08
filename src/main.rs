mod daemon;
mod danmaku;
mod fb;
mod gas;
mod mpv;
mod overlay;
mod player;
mod render;
mod resolver;
mod state;
mod touch;
mod tmux;

use anyhow::Result;
use std::time::{Duration, Instant};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("on") => daemon::cmd_on(),
        Some("off") => daemon::cmd_off(),
        Some("status") => daemon::cmd_status(),
        Some("hook-start") => daemon::hook_start(),
        Some("hook-stop") => {
            daemon::hook_stop();
            Ok(())
        }
        Some("pane-player") => daemon::pane_player(),
        // Claudeが質問を出している間の一時停止(hooks用)。プレイヤー停止中は黙って成功
        Some("pause") => {
            let _ = mpv::set_pause(true);
            Ok(())
        }
        Some("resume") => {
            let _ = mpv::set_pause(false);
            Ok(())
        }
        Some("blit-test") => blit_test(args.get(1).map(String::as_str), args.get(2).map(String::as_str)),
        Some("play") => {
            let urls: Vec<String> = args[1..].to_vec();
            if urls.is_empty() {
                anyhow::bail!("usage: dopagaki play <URL>...");
            }
            player::play(&urls)
        }
        // 引数なし(cargo run / task-varのshortsセッション)は常駐再生
        Some("standalone") | None => daemon::standalone(),
        _ => {
            eprintln!("usage: dopagaki <standalone | on | off | status | hook-start | hook-stop | pause | resume | pane-player | play <URL>... | blit-test [pane_id] [image.jpg]>");
            std::process::exit(2);
        }
    }
}

/// スパイク: 指定ペイン(省略時は現在ペイン)の領域を塗り、JPEG指定があれば表示。
/// 15秒間ペイン座標を追跡してから黒クリアして終了する。
fn blit_test(pane_id: Option<&str>, img_path: Option<&str>) -> Result<()> {
    let fb = fb::Framebuffer::open()?;
    let mut reg = tmux::pane_region(pane_id, fb.width, fb.height)?;
    eprintln!(
        "fb {}x{} (stride {}px) / pane ({},{}) {}x{}px active={}",
        fb.width, fb.height, fb.stride, reg.x, reg.y, reg.w, reg.h, reg.active
    );
    let jpeg = img_path.map(std::fs::read).transpose()?;

    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(15) {
        let new_reg = tmux::pane_region(pane_id, fb.width, fb.height)?;
        if new_reg != reg {
            fb.clear(reg.x, reg.y, reg.w, reg.h)?;
            eprintln!(
                "region change: ({},{}) {}x{} active={}",
                new_reg.x, new_reg.y, new_reg.w, new_reg.h, new_reg.active
            );
            reg = new_reg;
        }
        if reg.active {
            match &jpeg {
                Some(data) => {
                    let buf = render::letterbox_bgra(data, reg.w, reg.h)?;
                    fb.blit(reg.x, reg.y, reg.w, reg.h, &buf)?;
                }
                None => fb.fill(reg.x, reg.y, reg.w, reg.h, 160, 32, 200)?,
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    fb.clear(reg.x, reg.y, reg.w, reg.h)?;
    Ok(())
}
