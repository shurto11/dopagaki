# dopagaki

## 概要
- claude code上で/dopagakiとうつと動くコマンドを作る
- claudeが実装を始めるとyotube shortsを流し、実装が終わると消す

## 前提条件
- ubuntu server + fbterm + tmuxの環境で動作する
- フレームバッファを使うことができる
- ~/ssd/tools/dopagakiにファイルを作成する

## 要求定義
### youtubeの再生
- ユーザーが/dopagakiを送る
- tmuxのペインを縦にわけて、左右にペインを作る
- 右側にyoutube shortsを表示して再生する
- コメントを取得し、ニコニコ動画の弾幕のように表示する
- 再生が終わると、自動で次の動画を再生する

### youtubeの停止
- claudeの回答が終わる
- youtubeを表示していたペインを削除する

## 設計
### 全体
- rustで実装する
- 適宜、~/ssd/ssbrowse/を参考にすること
ただし、ssbrowseには次の問題がある

```
  ついでに状況を整理すると、ログから2つの問題が見えています:

  1. Node側のクラッシュ (Error: read EIO) — mpv が DRM/TTY
  に直接描画している間に、Node の readline が同じ TTY から読み続けようとして EIO
  で落ちています。mpv 起動中は stdin の raw read
  を一時停止する(process.stdin.pause() + readline
  の一時破棄)必要がありそうです。クラッシュ後も mpv
  が孤児プロセスとして再生を続けたのが「止まらない」原因です。
  2. A-V ずれと大量のフレームドロップ (A-V: 10秒、Dropped 2000超) —
  デコードが追いついていません。h264 の "Late SEI"
  警告自体は無害ですが、ドロップ量からするとこのマシンでは解像度を落とす(yt-dlp の
  format で height<=480 など)か --vd-lavc-fast --framedrop=decoder+vo
  あたりが要りそうです。

  修正に入る場合は、まず browser-controller.ts の mpv 起動まわり(EIOクラッシュと孤児
  プロセス対策)から直すのが良いと思いますが、どうしますか。
```

### youtubeの再生
再生: mpv
コメント: yt-dlp
動画URLの取得: ヘッドレスブラウザ？？
