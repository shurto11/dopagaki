use crate::player::base_dir;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

pub fn tmp_dir() -> PathBuf {
    let d = base_dir().join("tmp");
    let _ = std::fs::create_dir_all(&d);
    d
}

pub fn on_file() -> PathBuf {
    tmp_dir().join("on")
}
pub fn pane_id_file() -> PathBuf {
    tmp_dir().join("pane_id")
}
pub fn player_pid_file() -> PathBuf {
    tmp_dir().join("player.pid")
}
pub fn queue_file() -> PathBuf {
    tmp_dir().join("queue.json")
}
pub fn fetch_pid_file() -> PathBuf {
    tmp_dir().join("fetch.pid")
}
/// standaloneモード(task-var等から起動する常駐再生)のPID。
/// hook流(player.pid)とは別ファイルにして、Stop hookのhook-stopに殺されないようにする
pub fn standalone_pid_file() -> PathBuf {
    tmp_dir().join("standalone.pid")
}
/// pane-playerが現在の描画領域を"x,y,w,h"で記録する(hook-stopの残像クリア用)
pub fn region_file() -> PathBuf {
    tmp_dir().join("region")
}

pub fn is_on() -> bool {
    on_file().exists()
}

/// pidファイルのプロセスが生きていればpidを返す
pub fn pid_alive(path: &Path) -> Option<u32> {
    let pid: u32 = std::fs::read_to_string(path).ok()?.trim().parse().ok()?;
    PathBuf::from(format!("/proc/{pid}"))
        .exists()
        .then_some(pid)
}

fn read_queue() -> Vec<String> {
    std::fs::read_to_string(queue_file())
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| {
            v["urls"].as_array().map(|a| {
                a.iter()
                    .filter_map(|u| u.as_str())
                    .map(str::to_string)
                    .collect()
            })
        })
        .unwrap_or_default()
}

fn write_queue(urls: &[String]) -> Result<()> {
    let tmp = queue_file().with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::json!({ "urls": urls }).to_string())?;
    std::fs::rename(&tmp, queue_file())?;
    Ok(())
}

pub fn queue_len() -> usize {
    read_queue().len()
}

/// 先頭URLを取り出してキューから削除する
pub fn queue_pop() -> Result<Option<String>> {
    let mut urls = read_queue();
    if urls.is_empty() {
        return Ok(None);
    }
    let url = urls.remove(0);
    write_queue(&urls)?;
    Ok(Some(url))
}

/// フィードスクレイパー(Playwright)をバックグラウンド起動する。実行中なら何もしない。
/// 戻り値のChildは呼び出し側でtry_wait()して回収すること(放置するとゾンビになる)。
pub fn spawn_fetch_feed() -> Result<Option<Child>> {
    if pid_alive(&fetch_pid_file()).is_some() {
        return Ok(None);
    }
    let log = std::fs::File::create(tmp_dir().join("fetch.log"))?;
    let child = Command::new(base_dir().join("node_modules/.bin/tsx"))
        .arg(base_dir().join("scripts/fetch-feed.ts"))
        .current_dir(base_dir())
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()
        .context("fetch-feed.ts起動失敗")?;
    std::fs::write(fetch_pid_file(), child.id().to_string())?;
    Ok(Some(child))
}

/// 既存BGMを止める(dopagaki再生中の音声排他)
pub fn stop_bgm() {
    // UserPromptSubmit hookのmpg123ループ(bakusoku)
    if let Ok(pid) = std::fs::read_to_string("/tmp/bakusoku.pid") {
        let _ = Command::new("kill").arg(pid.trim()).output();
        let _ = std::fs::remove_file("/tmp/bakusoku.pid");
    }
    // bgm.sh系(/bgm, cradio)
    let bgm = PathBuf::from(std::env::var("HOME").unwrap_or_default())
        .join(".claude/skills/bgm/scripts/bgm.sh");
    if bgm.exists() {
        let _ = Command::new(&bgm).arg("stop").output();
    }
}
