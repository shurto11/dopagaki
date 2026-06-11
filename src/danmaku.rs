use anyhow::{Context, Result};
use std::process::Command;

pub struct VideoInfo {
    pub title: String,
    pub duration: f64,
    pub comments: Vec<String>,
}

/// yt-dlpでコメント(上位30件)と動画メタデータを取得する。
/// 再生開始後にバックグラウンドで呼ばれ、結果はoverlay::Danmakuとして
/// ブリット時にフレームへ合成される。
pub fn fetch_comments(url: &str, cookies: Option<&std::path::Path>) -> Result<VideoInfo> {
    // SIGTERM対応はフラグのポーリング式なので、ここで無限にブロックしないよう
    // coreutilsのtimeoutで上限を切る
    let mut cmd = Command::new("timeout");
    cmd.args(["45", "yt-dlp"]);
    cmd.args([
        "--skip-download",
        "--write-comments",
        "--dump-json",
        "--no-warnings",
        // メタデータ取得にフォーマット選択は不要(SABR等で形式が見えない動画対策)
        "--ignore-no-formats-error",
        // EJSチャレンジ対応(mpv側のytdl-raw-optionsと同じ)
        "--js-runtimes",
        "node",
        "--remote-components",
        "ejs:github",
        "--extractor-args",
        "youtube:max_comments=30;comment_sort=top",
    ]);
    if let Some(c) = cookies {
        cmd.arg("--cookies").arg(c);
    }
    cmd.arg(url);
    let out = cmd.output().context("yt-dlp実行失敗")?;
    if !out.status.success() {
        anyhow::bail!(
            "yt-dlpコメント取得失敗: {}",
            String::from_utf8_lossy(&out.stderr)
                .lines()
                .last()
                .unwrap_or("")
        );
    }
    let v: serde_json::Value =
        serde_json::from_slice(&out.stdout).context("yt-dlp JSONパース失敗")?;
    let comments = v["comments"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|c| c["text"].as_str())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Ok(VideoInfo {
        title: v["title"].as_str().unwrap_or("").to_string(),
        duration: v["duration"].as_f64().unwrap_or(60.0),
        comments,
    })
}
