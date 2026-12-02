//! 接続設定 (config.json) の読み書き。

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// カメラの IP アドレス
    pub host: String,
    /// RTSP ポート
    pub port: u16,
    /// ストリーム名 (例: live0)
    pub stream: String,
    /// RTSP ユーザー名
    pub username: String,
    /// RTSP パスワード
    pub password: String,
    /// ONVIF (パン・チルト) のポート
    pub onvif_port: u16,
    /// SwitchBot API トークン
    pub token: String,
    /// SwitchBot API 上のカメラの deviceId (空なら自動検出)
    pub device_id: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: 554,
            onvif_port: 2020,
            stream: "live0".into(),
            username: String::new(),
            password: String::new(),
            token: String::new(),
            device_id: String::new(),
        }
    }
}

impl Config {
    pub fn rtsp_url(&self) -> String {
        format!(
            "rtsp://{}:{}/{}",
            self.host,
            self.port,
            self.stream.trim_start_matches('/')
        )
    }

    /// カレントディレクトリ、次に実行ファイルのあるディレクトリの config.json を探す。
    pub fn path() -> PathBuf {
        let cwd = PathBuf::from("config.json");
        if cwd.exists() {
            return cwd;
        }
        if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
            let p = dir.join("config.json");
            if p.exists() {
                return p;
            }
        }
        cwd
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> anyhow::Result<PathBuf> {
        let path = Self::path();
        std::fs::write(&path, serde_json::to_string_pretty(self)?)?;
        Ok(path)
    }
}
