# SwitchBotCameraViewer

SwitchBot Pan/Tilt Cam Plus 3K の映像を RTSP で表示する、Rust (eframe/egui) 製の Windows 向け GUI アプリです。
カメラ本体のパン・チルト（ローカル ONVIF）、映像のズーム、ソフトウェアの暗視補正に対応しています。

## 機能

- **映像表示**: RTSP で H.265 映像を受信して表示（2592×1620、約 15 fps で動作確認）
- **パン・チルト**: ボタン長押し・矢印キーでカメラ本体を動かす。離すと停止
- **ズーム**: 映像を切り出して最大 8 倍まで拡大。ズーム中はドラッグで表示位置を移動
- **暗視補正**: 自動ゲインとモノクロ化で暗部を持ち上げるソフトウェア補正、明るさ調整
- **SwitchBot クラウド**: API トークンでカメラ情報（名前・種類・オンライン状態）を取得
- **ウィンドウ調整**: ウィンドウの高さを映像の縦横比に合わせ、上下の黒帯をなくす

## 動作環境

- Windows 10 / 11
- Microsoft Store の「HEVC ビデオ拡張機能」（H.265 のデコードに使用）
- カメラ側: SwitchBot アプリで RTSP（カメラアカウント）を有効にしておく

## ビルド・起動

Rust の最新安定版（1.100 で確認）が必要です。

```powershell
cargo build --release
.\target\release\switchbot_camera.exe
```

### インストーラーの作成

[Inno Setup 6](https://jrsoftware.org/isinfo.php) が必要です。上のリリースビルドの後に実行します。

```powershell
& "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe" installer\setup.iss
```

`target\installer\SwitchBotCameraViewer-v<バージョン>-setup.exe` ができます。バージョンは exe から取り込みます。
Inno Setup を全ユーザー向けに入れた場合、`ISCC.exe` は `C:\Program Files (x86)\Inno Setup 6` にあります。

- 管理者権限は不要で、`%LOCALAPPDATA%\Programs\SwitchBotCameraViewer` にインストールします
- アプリの起動中は、インストールもアンインストールもできません（終了を促します）
- アンインストール時に、接続設定も削除するかを確認します

## 設定

接続情報は `config.json` に保存します。GUI の「接続設定」から入力して保存するか、`config.example.json` をコピーして作成してください。
次の順に探し、最初に見つかったものを読み書きします。どこにもなければ 3 に新しく保存します。

1. カレントディレクトリ
2. exe と同じフォルダ
3. `%APPDATA%\SwitchBotCameraViewer`

```json
{
  "host": "CAMERA_IP",
  "port": 554,
  "onvif_port": 2020,
  "stream": "live0",
  "username": "RTSP_USER",
  "password": "RTSP_PASSWORD",
  "token": "SWITCHBOT_API_TOKEN",
  "device_id": ""
}
```

| 項目 | 内容 |
| --- | --- |
| `host` | カメラの IP アドレス |
| `port` | RTSP のポート（通常 554） |
| `onvif_port` | ONVIF（パン・チルト）のポート（通常 2020） |
| `stream` | ストリーム名（`live0` = メイン、`live1` = サブ） |
| `username` / `password` | SwitchBot アプリで設定した RTSP のユーザー名とパスワード |
| `token` | SwitchBot アプリの開発者向けオプションで取得した API トークン（カメラ情報の取得にのみ使用） |
| `device_id` | SwitchBot API 上のカメラの deviceId。空なら自動で検出 |

`config.json` にはパスワードとトークンが入るため、`.gitignore` でコミット対象から外しています。

## 操作

| 操作 | 内容 |
| --- | --- |
| ▲ ▼ ◀ ▶ ボタン長押し / 矢印キー / WASD | カメラ本体のパン・チルト |
| 「速度」スライダー | パン・チルトの速度（0.1〜1.0） |
| マウスホイール / +・− / PgUp・PgDn | ズーム |
| 映像をドラッグ | ズーム中の表示位置を移動 |
| ダブルクリック / ⌂ / H | ズームを全体表示に戻す |
| N | 暗視補正の ON / OFF |
| 「映像に合わせる」 | ウィンドウの高さを映像の縦横比に合わせ直す |

## 仕組み

| ファイル | 役割 |
| --- | --- |
| `src/stream.rs` | RTSP 受信（[retina](https://crates.io/crates/retina)）、H.265 の RTP デパケッタイザ、NV12 → RGB 変換と画質補正 |
| `src/decoder.rs` | Windows Media Foundation の HEVC デコーダ MFT による同期デコード |
| `src/onvif.rs` | ONVIF PTZ（`ContinuousMove` / `Stop`）の送信 |
| `src/switchbot.rs` | SwitchBot OpenAPI v1.1 からのカメラ情報取得 |
| `src/config.rs` | `config.json` の読み書き |
| `src/main.rs` | GUI |
| `installer/setup.iss` | インストーラーの定義（Inno Setup） |

### H.265 の受信について

このカメラの RTP パケット化は規格から外れており、一般的なデパケッタイザでは映像が出ません。

- キーフレームの VPS / SPS / PPS / IDR を、Annex B 形式のまま 1 つの FU（NAL タイプ 32）にまとめて送ってくる
- SDP の `sprop-vps` / `sprop-sps` / `sprop-pps` の中身が入れ替わっている

そのため、RTP パケットを自前で組み立てて Annex B のアクセスユニットにし、デコーダに渡しています。

### パン・チルトについて

SwitchBot の公式 OpenAPI では、この機種のコマンドは非対応です（`190 not support device type`）。
代わりに、カメラがポート 2020 で受け付けるローカル ONVIF PTZ を使っています。

- ボタンを押している間 `ContinuousMove` を送り、離したら `Stop` を送る
- ウィンドウが非アクティブになったときと終了時にも必ず `Stop` を送る（止め忘れると端まで回り続けるため）
- 現在位置の取得やプリセットは ONVIF では使えません

## 制限・注意

- カメラ本体の赤外線（暗視）の切り替えには対応していません。公式 API にも ONVIF にも手段がなく、「暗視補正」は映像側の処理です
- カメラの ONVIF は認証なしで受け付けるため、同じ LAN 内の誰でもパン・チルトできます（カメラ側の仕様）
- 動作確認は Pan/Tilt Cam Plus 3K のみです
- 非公式のアプリであり、SwitchBot とは関係ありません
