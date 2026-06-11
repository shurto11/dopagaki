use anyhow::{bail, Result};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

pub const SOCK: &str = "/tmp/dopagaki-mpv.sock";

/// IPCソケットに接続できればmpvは生きている
pub fn alive(sock: &str) -> bool {
    UnixStream::connect(sock).is_ok()
}

pub fn get_property(sock: &str, name: &str) -> Result<serde_json::Value> {
    let mut s = UnixStream::connect(sock)?;
    s.set_read_timeout(Some(Duration::from_secs(2)))?;
    let cmd = serde_json::json!({"command": ["get_property", name]});
    s.write_all(format!("{cmd}\n").as_bytes())?;
    let mut reader = BufReader::new(s);
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            bail!("mpv IPC: EOF");
        }
        let v: serde_json::Value = serde_json::from_str(&line)?;
        // イベント通知行は読み飛ばし、コマンド応答(errorフィールドあり)だけを見る
        if let Some(err) = v.get("error") {
            if err == "success" {
                return Ok(v.get("data").cloned().unwrap_or(serde_json::Value::Null));
            }
            bail!("mpv IPC error: {err}");
        }
    }
}

pub fn command(sock: &str, cmd: &[serde_json::Value]) -> Result<()> {
    let mut s = UnixStream::connect(sock)?;
    s.set_read_timeout(Some(Duration::from_secs(2)))?;
    let msg = serde_json::json!({ "command": cmd });
    s.write_all(format!("{msg}\n").as_bytes())?;
    Ok(())
}

/// プレイリストに次のURLを追加する(append=先読みプリフェッチ用)
pub fn loadfile_append(sock: &str, url: &str) -> Result<()> {
    command(
        sock,
        &[
            serde_json::json!("loadfile"),
            serde_json::json!(url),
            serde_json::json!("append"),
        ],
    )
}

/// 次のプレイリストエントリへスキップ
pub fn playlist_next(sock: &str) -> Result<()> {
    command(sock, &[serde_json::json!("playlist-next")])
}

/// 再生中の動画を一時停止/再開する(Claudeが質問を出している間のhooks用)
pub fn set_pause(paused: bool) -> Result<()> {
    command(
        SOCK,
        &[
            serde_json::json!("set_property"),
            serde_json::json!("pause"),
            serde_json::json!(paused),
        ],
    )
}
