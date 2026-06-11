# dopagaki

Claude Code で作業中に YouTube Shorts をニコニコ風弾幕付きで流すツール。

プロンプトを送信するたびに tmux 右ペインで動画が再生され、Claude の応答が終わると自動で閉じる。

## 動作環境

- Ubuntu Server + fbterm + tmux（フレームバッファ `/dev/fb0` 直接描画）
- mpv、yt-dlp、Node.js（tsx）
- ssbrowse（`~/ssd/ssbrowse`）のChrome profileを借用してYouTubeにログイン済みであること

## セットアップ

```sh
# ビルド
cargo build --release

# node_modules を ssbrowse から借用（fetch-feed.ts 用）
ln -s ~/ssd/ssbrowse/node_modules node_modules

# Claude Code の settings.json に hooks を登録（下記参照）
```

### hooks 設定（`~/.claude/settings.json`）

| イベント | コマンド |
|---|---|
| `UserPromptSubmit` | `dopagaki hook-start` でペインを開く |
| `Stop` | `dopagaki hook-stop` でペインを閉じる |
| `PreToolUse` (AskUserQuestion) | `dopagaki pause` で一時停止 |
| `PostToolUse` | `dopagaki resume` で再開 |
| `Notification` | `dopagaki pause` で一時停止 |

## 使い方

Claude Code 上で `/dopagaki on` と入力するだけ。

```
/dopagaki on     # 有効化（次のプロンプト送信から再生開始）
/dopagaki off    # 無効化
/dopagaki status # 状態確認
```

有効化するとバックグラウンドでおすすめフィードの取得が始まる（10〜30秒）。

### ペイン内キー操作

| キー | 動作 |
|---|---|
| `q` | 次の動画へスキップ |
| `Space` | 一時停止 / 再開 |
| `9` / `0` | 音量調整 |
| `m` | ミュート |

## 仕組み

```
UserPromptSubmit hook
  └─ dopagaki hook-start
       └─ tmux split-window (右ペイン)
            └─ dopagaki pane-player
                 ├─ mpv --vo=image → /dev/shm/dopagaki/frames/*.jpg
                 ├─ Rust: JPEG読み込み → letterbox → /dev/fb0 へブリット (10fps)
                 ├─ yt-dlp でコメント取得（裏スレッド）
                 ├─ ab_glyph で弾幕をフレームに合成（動画内時刻に同期）
                 └─ loadfile append で次の動画を先読み（--prefetch-playlist）

Stop hook
  └─ dopagaki hook-stop → SIGTERM → ペイン削除 → fb クリア
```

### 動画ソース

`scripts/fetch-feed.ts`（Playwright）が ssbrowse の Chrome profile から cookie を抽出し、ヘッドレス Chromium で YouTube Shorts おすすめフィードを巡回して `tmp/queue.json` に URL リストを作成する。

### プリフェッチ

`--prefetch-playlist=yes` により、現在の動画再生中に次エントリのストリーム URL 解決（yt-dlp）を mpv が自動実行する。フレームが 3 枚出た時点で `loadfile append` IPC で次の URL をプレイリストに追加するため、動画切り替え時の空白がほぼゼロになる。

## ファイル構成

```
src/
  main.rs       サブコマンドのディスパッチ
  daemon.rs     on/off/hook-start/hook-stop/pane-player
  player.rs     mpv 起動引数・フレームブリッター(Blitter)
  render.rs     JPEG → letterbox BGRA 変換
  fb.rs         /dev/fb0 操作
  tmux.rs       ペイン座標取得
  mpv.rs        IPC ソケット操作
  danmaku.rs    yt-dlp コメント取得
  overlay.rs    弾幕レンダリング（ab_glyph + NotoSansCJK）
  state.rs      tmp/ ファイル管理・キュー操作
  gas.rs        再生ログ送信（Google Apps Script）

scripts/
  fetch-feed.ts  Playwright でおすすめフィードを収集

tmp/             実行時ファイル（gitignore）
  on             モード有効フラグ
  queue.json     動画 URL キュー
  cookies.txt    Netscape 形式 cookie（yt-dlp / mpv 用）
  player.pid     pane-player の PID
  player.log     pane-player の stderr ログ
  fetch.log      fetch-feed.ts のログ
  pane_id        現在の tmux ペイン ID
  region         現在の描画領域 "x,y,w,h"
```

## トラブルシューティング

```sh
# 再生ログを確認
tail -f ~/ssd/tools/dopagaki/tmp/player.log

# フィード取得ログを確認
tail -f ~/ssd/tools/dopagaki/tmp/fetch.log

# 状態確認
dopagaki status

# 強制停止
dopagaki off
```

**動画が始まらない場合**
- `cookies.txt` が古い → `/dopagaki on` で再取得されるのを待つか、`fetch-feed.ts` を手動実行
- ssbrowse 起動中は Chrome profile を開けないため前回キャッシュで続行（ログに表示）

**音が出ない / 映像のみ**
- mpv の音声デバイスを確認: `mpv --audio-device=help`
