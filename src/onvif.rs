//! カメラ本体のパン・チルト (ローカル ONVIF PTZ)。
//!
//! Pan/Tilt Cam Plus 3K は `http://<ip>:2020/onvif/ptz_service` で ONVIF PTZ を受け付ける
//! (認証なし)。ContinuousMove で動かし始め、Stop で止める。現在位置は取得できない。
//! 実測の向き: x > 0 で本体が左を向く、y > 0 で下を向く。

use anyhow::{Result, bail};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const ENVELOPE_HEAD: &str = concat!(
    r#"<?xml version="1.0" encoding="UTF-8"?>"#,
    r#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope" "#,
    r#"xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">"#,
    "<s:Body>"
);
const ENVELOPE_TAIL: &str = "</s:Body></s:Envelope>";
const PROFILE: &str = "mainStream";

/// 本体の向きで指定する移動方向 (右・上が正)。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Direction {
    pub right: f32,
    pub up: f32,
}

enum Cmd {
    Move(Direction),
    Stop,
}

/// PTZ 命令を別スレッドで送るクライアント。UI をブロックしない。
pub struct Ptz {
    tx: Sender<Cmd>,
    /// 直近のエラー (成功すると空になる)
    pub error: Arc<Mutex<String>>,
    url: String,
}

impl Ptz {
    pub fn new(host: &str, port: u16) -> Self {
        let url = format!("http://{host}:{port}/onvif/ptz_service");
        let (tx, rx) = channel();
        let error = Arc::new(Mutex::new(String::new()));
        let (url2, err2) = (url.clone(), error.clone());
        std::thread::Builder::new()
            .name("ptz".into())
            .spawn(move || worker(rx, &url2, &err2))
            .expect("スレッド生成に失敗");
        Self { tx, error, url }
    }

    /// `speed` (0..1) で `dir` の方向へ動かし続ける。
    pub fn start(&self, dir: Direction, speed: f32) {
        let d = Direction { right: dir.right * speed, up: dir.up * speed };
        let _ = self.tx.send(Cmd::Move(d));
    }

    pub fn stop(&self) {
        let _ = self.tx.send(Cmd::Stop);
    }
}

impl Drop for Ptz {
    fn drop(&mut self) {
        // 動きっぱなしにならないよう、終了時は同期的に停止を送る
        let _ = post(&agent(), &self.url, &stop_body());
    }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(3)))
        .http_status_as_error(false)
        .build()
        .into()
}

fn move_body(d: Direction) -> String {
    // 実測: x > 0 で本体が左を向き、y > 0 で下を向くので符号を反転する
    format!(
        r#"<tptz:ContinuousMove><tptz:ProfileToken>{PROFILE}</tptz:ProfileToken><tptz:Velocity><tt:PanTilt x="{:.2}" y="{:.2}"/></tptz:Velocity></tptz:ContinuousMove>"#,
        -d.right.clamp(-1.0, 1.0),
        -d.up.clamp(-1.0, 1.0)
    )
}

fn stop_body() -> String {
    format!(
        "<tptz:Stop><tptz:ProfileToken>{PROFILE}</tptz:ProfileToken><tptz:PanTilt>true</tptz:PanTilt><tptz:Zoom>false</tptz:Zoom></tptz:Stop>"
    )
}

fn post(agent: &ureq::Agent, url: &str, body: &str) -> Result<()> {
    let mut resp = agent
        .post(url)
        .header("Content-Type", "application/soap+xml; charset=utf-8")
        .send(format!("{ENVELOPE_HEAD}{body}{ENVELOPE_TAIL}"))?;
    let status = resp.status();
    if !status.is_success() {
        let text = resp.body_mut().read_to_string().unwrap_or_default();
        let reason = text
            .split("<SOAP-ENV:Text")
            .nth(1)
            .and_then(|s| s.split('>').nth(1))
            .and_then(|s| s.split('<').next())
            .unwrap_or("");
        bail!("HTTP {status} {reason}");
    }
    Ok(())
}

fn worker(rx: Receiver<Cmd>, url: &str, error: &Mutex<String>) {
    let agent = agent();
    while let Ok(mut cmd) = rx.recv() {
        // 溜まっている命令は最新のものだけ送る
        while let Ok(c) = rx.try_recv() {
            cmd = c;
        }
        let body = match cmd {
            Cmd::Move(d) => move_body(d),
            Cmd::Stop => stop_body(),
        };
        let r = post(&agent, url, &body);
        *error.lock().unwrap() = match r {
            Ok(()) => String::new(),
            Err(e) => format!("パン・チルト命令の送信に失敗: {e:#}"),
        };
    }
}
