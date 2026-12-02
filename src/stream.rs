//! RTSP 受信スレッドとデコードスレッド。

use crate::config::Config;
use crate::decoder::{HevcDecoder, Nv12};
use anyhow::{Context, Result, anyhow, bail};
use eframe::egui::{self, Color32, ColorImage};
use futures::StreamExt;
use retina::client::{
    Credentials, PacketItem, PlayOptions, Session, SessionOptions, SetupOptions, TcpTransportOptions, Transport,
};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// UI スレッドと共有する状態。
#[derive(Default)]
pub struct Shared {
    /// 最新のデコード済みフレーム (UI が取り出す)
    pub frame: Mutex<Option<ColorImage>>,
    pub status: Mutex<String>,
    pub fps: Mutex<f32>,
    pub connected: AtomicBool,
    /// 暗視モード (ソフトウェア補正)
    pub night: AtomicBool,
    /// 明るさ補正 -100..=100
    pub brightness: AtomicI32,
}

impl Shared {
    pub fn set_status(&self, s: impl Into<String>) {
        *self.status.lock().unwrap() = s.into();
    }
}

pub struct Stream {
    stop: Arc<AtomicBool>,
}

impl Stream {
    pub fn start(cfg: Config, shared: Arc<Shared>, ctx: egui::Context) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        std::thread::Builder::new()
            .name("rtsp".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                while !stop2.load(Ordering::Relaxed) {
                    shared.set_status(format!("接続中: {}", cfg.rtsp_url()));
                    ctx.request_repaint();
                    let r = rt.block_on(run_session(&cfg, &shared, &ctx, &stop2));
                    shared.connected.store(false, Ordering::Relaxed);
                    if stop2.load(Ordering::Relaxed) {
                        break;
                    }
                    let msg = match r {
                        Ok(()) => "ストリームが終了しました".to_string(),
                        Err(e) => format!("エラー: {e:#}"),
                    };
                    shared.set_status(format!("{msg} — 3 秒後に再接続します"));
                    ctx.request_repaint();
                    for _ in 0..30 {
                        if stop2.load(Ordering::Relaxed) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
                shared.set_status("切断しました");
                ctx.request_repaint();
            })
            .expect("スレッド生成に失敗");
        Self { stop }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

async fn run_session(cfg: &Config, shared: &Arc<Shared>, ctx: &egui::Context, stop: &AtomicBool) -> Result<()> {
    let url = url::Url::parse(&cfg.rtsp_url()).context("RTSP URL が不正です")?;
    let creds = (!cfg.username.is_empty()).then(|| Credentials {
        username: cfg.username.clone(),
        password: cfg.password.clone(),
    });
    let opts = SessionOptions::default()
        .creds(creds)
        .user_agent("SwitchBotCameraViewer".into());
    let mut session = tokio::time::timeout(Duration::from_secs(10), Session::describe(url, opts))
        .await
        .map_err(|_| anyhow!("DESCRIBE がタイムアウトしました"))??;

    let (vi, codec) = session
        .streams()
        .iter()
        .enumerate()
        .find(|(_, s)| s.media() == "video")
        .map(|(i, s)| (i, s.encoding_name().to_ascii_lowercase()))
        .context("映像ストリームがありません")?;
    if codec != "h265" {
        bail!("未対応の映像コーデック: {codec} (H.265 のみ対応)");
    }
    session
        .setup(vi, SetupOptions::default().transport(Transport::Tcp(TcpTransportOptions::default())))
        .await?;
    // このカメラは RTP パケット化が規格から外れている (キーフレームの VPS/SPS/PPS/IDR を
    // まとめて 1 つの FU に入れる) ため、retina のデパケッタイザは使わず自前で組み立てる。
    let mut playing = session.play(PlayOptions::default()).await?;

    let tx = spawn_decoder(shared.clone(), ctx.clone());
    shared.connected.store(true, Ordering::Relaxed);
    shared.set_status("受信中 (キーフレーム待ち)");
    ctx.request_repaint();

    let mut depack = H265Depacketizer::default();
    let mut need_key = true;
    while !stop.load(Ordering::Relaxed) {
        let item = match tokio::time::timeout(Duration::from_millis(500), playing.next()).await {
            Err(_) => continue, // 停止フラグ確認のためのタイムアウト
            Ok(None) => return Ok(()),
            Ok(Some(item)) => item?,
        };
        let PacketItem::Rtp(pkt) = item else { continue };
        if pkt.stream_id() != vi {
            continue;
        }
        if pkt.loss() > 0 {
            depack.reset();
            need_key = true;
        }
        let Some((au, key)) = depack.push(pkt.payload(), pkt.timestamp().timestamp(), pkt.mark()) else {
            continue;
        };
        if need_key && !key {
            continue;
        }
        match tx.try_send(au) {
            Ok(()) => {
                if need_key {
                    shared.set_status("受信中");
                }
                need_key = false;
            }
            // デコードが追いつかない場合は次のキーフレームまで捨てる
            Err(TrySendError::Full(_)) => need_key = true,
            Err(TrySendError::Disconnected(_)) => bail!("デコーダが停止しました"),
        }
    }
    Ok(())
}

/// RFC 7798 の H.265 RTP ペイロードを Annex B のアクセスユニットに組み立てる。
#[derive(Default)]
struct H265Depacketizer {
    au: Vec<u8>,
    fu: Option<Vec<u8>>,
    ts: Option<i64>,
}

impl H265Depacketizer {
    fn reset(&mut self) {
        self.au.clear();
        self.fu = None;
        self.ts = None;
    }

    fn add_nal(&mut self, nal: &[u8]) {
        self.au.extend_from_slice(&[0, 0, 0, 1]);
        self.au.extend_from_slice(nal);
    }

    /// アクセスユニットが完成したら (データ, キーフレームか) を返す。
    fn push(&mut self, p: &[u8], ts: i64, mark: bool) -> Option<(Vec<u8>, bool)> {
        let mut out = None;
        // マーカーを取りこぼした場合はタイムスタンプの変化で区切る
        if self.ts.is_some_and(|t| t != ts) && !self.au.is_empty() {
            out = self.finish();
        }
        self.ts = Some(ts);
        if p.len() < 3 {
            return out;
        }
        match (p[0] >> 1) & 0x3f {
            48 => {
                // Aggregation Packet
                let mut i = 2;
                while i + 2 <= p.len() {
                    let n = u16::from_be_bytes([p[i], p[i + 1]]) as usize;
                    i += 2;
                    if i + n > p.len() {
                        break;
                    }
                    self.add_nal(&p[i..i + n]);
                    i += n;
                }
            }
            49 => {
                // Fragmentation Unit
                let fu = p[2];
                if fu & 0x80 != 0 {
                    let mut nal = Vec::with_capacity(64 * 1024);
                    nal.push((p[0] & 0x81) | ((fu & 0x3f) << 1));
                    nal.push(p[1]);
                    nal.extend_from_slice(&p[3..]);
                    self.fu = Some(nal);
                } else if let Some(nal) = &mut self.fu {
                    nal.extend_from_slice(&p[3..]);
                }
                if fu & 0x40 != 0 {
                    if let Some(nal) = self.fu.take() {
                        self.add_nal(&nal);
                    }
                }
            }
            50 => {} // PACI は未対応
            _ => self.add_nal(p),
        }
        if mark {
            out = self.finish().or(out);
        }
        out
    }

    fn finish(&mut self) -> Option<(Vec<u8>, bool)> {
        self.fu = None;
        if self.au.is_empty() {
            return None;
        }
        let au = std::mem::take(&mut self.au);
        // FU の中に別の NAL が埋め込まれていることがあるので全スタートコードを走査する
        let key = au
            .windows(4)
            .any(|w| w[0] == 0 && w[1] == 0 && w[2] == 1 && (16..=21).contains(&((w[3] >> 1) & 0x3f)));
        Some((au, key))
    }
}

/// デコードスレッドを起動し、送信側を返す。送信側が drop されるとスレッドは終了する。
fn spawn_decoder(shared: Arc<Shared>, ctx: egui::Context) -> SyncSender<Vec<u8>> {
    let (tx, rx) = sync_channel::<Vec<u8>>(8);
    std::thread::Builder::new()
        .name("decode".into())
        .spawn(move || {
            let mut decoder = match HevcDecoder::new() {
                Ok(d) => d,
                Err(e) => {
                    shared.set_status(format!("デコーダ初期化エラー: {e:#}"));
                    ctx.request_repaint();
                    return;
                }
            };
            let mut proc = Processor::default();
            let mut frames = 0u32;
            let mut since = Instant::now();
            for data in rx {
                let r = decoder.decode(&data, &mut |f| {
                    let img = proc.convert(
                        f,
                        shared.night.load(Ordering::Relaxed),
                        shared.brightness.load(Ordering::Relaxed),
                    );
                    *shared.frame.lock().unwrap() = Some(img);
                    frames += 1;
                    ctx.request_repaint();
                });
                if let Err(e) = r {
                    shared.set_status(format!("デコードエラー: {e:#}"));
                    if let Ok(d) = HevcDecoder::new() {
                        decoder = d;
                    }
                }
                let el = since.elapsed().as_secs_f32();
                if el >= 1.0 {
                    *shared.fps.lock().unwrap() = frames as f32 / el;
                    frames = 0;
                    since = Instant::now();
                }
            }
        })
        .expect("スレッド生成に失敗");
    tx
}

/// NV12 → RGB 変換と画質補正 (明るさ・暗視)。
#[derive(Default)]
struct Processor {
    /// 暗視モードの自動ゲイン (平滑化済み)
    gain: f32,
}

impl Processor {
    fn convert(&mut self, f: &Nv12, night: bool, brightness: i32) -> ColorImage {
        let (w, h) = (f.width, f.height);

        // 輝度 LUT を作る
        let mut lut = [0u8; 256];
        if night {
            // 平均輝度を目標値に近づける自動ゲイン + ガンマで暗部を持ち上げる
            let mut sum = 0u64;
            let mut n = 0u64;
            for row in (0..h).step_by(8) {
                for x in (0..w).step_by(8) {
                    sum += f.y[row * f.stride + x] as u64;
                    n += 1;
                }
            }
            let mean = (sum as f32 / n.max(1) as f32).max(1.0);
            let target = (110.0 / mean).clamp(1.0, 8.0);
            self.gain = if self.gain == 0.0 { target } else { self.gain * 0.9 + target * 0.1 };
            for (i, v) in lut.iter_mut().enumerate() {
                let x = ((i as f32 - 16.0).max(0.0) / 219.0 * self.gain).min(1.0).powf(0.75);
                *v = (x * 255.0 + brightness as f32 * 1.28).clamp(0.0, 255.0) as u8;
            }
        } else {
            self.gain = 0.0;
            for (i, v) in lut.iter_mut().enumerate() {
                *v = (i as i32 + brightness * 128 / 100).clamp(0, 255) as u8;
            }
        }

        let mut pixels = vec![Color32::BLACK; w * h];
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(16);
        let rows_per = h.div_ceil(threads).max(2) & !1; // UV が 2 行単位なので偶数に揃える
        std::thread::scope(|s| {
            for (band, out) in pixels.chunks_mut(rows_per * w).enumerate() {
                let lut = &lut;
                s.spawn(move || {
                    let y0 = band * rows_per;
                    for (dy, out_row) in out.chunks_mut(w).enumerate() {
                        let row = y0 + dy;
                        let yl = &f.y[row * f.stride..row * f.stride + w];
                        if night {
                            for (o, &yv) in out_row.iter_mut().zip(yl) {
                                let g = lut[yv as usize];
                                *o = Color32::from_rgb(g, g, g);
                            }
                            continue;
                        }
                        let uvl = &f.uv[(row / 2) * f.stride..];
                        for x in 0..w {
                            // BT.709 (limited range)
                            let c = (lut[yl[x] as usize] as i32 - 16) * 298;
                            let u = uvl[x & !1] as i32 - 128;
                            let v = uvl[x | 1] as i32 - 128;
                            let r = (c + 459 * v + 128) >> 8;
                            let g = (c - 55 * u - 136 * v + 128) >> 8;
                            let b = (c + 541 * u + 128) >> 8;
                            out_row[x] = Color32::from_rgb(
                                r.clamp(0, 255) as u8,
                                g.clamp(0, 255) as u8,
                                b.clamp(0, 255) as u8,
                            );
                        }
                    }
                });
            }
        });
        ColorImage::new([w, h], pixels)
    }
}
