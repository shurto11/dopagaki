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

### スタンドアロン常駐モード（task-var 連携）

hooks とは独立に、tmux ペイン内で動画を連続再生し続けるモード。
task-var のタスクバーで Shorts アイコンをタップすると、`shorts` セッション内で
これが起動される。

```sh
dopagaki standalone   # 引数なし（cargo run --release）でも同じ
```

- mpv が終了しても次の動画で自動再開する
- セッションが非表示（別セッション表示中）の間は描画と再生を自動一時停止し、
  再表示で再開する（`#{session_attached}` で判定）
- hooks（hook-start / hook-stop）とは相互に排他: standalone 実行中は hooks 側が
  何もしない（PID は `tmp/standalone.pid` で管理）
- 終了はペイン/セッションの kill（SIGTERM/SIGHUP で後片付けして終了する）

### ペイン内キー操作

| キー | 動作 |
|---|---|
| `q` | 次の動画へスキップ |
| `Space` | 一時停止 / 再開 |
| `9` / `0` | 音量調整 |
| `m` | ミュート |

### タッチ操作（touch-server 連携）

touch-server が起動していれば、再生中ペインを**上下にスワイプ**すると次の動画へ
スキップする。pane-player が起動時に touch-server へ接続し、自分の描画領域を申告
（`tmp/region` + fb サイズ → 0..1 矩形）。その矩形内の `up` を受け取り、縦移動が
画面高の 12%（`SWIPE_FRAC`）を超え、かつ横より縦が支配的なら次の動画へ送る。
mpv のプレイリスト操作（`playlist-next` / 先読み未完なら `loadfile` 追加）は
`run_session` に集約してプリフェッチ状態との競合を避けている。
touch-server が無ければ何も接続せず、従来どおりキー操作のみで動く。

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
                 ├─ resolver: 次の数本の直URLを yt-dlp -g で先行解決（裏スレッド）
                 └─ loadfile append で解決済み直URLを先読み

Stop hook
  └─ dopagaki hook-stop → SIGTERM → ペイン削除 → fb クリア
```

### 動画ソース

`scripts/fetch-feed.ts`（Playwright）が ssbrowse の Chrome profile から cookie を抽出し、ヘッドレス Chromium で YouTube Shorts おすすめフィードを巡回して `tmp/queue.json` に URL リストを作成する。

### プリフェッチ（直URL先行解決）

mpv の ytdl_hook は YouTube の EJS チャレンジ解決（`--remote-components ejs:github`）に **15〜17 秒**かかり、動画切り替えのたびにこれが走ると遷移が 9〜10 秒も空く。そこで `resolver.rs` がバックグラウンドで次の数本ぶんの**直ストリーム URL**（googlevideo の videoplayback）を `yt-dlp -g` で先に解決してバッファしておく。

`run_session` は再生中に、解決済みの直 URL を `loadfile append` IPC でプレイリストへ追加する。直 URL は ytdl_hook を起動しないため mpv は **最初のフレームまで約 0.4 秒**で切り替わり、動画間の空白がほぼ消える。音声はミュート運用（`--mute=yes`）なので video-only を解決すれば足り、解像度（720p avc）・fps はいずれも無劣化。`--prefetch-playlist=yes` は直 URL の demuxer 先読みとして併用している。

## ファイル構成

```
src/
  main.rs       サブコマンドのディスパッチ
  daemon.rs     on/off/hook-start/hook-stop/pane-player
  player.rs     mpv 起動引数・フレームブリッター(Blitter)
  resolver.rs   ページURL→直ストリームURLの先行解決パイプライン
  render.rs     JPEG → letterbox BGRA 変換
  fb.rs         /dev/fb0 操作
  tmux.rs       ペイン座標取得
  mpv.rs        IPC ソケット操作
  touch.rs      touch-server クライアント（上下スワイプ→次の動画）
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
