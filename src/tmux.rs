use anyhow::{bail, Context, Result};
use std::process::Command;

/// tmuxペインのフレームバッファ上のピクセル領域
/// (ssbrowse browser-controller.ts getTmuxPaneRegion の移植)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaneRegion {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub active: bool,
}

/// ペインの生存確認。display-message -t は存在しないペインIDでも
/// エラーにならない(現在ペインへフォールバックする)ため、これで確認する。
pub fn pane_exists(pane_id: &str) -> bool {
    Command::new("tmux")
        .args(["list-panes", "-a", "-F", "#{pane_id}"])
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .any(|l| l.trim() == pane_id)
        })
        .unwrap_or(false)
}

pub fn pane_region(pane_id: Option<&str>, fb_w: u32, fb_h: u32) -> Result<PaneRegion> {
    // session_attached: ペインのセッションにクライアントがattachしているか。
    // 別セッション表示中(task-varでの切替後など)はactive=falseにして描画を止める
    let fmt = "#{window_active},#{pane_left},#{pane_top},#{pane_width},#{pane_height},#{window_width},#{window_height},#{session_attached}";
    let mut cmd = Command::new("tmux");
    cmd.args(["display-message", "-p"]);
    if let Some(id) = pane_id {
        cmd.args(["-t", id]);
    }
    cmd.arg(fmt);
    let out = cmd.output().context("tmux display-message実行失敗")?;
    if !out.status.success() {
        bail!(
            "tmux display-message: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let s = String::from_utf8_lossy(&out.stdout);
    let v: Vec<u32> = s
        .trim()
        .split(',')
        .map(|t| t.parse())
        .collect::<Result<_, _>>()
        .with_context(|| format!("tmux出力のパース失敗: {}", s.trim()))?;
    if v.len() != 8 || v[5] == 0 || v[6] == 0 {
        bail!("tmux出力が想定外: {}", s.trim());
    }
    // セルサイズ = floor(fb寸法 / windowセル数)。fbtermの左右マージン(~3px)は無視で実用上OK
    let cw = fb_w / v[5];
    let ch = fb_h / v[6];
    Ok(PaneRegion {
        x: v[1] * cw,
        y: v[2] * ch,
        w: v[3] * cw,
        h: v[4] * ch,
        active: v[0] == 1 && v[7] >= 1,
    })
}
