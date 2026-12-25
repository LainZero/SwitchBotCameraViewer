//! 接続設定 (config.json) の読み書き。

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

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

    /// 作業フォルダ、exe と同じフォルダの順に config.json を探し、なければ
    /// `%APPDATA%\SwitchBotCameraViewer\config.json` を使う。
    pub fn path() -> PathBuf {
        let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf));
        let app_data = std::env::var_os("APPDATA").map(PathBuf::from);
        resolve_path(std::env::current_dir().ok(), exe_dir, app_data)
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> anyhow::Result<PathBuf> {
        let path = Self::path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, serde_json::to_string_pretty(self)?)?;
        Ok(path)
    }
}

fn resolve_path(cwd: Option<PathBuf>, exe_dir: Option<PathBuf>, app_data: Option<PathBuf>) -> PathBuf {
    [cwd, exe_dir]
        .into_iter()
        .flatten()
        .map(|dir| dir.join("config.json"))
        .find(|p| p.exists())
        .or_else(|| app_data.map(|dir| dir.join("SwitchBotCameraViewer").join("config.json")))
        .unwrap_or_else(|| PathBuf::from("config.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_path_priority() {
        let root = std::env::temp_dir().join(format!("switchbot_camera_test_{}", std::process::id()));
        let (cwd, exe, app) = (root.join("cwd"), root.join("exe"), root.join("app"));
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::create_dir_all(&exe).unwrap();
        let resolve = || resolve_path(Some(cwd.clone()), Some(exe.clone()), Some(app.clone()));

        assert_eq!(resolve(), app.join("SwitchBotCameraViewer").join("config.json"));
        std::fs::write(exe.join("config.json"), "{}").unwrap();
        assert_eq!(resolve(), exe.join("config.json"));
        std::fs::write(cwd.join("config.json"), "{}").unwrap();
        assert_eq!(resolve(), cwd.join("config.json"));

        std::fs::remove_dir_all(&root).unwrap();
    }
}
